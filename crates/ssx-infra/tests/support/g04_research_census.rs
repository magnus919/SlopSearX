//! Bounded read-only G04 research inventory against one private Valkey.
use super::{Server, Tokens};
use ssx_domain::{
    AttemptId, FiniteF64, JobId, TenantId, WallClockTimestamp,
    research::{ResearchJob, ResearchQuery},
};
use ssx_infra::valkey::{
    Read,
    research::{
        ResearchStore,
        census::{IdempotencyNamespace, MappingBinding, ResearchIdempotencyRecord},
    },
};
use std::{
    collections::BTreeMap,
    sync::Arc,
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

async fn raw_value(store: &ssx_infra::valkey::Valkey, key: &str) -> Vec<u8> {
    match store.get(key).await {
        Read::Found(value) => value,
        other => panic!("fixture value read: {other:?}"),
    }
}

async fn all_idempotency_pages(
    jobs: &ResearchStore,
    namespace: IdempotencyNamespace,
) -> Vec<ResearchIdempotencyRecord> {
    let mut cursor = 0;
    let mut mappings = BTreeMap::new();
    loop {
        let page = jobs
            .census_idempotency_page(namespace, cursor)
            .await
            .unwrap();
        assert!(page.returned_mappings <= 128);
        let serialized = serde_json::to_string(&page).unwrap();
        for secret in [
            "org:census:*[x]?",
            "g04-job-a",
            "g04-private-idempotency-key",
            "g04-orphan-idempotency-key",
            "missing-job",
            "child-shared-idem",
            "missing-child-job",
            "shared-job",
            "not-json",
            "wrong-type-key",
            "private-owner-name",
            "g04-private-owner-token",
        ] {
            assert!(
                !serialized.contains(secret),
                "idempotency census leaked input"
            );
        }
        cursor = page.next_cursor;
        for mapping in page.mappings {
            mappings.insert(mapping.idempotency_id.clone(), mapping);
        }
        if cursor == 0 {
            return mappings.into_values().collect();
        }
    }
}

fn job(tenant: &TenantId, id: &str, idem: &str) -> ResearchJob {
    let now = now();
    ResearchJob {
        job_id: id.into(),
        tenant: tenant.as_str().into(),
        question: "private fixture question".into(),
        idempotency_key: Some(idem.into()),
        created_at: FiniteF64::new(now.seconds()).unwrap(),
        deadline: FiniteF64::new(now.seconds() + 60.0).unwrap(),
        queries: vec![ResearchQuery {
            query: "private fixture query".into(),
            intent: "web".into(),
            engines: vec!["wikipedia".into()],
            ..Default::default()
        }],
        ..Default::default()
    }
}

#[tokio::test]
async fn census_page_reconciles_authority_and_hints_without_writes_or_secrets() {
    let server = Server::start();
    let store = Arc::new(server.store());
    let tenant = TenantId::new("org:census:*[x]?").unwrap();
    let id = JobId::new("g04-job-a").unwrap();
    let jobs = ResearchStore::new(store.clone(), tenant.clone());
    jobs.create(&job(&tenant, id.as_str(), "g04-private-idempotency-key"))
        .await
        .unwrap();

    // This tenant would match an unescaped SCAN glob. The census must keep it out.
    let other_tenant = TenantId::new("org:census:fooxA").unwrap();
    ResearchStore::new(store.clone(), other_tenant.clone())
        .create(&job(
            &other_tenant,
            "foreign-job",
            "foreign-idempotency-key",
        ))
        .await
        .unwrap();

    // Parent/child tenant keys share a colon-delimited legacy prefix. The
    // nested job must be ignored by the parent census, even when a parent job
    // has the same ID but a different idempotency key.
    let child_tenant = TenantId::new(format!("{}:child", tenant.as_str())).unwrap();
    ResearchStore::new(store.clone(), child_tenant.clone())
        .create(&job(&child_tenant, "shared-job", "child-shared-idem"))
        .await
        .unwrap();
    jobs.create(&job(&tenant, "shared-job", "parent-only-idem"))
        .await
        .unwrap();
    jobs.create(&job(&tenant, "parent-record", "child:child-shared-idem"))
        .await
        .unwrap();
    jobs.create(&job(&tenant, "malformed-record", "child:malformed-key"))
        .await
        .unwrap();
    jobs.create(&job(&tenant, "wrong-type-record", "child:wrong-type-key"))
        .await
        .unwrap();

    // These are valid child legacy keys. From the parent, their suffixes look
    // like `child:<key>`; the first targets a colliding parent job ID whose
    // stored idempotency key does not match, and the second is an orphan.
    let collision_key =
        ssx_infra::valkey::keys::research("idem", &tenant, "child:child-shared-idem").unwrap();
    let nested_orphan_key =
        ssx_infra::valkey::keys::research("idem", &child_tenant, "orphan-key").unwrap();
    let malformed_key =
        ssx_infra::valkey::keys::research("idem", &tenant, "child:malformed-key").unwrap();
    let wrong_type_key =
        ssx_infra::valkey::keys::research("idem", &tenant, "child:wrong-type-key").unwrap();
    let mut seed_legacy = redis::cmd("MSET");
    seed_legacy
        .arg(&collision_key)
        .arg(r#"{"job_id":"shared-job"}"#)
        .arg(&nested_orphan_key)
        .arg(r#"{"job_id":"missing-child-job"}"#)
        .arg(&malformed_key)
        .arg("not-json");
    seed_legacy
        .query::<()>(&mut server.connection())
        .expect("seed isolated nested legacy mappings");
    redis::cmd("ZADD")
        .arg(&wrong_type_key)
        .arg(1)
        .arg("child-member")
        .query::<i64>(&mut server.connection())
        .expect("seed a nested wrong-type legacy key");

    // Seed a stale mapping to prove the idempotency namespace scan finds
    // entries that no authoritative job references.
    let orphan_key =
        ssx_infra::valkey::keys::research_idempotency_v2(&tenant, "g04-orphan-idempotency-key");
    let orphan_mapping = br#"{"job_id":"missing-job"}"#;
    let mut seed_orphan = redis::cmd("SET");
    seed_orphan
        .arg(&orphan_key)
        .arg(orphan_mapping)
        .arg("EX")
        .arg(120);
    seed_orphan
        .query::<()>(&mut server.connection())
        .expect("seed isolated orphan idempotency mapping");

    let lease = jobs
        .claim(
            &id,
            "private-owner-name",
            std::num::NonZeroU64::new(60).unwrap(),
            &mut Tokens("g04-private-owner-token"),
            now(),
            || AttemptId::new("g04-attempt").unwrap(),
        )
        .await
        .unwrap()
        .expect("queued fixture claim");
    assert_eq!(lease.job.tenant, tenant.as_str());

    let raw_job_before = match store
        .get(&ssx_infra::valkey::keys::research("job", &tenant, id.as_str()).unwrap())
        .await
    {
        Read::Found(value) => value,
        other => panic!("job fixture read: {other:?}"),
    };
    let raw_lease_before = match store
        .get(&ssx_infra::valkey::keys::research("lease", &tenant, id.as_str()).unwrap())
        .await
    {
        Read::Found(value) => value,
        other => panic!("lease fixture read: {other:?}"),
    };
    let v2_idem_key =
        ssx_infra::valkey::keys::research_idempotency_v2(&tenant, "g04-private-idempotency-key");
    let raw_v2_before = match store.get(&v2_idem_key).await {
        Read::Found(value) => value,
        other => panic!("v2 idempotency fixture read: {other:?}"),
    };
    let raw_orphan_before = raw_value(&store, &orphan_key).await;
    let mut connection = server.connection();
    let dbsize_before: u64 = redis::cmd("DBSIZE").query(&mut connection).unwrap();
    let ready_key = ssx_infra::valkey::keys::research_ready(&tenant);
    let recent_key = ssx_infra::valkey::keys::research_recent(&tenant);
    let ready_before: Option<f64> = redis::cmd("ZSCORE")
        .arg(&ready_key)
        .arg(id.as_str())
        .query(&mut connection)
        .unwrap();
    let recent_before: Option<f64> = redis::cmd("ZSCORE")
        .arg(&recent_key)
        .arg(id.as_str())
        .query(&mut connection)
        .unwrap();

    let mut cursor = 0;
    let mut first_page = None;
    let mut records = BTreeMap::new();
    loop {
        let page = jobs.census_page(cursor).await.unwrap();
        assert!(page.returned_records <= 128);
        assert_ne!(page.tenant_id, tenant.as_str());
        let serialized = serde_json::to_string(&page).unwrap();
        for secret in [
            tenant.as_str(),
            id.as_str(),
            "g04-private-idempotency-key",
            "private-owner-name",
            "g04-private-owner-token",
            "child-shared-idem",
            "missing-child-job",
            "shared-job",
            "not-json",
            "wrong-type-key",
            "g04-private",
            "private fixture question",
        ] {
            assert!(
                !serialized.contains(secret),
                "census leaked sensitive input"
            );
        }
        for record in page.records.iter().cloned() {
            records.insert(record.record_id.clone(), record);
        }
        if first_page.is_none() {
            first_page = Some(page.clone());
        }
        cursor = page.next_cursor;
        if cursor == 0 {
            break;
        }
    }
    let page = first_page.expect("one or more SCAN pages");
    assert_eq!(
        records.len(),
        5,
        "nested child-tenant job must not enter parent census"
    );
    assert_ne!(page.tenant_id, tenant.as_str());
    assert_eq!(page.consistency, "sequential_read_only_not_transactional");
    assert!(matches!(
        &page.ready_index_ttl,
        ssx_infra::valkey::research::census::TtlObservation::Persistent
    ));
    assert!(matches!(
        &page.recent_index_ttl,
        ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(_)
    ));
    assert!(matches!(
        &page.tenant_rotation_index_ttl,
        ssx_infra::valkey::research::census::TtlObservation::Persistent
    ));
    let record = records
        .values()
        .find(|record| record.state.as_deref() == Some("running"))
        .unwrap();
    assert!(record.record_present);
    assert!(
        record
            .record_sha256
            .as_ref()
            .is_some_and(|digest| digest.len() == 64)
    );
    assert!(matches!(
        &record.record_ttl,
        ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(_)
    ));
    assert!(matches!(
        &record.lease,
        ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(_)
    ));
    assert_eq!(record.state.as_deref(), Some("running"));
    assert_eq!(record.owner_present, Some(true));
    assert_eq!(record.record_token_present, Some(true));
    assert!(record.ready_score.is_some());
    assert_eq!(record.ready_membership_matches_state, Some(true));
    assert!(record.recent_score.is_some());
    let idem = record.idempotency.as_ref().unwrap();
    assert_eq!(idem.legacy.binding, MappingBinding::Missing);
    assert_eq!(idem.native_v2.binding, MappingBinding::MatchesRecord);
    assert!(idem.legacy.value_sha256.is_none() && idem.native_v2.value_sha256.is_some());

    let redacted_records: Vec<_> = records
        .values()
        .filter(|record| {
            record
                .idempotency
                .as_ref()
                .is_some_and(|idem| idem.legacy.binding == MappingBinding::Redacted)
        })
        .collect();
    assert_eq!(redacted_records.len(), 3);
    for record in redacted_records {
        let legacy = &record.idempotency.as_ref().unwrap().legacy;
        assert_eq!(legacy.binding, MappingBinding::Redacted);
        assert!(legacy.key_id.is_none());
        assert!(legacy.ttl.is_none());
        assert!(legacy.value_sha256.is_none());
        assert!(legacy.target_record_id.is_none());
    }

    let legacy_mappings = all_idempotency_pages(&jobs, IdempotencyNamespace::Legacy).await;
    assert!(
        legacy_mappings.is_empty(),
        "native writes do not populate legacy keys"
    );
    let native_mappings = all_idempotency_pages(&jobs, IdempotencyNamespace::NativeV2).await;
    assert_eq!(native_mappings.len(), 6);
    assert_eq!(
        native_mappings
            .iter()
            .filter(|row| row.mapping.binding == MappingBinding::TargetsValidRecord)
            .count(),
        5
    );
    assert_eq!(
        native_mappings
            .iter()
            .filter(|row| row.mapping.binding == MappingBinding::TargetMissing)
            .count(),
        1
    );
    assert!(native_mappings.iter().all(|row| {
        matches!(
            &row.mapping.ttl,
            Some(ssx_infra::valkey::research::census::TtlObservation::ExpiresInMs(_))
        )
    }));

    let raw_job_after = match store
        .get(&ssx_infra::valkey::keys::research("job", &tenant, id.as_str()).unwrap())
        .await
    {
        Read::Found(value) => value,
        other => panic!("job fixture read after census: {other:?}"),
    };
    let raw_lease_after = match store
        .get(&ssx_infra::valkey::keys::research("lease", &tenant, id.as_str()).unwrap())
        .await
    {
        Read::Found(value) => value,
        other => panic!("lease fixture read after census: {other:?}"),
    };
    assert_eq!(raw_job_before, raw_job_after);
    assert_eq!(raw_lease_before, raw_lease_after);
    assert_eq!(raw_v2_before, raw_value(&store, &v2_idem_key).await);
    assert_eq!(raw_orphan_before, raw_value(&store, &orphan_key).await);
    let ready_after: Option<f64> = redis::cmd("ZSCORE")
        .arg(&ready_key)
        .arg(id.as_str())
        .query(&mut connection)
        .unwrap();
    let recent_after: Option<f64> = redis::cmd("ZSCORE")
        .arg(&recent_key)
        .arg(id.as_str())
        .query(&mut connection)
        .unwrap();
    assert_eq!(ready_before, ready_after);
    assert_eq!(recent_before, recent_after);
    let dbsize_after: u64 = redis::cmd("DBSIZE").query(&mut connection).unwrap();
    assert_eq!(dbsize_before, dbsize_after, "census must not mutate Valkey");
}
