//! Operator-only, read-only inspection of the legacy OAuth key families.
use serde::Serialize;
use ssx_domain::oauth::OAuthTtls;
use ssx_infra::valkey::Valkey;
use ssx_infra::valkey::oauth::{
    LegacyOAuthCensusRecord, LegacyOAuthKind, LegacyOAuthValueStatus, OAuthStore,
};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    sync::Arc,
    time::Duration,
};

const USAGE: &str = "Usage: ssx-oauth-census inspect\nReads the explicitly configured VALKEY_URL and emits bounded, redacted legacy OAuth observations.\n";
const DEADLINE: Duration = Duration::from_secs(60);
const MAX_PAGES: usize = 256;
const MAX_OBSERVATIONS: usize = 32_768;
const LEGACY_FAMILIES: [LegacyOAuthKind; 4] = [
    LegacyOAuthKind::Client,
    LegacyOAuthKind::Code,
    LegacyOAuthKind::Access,
    LegacyOAuthKind::Refresh,
];

#[derive(Debug, PartialEq, Eq)]
enum ParsedCommand {
    Help,
    Inspect,
    Invalid,
}

#[derive(Serialize)]
struct Summary {
    status: &'static str,
    point_in_time_complete: bool,
    authority_attribution: &'static str,
    compatibility_evaluated: bool,
    consistency: &'static str,
    pages_observed: usize,
    row_observations: usize,
    unique_rows: usize,
    identical_duplicates: usize,
    families: BTreeMap<LegacyOAuthKind, BTreeMap<LegacyOAuthValueStatus, usize>>,
}

fn is_arg(arg: &OsString, expected: &str) -> bool {
    arg.as_os_str() == OsStr::new(expected)
}

fn parse_args(args: &[OsString]) -> ParsedCommand {
    if args.is_empty()
        || (args.len() == 1 && (is_arg(&args[0], "--help") || is_arg(&args[0], "-h")))
        || (args.len() == 2 && is_arg(&args[0], "inspect") && is_arg(&args[1], "--help"))
    {
        return ParsedCommand::Help;
    }
    if args.len() == 1 && is_arg(&args[0], "inspect") {
        return ParsedCommand::Inspect;
    }
    ParsedCommand::Invalid
}

fn record_observation(
    rows: &mut BTreeMap<(LegacyOAuthKind, String), LegacyOAuthCensusRecord>,
    family: LegacyOAuthKind,
    row: LegacyOAuthCensusRecord,
) -> Result<bool, &'static str> {
    let key = (family, row.record_id.clone());
    if let Some(previous) = rows.get(&key) {
        if previous != &row {
            return Err("conflicting_duplicate");
        }
        Ok(true)
    } else {
        rows.insert(key, row);
        Ok(false)
    }
}

fn emit_inconclusive(reason: &'static str) {
    println!(
        "{}",
        serde_json::json!({"status":"inconclusive","reason":reason})
    );
}

async fn inspect(url: &str) -> Result<Summary, &'static str> {
    let store =
        Arc::new(Valkey::new(url, Duration::from_secs(2)).map_err(|_| "store_unavailable")?);
    // This label is constructor plumbing only. It is not legacy ownership evidence.
    let oauth = OAuthStore::new(
        Arc::clone(&store),
        "operator-census-only",
        OAuthTtls::default(),
    )
    .map_err(|_| "store_unavailable")?;
    let result = tokio::time::timeout(DEADLINE, async {
        let mut rows = BTreeMap::<(LegacyOAuthKind, String), LegacyOAuthCensusRecord>::new();
        let mut pages = 0usize;
        let mut observations = 0usize;
        let mut identical_duplicates = 0usize;
        for family in LEGACY_FAMILIES {
            let mut continuation = oauth.legacy_census_continuation(family);
            loop {
                pages += 1;
                if pages > MAX_PAGES {
                    return Err("page_limit");
                }
                let page = oauth
                    .legacy_census_page(&mut continuation)
                    .await
                    .map_err(|_| "observation_failed")?;
                if page.kind != family {
                    return Err("family_mismatch");
                }
                observations = observations
                    .checked_add(page.records.len())
                    .filter(|n| *n <= MAX_OBSERVATIONS)
                    .ok_or("record_limit")?;
                for row in page.records {
                    identical_duplicates +=
                        usize::from(record_observation(&mut rows, page.kind, row)?);
                }
                if !page.has_more {
                    break;
                }
            }
        }

        let mut families = BTreeMap::new();
        for family in LEGACY_FAMILIES {
            let mut statuses = BTreeMap::new();
            for ((row_family, _), row) in &rows {
                if *row_family == family {
                    *statuses.entry(row.value_status).or_insert(0) += 1;
                }
            }
            families.insert(family, statuses);
        }
        Ok(Summary {
            status: "observations_returned",
            point_in_time_complete: false,
            authority_attribution: "none",
            compatibility_evaluated: false,
            consistency: "sequential_nontransactional_observations",
            pages_observed: pages,
            row_observations: observations,
            unique_rows: rows.len(),
            identical_duplicates,
            families,
        })
    })
    .await;
    store.close().await;
    match result {
        Ok(Ok(summary)) => Ok(summary),
        Ok(Err(reason)) => Err(reason),
        Err(_) => Err("deadline_exceeded"),
    }
}

#[tokio::main]
async fn main() {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match parse_args(&args) {
        ParsedCommand::Help => {
            print!("{USAGE}");
        }
        ParsedCommand::Invalid => {
            eprintln!("Invalid command.\n{USAGE}");
            std::process::exit(2);
        }
        ParsedCommand::Inspect => {
            let url = match std::env::var("VALKEY_URL") {
                Ok(value) if !value.is_empty() => value,
                _ => {
                    emit_inconclusive("store_not_configured");
                    std::process::exit(1);
                }
            };
            match inspect(&url).await {
                Ok(summary) => println!("{}", serde_json::to_string(&summary).unwrap()),
                Err(reason) => {
                    emit_inconclusive(reason);
                    std::process::exit(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_explicit_inspection_and_help() {
        assert_eq!(parse_args(&[]), ParsedCommand::Help);
        assert_eq!(parse_args(&["--help".into()]), ParsedCommand::Help);
        assert_eq!(
            parse_args(&["inspect".into(), "--help".into()]),
            ParsedCommand::Help
        );
        assert_eq!(parse_args(&["inspect".into()]), ParsedCommand::Inspect);
        assert_eq!(
            parse_args(&["--url".into(), "secret".into()]),
            ParsedCommand::Invalid
        );
        assert_eq!(
            parse_args(&["inspect".into(), "--endpoint".into()]),
            ParsedCommand::Invalid
        );
        assert_eq!(parse_args(&["unexpected".into()]), ParsedCommand::Invalid);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            assert_eq!(
                parse_args(&[OsString::from_vec(vec![0xff])]),
                ParsedCommand::Invalid
            );
        }
    }

    #[test]
    fn conflicting_duplicate_rows_are_not_collapsed() {
        let left = LegacyOAuthCensusRecord {
            record_id: "opaque-id".into(),
            content_sha256: Some("a".into()),
            value_status: LegacyOAuthValueStatus::MalformedJson,
            record_ttl: ssx_infra::valkey::oauth::TtlObservation::Persistent,
            identity_id_sha256: None,
            identity_matches_key: None,
            client_id_sha256: None,
            counterpart_id_sha256: None,
            logical_expiry_seconds: None,
            logically_expired: None,
        };
        let mut rows = BTreeMap::new();
        assert!(!record_observation(&mut rows, LegacyOAuthKind::Code, left.clone()).unwrap());
        assert!(record_observation(&mut rows, LegacyOAuthKind::Code, left.clone()).unwrap());
        let mut changed = left.clone();
        changed.content_sha256 = Some("b".into());
        assert_eq!(
            record_observation(&mut rows, LegacyOAuthKind::Code, changed),
            Err("conflicting_duplicate")
        );
        let mut changed_ttl = left;
        changed_ttl.record_ttl = ssx_infra::valkey::oauth::TtlObservation::ExpiresInMs(1);
        assert_eq!(
            record_observation(&mut rows, LegacyOAuthKind::Code, changed_ttl),
            Err("conflicting_duplicate")
        );
    }
}
