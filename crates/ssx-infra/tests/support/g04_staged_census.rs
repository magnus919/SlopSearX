//! Read-only staged-authority census against the existing private F07 Valkey.
use super::Server;
use serde_json::json;
use sha2::{Digest, Sha256};
use ssx_domain::{StagedSearchId, TenantId, WallClockTimestamp, canonical::plan_digest, staged};
use ssx_infra::valkey::{
    Read, keys,
    staged_census::{StagedCensus, StagedRecordRead},
};
use std::{
    collections::BTreeMap,
    num::NonZeroU64,
    time::{SystemTime, UNIX_EPOCH},
};

fn now() -> WallClockTimestamp {
    WallClockTimestamp::new(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64(),
    )
    .unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn record(tenant: &TenantId, id: &str, state: &str, at: f64, expires_at: f64) -> staged::Record {
    let running = state == "running";
    let scope = json!({"selected_engines":["wikipedia"],"excluded_engines":[]});
    let stage_state = if running { "running" } else { "pending" };
    let attempts = if running {
        json!([{
            "attempt_id":"g04-attempt-running",
            "state":"running",
            "engine_outcomes":[],
            "enforcement":{},
            "started_at":at,
            "finished_at":null,
            "reserved_engine_calls":1,
            "observed_engine_calls":null,
            "cursor":null
        }])
    } else {
        json!([])
    };
    let mut value = json!({
        "operation_id":id,
        "tenant":tenant.as_str(),
        "version":1,
        "plan_digest":"pending",
        "accepted_at":at,
        "execution_deadline_at":at+300.0,
        "expires_at":expires_at,
        "state":state,
        "stop_reason":null,
        "plan":{
            "query":"private staged fixture query",
            "filters":{"language":"en","time_range":null,"safesearch":"off","freshness":"no_preference"},
            "initial_scope":scope,
            "fallback_scope":null,
            "allow_scope_expansion":false,
            "fallback_when":"clean_empty"
        },
        "objectives":{
            "requested":{"deadline_ms":30000,"max_engine_calls":1},
            "effective":{"deadline_ms":30000,"max_engine_calls":1},
            "unmet":[]
        },
        "budget":{"unit":"adapter_search_invocations","limit":1,"reserved":if running {1} else {0},"observed":0},
        "stages":[{"index":0,"state":stage_state,"scope":scope,"skipped_reason":null,"attempts":attempts,"enforcement":{}}],
        "retry_keys":[],
        "selected_result_attempt_id":null,
        "next_stage":0
    });
    value["plan_digest"] = json!(plan_digest(&staged::identity(&value)).unwrap());
    staged::Record::from_value(value).unwrap()
}

async fn stored(server: &Server, key: &str) -> Vec<u8> {
    match server.store().get(key).await {
        Read::Found(bytes) => bytes,
        other => panic!("expected stored bytes, got {other:?}"),
    }
}

async fn page_all(
    census: &StagedCensus<'_>,
) -> Vec<ssx_infra::valkey::staged_census::StagedCensusRecord> {
    let mut cursor = 0;
    let mut rows = BTreeMap::new();
    loop {
        let page = census.page(cursor).await.unwrap();
        assert!(page.returned_records <= 128);
        let serialized = serde_json::to_string(&page).unwrap();
        for secret in [
            "g04-staged-tenant",
            "ready-record",
            "running-record",
            "foreign-hidden-operation",
            "forged-operation",
            "forged-id",
            "different-hidden-operation",
            "g04-foreign-tenant",
            "malformed-record",
            "wrong-type-record",
            "foreign-list-value",
            "private staged fixture query",
            "g04-private-stage-token",
        ] {
            assert!(
                !serialized.contains(secret),
                "staged census leaked a source value"
            );
        }
        for row in page.records {
            rows.insert(row.record_id.clone(), row);
        }
        cursor = page.next_cursor;
        if cursor == 0 {
            return rows.into_values().collect();
        }
    }
}

#[tokio::test]
async fn staged_census_requires_canonical_identity_and_only_reads_private_state() {
    let server = Server::start();
    let store = server.store();
    let tenant = TenantId::new("g04-staged-tenant").unwrap();
    let foreign_tenant = TenantId::new("g04-foreign-tenant").unwrap();
    let at = now().seconds();
    let ready_id = StagedSearchId::new("ready-record").unwrap();
    let running_id = StagedSearchId::new("running-record").unwrap();
    let ready = record(&tenant, ready_id.as_str(), "queued", at - 1.0, at + 3600.0);
    let running = record(
        &tenant,
        running_id.as_str(),
        "running",
        at - 1.0,
        at + 900.0,
    );
    let ready_key = keys::staged("record", &tenant, Some(ready_id.as_str())).unwrap();
    let running_key = keys::staged("record", &tenant, Some(running_id.as_str())).unwrap();
    let ready_raw = ready.encode().unwrap();
    let running_raw = running.encode().unwrap();
    store
        .put(&ready_key, &ready_raw, NonZeroU64::new(1200).unwrap())
        .await
        .unwrap();
    store
        .put(&running_key, &running_raw, NonZeroU64::new(800).unwrap())
        .await
        .unwrap();

    let tenant_index = keys::staged("index", &tenant, None).unwrap();
    let ready_score = at + 11.0;
    let running_score = at + 22.0;
    let mut connection = server.connection();
    redis::cmd("ZADD")
        .arg(keys::STAGED_READY)
        .arg(ready_score)
        .arg(&ready_key)
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("ZADD")
        .arg(keys::STAGED_RUNNING)
        .arg(running_score)
        .arg(&running_key)
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("ZADD")
        .arg(&tenant_index)
        .arg(ready.expires_at())
        .arg(ready_id.as_str())
        .arg(running.expires_at())
        .arg(running_id.as_str())
        .query::<i64>(&mut connection)
        .unwrap();
    let lease_key = keys::staged("lease", &tenant, Some(running_id.as_str())).unwrap();
    redis::cmd("SETEX")
        .arg(&lease_key)
        .arg(60)
        .arg("g04-private-stage-token")
        .query::<()>(&mut connection)
        .unwrap();

    // A valid record under a requested hashed prefix but carrying another
    // tenant and operation ID must be omitted before IDs, digests, TTLs or
    // index observations are derived.
    let hidden = record(
        &foreign_tenant,
        "foreign-hidden-operation",
        "queued",
        at - 1.0,
        at + 3600.0,
    );
    let hidden_key = keys::staged("record", &tenant, Some("forged-operation")).unwrap();
    store
        .put(
            &hidden_key,
            &hidden.encode().unwrap(),
            NonZeroU64::new(600).unwrap(),
        )
        .await
        .unwrap();
    let inconsistent = record(
        &tenant,
        "different-hidden-operation",
        "queued",
        at - 1.0,
        at + 3600.0,
    );
    let inconsistent_key = keys::staged("record", &tenant, Some("forged-id")).unwrap();
    store
        .put(
            &inconsistent_key,
            &inconsistent.encode().unwrap(),
            NonZeroU64::new(600).unwrap(),
        )
        .await
        .unwrap();
    let malformed_key = keys::staged("record", &tenant, Some("malformed-record")).unwrap();
    store
        .put(&malformed_key, b"not-json", NonZeroU64::new(600).unwrap())
        .await
        .unwrap();
    let wrong_type_key = keys::staged("record", &tenant, Some("wrong-type-record")).unwrap();
    redis::cmd("LPUSH")
        .arg(&wrong_type_key)
        .arg("foreign-list-value")
        .query::<i64>(&mut connection)
        .unwrap();

    let census = StagedCensus::new(&store, tenant.clone());
    let records = page_all(&census).await;
    assert_eq!(
        records.len(),
        2,
        "only canonical tenant records are returned"
    );
    let inventory = serde_json::to_string(&records).unwrap();
    for rejected in [
        hidden.encode().unwrap(),
        inconsistent.encode().unwrap(),
        b"not-json".to_vec(),
    ] {
        assert!(!inventory.contains(&sha256(&rejected)));
    }
    assert!(!inventory.contains(&sha256(hidden_key.as_bytes())));
    assert!(!inventory.contains(&sha256(inconsistent_key.as_bytes())));
    let ready_row = records.iter().find(|row| row.state == "queued").unwrap();
    assert_eq!(ready_row.content_sha256, sha256(&ready_raw));
    assert_eq!(ready_row.ready_score, Some(ready_score));
    assert!(ready_row.running_score.is_none());
    assert_eq!(ready_row.tenant_index_score, Some(ready.expires_at()));
    assert!(ready_row.ready_membership_matches_state);
    assert!(ready_row.running_membership_matches_state);
    assert!(ready_row.logical_expires_at > at + 3000.0);
    assert!(matches!(
        ready_row.physical_ttl,
        ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(ms)
            if ms > 0 && ms <= 1_200_000
    ));

    let running_row = records.iter().find(|row| row.state == "running").unwrap();
    assert_eq!(running_row.content_sha256, sha256(&running_raw));
    assert!(running_row.ready_score.is_none());
    assert_eq!(running_row.running_score, Some(running_score));
    assert_eq!(running_row.tenant_index_score, Some(running.expires_at()));
    assert!(running_row.ready_membership_matches_state);
    assert!(running_row.running_membership_matches_state);
    assert!(matches!(
        running_row.lease_ttl,
        ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(ms)
            if ms > 0 && ms <= 60_000
    ));

    assert_eq!(
        census
            .record(&StagedSearchId::new("absent-record").unwrap())
            .await
            .unwrap(),
        StagedRecordRead::Missing
    );
    assert_eq!(
        census
            .record(&StagedSearchId::new("wrong-type-record").unwrap())
            .await
            .unwrap(),
        StagedRecordRead::Malformed
    );
    assert_eq!(
        census
            .record(&StagedSearchId::new("forged-operation").unwrap())
            .await
            .unwrap(),
        StagedRecordRead::Malformed
    );
    assert_eq!(
        census
            .record(&StagedSearchId::new("forged-id").unwrap())
            .await
            .unwrap(),
        StagedRecordRead::Malformed
    );

    let dbsize_before: u64 = redis::cmd("DBSIZE").query(&mut connection).unwrap();
    let ready_before: Option<f64> = redis::cmd("ZSCORE")
        .arg(keys::STAGED_READY)
        .arg(&ready_key)
        .query(&mut connection)
        .unwrap();
    let running_before: Option<f64> = redis::cmd("ZSCORE")
        .arg(keys::STAGED_RUNNING)
        .arg(&running_key)
        .query(&mut connection)
        .unwrap();
    let tenant_before: Option<f64> = redis::cmd("ZSCORE")
        .arg(&tenant_index)
        .arg(ready_id.as_str())
        .query(&mut connection)
        .unwrap();
    let ready_raw_before = stored(&server, &ready_key).await;
    let running_raw_before = stored(&server, &running_key).await;
    let lease_raw_before = stored(&server, &lease_key).await;

    // A second census pass must be read-only for the source records and hints.
    let _ = page_all(&census).await;
    assert_eq!(stored(&server, &ready_key).await, ready_raw_before);
    assert_eq!(stored(&server, &running_key).await, running_raw_before);
    assert_eq!(stored(&server, &lease_key).await, lease_raw_before);
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(keys::STAGED_READY)
            .arg(&ready_key)
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        ready_before
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(keys::STAGED_RUNNING)
            .arg(&running_key)
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        running_before
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(&tenant_index)
            .arg(ready_id.as_str())
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        tenant_before
    );
    assert_eq!(
        redis::cmd("DBSIZE").query::<u64>(&mut connection).unwrap(),
        dbsize_before
    );
}
