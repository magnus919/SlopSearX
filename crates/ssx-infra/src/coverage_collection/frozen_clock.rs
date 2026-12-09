//! Admission and dispatch share the coordinator's same-host stage deadline.

use super::{digest, valid_digest};
use serde::Deserialize;
#[cfg(any(target_os = "linux", test))]
use std::time::Duration;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const STAGE_SECONDS: f64 = 28_800.0;
const DOMAIN_TOLERANCE_SECONDS: f64 = 2.0;
#[cfg(any(target_os = "linux", test))]
const FINALIZATION_RESERVE: Duration = Duration::from_secs(300);
const MAX_CLOCK_BYTES: usize = 4_096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClockDocument {
    schema: String,
    stage_started_monotonic: f64,
    stage_deadline_monotonic: f64,
    stage_started_utc: String,
    stage_deadline_utc: String,
    clock_origin_sha256: String,
}

#[cfg(any(target_os = "linux", test))]
struct ClockSample<'a> {
    origin: &'a str,
    monotonic_seconds: f64,
    utc: OffsetDateTime,
}

#[derive(Debug)]
pub struct FrozenStageClock {
    origin: String,
    started_monotonic: f64,
    deadline_monotonic: f64,
    started_utc: OffsetDateTime,
    deadline_utc: OffsetDateTime,
}

impl FrozenStageClock {
    pub fn from_pinned_bytes(raw: &[u8], expected_sha256: &str) -> Result<Self, &'static str> {
        if raw.is_empty()
            || raw.len() > MAX_CLOCK_BYTES
            || !valid_digest(expected_sha256)
            || digest(raw) != expected_sha256
        {
            return Err("frozen collection stage clock pin mismatch");
        }
        let text = std::str::from_utf8(raw).map_err(|_| "invalid frozen collection stage clock")?;
        let input: ClockDocument =
            serde_json::from_str(text).map_err(|_| "invalid frozen collection stage clock")?;
        let canonical = ssx_json::canonical_json_text(text, ssx_json::JsonProfile::Utf8Compact)
            .map_err(|_| "invalid frozen collection stage clock")?;
        if canonical != raw
            || input.schema != "coverage-frozen-collection-stage-clock/1"
            || !valid_digest(&input.clock_origin_sha256)
        {
            return Err("invalid frozen collection stage clock");
        }
        let monotonic_span = input.stage_deadline_monotonic - input.stage_started_monotonic;
        if !input.stage_started_monotonic.is_finite()
            || !input.stage_deadline_monotonic.is_finite()
            || input.stage_started_monotonic < 0.0
            || (monotonic_span - STAGE_SECONDS).abs() > 0.000_001
        {
            return Err("invalid frozen collection monotonic window");
        }
        let started_utc = parse_utc(&input.stage_started_utc)?;
        let deadline_utc = parse_utc(&input.stage_deadline_utc)?;
        let wall_span = (deadline_utc - started_utc).as_seconds_f64();
        if wall_span <= 0.0
            || wall_span > STAGE_SECONDS
            || (wall_span - monotonic_span).abs() > DOMAIN_TOLERANCE_SECONDS
        {
            return Err("frozen collection clock domains disagree");
        }
        Ok(Self {
            origin: input.clock_origin_sha256,
            started_monotonic: input.stage_started_monotonic,
            deadline_monotonic: input.stage_deadline_monotonic,
            started_utc,
            deadline_utc,
        })
    }

    #[cfg(any(target_os = "linux", test))]
    fn remaining_at(
        &self,
        sample: ClockSample<'_>,
        reserve: Duration,
    ) -> Result<Duration, &'static str> {
        if sample.origin != self.origin {
            return Err("frozen collection clock origin mismatch");
        }
        let monotonic_elapsed = sample.monotonic_seconds - self.started_monotonic;
        let wall_elapsed = (sample.utc - self.started_utc).as_seconds_f64();
        let wall_remaining = (self.deadline_utc - sample.utc).as_seconds_f64();
        let monotonic_remaining = self.deadline_monotonic - sample.monotonic_seconds;
        if !sample.monotonic_seconds.is_finite()
            || monotonic_elapsed < 0.0
            || wall_elapsed < 0.0
            || wall_remaining <= 0.0
            || monotonic_remaining <= 0.0
            || (wall_elapsed - monotonic_elapsed).abs() > DOMAIN_TOLERANCE_SECONDS
        {
            return Err("frozen collection stage clock expired or inconsistent");
        }
        Duration::try_from_secs_f64(monotonic_remaining.min(wall_remaining))
            .ok()
            .and_then(|remaining| remaining.checked_sub(reserve))
            .filter(|remaining| !remaining.is_zero())
            .ok_or(if reserve.is_zero() {
                "frozen collection finalization window closed"
            } else {
                "frozen collection dispatch window closed"
            })
    }

    /// Recheck immediately before admission and each dispatch. The returned
    /// duration reserves the final five minutes for evidence publication.
    #[cfg(target_os = "linux")]
    pub fn dispatch_remaining(&self) -> Result<Duration, &'static str> {
        self.remaining(FINALIZATION_RESERVE)
    }

    #[cfg(target_os = "linux")]
    pub fn finalization_remaining(&self) -> Result<Duration, &'static str> {
        self.remaining(Duration::ZERO)
    }

    #[cfg(target_os = "linux")]
    fn remaining(&self, reserve: Duration) -> Result<Duration, &'static str> {
        use nix::time::{ClockId, clock_gettime};
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .map_err(|_| "frozen collection clock origin unavailable")?;
        let boot = boot.trim();
        if boot.len() != 36 || !boot.is_ascii() {
            return Err("frozen collection clock origin unavailable");
        }
        let timestamp = clock_gettime(ClockId::CLOCK_MONOTONIC)
            .map_err(|_| "frozen collection monotonic clock unavailable")?;
        self.remaining_at(
            ClockSample {
                origin: &digest(boot.as_bytes()),
                monotonic_seconds: timestamp.tv_sec() as f64
                    + timestamp.tv_nsec() as f64 / 1_000_000_000.0,
                utc: OffsetDateTime::now_utc(),
            },
            reserve,
        )
    }
}

fn parse_utc(value: &str) -> Result<OffsetDateTime, &'static str> {
    if !value.ends_with('Z') {
        return Err("invalid frozen collection stage UTC timestamp");
    }
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|_| "invalid frozen collection stage UTC timestamp")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn fixture() -> Value {
        json!({
            "schema": "coverage-frozen-collection-stage-clock/1",
            "stage_started_monotonic": 1200.25,
            "stage_deadline_monotonic": 30000.25,
            "stage_started_utc": "2026-12-09T00:00:00Z",
            "stage_deadline_utc": "2026-12-09T08:00:00Z",
            "clock_origin_sha256": "a".repeat(64),
        })
    }

    fn parse(value: &Value) -> Result<FrozenStageClock, &'static str> {
        let raw =
            ssx_json::canonical_json_text(&value.to_string(), ssx_json::JsonProfile::Utf8Compact)
                .unwrap();
        FrozenStageClock::from_pinned_bytes(&raw, &digest(&raw))
    }

    #[test]
    fn matches_operator_clock_and_preserves_finalization_window() {
        let clock = parse(&fixture()).unwrap();
        let at = |monotonic_seconds, utc: &str, reserve| {
            clock.remaining_at(
                ClockSample {
                    origin: &"a".repeat(64),
                    monotonic_seconds,
                    utc: parse_utc(utc).unwrap(),
                },
                reserve,
            )
        };
        assert_eq!(
            at(1201.25, "2026-12-09T00:00:01.500000Z", FINALIZATION_RESERVE).unwrap(),
            Duration::from_millis(28_498_500)
        );
        assert_eq!(
            at(29700.25, "2026-12-09T07:55:00Z", FINALIZATION_RESERVE),
            Err("frozen collection dispatch window closed")
        );
        assert_eq!(
            at(29700.25, "2026-12-09T07:55:00Z", Duration::ZERO).unwrap(),
            Duration::from_secs(300)
        );
        assert!(at(30000.25, "2026-12-09T08:00:00Z", Duration::ZERO).is_err());
        assert!(at(1199.25, "2026-12-08T23:59:59Z", FINALIZATION_RESERVE).is_err());
        assert!(at(1203.25, "2026-12-09T00:00:00Z", FINALIZATION_RESERVE).is_err());
        assert!(at(1200.25, "2026-12-09T00:00:03Z", FINALIZATION_RESERVE).is_err());
        assert_eq!(
            clock.remaining_at(
                ClockSample {
                    origin: &"b".repeat(64),
                    monotonic_seconds: 1200.25,
                    utc: parse_utc("2026-12-09T00:00:00Z").unwrap(),
                },
                FINALIZATION_RESERVE
            ),
            Err("frozen collection clock origin mismatch")
        );
    }

    #[test]
    fn rejects_noncanonical_foreign_or_unbound_clock_material() {
        let mut doc = fixture();
        let raw =
            ssx_json::canonical_json_text(&doc.to_string(), ssx_json::JsonProfile::Utf8Compact)
                .unwrap();
        assert!(FrozenStageClock::from_pinned_bytes(&raw, &"0".repeat(64)).is_err());
        let mut noncanonical = raw;
        noncanonical.push(b'\n');
        assert!(
            FrozenStageClock::from_pinned_bytes(&noncanonical, &digest(&noncanonical)).is_err()
        );
        doc["stage_deadline_monotonic"] = json!(30000.26);
        assert!(parse(&doc).is_err());
        doc = fixture();
        doc["stage_deadline_utc"] = json!("2026-12-09T07:59:57Z");
        assert!(parse(&doc).is_err());
        doc = fixture();
        doc["stage_started_utc"] = json!("2026-12-09T00:00:00+00:00");
        assert!(parse(&doc).is_err());
    }
}
