//! W03 real planning/admission bindings, composed with the accepted T06 surface.
use crate::{
    dossier_read::{self, Bindings, DossierRead, Operation, ProvisionedSources},
    saved_events::{self, SavedEventRegistry},
    search_surface::SearchSurface,
    staged_tools::{self, StagedTools},
};
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use ssx_domain::TenantId;
use ssx_infra::{
    dependency_dossier::{DossierService, NativeSourceValidator},
    research_planning::{AdaptiveResearch, job_summary},
};
use ssx_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use tokio::sync::{Mutex, RwLock, watch};

pub const TOOL_NAMES: [&str; 9] = [
    "slopsearx_plan_research",
    "slopsearx_plan_query_variants",
    "slopsearx_plan_research_followup",
    "slopsearx_start_research",
    "slopsearx_get_job",
    "slopsearx_extend_research",
    "slopsearx_update_research",
    "slopsearx_retry_research",
    "slopsearx_cancel_job",
];
#[derive(Clone)]
pub struct PlanningRegistry {
    planning: AdaptiveResearch,
    search: SearchSurface,
    saved: Arc<BTreeMap<TenantId, SavedEventRegistry>>,
    staged: Option<Arc<StagedTools>>,
    dossiers: Option<Arc<Bindings>>,
    provisioned_sources: bool,
    stop: watch::Sender<bool>,
    tasks: Arc<Mutex<tokio::task::JoinSet<()>>>,
    closed: Arc<RwLock<bool>>,
    connection_tenant: Option<TenantId>,
    wire: Option<Arc<std::sync::Mutex<crate::opaque::WireState>>>,
}
impl PlanningRegistry {
    pub fn new(planning: AdaptiveResearch, search: SearchSurface) -> Self {
        let (stop, _) = watch::channel(false);
        Self {
            planning,
            search,
            saved: Default::default(),
            staged: None,
            dossiers: None,
            provisioned_sources: false,
            stop,
            tasks: Default::default(),
            closed: Default::default(),
            connection_tenant: None,
            wire: None,
        }
    }
    /// Attach saved workflow stores supplied by the trusted runtime. The tenant
    /// key comes from each store, so configuration cannot alias another owner.
    pub fn with_saved_registries(
        mut self,
        registries: impl IntoIterator<Item = SavedEventRegistry>,
    ) -> crate::Result<Self> {
        let mut saved = BTreeMap::new();
        for registry in registries {
            if saved.insert(registry.tenant().clone(), registry).is_some() {
                return Err("duplicate saved registry for tenant".into());
            }
        }
        self.saved = Arc::new(saved);
        Ok(self)
    }
    pub fn with_staged(mut self, staged: StagedTools) -> Self {
        self.staged = Some(Arc::new(staged));
        self
    }
    pub fn with_dossier_read(mut self, dossier: DossierRead) -> Self {
        self.dossiers = Some(Arc::new(Bindings::ReadOnly(dossier)));
        self
    }
    /// The owner supplies a resolver for the registry's current tenant and
    /// owns research discovery for that partition. Admission writes into the
    /// same store as the source-validating worker.
    pub fn with_dossier_admission(
        mut self,
        mut service: DossierService,
        fallback_tenant: Option<TenantId>,
    ) -> Self {
        service.jobs = Arc::new(self.planning.store().clone());
        self.planning = self.planning.with_tenant_dossier_runner(&service);
        self.dossiers = Some(Arc::new(Bindings::Single {
            tenant: self.planning.store().tenant().clone(),
            dossier: DossierRead::new(service, fallback_tenant),
        }));
        self
    }

    /// The same trusted source bindings authorize artifact-backed research and
    /// scope the sole worker pool's discovery. Dossier tools have their own grant.
    pub fn with_provisioned_sources(
        mut self,
        services: impl IntoIterator<Item = DossierService>,
        expose_dossiers: bool,
    ) -> crate::Result<Self> {
        let mut by_tenant = BTreeMap::new();
        for service in services {
            let tenant = service
                .sources
                .authority
                .current()
                .tenant
                .ok_or("dossier source authority requires a provisioned tenant")?;
            if by_tenant.insert(tenant, service).is_some() {
                return Err("duplicate dossier source authority".into());
            }
        }
        if by_tenant.is_empty() {
            return Err("dossier source authority requires provisioned tenants".into());
        }
        let sources = by_tenant
            .iter()
            .map(|(tenant, service)| (tenant.clone(), service.sources.clone()))
            .collect();
        let validators = by_tenant
            .iter()
            .map(|(tenant, service)| {
                (
                    tenant.clone(),
                    NativeSourceValidator {
                        sources: service.sources.clone(),
                    },
                )
            })
            .collect();
        self.planning = self
            .planning
            .with_provisioned_source_validator(sources, Arc::new(ProvisionedSources(validators)))
            .map_err(|error| format!("invalid research worker settings: {error:?}"))?;
        self.provisioned_sources = true;
        if !expose_dossiers {
            return Ok(self);
        }
        let jobs = Arc::new(self.planning.store().clone());
        self.dossiers = Some(Arc::new(Bindings::Provisioned(
            by_tenant
                .into_iter()
                .map(|(tenant, mut service)| {
                    service.jobs = jobs.clone();
                    (tenant, DossierRead::new(service, None))
                })
                .collect(),
        )));
        Ok(self)
    }

    fn dossier_admission(&self) -> bool {
        self.dossiers.as_deref().is_some_and(Bindings::admission)
    }

    /// Recover durable work on the trusted runtime before accepting requests.
    pub async fn start_dossier_worker(&self) {
        if self.dossier_admission() {
            self.ensure_workers().await;
        }
    }
    /// Start the shared durable pool for an explicitly authorized standalone
    /// research worker. This requires both the research grant and the trusted
    /// provisioned source/discovery authorities installed by the runtime.
    pub async fn start_research_worker(&self) -> crate::Result<()> {
        self.search
            .state()
            .service
            .research_template_scope("web")
            .map_err(|_| "research worker requires MCP_GRANT_RESEARCH=1".to_owned())?;
        if !self.provisioned_sources {
            return Err(
                "research worker requires provisioned source and discovery authorities".into(),
            );
        }
        self.ensure_workers().await;
        Ok(())
    }
    /// Start durable discovery on the trusted owner before accepting requests.
    pub async fn start_staged_worker(&self) {
        if let Some(staged) = &self.staged {
            staged.start(self.stop.subscribe()).await;
        }
    }
    /// A listener polls only its configured, granted saved registries and
    /// limits scheduled dispatch to one tenant's bounded batch at a time.
    pub(crate) fn spawn_saved_scheduler(
        &self,
        shutdown: tokio_util::sync::CancellationToken,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let mut tenants: Vec<_> = self
            .saved
            .values()
            .filter(|saved| saved.schedules_enabled())
            .cloned()
            .map(|saved| (saved, 0))
            .collect();
        if tenants.is_empty() {
            return None;
        }
        let stop = self.stop.clone();
        let mut changes = stop.subscribe();
        Some(tokio::spawn(async move {
            let polling = async {
                loop {
                    for (saved, cursor) in &mut tenants {
                        if *changes.borrow() {
                            return;
                        }
                        *cursor = saved.poll_schedule(*cursor, changes.clone()).await;
                    }
                    tokio::select! {
                        biased;
                        _ = changes.changed() => return,
                        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                    }
                }
            };
            tokio::pin!(polling);
            tokio::select! {
                _ = &mut polling => {}
                _ = shutdown.cancelled() => {
                    stop.send_replace(true);
                    polling.await;
                }
            }
        }))
    }

    pub fn bind_connection(
        mut self,
        wire: Arc<std::sync::Mutex<crate::opaque::WireState>>,
        client: Option<crate::oauth::AuthenticatedClient>,
    ) -> Self {
        self.connection_tenant = client.as_ref().map(|c| c.0.clone());
        self.search = self.search.bind_connection(wire.clone(), client);
        self.wire = Some(wire);
        self
    }
    // Serialized with other starts and registry close. Clones share this one
    // JoinSet; it contains at most one pool supervisor, never one task per job.
    async fn ensure_workers(&self) {
        let mut tasks = self.tasks.lock().await;
        while tasks.try_join_next().is_some() {}
        if tasks.is_empty() && !*self.stop.borrow() {
            let planning = self.planning.clone();
            let stop = self.stop.subscribe();
            tasks.spawn(async move {
                planning.run_workers(stop).await;
            });
        }
    }
    pub async fn close(&self) {
        self.stop.send_replace(true);
        let mut closed = self.closed.write().await;
        *closed = true;
        drop(closed);
        let mut tasks = self.tasks.lock().await;
        while tasks.join_next().await.is_some() {}
        drop(tasks);
        if let Some(staged) = &self.staged {
            staged.wait().await;
        }
        for saved in self.saved.values() {
            saved.close().await;
        }
    }
    pub fn descriptors() -> serde_json::Value {
        Self::with_planning_descriptors(SearchSurface::descriptors())
    }
    fn runtime_descriptors(&self) -> serde_json::Value {
        let mut descriptors = Self::with_planning_descriptors(self.search.runtime_descriptors());
        let tools = descriptors["tools"].as_array_mut().expect("planning tools");
        if !self.saved.is_empty() {
            tools.extend(
                SavedEventRegistry::descriptors()
                    .as_array()
                    .expect("saved tools")
                    .iter()
                    .cloned(),
            );
        }
        if self.staged.is_some() {
            tools.extend(staged_tools::descriptors());
        }
        if self.dossiers.is_some() {
            tools.push(dossier_read::descriptor(dossier_read::TOOL_NAME));
        }
        if self.dossier_admission() {
            tools.push(dossier_read::descriptor(dossier_read::START_TOOL_NAME));
        }
        descriptors
    }
    fn with_planning_descriptors(mut catalog: serde_json::Value) -> serde_json::Value {
        let source: serde_json::Value = serde_json::from_str(include_str!(
            "../../../docs/rust-rewrite/w03/source-observation-001.json"
        ))
        .expect("source-bound W03 descriptors");
        let tools = catalog["tools"].as_array_mut().expect("T06 tools");
        tools.extend(
            source["tools"]
                .as_array()
                .expect("W03 tools")
                .iter()
                .cloned(),
        );
        catalog
    }
    pub fn catalogs() -> Arc<crate::opaque::Catalogs> {
        Self::with_planning_catalogs(SearchSurface::catalogs(), Self::descriptors(), &[], false)
    }
    /// The transport must use the catalog for the same registry it dispatches.
    pub fn runtime_catalogs(&self) -> Arc<crate::opaque::Catalogs> {
        let mut extensions = Vec::new();
        if self.staged.is_some() {
            extensions.extend(staged_tools::TOOL_NAMES);
        }
        if self.dossiers.is_some() {
            extensions.push(dossier_read::TOOL_NAME);
        }
        if self.dossier_admission() {
            extensions.push(dossier_read::START_TOOL_NAME);
        }
        Self::with_planning_catalogs(
            self.search.runtime_catalogs(),
            self.runtime_descriptors(),
            &extensions,
            !self.saved.is_empty(),
        )
    }
    fn with_planning_catalogs(
        search_catalogs: Arc<crate::opaque::Catalogs>,
        descriptors: serde_json::Value,
        extension_names: &[&str],
        include_saved: bool,
    ) -> Arc<crate::opaque::Catalogs> {
        let mut catalog = search_catalogs.as_ref().clone();
        catalog.insert(
            "tools/list".into(),
            serde_json::value::to_raw_value(&serde_json::json!({"tools":descriptors["tools"]}))
                .expect("tool catalog"),
        );
        for key in ["ssx/native-tools", "ssx/native-raw-arguments"] {
            let mut names: Vec<String> =
                serde_json::from_str(catalog[key].get()).expect("search tool names");
            names.extend(
                TOOL_NAMES
                    .into_iter()
                    .chain(extension_names.iter().copied())
                    .map(str::to_owned),
            );
            if include_saved {
                let saved_names = if key == "ssx/native-tools" {
                    saved_events::TOOL_NAMES.as_slice()
                } else {
                    saved_events::CONTROL_TOOLS.as_slice()
                };
                names.extend(saved_names.iter().map(|name| (*name).to_owned()));
            }
            catalog.insert(
                key.into(),
                serde_json::value::to_raw_value(&names).expect("planning tool names"),
            );
        }
        Arc::new(catalog)
    }
    /// Trusted composition supplies tenant; no wire argument selects authority.
    pub async fn execute(
        &self,
        name: &str,
        args: Value,
        tenant: TenantId,
    ) -> Result<Value, ErrorData> {
        self.execute_with_stop(name, args, tenant, self.stop.subscribe())
            .await
    }
    async fn execute_with_stop(
        &self,
        name: &str,
        args: Value,
        tenant: TenantId,
        stop: watch::Receiver<bool>,
    ) -> Result<Value, ErrorData> {
        let admission = self.closed.read().await;
        if *admission || *self.stop.borrow() {
            return Err(ErrorData::internal_error("planning registry closed", None));
        }
        if self
            .dossiers
            .as_ref()
            .is_some_and(|dossiers| !dossiers.authorizes_research(&tenant))
        {
            let error = ssx_application::composition::Error::new(
                "source_policy_denied",
                "current registry does not authorize this tenant",
            );
            return Ok(error.value());
        }
        validate(name, &args)?;
        let result = match name {
            "slopsearx_plan_research" => self.planning.preview_initial(&args, false).await,
            "slopsearx_plan_query_variants" => self.planning.preview_initial(&args, true).await,
            "slopsearx_plan_research_followup" => {
                self.planning.preview_followup(tenant, &args).await
            }
            "slopsearx_start_research" => match self.planning.admit_with_stop(tenant.clone(), &args, stop.clone()).await {
                Ok((job,created)) => {
                    let mut output = job_summary(&job);
                    output["note"]=ssx_json::json!(if created{"job queued; cancellation stops owned work and preserves completed evidence"}else{"returned existing job for idempotency_key"});
                    // Successful replay can recover durable queued work after restart.
                    // Admission and its existing output/error contract stay ahead of workers.
                    self.ensure_workers().await;
                    Ok(output)
                }
                Err(e) => Err(e),
            },
            "slopsearx_get_job" => self.planning.get_job(tenant,args["job_id"].as_str().unwrap()).await.map(|j|{let mut value=job_summary(&j);value["created_at"]=ssx_json::json!(ssx_infra::research_planning::iso_timestamp(j.created_at.get()));value["note"]=ssx_json::json!("completed queries are immutable; their cursors remain readable");value}),
            "slopsearx_extend_research" => {
                let before=self.planning.load(tenant.clone(),args["job_id"].as_str().unwrap()).await;
                let replay=before.as_ref().is_ok_and(|j|args["continuation_key"].as_str().is_some_and(|key|j.queries.iter().any(|q|q.continuation_key.as_deref()==Some(key))));
                match self.planning.extend(tenant,&args,stop.clone()).await {
                    Ok(job) if !replay && job.state=="cancelled"=>Ok(ssx_json::json!({"job_id":job.job_id,"state":"cancelled","note":"the job had a pending cancellation request; the follow-up query was cancelled, not executed"})),
                    Ok(job) if !replay && job.state=="expired"=>Ok(ssx_json::json!({"job_id":job.job_id,"state":"expired","note":"job deadline had already passed; the follow-up query was not appended or executed"})),
                    Ok(job)=>{let mut value=job_summary(&job);value["note"]=ssx_json::json!(if replay{"returned the current status of the previously accepted continuation"}else{"follow-up query appended and executed; prior completed evidence was preserved"});Ok(value)},
                    Err(e) if e.code=="job_busy"=>Ok(ssx_json::json!({"job_id":args["job_id"],"state":"running","note":"job is still running under a live worker; follow-up query was not appended or executed"})),
                    Err(e)=>Err(e),
                }
            },
            "slopsearx_update_research" => self
                .planning
                .update(tenant, &args)
                .await
                .map(|j| job_summary(&j)),
            "slopsearx_retry_research"=>self.planning.retry_public(tenant,args["job_id"].as_str().unwrap(),stop).await,
            "slopsearx_cancel_job"=>self.planning.cancel(tenant,args["job_id"].as_str().unwrap()).await.map(|j|ssx_json::json!({"job_id":j.job_id,"state":j.state,"note":if ["succeeded","partial","failed","expired"].contains(&j.state.as_str()){"job already finished; completed evidence remains readable"}else{"cancellation requested; completed evidence is preserved and owned work is stopped"}})),
            _ => return Err(ErrorData::invalid_params("unknown planning tool", None)),
        };
        Ok(result.unwrap_or_else(|e| e.value()))
    }
}
fn validate(name: &str, args: &Value) -> Result<(), ErrorData> {
    let tools = PlanningRegistry::descriptors();
    let descriptor = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"].as_str() == Some(name))
        .ok_or_else(|| ErrorData::invalid_params("unknown planning tool", None))?;
    let object = args
        .as_object()
        .ok_or_else(|| ErrorData::invalid_params("arguments must be an object", None))?;
    let properties = descriptor["inputSchema"]["properties"].as_object().unwrap();
    if let Some(required) = descriptor["inputSchema"]["required"].as_array() {
        for key in required {
            if !object.contains_key(key.as_str().unwrap()) {
                return Err(ErrorData::invalid_params(
                    "missing required tool argument",
                    None,
                ));
            }
        }
    }
    for (key, v) in object {
        let Some(schema) = properties.get(key.as_str()) else {
            if descriptor["inputSchema"]["additionalProperties"].as_bool() == Some(false) {
                return Err(ErrorData::invalid_params(
                    format!("undeclared tool argument: {key}"),
                    None,
                ));
            }
            continue;
        };
        if !schema_accepts(schema, v) {
            return Err(ErrorData::invalid_params(
                format!("invalid argument type: {key}"),
                None,
            ));
        }
    }
    Ok(())
}
fn schema_accepts(schema: &serde_json::Value, value: &Value) -> bool {
    if let Some(variants) = schema["anyOf"].as_array() {
        return variants.iter().any(|s| schema_accepts(s, value));
    }
    let kind = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Number(n) => {
            if n.is_f64() {
                "number"
            } else {
                "integer"
            }
        }
    };
    if let Some(t) = schema["type"].as_str()
        && t != kind
        && !(t == "number" && kind == "integer")
    {
        return false;
    }
    if let Some(items) = schema.get("items")
        && let Some(array) = value.as_array()
        && array.iter().any(|v| !schema_accepts(items, v))
    {
        return false;
    }
    if let Some(additional) = schema.get("additionalProperties").filter(|s| s.is_object())
        && let Some(object) = value.as_object()
        && object.values().any(|v| !schema_accepts(additional, v))
    {
        return false;
    }
    true
}
fn parsed<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, ErrorData> {
    serde_json::from_value(value).map_err(|e| ErrorData::internal_error(e.to_string(), None))
}
impl ServerHandler for PlanningRegistry {
    fn get_info(&self) -> ServerConfig {
        self.search.get_info()
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        parsed(serde_json::json!({"tools":self.runtime_descriptors()["tools"]}))
    }
    async fn list_resources(
        &self,
        r: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        self.search.list_resources(r, ctx).await
    }
    async fn list_resource_templates(
        &self,
        r: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        self.search.list_resource_templates(r, ctx).await
    }
    async fn list_prompts(
        &self,
        r: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        self.search.list_prompts(r, ctx).await
    }
    async fn read_resource(
        &self,
        r: ReadResourceRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.search.read_resource(r, ctx).await
    }
    async fn get_prompt(
        &self,
        r: GetPromptRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        self.search.get_prompt(r, ctx).await
    }
    async fn call_tool(
        &self,
        mut r: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = r.name.clone();
        let name = name.as_ref();
        let staged = self
            .staged
            .as_ref()
            .filter(|_| staged_tools::TOOL_NAMES.contains(&name));
        let dossier = self.dossiers.as_ref().and_then(|bindings| {
            let operation = match name {
                dossier_read::TOOL_NAME => Operation::Read,
                dossier_read::START_TOOL_NAME if bindings.admission() => Operation::Admit {
                    default_deadline_seconds: self.planning.default_deadline_seconds(),
                },
                _ => return None,
            };
            Some((bindings, operation))
        });
        let saved_tool = !self.saved.is_empty() && saved_events::TOOL_NAMES.contains(&name);
        if !saved_tool && staged.is_none() && dossier.is_none() && !TOOL_NAMES.contains(&name) {
            return self.search.call_tool(r, ctx).await;
        }
        let parts = ctx.extensions.get::<axum::http::request::Parts>();
        let tenant = parts
            .and_then(|p| p.extensions.get::<crate::oauth::AuthenticatedClient>())
            .map(|c| c.0.clone())
            .or_else(|| self.connection_tenant.clone());
        let raw = parts
            .and_then(|p| p.extensions.get::<crate::opaque::OriginalRequest>())
            .map(|r| r.json().to_owned())
            .or_else(|| {
                self.wire
                    .as_ref()
                    .and_then(|w| w.lock().unwrap().original_request(&ctx.id).ok().flatten())
            });
        let args = if saved_tool {
            None
        } else if let Some(raw) = raw.as_deref() {
            let request: Value = ssx_json::from_str(raw)
                .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?;
            Some(request["params"]["arguments"].clone())
        } else {
            Some(
                ssx_json::to_value(r.arguments.take().unwrap_or_default())
                    .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?,
            )
        };
        let (cancel, stop) = watch::channel(false);
        let mut global = self.stop.subscribe();
        let task = async {
            if saved_tool {
                let admission = self.closed.read().await;
                if *admission || *self.stop.borrow() {
                    return Err(ErrorData::internal_error("planning registry closed", None));
                }
                let registry = tenant
                    .as_ref()
                    .and_then(|tenant| self.saved.get(tenant))
                    .ok_or_else(saved_events::unavailable_tenant)?;
                return registry.invoke_wire(r, raw.as_deref()).await;
            }
            let args = args.expect("parsed planning tool arguments");
            if let Some(staged) = staged {
                let admission = self.closed.read().await;
                if *admission || *self.stop.borrow() {
                    return Err(ErrorData::internal_error("planning registry closed", None));
                }
                let tenant = tenant.as_ref().or(staged.fallback_tenant.as_ref());
                staged
                    .execute(name, args, tenant, self.stop.subscribe())
                    .await
            } else if let Some((dossier, operation)) = dossier {
                let admission = self.closed.read().await;
                if *admission || *self.stop.borrow() {
                    return Err(ErrorData::internal_error("planning registry closed", None));
                }
                let admission = matches!(operation, Operation::Admit { .. });
                let value = dossier
                    .execute(operation, &args, tenant.as_ref(), stop)
                    .await;
                if admission && value.get("error").is_none() {
                    // A successful replay must also recover queued durable work.
                    self.ensure_workers().await;
                }
                Ok(value)
            } else {
                let tenant = tenant.unwrap_or_else(|| TenantId::new("default").unwrap());
                self.execute_with_stop(name, args, tenant, stop).await
            }
        };
        tokio::pin!(task);
        let result = tokio::select! {result=&mut task=>result,_=ctx.ct.cancelled()=>{cancel.send_replace(true);let _=task.await;Err(ErrorData::internal_error("cancelled",None))},_=global.changed()=>{cancel.send_replace(true);let _=task.await;Err(ErrorData::internal_error("registry closing",None))}};
        if let Some(w) = &self.wire {
            w.lock()
                .unwrap()
                .native_handler_complete(&ctx.id)
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        }
        let result = match result {
            Ok(value) => value,
            Err(e) if saved_tool => return Err(e),
            Err(e) => return parsed::<CallToolResult>(
                serde_json::json!({"content":[{"type":"text","text":e.message}],"isError":true}),
            )
            .map(Into::into),
        };
        let text = ssx_json::to_string(&result)
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        parsed::<CallToolResult>(serde_json::json!({"content":[{"type":"text","text":text}],"structuredContent":{},"isError":false,"_meta":{"ssx/native-structured-text":true}})).map(Into::into)
    }
}
