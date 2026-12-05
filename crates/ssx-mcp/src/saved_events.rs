//! W05 real native event bindings. Authenticated composition supplies the typed
//! principal in EventService; this module never derives authority from arguments.
//! Complete production workflow/auth composition remains W09.
use rmcp::{ErrorData, ServerHandler, model::*};
use ssx_application::saved::{SavedPolicy, prepare_create};
use ssx_domain::{
    ArtifactKind, ArtifactRef, SavedSearchId, canonical::composite_artifact_id,
    saved::SavedDefinition,
};
use ssx_infra::{
    saved_events::EventService,
    saved_runner::{SavedRunner, StaticSavedAuthority},
    search::SearchService,
    valkey::saved::{Error as SavedStoreError, SavedStore, events::SavedReportPageError},
};
use ssx_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, RwLock, watch};
pub(crate) const CONTROL_TOOLS: [&str; 3] = [
    "slopsearx_update_saved_search",
    "slopsearx_pause_saved_search",
    "slopsearx_delete_saved_search",
];
pub(crate) const TOOL_NAMES: [&str; 8] = [
    "slopsearx_create_saved_search",
    "slopsearx_get_saved_search",
    "slopsearx_read_saved_search_reports",
    CONTROL_TOOLS[0],
    CONTROL_TOOLS[1],
    CONTROL_TOOLS[2],
    "slopsearx_read_saved_search_events",
    "slopsearx_ack_saved_search_events",
];
#[derive(Clone)]
pub struct SavedEventRegistry {
    events: EventService,
    runner: SavedRunner,
    authority: Arc<StaticSavedAuthority>,
    stop: watch::Sender<bool>,
    admission: Arc<RwLock<bool>>,
    tasks: Arc<Mutex<tokio::task::JoinSet<()>>>,
}
impl SavedEventRegistry {
    pub fn new(
        events: EventService,
        search: SearchService,
        authority: Arc<StaticSavedAuthority>,
        timeout: Duration,
    ) -> Result<Self, ssx_infra::saved_runner::RunnerError> {
        let runner = SavedRunner::new(events.store().clone(), search, authority.clone(), timeout)?
            .with_events(events.publisher().clone());
        let (stop, _) = watch::channel(false);
        Ok(Self {
            events,
            runner,
            authority,
            stop,
            admission: Default::default(),
            tasks: Default::default(),
        })
    }
    pub async fn close(&self) {
        let mut admission = self.admission.write().await;
        *admission = true;
        self.stop.send_replace(true);
        drop(admission);
        let mut tasks = self.tasks.lock().await;
        while tasks.join_next().await.is_some() {}
    }
    pub(crate) fn schedules_enabled(&self) -> bool {
        self.authority.saved_granted
    }

    /// Recover one bounded page for this tenant. The runner retains ownership
    /// of claims and joins in-flight acquisition when shutdown is signalled.
    pub(crate) async fn poll_schedule(
        &self,
        cursor: u64,
        mut shutdown: watch::Receiver<bool>,
    ) -> u64 {
        let admission = self.admission.read().await;
        if *admission || *shutdown.borrow() {
            return cursor;
        }
        let expiry =
            self.events
                .publisher()
                .publish_tenant_expired_page(self.events.store(), cursor, 128);
        let page = tokio::select! {
            biased;
            _ = shutdown.changed() => return cursor,
            result = expiry => result,
        };
        // Retry the same page after a transient error. Publication is
        // idempotent and the next poll still belongs to this tenant.
        let _ = self.runner.run_due(shutdown).await;
        page.unwrap_or(cursor)
    }

    pub(crate) fn tenant(&self) -> &ssx_domain::TenantId {
        self.events.store().tenant()
    }
    pub(crate) fn descriptors() -> serde_json::Value {
        let source: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/python-sse.json"))
                .expect("captured descriptor fixture");
        let names = TOOL_NAMES;
        serde_json::Value::Array(
            source["observations"]["public_tools"]
                .as_array()
                .expect("captured tools")
                .iter()
                .filter(|v| v["name"].as_str().is_some_and(|n| names.contains(&n)))
                .cloned()
                .collect(),
        )
    }
    fn catalogs() -> crate::Result<Arc<crate::opaque::Catalogs>> {
        use serde_json::value::RawValue;
        let source: BTreeMap<String, Box<RawValue>> =
            serde_json::from_str(include_str!("../fixtures/python-sse.json"))?;
        let observations: BTreeMap<String, Box<RawValue>> =
            serde_json::from_str(source["observations"].get())?;
        let tools: Vec<Box<RawValue>> = serde_json::from_str(observations["public_tools"].get())?;
        let mut selected = Vec::new();
        let mut names = BTreeSet::new();
        for tool in tools {
            let fields: BTreeMap<String, Box<RawValue>> = serde_json::from_str(tool.get())?;
            let name: String = serde_json::from_str(fields["name"].get())?;
            if TOOL_NAMES.contains(&name.as_str()) {
                if !names.insert(name) {
                    return Err("duplicate saved-event descriptor".into());
                }
                selected.push(tool);
            }
        }
        if names != TOOL_NAMES.into_iter().map(str::to_owned).collect() {
            return Err("missing saved-event descriptor".into());
        }
        let tools = serde_json::to_string(&selected)?;
        Ok(Arc::new(
            [
                (
                    "tools/list".into(),
                    RawValue::from_string(format!("{{\"tools\":{tools}}}"))?,
                ),
                (
                    "ssx/native-tools".into(),
                    RawValue::from_string(serde_json::to_string(&TOOL_NAMES)?)?,
                ),
                (
                    "ssx/native-raw-arguments".into(),
                    RawValue::from_string(serde_json::to_string(&CONTROL_TOOLS)?)?,
                ),
            ]
            .into_iter()
            .collect(),
        ))
    }
    async fn invoke(&self, name: &str, args: &Value) -> Result<Value, ErrorData> {
        // Retain admission through all awaited store work and task registration.
        // close obtains exclusive admission before signalling and draining.
        let admission = self.admission.read().await;
        if *admission {
            return Err(ErrorData::internal_error(
                "saved event registry is closed",
                None,
            ));
        }
        let invalid = || ErrorData::invalid_params("invalid saved-event tool arguments", None);
        let object = args.as_object().ok_or_else(invalid)?;
        let fields: &[&str] = match name {
            "slopsearx_read_saved_search_events" => &["consumer_id", "cursor", "limit"],
            "slopsearx_ack_saved_search_events" => &["consumer_id", "cursor"],
            "slopsearx_get_saved_search" => &["search_id"],
            "slopsearx_read_saved_search_reports" => &["search_id", "limit"],
            "slopsearx_update_saved_search" => &[
                "search_id",
                "expected_revision",
                "query",
                "engines",
                "interval_seconds",
                "retention_seconds",
                "max_results",
                "max_reports",
            ],
            "slopsearx_pause_saved_search" => &["search_id", "expected_revision", "paused"],
            "slopsearx_delete_saved_search" => &["search_id", "expected_revision"],
            "slopsearx_create_saved_search" => &[
                "query",
                "engines",
                "interval_seconds",
                "retention_seconds",
                "expires_in_seconds",
                "max_results",
                "max_reports",
                "start_immediately",
            ],
            _ => return Err(ErrorData::invalid_params("unknown tool", None)),
        };
        if object.keys().any(|k| !fields.contains(&k.as_str())) {
            return Err(invalid());
        }
        if name == "slopsearx_read_saved_search_events" {
            let consumer = args["consumer_id"].as_str().ok_or_else(invalid)?;
            let cursor = match object.get("cursor") {
                Some(Value::Null) | None => None,
                Some(v) => Some(v.as_str().ok_or_else(invalid)?),
            };
            let limit = match object.get("limit") {
                None => 50,
                Some(v) => v
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or_else(invalid)?,
            };
            return Ok(self.events.read(consumer, cursor, limit).await);
        }
        if name == "slopsearx_ack_saved_search_events" {
            return Ok(self
                .events
                .ack(
                    args["consumer_id"].as_str().ok_or_else(invalid)?,
                    args["cursor"].as_str().ok_or_else(invalid)?,
                )
                .await);
        }
        if name == "slopsearx_get_saved_search" {
            return self
                .get_definition(args["search_id"].as_str().ok_or_else(invalid)?)
                .await;
        }
        if name == "slopsearx_read_saved_search_reports" {
            let id = args["search_id"].as_str().ok_or_else(invalid)?;
            return self.read_reports(id, object.get("limit")).await;
        }
        if CONTROL_TOOLS.contains(&name) {
            return Ok(self.control_definition(name, object).await);
        }
        if !self.authority.saved_granted {
            return Ok(ssx_infra::saved_events::error(
                "tool_disabled",
                "saved searches require the saved-search grant",
            ));
        }
        let policy = SavedPolicy {
            search: &self.authority.search,
            saved_granted: self.authority.saved_granted,
            auth_configured: &self.authority.auth_configured,
            limits: &self.authority.limits,
        };
        let store = self.events.store();
        let now = match store.now().await {
            Ok(v) => v,
            Err(_) => {
                return Ok(ssx_infra::saved_events::error(
                    "store_unavailable",
                    "saved searches require connected Valkey",
                ));
            }
        };
        let id = SavedStore::generate_id()
            .map_err(|_| ErrorData::internal_error("saved identity unavailable", None))?;
        let prepared =
            match prepare_create(&policy, store.tenant().as_str(), id.as_str(), args, now) {
                Ok(v) => v,
                Err(e) => return Ok(ssx_infra::saved_events::error("invalid_input", e.0)),
            };
        if store.create(&prepared).await.is_err() {
            return Ok(ssx_infra::saved_events::error(
                "store_unavailable",
                "saved search could not be created",
            ));
        }
        if args["start_immediately"] == Value::Bool(true) {
            let runner = self.runner.clone();
            let stop = self.stop.subscribe();
            let mut tasks = self.tasks.lock().await;
            while tasks.try_join_next().is_some() {}
            tasks.spawn(async move {
                let _ = runner.run_one(id, stop).await;
            });
        }
        Ok(saved_summary(prepared.definition()))
    }

    async fn control_definition(&self, name: &str, fields: &ssx_json::Map<String, Value>) -> Value {
        use ssx_infra::saved_events::error;

        if !self.authority.saved_granted {
            return error(
                "tool_disabled",
                "saved-search tools require the saved-search grant (MCP_GRANT_SAVED_SEARCHES=1)",
            );
        }
        let delete = name == "slopsearx_delete_saved_search";
        let pause = name == "slopsearx_pause_saved_search";
        let revision_error = if pause {
            "expected_revision and paused have invalid types"
        } else if delete {
            "expected_revision must be an integer"
        } else {
            "expected_revision must be a positive integer"
        };
        let Some(Value::Number(expected)) = fields.get("expected_revision") else {
            return error("invalid_input", revision_error);
        };
        if expected.is_f64()
            || !delete && (expected.as_str() == "0" || expected.as_str().starts_with('-'))
        {
            return error("invalid_input", revision_error);
        }
        let paused = match fields.get("paused") {
            None => true,
            Some(Value::Bool(value)) => *value,
            Some(_) => return error("invalid_input", revision_error),
        };
        let Some(id) = fields.get("search_id").and_then(Value::as_str) else {
            return error("invalid_input", "search_id must be a string");
        };
        let unknown = || error("invalid_search_id", "unknown saved search");
        let unavailable = || {
            error(
                "store_unavailable",
                "saved searches require connected Valkey",
            )
        };
        let Ok(id) = SavedSearchId::new(id) else {
            return unknown();
        };
        let store = self.events.store();
        let current = match store.load(&id).await {
            Ok(Some(current)) => current,
            Ok(None) => return unknown(),
            Err(_) => return unavailable(),
        };
        let conflict = |current_revision| json!({"error":{"code":"revision_conflict","message":"saved search changed","current_revision":current_revision}});
        if expected.as_u64() != Some(current.revision) {
            return conflict(current.revision);
        }
        let policy = SavedPolicy {
            search: &self.authority.search,
            saved_granted: self.authority.saved_granted,
            auth_configured: &self.authority.auth_configured,
            limits: &self.authority.limits,
        };
        let result = match name {
            "slopsearx_update_saved_search" => {
                let mut changes = fields.clone();
                changes.shift_remove("search_id");
                changes.shift_remove("expected_revision");
                let engines = match changes.get("engines").filter(|value| !value.is_null()) {
                    Some(Value::Array(values))
                        if !values.is_empty() && values.len() <= policy.limits.engines =>
                    {
                        let Some(engines) = values
                            .iter()
                            .map(|value| value.as_str().map(str::to_owned))
                            .collect::<Option<Vec<_>>>()
                        else {
                            return error("invalid_input", "engines must contain strings");
                        };
                        engines
                    }
                    Some(_) => {
                        return error(
                            "invalid_input",
                            "engines must be a nonempty list within the configured bound",
                        );
                    }
                    None => current.engines.clone(),
                };
                if let Err(denied) = policy.search.retained_engine_rejection(&engines, "engines") {
                    return denied.to_value();
                }
                store
                    .update(&id, current.revision, &Value::Object(changes), &policy)
                    .await
                    .map(|definition| saved_summary(&definition))
            }
            "slopsearx_pause_saved_search" => {
                if let Err(denied) = policy
                    .search
                    .retained_engine_rejection(&current.engines, "engines")
                {
                    return denied.to_value();
                }
                self.events
                    .pause(&id, current.revision, paused, &policy)
                    .await
                    .map(|definition| saved_summary(&definition))
            }
            "slopsearx_delete_saved_search" => store
                .delete(&id, current.revision)
                .await
                .map(|()| json!({"search_id":id.as_str(),"state":"deleted"})),
            _ => unreachable!("control tool selected by registry"),
        };
        match result {
            Ok(value) => value,
            Err(SavedStoreError::Missing) => unknown(),
            Err(SavedStoreError::Conflict) => match store.load(&id).await {
                Ok(Some(current)) => conflict(current.revision),
                Ok(None) => unknown(),
                Err(_) => unavailable(),
            },
            Err(SavedStoreError::Invalid(error_value)) => error("invalid_input", error_value.0),
            Err(SavedStoreError::OutboxCapacity) => {
                error("resource_limit", "saved-search event outbox is at capacity")
            }
            Err(_) => unavailable(),
        }
    }

    async fn read_reports(&self, id: &str, limit: Option<&Value>) -> Result<Value, ErrorData> {
        use ssx_infra::saved_events::error;

        if !self.authority.saved_granted {
            return Ok(error(
                "tool_disabled",
                "saved-search tools require the saved-search grant (MCP_GRANT_SAVED_SEARCHES=1)",
            ));
        }
        let limit = match limit {
            Some(value) => value.as_u64(),
            None => Some(20),
        };
        let Some(limit) =
            limit.filter(|limit| (1..=self.authority.limits.reports.min(100)).contains(limit))
        else {
            return Ok(error(
                "invalid_input",
                "limit is outside the configured report bound",
            ));
        };
        let unknown = || error("invalid_search_id", "unknown saved search");
        let Ok(id) = SavedSearchId::new(id) else {
            return Ok(unknown());
        };
        let policy = SavedPolicy {
            search: &self.authority.search,
            saved_granted: self.authority.saved_granted,
            auth_configured: &self.authority.auth_configured,
            limits: &self.authority.limits,
        };
        let mut page = match self.events.store().report_page(&id, limit, &policy).await {
            Ok(Some(page)) => page,
            Ok(None) | Err(SavedReportPageError::Storage(SavedStoreError::Missing)) => {
                return Ok(unknown());
            }
            Err(SavedReportPageError::EnginePolicy(denied)) => return Ok(denied.to_value()),
            Err(SavedReportPageError::UnverifiableScope) => {
                return Ok(error(
                    "tool_disabled",
                    "retained report has no policy-verifiable engine scope",
                ));
            }
            Err(SavedReportPageError::OutputBound) => {
                return Ok(error(
                    "resource_limit",
                    "saved report page exceeds the response bound; use a smaller limit",
                ));
            }
            Err(SavedReportPageError::Storage(SavedStoreError::Conflict)) => {
                return Ok(error("revision_conflict", "saved search changed"));
            }
            Err(SavedReportPageError::Storage(_)) => {
                return Ok(error(
                    "store_unavailable",
                    "saved searches require connected Valkey",
                ));
            }
        };
        let invalid = |_| ErrorData::internal_error("invalid saved report artifact identity", None);
        let parent = ArtifactRef::new(ArtifactKind::SavedSearch, id.as_str())
            .map_err(invalid)?
            .to_value();
        for report in &mut page.reports {
            let run = report["run_id"].as_str().ok_or_else(|| {
                ErrorData::internal_error("saved report has no run identity", None)
            })?;
            let composite = composite_artifact_id(&[id.as_str(), run]).map_err(invalid)?;
            let artifact = ArtifactRef::new(ArtifactKind::SavedReport, composite)
                .map_err(invalid)?
                .to_value();
            report["lineage"] = json!([{"from":artifact,"relation":"derived_from","to":parent}]);
            report["artifact"] = artifact;
        }
        let mut result = json!({
            "search_id":id.as_str(),
            "artifact":parent,
            "revision":page.definition.revision,
            "reports":null,
            "latest_run_id":page.definition.latest_run_id,
            "note":"not_observed_in_latest_run is bounded observation, never a deletion or closure claim"
        });
        result["reports"] = Value::Array(page.reports);
        Ok(result)
    }

    async fn get_definition(&self, id: &str) -> Result<Value, ErrorData> {
        use ssx_infra::saved_events::error;

        if !self.authority.saved_granted {
            return Ok(error(
                "tool_disabled",
                "saved-search tools require the saved-search grant (MCP_GRANT_SAVED_SEARCHES=1)",
            ));
        }
        let unknown = || error("invalid_search_id", "unknown saved search");
        let Ok(id) = SavedSearchId::new(id) else {
            return Ok(unknown());
        };
        let definition = match self.events.store().load(&id).await {
            Ok(Some(definition)) => definition,
            Ok(None) => return Ok(unknown()),
            Err(_) => {
                return Ok(error(
                    "store_unavailable",
                    "saved searches require connected Valkey",
                ));
            }
        };
        if let Err(denied) = self
            .authority
            .search
            .retained_engine_rejection(&definition.engines, "engines")
        {
            return Ok(denied.to_value());
        }
        Ok(saved_summary(&definition))
    }
    pub(crate) async fn invoke_wire(
        &self,
        request: CallToolRequestParams,
        original: Option<&str>,
    ) -> Result<Value, ErrorData> {
        let invalid = || ErrorData::invalid_params("invalid arguments", None);
        let name = request.name.as_ref();
        let args = if let Some(original) = original.filter(|_| CONTROL_TOOLS.contains(&name)) {
            let request: Value = ssx_json::from_str(original).map_err(|_| invalid())?;
            request["params"]
                .as_object()
                .and_then(|params| params.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}))
        } else {
            let raw = serde_json::to_vec(&request.arguments.unwrap_or_default())
                .map_err(|_| invalid())?;
            if raw.len() > 65536 {
                return Err(ErrorData::invalid_params(
                    "saved event arguments exceed bound",
                    None,
                ));
            }
            ssx_json::from_slice(&raw).map_err(|_| invalid())?
        };
        if CONTROL_TOOLS.contains(&name)
            && ssx_json::to_vec(&args).map_err(|_| invalid())?.len() > 65536
        {
            return Err(ErrorData::invalid_params(
                "saved event arguments exceed bound",
                None,
            ));
        }
        self.invoke(name, &args).await
    }
}

pub(crate) fn unavailable_tenant() -> ErrorData {
    ErrorData::invalid_params("saved registry is unavailable for this tenant", None)
}

fn saved_summary(d: &SavedDefinition) -> Value {
    json!({"search_id":d.search_id,"artifact":{"contract":"slopsearx.artifact_ref","version":1,"kind":"saved_search","id":d.search_id},"revision":d.revision,"query":d.query,"engines":d.engines,"interval_seconds":d.interval_seconds,"retention_seconds":d.retention_seconds,"max_results":d.max_results,"max_reports":d.max_reports,"created_at":d.created_at.get(),"expires_at":d.expires_at.get(),"next_due":d.next_due.get(),"paused":d.paused,"latest_run_id":d.latest_run_id,"comparison":{"window":"fixed_first_page","identity_version":"url-source-window-v1","absence_event":"not_observed_in_latest_run","absence_is_deletion":false}})
}
impl ServerHandler for SavedEventRegistry {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        serde_json::from_value(serde_json::json!({"tools":Self::descriptors()}))
            .map_err(|_| ErrorData::internal_error("invalid saved event descriptors", None))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        ctx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let parts = ctx.extensions.get::<axum::http::request::Parts>();
        let client =
            parts.and_then(|parts| parts.extensions.get::<crate::oauth::AuthenticatedClient>());
        if client.is_some_and(|client| &client.0 != self.tenant()) {
            return Err(unavailable_tenant());
        }
        let original = parts
            .and_then(|parts| parts.extensions.get::<crate::opaque::OriginalRequest>())
            .map(crate::opaque::OriginalRequest::json);
        let value = self.invoke_wire(request, original).await?;
        let text = ssx_json::to_string(&value).map_err(|_| {
            ErrorData::internal_error("saved event response serialization failed", None)
        })?;
        // Only the trusted transport restores this exact object text. The SDK
        // sees an empty placeholder so historic integers and large batches never
        // pass through its floating-point structured Value representation.
        let response: CallToolResult = serde_json::from_value(serde_json::json!({
            "content": [{"type":"text","text":text}],
            "structuredContent": {},
            "isError": false,
            "_meta": {"ssx/native-structured-text":true}
        }))
        .map_err(|_| ErrorData::internal_error("saved event response envelope failed", None))?;
        Ok(response.into())
    }
}
/// Focused HTTP mount with the caller's actual network authentication and
/// trusted typed principal. W09 owns full production identity composition.
pub fn http_router(
    registry: SavedEventRegistry,
    authentication: crate::oauth::NetworkAuth,
    cancel: tokio_util::sync::CancellationToken,
) -> crate::Result<crate::harness::ManagedRouter> {
    let catalogs = SavedEventRegistry::catalogs()?;
    let output = crate::output_limits::OutputLimits::new(32 * 1024 * 1024)?;
    Ok(
        crate::harness::http_router_for_with_limits(registry, catalogs, cancel, output)
            .map(|router| authentication.mount(router)),
    )
}
