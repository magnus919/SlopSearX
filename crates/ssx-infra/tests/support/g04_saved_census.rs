//! Read-only saved-definition census against the existing private F07 Valkey.
use super::Server;
use ssx_domain::{SavedSearchId, TenantId, saved::SavedDefinition};
use ssx_infra::valkey::{
    Read, keys,
    saved_census::{SavedCensus, SavedDefinitionRead},
};
use ssx_json::json;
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

fn definition(tenant: &TenantId, id: &str, at: f64, lease_token: Option<&str>) -> SavedDefinition {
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
        "revision": 7,
        "paused": false,
        "policy_fingerprint": "private-policy-fingerprint",
        "last_slot": 2,
        "latest_run_id": null,
        "baseline": null,
        "lease_token": lease_token,
        "lease_expires_at": if lease_token.is_some() { at + 60.0 } else { 0.0 },
        "deleted": false
    }))
    .unwrap()
}

async fn page_all(
    census: &SavedCensus<'_>,
) -> Vec<ssx_infra::valkey::saved_census::SavedCensusDefinition> {
    let mut cursor = 0;
    let mut rows = BTreeMap::new();
    loop {
        let page = census.page(cursor).await.unwrap();
        assert!(page.returned_definitions <= 128);
        let serialized = ssx_json::to_string(&page).unwrap();
        for secret in [
            "saved-census-parent",
            "saved-census-parent:child",
            "parent-search",
            "same-id",
            "wrong-binding",
            "wrong-type",
            "wrong-lease",
            "absent-id",
            "private saved definition query",
            "private-policy-fingerprint",
            "private-owner-token",
            "private-child-token",
            "foreign-token",
            "private wrong-type value",
            "private-lease-token",
            "private wrong-type lease value",
            "mcp:saved:v1:definition:",
        ] {
            assert!(
                !serialized.contains(secret),
                "saved census leaked source data"
            );
        }
        for row in page.definitions {
            rows.insert(row.definition_id.clone(), row);
        }
        cursor = page.next_cursor;
        if cursor == 0 {
            return rows.into_values().collect();
        }
    }
}

#[tokio::test]
async fn saved_census_authenticates_tenant_and_id_before_observations() {
    let server = Server::start();
    let store = server.store();
    let parent = TenantId::new("saved-census-parent").unwrap();
    let child = TenantId::new("saved-census-parent:child").unwrap();
    let at = now();
    let parent_id = SavedSearchId::new("parent-search").unwrap();
    let shared_suffix = SavedSearchId::new("same-id").unwrap();
    let wrong_binding_id = SavedSearchId::new("wrong-binding").unwrap();
    let wrong_type_id = SavedSearchId::new("wrong-type").unwrap();
    let wrong_lease_id = SavedSearchId::new("wrong-lease").unwrap();

    let parent_record = definition(&parent, parent_id.as_str(), at, Some("private-owner-token"));
    let child_record = definition(
        &child,
        shared_suffix.as_str(),
        at,
        Some("private-child-token"),
    );
    let wrong_binding = definition(&child, wrong_binding_id.as_str(), at, Some("foreign-token"));
    let wrong_lease = definition(
        &parent,
        wrong_lease_id.as_str(),
        at,
        Some("private-lease-token"),
    );
    let parent_key = keys::saved("definition", &parent, Some(parent_id.as_str())).unwrap();
    let child_key = keys::saved("definition", &child, Some(shared_suffix.as_str())).unwrap();
    let wrong_binding_key =
        keys::saved("definition", &parent, Some(wrong_binding_id.as_str())).unwrap();
    let wrong_type_key = keys::saved("definition", &parent, Some(wrong_type_id.as_str())).unwrap();
    let wrong_lease_key =
        keys::saved("definition", &parent, Some(wrong_lease_id.as_str())).unwrap();
    let parent_raw = ssx_json::to_vec(&parent_record.stored_payload().unwrap()).unwrap();
    let child_raw = ssx_json::to_vec(&child_record.stored_payload().unwrap()).unwrap();
    let wrong_binding_raw = ssx_json::to_vec(&wrong_binding.stored_payload().unwrap()).unwrap();
    let wrong_lease_raw = ssx_json::to_vec(&wrong_lease.stored_payload().unwrap()).unwrap();
    store
        .put(&parent_key, &parent_raw, NonZeroU64::new(1200).unwrap())
        .await
        .unwrap();
    store
        .put(&child_key, &child_raw, NonZeroU64::new(900).unwrap())
        .await
        .unwrap();
    store
        .put(
            &wrong_binding_key,
            &wrong_binding_raw,
            NonZeroU64::new(800).unwrap(),
        )
        .await
        .unwrap();
    store
        .put(
            &wrong_lease_key,
            &wrong_lease_raw,
            NonZeroU64::new(700).unwrap(),
        )
        .await
        .unwrap();

    let parent_definitions = keys::saved("definitions", &parent, None).unwrap();
    let parent_due = keys::saved("due", &parent, None).unwrap();
    let parent_recent = keys::saved("recent", &parent, None).unwrap();
    let lease_key = keys::saved("lease", &parent, Some(parent_id.as_str())).unwrap();
    let wrong_lease_value_key =
        keys::saved("lease", &parent, Some(wrong_lease_id.as_str())).unwrap();
    let mut connection = server.connection();
    redis::cmd("ZADD")
        .arg(&parent_definitions)
        .arg(parent_record.expires_at.get())
        .arg(parent_id.as_str())
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("ZADD")
        .arg(&parent_due)
        .arg(parent_record.next_due.get())
        .arg(parent_id.as_str())
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("ZADD")
        .arg(&parent_recent)
        .arg(parent_record.created_at.get())
        .arg(parent_id.as_str())
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("SETEX")
        .arg(&lease_key)
        .arg(60)
        .arg("private-owner-token")
        .query::<()>(&mut connection)
        .unwrap();
    redis::cmd("LPUSH")
        .arg(&wrong_type_key)
        .arg("private wrong-type value")
        .query::<i64>(&mut connection)
        .unwrap();
    redis::cmd("LPUSH")
        .arg(&wrong_lease_value_key)
        .arg("private wrong-type lease value")
        .query::<i64>(&mut connection)
        .unwrap();
    let dbsize_before: u64 = redis::cmd("DBSIZE").query(&mut connection).unwrap();

    let parent_census = SavedCensus::new(&store, parent.clone());
    let parent_rows = page_all(&parent_census).await;
    assert_eq!(parent_rows.len(), 2);
    let row = parent_rows
        .iter()
        .find(|row| row.lease_token_matches_record == Some(true))
        .unwrap();
    assert_eq!(row.revision, 7);
    assert_eq!(row.state, "active");
    assert_eq!(row.logical_expires_at, parent_record.expires_at.get());
    assert_eq!(row.definitions_score, Some(parent_record.expires_at.get()));
    assert_eq!(row.due_score, Some(parent_record.next_due.get()));
    assert_eq!(row.recent_score, Some(parent_record.created_at.get()));
    assert!(row.definitions_score_matches_expiry);
    assert!(row.due_score_matches_next_due);
    assert!(row.record_token_present);
    assert_eq!(row.lease_token_matches_record, Some(true));
    assert!(matches!(
        row.physical_ttl,
        ssx_infra::valkey::saved_census::TtlObservation::ExpiresInMs(ms)
            if ms > 0 && ms <= 1_200_000
    ));
    assert!(matches!(
        row.lease,
        ssx_infra::valkey::saved_census::TtlObservation::ExpiresInMs(ms)
            if ms > 0 && ms <= 60_000
    ));
    assert!(matches!(
        parent_census.definition(&wrong_lease_id).await.unwrap(),
        SavedDefinitionRead::Found(row)
            if row.lease_token_matches_record.is_none() && row.revision == 7
    ));

    // The child tenant's key shares the parent's textual prefix, but its
    // suffix contains a colon and must not be treated as a parent saved ID.
    let child_census = SavedCensus::new(&store, child.clone());
    let child_rows = page_all(&child_census).await;
    assert_eq!(child_rows.len(), 1);
    assert_ne!(row.definition_id, child_rows[0].definition_id);

    assert_eq!(
        parent_census
            .definition(&SavedSearchId::new("absent-id").unwrap())
            .await
            .unwrap(),
        SavedDefinitionRead::Missing
    );
    assert_eq!(
        parent_census.definition(&wrong_binding_id).await.unwrap(),
        SavedDefinitionRead::Malformed
    );
    assert_eq!(
        parent_census.definition(&wrong_type_id).await.unwrap(),
        SavedDefinitionRead::Malformed
    );

    // No source object, lease, or index has been changed by either census.
    assert_eq!(store.get(&parent_key).await, Read::Found(parent_raw));
    assert_eq!(store.get(&child_key).await, Read::Found(child_raw));
    assert_eq!(
        store.get(&lease_key).await,
        Read::Found(b"private-owner-token".to_vec())
    );
    assert_eq!(
        store.get(&wrong_lease_key).await,
        Read::Found(wrong_lease_raw)
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(&parent_definitions)
            .arg(parent_id.as_str())
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        Some(parent_record.expires_at.get())
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(&parent_due)
            .arg(parent_id.as_str())
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        Some(parent_record.next_due.get())
    );
    assert_eq!(
        redis::cmd("ZSCORE")
            .arg(&parent_recent)
            .arg(parent_id.as_str())
            .query::<Option<f64>>(&mut connection)
            .unwrap(),
        Some(parent_record.created_at.get())
    );
    assert_eq!(
        redis::cmd("DBSIZE").query::<u64>(&mut connection).unwrap(),
        dbsize_before
    );
}
