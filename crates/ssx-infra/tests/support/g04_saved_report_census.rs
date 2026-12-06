//! Read-only saved-report census against the existing private F07 Valkey.
use super::Server;
use ssx_domain::{SavedSearchId, TenantId, saved::SavedDefinition};
use ssx_infra::valkey::{
    Read, keys,
    saved_report_census::{
        ReportIndexState, SavedReportCensus, SavedReportObservation, SavedReportStatus,
        TtlObservation,
    },
};
use ssx_json::{Value, json};
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    time::{SystemTime, UNIX_EPOCH},
};

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn definition(tenant: &TenantId, id: &str, at: f64) -> SavedDefinition {
    SavedDefinition::from_payload(&json!({
        "tenant": tenant.as_str(),
        "search_id": id,
        "query": "private saved definition query",
        "engines": ["wikipedia"],
        "interval_seconds": 60,
        "retention_seconds": 600,
        "max_results": 10,
        "max_reports": 20,
        "created_at": at - 120.0,
        "expires_at": at + 3600.0,
        "next_due": at + 1800.0,
        "revision": 3,
        "paused": false,
        "policy_fingerprint": "private policy metadata",
        "last_slot": 1,
        "latest_run_id": null,
        "baseline": null,
        "lease_token": null,
        "lease_expires_at": 0.0,
        "deleted": false
    }))
    .unwrap()
}

fn report(search_id: &str, run_id: &str, at: f64, query: &str) -> Value {
    json!({
        "run_id": run_id,
        "search_id": search_id,
        "revision": 2,
        "scheduled_at": at - 3.0,
        "started_at": at - 2.0,
        "finished_at": at - 1.0,
        "missed_slots": 1,
        "slot": 2,
        "status": "baseline_initialized",
        "incomparable_reasons": [],
        "baseline_reason": "first_observation",
        "baseline_observed_at": null,
        "observation": {
            "window": {"query": query, "engines": ["wikipedia"]},
            "records": {"private result id": {"url": "https://private.invalid"}}
        },
        "events": [{"private_payload": "private report token"}],
        "expires_at": at + 900.0
    })
}

fn report_key(tenant: &TenantId, id: &str, run: &str) -> String {
    keys::saved("report", tenant, Some(&format!("{id}:{run}"))).unwrap()
}

async fn put_definition(server: &Server, tenant: &TenantId, id: &str, at: f64) -> Vec<u8> {
    let definition = definition(tenant, id, at);
    let raw = ssx_json::to_vec(&definition.stored_payload().unwrap()).unwrap();
    let key = keys::saved("definition", tenant, Some(id)).unwrap();
    server
        .store()
        .put(&key, &raw, NonZeroU64::new(1200).unwrap())
        .await
        .unwrap();
    raw
}

async fn put_report(
    server: &Server,
    tenant: &TenantId,
    id: &str,
    run: &str,
    bytes: &[u8],
) -> String {
    let key = report_key(tenant, id, run);
    server
        .store()
        .put(&key, bytes, NonZeroU64::new(1200).unwrap())
        .await
        .unwrap();
    key
}

async fn inventory(
    census: &SavedReportCensus<'_>,
    id: &SavedSearchId,
) -> (
    Vec<SavedReportObservation>,
    ReportIndexState,
    Option<u64>,
    usize,
) {
    let mut scan_cursor = Some(0);
    let mut index_offset = Some(0);
    let mut rows = BTreeMap::new();
    let mut index_state = ReportIndexState::Missing;
    let mut index_total = None;
    let mut malformed_index_members = 0;
    loop {
        let page = census.page(id, scan_cursor, index_offset, 2).await.unwrap();
        assert!(page.reports.len() <= 130);
        let serialized = ssx_json::to_string(&page).unwrap();
        for secret in [
            "saved-report-parent",
            "saved-report-parent:child",
            "nested",
            "parent-run",
            "child-run",
            "run-valid",
            "run-missing",
            "run-corrupt",
            "run-orphan",
            "run-out-of-scope",
            "run-outside-window",
            "nested:child-run",
            "another-definition",
            "private out-of-scope report query",
            "private orphan query",
            "private index-state query",
            "private corrupt index value",
            "private wrong-type report value",
            "private outside-window report query",
            "run-wrong-type",
            "run-missing-index",
            "run-corrupt-index",
            "missing-index",
            "corrupt-index",
            "private saved definition query",
            "private report query",
            "private child report query",
            "private report token",
            "private result id",
            "private.invalid",
            "mcp:saved:v1:report:",
        ] {
            assert!(
                !serialized.contains(secret),
                "saved report census leaked source data"
            );
        }
        index_state = page.index_state;
        index_total = page.index_members_total;
        malformed_index_members += page.malformed_index_members;
        for row in page.reports {
            rows.insert(row.report_id.clone(), row);
        }
        scan_cursor = page.next_report_cursor;
        index_offset = page.next_index_offset;
        if scan_cursor.is_none() && page.next_index_offset.is_none() {
            return (
                rows.into_values().collect(),
                index_state,
                index_total,
                malformed_index_members,
            );
        }
    }
}

#[tokio::test]
async fn saved_report_census_reconciles_exact_authority_without_disclosure_or_writes() {
    let server = Server::start();
    let store = server.store();
    let parent = TenantId::new("saved-report-parent").unwrap();
    let child = TenantId::new("saved-report-parent:child").unwrap();
    // The child report key shares the parent's report prefix; its suffix has
    // two colon-separated components and must be rejected as an invalid run.
    let parent_id = SavedSearchId::new("child").unwrap();
    let child_id = SavedSearchId::new("nested").unwrap();
    let valid_run = SavedSearchId::new("run-valid").unwrap();
    let missing_run = SavedSearchId::new("run-missing").unwrap();
    let corrupt_run = SavedSearchId::new("run-corrupt").unwrap();
    let out_of_scope_run = SavedSearchId::new("run-out-of-scope").unwrap();
    let outside_window_run = SavedSearchId::new("run-outside-window").unwrap();
    let orphan_run = SavedSearchId::new("run-orphan").unwrap();
    let child_run = SavedSearchId::new("child-run").unwrap();
    let at = now();

    let parent_raw = put_definition(&server, &parent, parent_id.as_str(), at).await;
    let child_raw = put_definition(&server, &child, child_id.as_str(), at).await;
    let parent_definition_key =
        keys::saved("definition", &parent, Some(parent_id.as_str())).unwrap();
    let child_definition_key = keys::saved("definition", &child, Some(child_id.as_str())).unwrap();
    let valid_value = report(
        parent_id.as_str(),
        valid_run.as_str(),
        at,
        "private report query",
    );
    let valid_raw = ssx_json::to_vec(&valid_value).unwrap();
    let valid_key = put_report(
        &server,
        &parent,
        parent_id.as_str(),
        valid_run.as_str(),
        &valid_raw,
    )
    .await;
    let corrupt_key = put_report(
        &server,
        &parent,
        parent_id.as_str(),
        corrupt_run.as_str(),
        b"not-json",
    )
    .await;
    let out_of_scope_raw = ssx_json::to_vec(&report(
        "another-definition",
        out_of_scope_run.as_str(),
        at,
        "private out-of-scope report query",
    ))
    .unwrap();
    let out_of_scope_key = put_report(
        &server,
        &parent,
        parent_id.as_str(),
        out_of_scope_run.as_str(),
        &out_of_scope_raw,
    )
    .await;
    let orphan_raw = ssx_json::to_vec(&report(
        parent_id.as_str(),
        orphan_run.as_str(),
        at,
        "private orphan query",
    ))
    .unwrap();
    let orphan_key = put_report(
        &server,
        &parent,
        parent_id.as_str(),
        orphan_run.as_str(),
        &orphan_raw,
    )
    .await;
    let outside_window_raw = ssx_json::to_vec(&report(
        parent_id.as_str(),
        outside_window_run.as_str(),
        at,
        "private outside-window report query",
    ))
    .unwrap();
    let outside_window_key = put_report(
        &server,
        &parent,
        parent_id.as_str(),
        outside_window_run.as_str(),
        &outside_window_raw,
    )
    .await;
    let child_raw_report = ssx_json::to_vec(&report(
        child_id.as_str(),
        child_run.as_str(),
        at,
        "private child report query",
    ))
    .unwrap();
    let child_report_key = put_report(
        &server,
        &child,
        child_id.as_str(),
        child_run.as_str(),
        &child_raw_report,
    )
    .await;
    let wrong_type_run = SavedSearchId::new("run-wrong-type").unwrap();
    let wrong_type_key = report_key(&parent, parent_id.as_str(), wrong_type_run.as_str());

    let parent_index = keys::saved("reports", &parent, Some(parent_id.as_str())).unwrap();
    let child_index = keys::saved("reports", &child, Some(child_id.as_str())).unwrap();
    let mut connection = server.connection();
    for (run, score) in [
        (valid_run.as_str(), at - 1.0),
        (missing_run.as_str(), at - 20.0),
        (corrupt_run.as_str(), at - 30.0),
        (out_of_scope_run.as_str(), at - 40.0),
        (wrong_type_run.as_str(), at - 50.0),
        ("nested:child-run", at - 60.0),
        (outside_window_run.as_str(), at - 1_000.0),
    ] {
        redis::cmd("ZADD")
            .arg(&parent_index)
            .arg(score)
            .arg(run)
            .query::<i64>(&mut connection)
            .unwrap();
    }
    redis::cmd("ZADD")
        .arg(&child_index)
        .arg(at - 2.0)
        .arg(child_run.as_str())
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("LPUSH")
        .arg(&wrong_type_key)
        .arg("private wrong-type report value")
        .query::<i64>(&mut connection)
        .unwrap();

    let index_cases = [
        (
            "missing-index",
            "run-missing-index",
            ReportIndexState::Missing,
        ),
        (
            "corrupt-index",
            "run-corrupt-index",
            ReportIndexState::Malformed,
        ),
    ];
    for (saved_id, run, _) in index_cases {
        put_definition(&server, &parent, saved_id, at).await;
        let raw =
            ssx_json::to_vec(&report(saved_id, run, at, "private index-state query")).unwrap();
        put_report(&server, &parent, saved_id, run, &raw).await;
        if saved_id == "corrupt-index" {
            let index = keys::saved("reports", &parent, Some(saved_id)).unwrap();
            redis::cmd("LPUSH")
                .arg(index)
                .arg("private corrupt index value")
                .query::<i64>(&mut connection)
                .unwrap();
        }
    }
    let dbsize_before: u64 = redis::cmd("DBSIZE").query(&mut connection).unwrap();

    let census = SavedReportCensus::new(&store, parent.clone());
    let (rows, state, total, malformed_members) = inventory(&census, &parent_id).await;
    assert_eq!(state, ReportIndexState::Present);
    assert_eq!(total, Some(7));
    assert_eq!(malformed_members, 1);
    assert_eq!(rows.len(), 7); // six valid run IDs plus the orphan report

    let valid = rows
        .iter()
        .find(|row| row.index_score == Some(at - 1.0) && row.content_sha256.is_some())
        .unwrap();
    assert_eq!(valid.status, SavedReportStatus::Found);
    assert_eq!(valid.logical_expires_at, Some(at + 900.0));
    assert_eq!(valid.index_score, Some(at - 1.0));
    assert_eq!(valid.index_member, Some(true));
    assert_eq!(valid.index_score_matches_finished_at, Some(true));
    assert!(matches!(
        valid.physical_ttl,
        Some(TtlObservation::ExpiresInMs(ms)) if ms > 0 && ms <= 1_200_000
    ));
    let missing = rows
        .iter()
        .find(|row| row.status == SavedReportStatus::Missing)
        .unwrap();
    assert_eq!(missing.physical_ttl, Some(TtlObservation::Missing));
    assert_eq!(missing.index_member, Some(true));
    let malformed = rows
        .iter()
        .filter(|row| row.status == SavedReportStatus::Malformed)
        .collect::<Vec<_>>();
    assert_eq!(malformed.len(), 3); // corrupt bytes, wrong type, and foreign definition binding
    assert!(malformed.iter().all(|row| row.content_sha256.is_none()
        && row.logical_expires_at.is_none()
        && row.physical_ttl.is_none()));
    let orphan = rows
        .iter()
        .find(|row| row.status == SavedReportStatus::Found && row.index_member == Some(false))
        .unwrap();
    assert_eq!(orphan.index_score, None);
    assert!(orphan.content_sha256.is_some());

    // An absent index and a wrong-type index are distinct, while valid report
    // objects remain inspectable through the exact report-key prefix.
    for (saved_id, _, expected_state) in index_cases {
        let id = SavedSearchId::new(saved_id).unwrap();
        let (rows, state, _, _) = inventory(&census, &id).await;
        assert_eq!(state, expected_state);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, SavedReportStatus::Found);
        assert_eq!(
            rows[0].index_member,
            (expected_state == ReportIndexState::Missing).then_some(false)
        );
    }

    // Exhaust the sorted-index cursor, then continue only the report SCAN.
    // A scan-discovered member outside the index window still gets its exact
    // score/membership, while a genuine orphan remains known absent.
    let mut index_offset = Some(0);
    while let Some(offset) = index_offset {
        index_offset = census
            .page(&parent_id, None, Some(offset), 1)
            .await
            .unwrap()
            .next_index_offset;
    }
    let mut scan_cursor = Some(0);
    let mut outside_window = None;
    let mut orphan_after_index_exhaustion = None;
    while let Some(cursor) = scan_cursor {
        let page = census
            .page(&parent_id, Some(cursor), None, 1)
            .await
            .unwrap();
        for row in page.reports {
            if row.index_score == Some(at - 1_000.0) {
                outside_window = Some(row);
            } else if row.status == SavedReportStatus::Found && row.index_member == Some(false) {
                orphan_after_index_exhaustion = Some(row);
            }
        }
        scan_cursor = page.next_report_cursor;
    }
    assert_eq!(outside_window.unwrap().index_member, Some(true));
    assert_eq!(
        orphan_after_index_exhaustion.unwrap().index_member,
        Some(false)
    );
    assert!(matches!(
        census.page(&parent_id, Some(0), Some(8), 1).await,
        Err(ssx_infra::valkey::Failure::InvalidInput)
    ));
    assert!(matches!(
        census.page(&parent_id, None, None, 1).await,
        Err(ssx_infra::valkey::Failure::InvalidInput)
    ));

    // No source definition, report, index, or wrong-type key changes.
    assert_eq!(
        store.get(&parent_definition_key).await,
        Read::Found(parent_raw)
    );
    assert_eq!(
        store.get(&child_definition_key).await,
        Read::Found(child_raw)
    );
    assert_eq!(store.get(&valid_key).await, Read::Found(valid_raw));
    assert_eq!(
        store.get(&corrupt_key).await,
        Read::Found(b"not-json".to_vec())
    );
    assert_eq!(
        store.get(&out_of_scope_key).await,
        Read::Found(out_of_scope_raw)
    );
    assert_eq!(store.get(&orphan_key).await, Read::Found(orphan_raw));
    assert_eq!(
        store.get(&outside_window_key).await,
        Read::Found(outside_window_raw)
    );
    assert_eq!(
        store.get(&child_report_key).await,
        Read::Found(child_raw_report)
    );
    assert_eq!(
        redis::cmd("LRANGE")
            .arg(&wrong_type_key)
            .arg(0)
            .arg(-1)
            .query::<Vec<String>>(&mut connection)
            .unwrap(),
        vec!["private wrong-type report value".to_owned()]
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(&parent_index)
            .arg(valid_run.as_str())
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        Some(at - 1.0)
    );
    assert_eq!(
        redis::cmd("DBSIZE").query::<u64>(&mut connection).unwrap(),
        dbsize_before
    );
}
