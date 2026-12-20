use super::artifact;
use ssx_domain::{SearchResult, SearchSnapshot};
use ssx_json::{Value, json};
use std::borrow::Cow;

const NOTE: &str = "SlopSearX did not fetch or verify the linked page";
fn engines(r: &SearchResult) -> Vec<String> {
    if r.engines.is_empty() {
        vec![r.engine.clone()]
    } else {
        r.engines.iter().cloned().collect()
    }
}
pub(super) fn card(r: &SearchResult, id: Option<&str>, requested: bool) -> Value {
    crate::projection::wire_result_card(r, id, requested)
}
/// Historical research snapshots already link to the owning attempt. Other
/// MCP searches keep their existing wire identity even if their ID is hex.
pub(super) fn snapshot_query_id(snapshot: &SearchSnapshot) -> Cow<'_, str> {
    let id = snapshot.query_id().as_str();
    if snapshot.lineage().iter().any(|edge| {
        edge["relation"] == "derived_from"
            && edge["from"]["kind"] == "snapshot"
            && edge["from"]["id"] == snapshot.id().as_str()
            && edge["to"]["kind"] == "research_attempt"
    }) {
        crate::research_planning::wire_query_id(id)
    } else {
        Cow::Borrowed(id)
    }
}
pub(super) fn record(r: &SearchResult, s: &SearchSnapshot, id: &str) -> Value {
    let source = engines(r);
    let available = r.content.chars().count() > 300;
    let media = ssx_json::to_value(r.media.as_ref().map(|m| ssx_wire::MediaDto {
        media_type: m.media_type.clone(),
        url: ssx_wire::nonempty(m.url.as_ref()),
        thumbnail: ssx_wire::nonempty(m.thumbnail.as_ref()),
        source: ssx_wire::nonempty(m.source.as_ref()),
        width: m.width,
        height: m.height,
        duration: m.duration.as_ref().map(|v| v.as_number().clone()),
    }))
    .expect("media");
    let payload = ssx_domain::storage::encode_result(r)
        .ok()
        .and_then(|v| v.get("payload").cloned())
        .filter(valid_payload)
        .unwrap_or(Value::Null);
    let classified = ssx_application::retrieval::classify_retrieval_url(&r.url);
    let query_id = snapshot_query_id(s);
    let handoff = json!({"contract":"slopsearx.retrieval_handoff","version":1,"result_id":id,"url":classified.url,"url_status":classified.status,"url_reason":classified.reason,"scheme":classified.scheme,"eligible":classified.status=="ok","snippet_only":!available,"verified":false,"verification_note":NOTE,"provenance":{"snapshot_cursor":s.id().as_str(),"query_id":query_id,"query":s.query(),"source_engines":source}});
    let mut out = json!({"result_id":id,"artifact":artifact("result",id),"title":r.title,"url":r.url,"content":r.content,"content_available":available,"thumbnail":r.thumbnail,"img_src":r.img_src,"media":media,"payload":payload,"source_engines":source,"source_count":source.len(),"primary_engine":r.engine,"category":r.category,"published_at":r.published_date,"tier":r.tier,"position":r.position,"score":r.score,"citation":{"label":r.title,"url":r.url},"provenance":{"query":s.query(),"query_id":query_id,"rank_explanation":s.ranking_explanation(),"source_engines":source},"snapshot":{"cursor":s.id().as_str(),"query":s.query(),"query_id":query_id,"total":s.total()},"note":NOTE,"retrieval":handoff});
    if !available {
        out["content_unavailable_note"] =
            json!("full content unavailable (adapter returned snippet only)");
    }
    for (key, value) in ssx_wire::paper_fields(r.work_group.as_ref()) {
        out[key.as_str()] = value;
    }
    out
}
fn valid_payload(v: &Value) -> bool {
    (v["schema_version"].as_i64().is_some()
        || v["schema_version"].as_u64().is_some()
        || v["schema_version"].as_bool().is_some())
        && v["domain"].as_str().is_some_and(|s| !s.is_empty())
        && v["type"].as_str().is_some_and(|s| !s.is_empty())
        && v["data"].is_object()
}

#[cfg(test)]
mod query_id_tests {
    use super::*;
    use ssx_domain::{QueryId, ScopeDecision, SnapshotId, TenantId, WallClockTimestamp};

    #[test]
    fn research_snapshot_projection_preserves_ordinary_search_and_legacy_ids() {
        let snapshot = |query_id, parent| {
            SearchSnapshot::new(
                SnapshotId::new("snap").unwrap(),
                "query".into(),
                QueryId::new(query_id).unwrap(),
                vec![],
                ScopeDecision::default(),
                TenantId::new("fixture").unwrap(),
                WallClockTimestamp::new(1.0).unwrap(),
                None,
            )
            .unwrap()
            .with_lineage(
                "rank".into(),
                vec![json!({
                    "from":{"kind":"snapshot","id":"snap"},
                    "relation":"derived_from","to":{"kind":parent,"id":"parent"}
                })],
                true,
            )
        };
        assert_eq!(
            snapshot_query_id(&snapshot("012345abc890", "search_snapshot")),
            "012345abc890"
        );
        assert_eq!(
            snapshot_query_id(&snapshot("012345abc890", "research_attempt")),
            "ssx-012345abc890"
        );
        assert_eq!(
            snapshot_query_id(&snapshot("ssx-legacy", "research_attempt")),
            "ssx-legacy"
        );
        assert_eq!(
            snapshot_query_id(&snapshot("legacy-opaque", "research_attempt")),
            "legacy-opaque"
        );
    }
}
