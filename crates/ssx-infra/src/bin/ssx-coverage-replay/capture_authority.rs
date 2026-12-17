//! Bind source capture to the registered HTTPS endpoint and the protected profile.
use super::transport::{digest, is_digest};
use serde_json::{Value, json};
use url::Url;

const MAX_ENDPOINT_BYTES: usize = 2_048;
const MAX_QUALIFICATION_BYTES: usize = 65_536;

pub(super) struct CandidateEndpoints {
    pub(super) health: Url,
    pub(super) scrape: Url,
    endpoint_sha256: String,
}

impl CandidateEndpoints {
    pub(super) fn verify(base_url: &str, expected_sha256: &str) -> Result<Self, &'static str> {
        if base_url.len() > MAX_ENDPOINT_BYTES
            || base_url
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b' ' || byte == b'\\')
        {
            return Err("capture candidate endpoint invalid");
        }
        let remainder = base_url
            .strip_prefix("https://")
            .ok_or("capture candidate endpoint must use HTTPS")?;
        let (authority, prefix) = remainder
            .split_once('/')
            .map_or((remainder, ""), |(authority, _)| {
                (authority, &remainder[authority.len()..])
            });
        if authority.is_empty() || authority.contains('@') {
            return Err("capture candidate endpoint invalid");
        }
        let base = Url::parse(base_url).map_err(|_| "capture candidate endpoint invalid")?;
        if base.host_str().is_none()
            || base.query().is_some()
            || base.fragment().is_some()
            || (!prefix.is_empty() && base.path() != prefix)
        {
            return Err("capture candidate endpoint invalid");
        }
        // Keep the legacy registration's authority spelling and trim only the
        // trailing path separators. Parsing may normalize the host spelling.
        let pinned_base = base_url.trim_end_matches('/');
        let endpoint_sha256 = digest(pinned_base.as_bytes());
        if endpoint_sha256 != expected_sha256 {
            return Err("capture candidate endpoint binding mismatch");
        }
        let health = Url::parse(&format!("{pinned_base}/health"))
            .map_err(|_| "invalid capture health URL")?;
        let scrape = Url::parse(&format!("{pinned_base}/v2/scrape"))
            .map_err(|_| "invalid capture scrape URL")?;
        Ok(Self {
            health,
            scrape,
            endpoint_sha256,
        })
    }
}

pub(super) fn verify_qualification(
    schedule: &Value,
    identity: &Value,
    endpoints: &CandidateEndpoints,
    capture_module_sha256: &str,
    receipt: &[u8],
    receipt_sha256: &str,
    ca_bundle_sha256: Option<&str>,
) -> Result<Value, &'static str> {
    if receipt.is_empty()
        || receipt.len() > MAX_QUALIFICATION_BYTES
        || !is_digest(receipt_sha256)
        || digest(receipt) != receipt_sha256
        || !is_digest(capture_module_sha256)
        || ca_bundle_sha256.is_some_and(|pin| !is_digest(pin))
        || schedule["candidate_endpoint_sha256"].as_str() != Some(&endpoints.endpoint_sha256)
    {
        return Err("capture qualification receipt or source pin invalid");
    }
    let receipt_document: Value =
        serde_json::from_slice(receipt).map_err(|_| "invalid capture qualification receipt")?;
    let evidence = receipt_document["evidence"]
        .as_object()
        .filter(|object| object.len() == 4)
        .ok_or("capture qualification evidence invalid")?;
    for field in [
        "grok_config_sha256",
        "protected_profile_sha256",
        "full_boundary_evidence_sha256",
    ] {
        if !evidence
            .get(field)
            .and_then(Value::as_str)
            .is_some_and(is_digest)
        {
            return Err("capture qualification evidence invalid");
        }
    }
    if !evidence
        .get("grok_image_digest")
        .and_then(Value::as_str)
        .and_then(|image| image.strip_prefix("sha256:"))
        .is_some_and(is_digest)
    {
        return Err("capture qualification image invalid");
    }
    let expected = json!({
        "schema": "coverage-operator-authority-receipt/1",
        "decision": "allow",
        "scope": "protected-source-capture",
        "bindings": {
            "stage_uuid": schedule["stage_uuid"],
            "source_revision": schedule["source_revision"],
            "protocol_sha256": schedule["protocol_sha256"],
            "candidate_identity_sha256": schedule["candidate_identity_sha256"],
            "candidate_endpoint_sha256": endpoints.endpoint_sha256,
            "candidate_endpoint_scheme": "https",
            "candidate_runtime_revision": identity["runtime"]["revision"],
            "capture_module_sha256": capture_module_sha256,
            "ca_bundle_sha256": ca_bundle_sha256,
        },
        "evidence": evidence,
    });
    let canonical =
        ssx_json::canonical_json_text(&expected.to_string(), ssx_json::JsonProfile::Utf8Compact)
            .map_err(|_| "cannot encode capture qualification receipt")?;
    if canonical != receipt {
        return Err("capture qualification bindings do not match");
    }
    Ok(expected)
}

#[cfg(target_os = "linux")]
pub(super) use admission::{
    CaptureAdmission, CaptureAdmissionInputs, PinnedCaptureInput, PreparedCaptureAdmission,
};

#[cfg(target_os = "linux")]
mod admission {
    use super::{CandidateEndpoints, verify_qualification};
    use crate::{
        capture_schedule::{verify_candidate_identity, verify_capture_permit_with_trust},
        coverage_collection::{FrozenStageClock, consume_source_capture_lease},
    };
    use serde_json::Value;
    use std::{path::Path, time::Duration};

    pub(crate) struct PinnedCaptureInput<'a> {
        pub(crate) bytes: &'a [u8],
        pub(crate) sha256: &'a str,
    }

    pub(crate) struct CaptureAdmissionInputs<'a> {
        pub(crate) schedule: &'a Value,
        pub(crate) identity: &'a [u8],
        pub(crate) candidate_base_url: &'a str,
        pub(crate) permit: PinnedCaptureInput<'a>,
        pub(crate) qualification: PinnedCaptureInput<'a>,
        pub(crate) clock: PinnedCaptureInput<'a>,
        /// Compile-time digest of the native capture implementation. The issuer
        /// must pin this exact implementation in its protected qualification.
        pub(crate) capture_source_sha256: &'a str,
        pub(crate) ca_bundle_sha256: Option<&'a str>,
    }

    pub(crate) struct PreparedCaptureAdmission<'a> {
        stage_uuid: &'a str,
        permit_sha256: &'a str,
        clock: FrozenStageClock,
        endpoints: CandidateEndpoints,
        identity: Value,
        qualification: Value,
    }

    pub(crate) struct CaptureAdmission {
        pub(crate) endpoints: CandidateEndpoints,
        pub(crate) identity: Value,
        pub(crate) qualification: Value,
        pub(crate) lease_sha256: String,
        clock: FrozenStageClock,
    }

    impl<'a> PreparedCaptureAdmission<'a> {
        pub(crate) fn verify(inputs: CaptureAdmissionInputs<'a>) -> Result<Self, String> {
            let endpoint_pin = inputs.schedule["candidate_endpoint_sha256"]
                .as_str()
                .ok_or("capture endpoint pin missing")?;
            let endpoints = CandidateEndpoints::verify(inputs.candidate_base_url, endpoint_pin)?;
            let identity = verify_candidate_identity(inputs.schedule, inputs.identity)?;
            let qualification = verify_qualification(
                inputs.schedule,
                &identity,
                &endpoints,
                inputs.capture_source_sha256,
                inputs.qualification.bytes,
                inputs.qualification.sha256,
                inputs.ca_bundle_sha256,
            )?;
            verify_capture_permit_with_trust(
                inputs.schedule,
                inputs.identity,
                inputs.permit.bytes,
                inputs.permit.sha256,
                inputs.ca_bundle_sha256,
            )?;
            let stage_uuid = inputs.schedule["stage_uuid"]
                .as_str()
                .ok_or("capture stage identifier missing")?;
            let clock =
                FrozenStageClock::from_pinned_bytes(inputs.clock.bytes, inputs.clock.sha256)?;
            clock.dispatch_remaining()?;
            Ok(Self {
                stage_uuid,
                permit_sha256: inputs.permit.sha256,
                clock,
                endpoints,
                identity,
                qualification,
            })
        }

        /// Consume the shared durable slot only after local transport and output
        /// preparation are complete. A slot stays spent on post-claim failure.
        pub(crate) fn claim(self, lease_root: &Path) -> Result<CaptureAdmission, &'static str> {
            self.clock.dispatch_remaining()?;
            let lease_sha256 =
                consume_source_capture_lease(lease_root, self.stage_uuid, self.permit_sha256)?;
            self.clock.dispatch_remaining()?;
            Ok(CaptureAdmission {
                endpoints: self.endpoints,
                identity: self.identity,
                qualification: self.qualification,
                lease_sha256,
                clock: self.clock,
            })
        }
    }

    impl CaptureAdmission {
        pub(crate) fn dispatch_remaining(&self) -> Result<Duration, &'static str> {
            self.clock.dispatch_remaining()
        }

        pub(crate) fn finalization_remaining(&self) -> Result<Duration, &'static str> {
            self.clock.finalization_remaining()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_endpoint_preserves_registered_prefix_and_is_exactly_pinned() {
        let pin = digest(b"https://Scraper.example:443/api");
        let endpoint = CandidateEndpoints::verify("https://Scraper.example:443/api//", &pin)
            .expect("registered prefix");
        assert_eq!(
            endpoint.health.as_str(),
            "https://scraper.example/api/health"
        );
        assert_eq!(endpoint.scrape.path(), "/api/v2/scrape");
        assert!(CandidateEndpoints::verify("https://scraper.example/api", &pin).is_err());
    }

    #[test]
    fn candidate_endpoint_rejects_unsafe_or_normalized_input() {
        for endpoint in [
            "http://scraper.example",
            "https://@scraper.example",
            "https://user:pass@scraper.example",
            "https://scraper.example/a?redirect=true",
            "https://scraper.example/a#fragment",
            "https://scraper.example/a/../b",
            "https://scraper.example/a/%2e%2e/b",
            "https://scraper.example/with space",
            "https://scraper.example\\path",
        ] {
            assert!(CandidateEndpoints::verify(endpoint, &digest(endpoint.as_bytes())).is_err());
        }
    }

    #[test]
    fn qualification_binds_issuer_pin_candidate_source_and_full_boundary_evidence() {
        let endpoint_pin = digest(b"https://scraper.example/prefix");
        let endpoints = CandidateEndpoints::verify("https://scraper.example/prefix", &endpoint_pin)
            .expect("registered endpoint");
        let schedule = json!({
            "stage_uuid": "12345678-1234-1234-1234-123456789abc",
            "source_revision": "1".repeat(40),
            "protocol_sha256": "2".repeat(64),
            "candidate_identity_sha256": "3".repeat(64),
            "candidate_endpoint_sha256": endpoint_pin,
        });
        let identity = json!({"runtime":{"model":"free","revision":"4".repeat(40)}});
        let source_pin = "5".repeat(64);
        let mut qualification = json!({
            "schema":"coverage-operator-authority-receipt/1",
            "decision":"allow",
            "scope":"protected-source-capture",
            "bindings":{
                "stage_uuid":schedule["stage_uuid"],
                "source_revision":schedule["source_revision"],
                "protocol_sha256":schedule["protocol_sha256"],
                "candidate_identity_sha256":schedule["candidate_identity_sha256"],
                "candidate_endpoint_sha256":schedule["candidate_endpoint_sha256"],
                "candidate_endpoint_scheme":"https",
                "candidate_runtime_revision":identity["runtime"]["revision"],
                "capture_module_sha256":source_pin,
                "ca_bundle_sha256":null,
            },
            "evidence":{
                "grok_image_digest":format!("sha256:{}","6".repeat(64)),
                "grok_config_sha256":"7".repeat(64),
                "protected_profile_sha256":"8".repeat(64),
                "full_boundary_evidence_sha256":"9".repeat(64),
            },
        });
        let encode = |value: &Value| {
            ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
                .unwrap()
        };
        let receipt = encode(&qualification);
        let pin = digest(&receipt);
        let verify = |data: &[u8], digest_pin: &str, source: &str| {
            verify_qualification(
                &schedule, &identity, &endpoints, source, data, digest_pin, None,
            )
        };
        assert_eq!(verify(&receipt, &pin, &source_pin).unwrap(), qualification);
        assert!(verify(&receipt, &"0".repeat(64), &source_pin).is_err());
        assert!(verify(&receipt, &pin, &"0".repeat(64)).is_err());
        qualification["bindings"]["candidate_runtime_revision"] = json!("a".repeat(40));
        let changed = encode(&qualification);
        assert!(verify(&changed, &digest(&changed), &source_pin).is_err());
        qualification["evidence"]
            .as_object_mut()
            .unwrap()
            .remove("full_boundary_evidence_sha256");
        qualification["evidence"]["unregistered_digest"] = json!("9".repeat(64));
        let incomplete = encode(&qualification);
        assert!(verify(&incomplete, &digest(&incomplete), &source_pin).is_err());
    }
}
