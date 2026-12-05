//! Native MCP bindings for the durable staged-search service.
use rmcp::ErrorData;
use ssx_application::staged::{self, Error, Input};
use ssx_domain::{StagedSearchId, TenantId};
use ssx_infra::{
    staged_runner::StagedRunner,
    staged_service::{Service, Submission, View},
};
use ssx_json::Value;
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, watch},
    task::JoinSet,
};

pub(crate) const TOOL_NAMES: [&str; 4] = [
    "slopsearx_preview_staged_search",
    "slopsearx_search_staged",
    "slopsearx_get_staged_search",
    "slopsearx_retry_staged_search",
];

pub(crate) fn descriptors() -> Vec<serde_json::Value> {
    let source: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/python-sse.json"))
            .expect("staged tool source fixture");
    source["observations"]["public_tools"]
        .as_array()
        .expect("frozen public tool catalog")
        .iter()
        .filter(|row| {
            row["name"]
                .as_str()
                .is_some_and(|name| TOOL_NAMES.contains(&name))
        })
        .cloned()
        .collect()
}

/// The trusted owner supplies the service and runner for the same backend and
/// policy generation. The optional fallback is for explicitly bound transports.
pub struct StagedTools {
    service: Service,
    runner: StagedRunner,
    poll_interval: Duration,
    max_results: u64,
    discovery_tenants: Option<Arc<BTreeSet<TenantId>>>,
    pub(crate) fallback_tenant: Option<TenantId>,
    worker: Mutex<JoinSet<()>>,
}

impl StagedTools {
    pub fn new(
        service: Service,
        runner: StagedRunner,
        poll_interval: Duration,
        max_results: u64,
        fallback_tenant: Option<TenantId>,
    ) -> Result<Self, &'static str> {
        if max_results == 0
            || poll_interval.is_zero()
            || tokio::time::Instant::now()
                .checked_add(poll_interval)
                .is_none()
        {
            return Err("invalid staged MCP result bound or polling interval");
        }
        Ok(Self {
            service,
            runner,
            poll_interval,
            max_results,
            discovery_tenants: None,
            fallback_tenant,
            worker: Mutex::new(JoinSet::new()),
        })
    }

    /// Limit background recovery to the resource owner's configured tenants.
    pub fn with_discovery_tenants(mut self, tenants: BTreeSet<TenantId>) -> Self {
        self.discovery_tenants = Some(Arc::new(tenants));
        self
    }

    pub(crate) async fn start(&self, stop: watch::Receiver<bool>) {
        let mut worker = self.worker.lock().await;
        while worker.try_join_next().is_some() {}
        if worker.is_empty() && !*stop.borrow() && self.service.limits.granted {
            let runner = self.runner.clone();
            let poll_interval = self.poll_interval;
            let tenants = self.discovery_tenants.clone();
            worker.spawn(async move {
                let _ = match tenants {
                    Some(tenants) => runner.run_for_tenants(&tenants, poll_interval, stop).await,
                    None => runner.run(poll_interval, stop).await,
                };
            });
        }
    }

    pub(crate) async fn wait(&self) {
        let mut worker = self.worker.lock().await;
        while worker.join_next().await.is_some() {}
    }

    pub(crate) async fn execute(
        &self,
        name: &str,
        arguments: Value,
        tenant: Option<&TenantId>,
        stop: watch::Receiver<bool>,
    ) -> Result<Value, ErrorData> {
        Ok(self
            .invoke(name, &arguments, tenant, stop)
            .await
            .unwrap_or_else(|error| error.value()))
    }

    async fn invoke(
        &self,
        name: &str,
        args: &Value,
        tenant: Option<&TenantId>,
        stop: watch::Receiver<bool>,
    ) -> Result<Value, Error> {
        if !self.service.limits.granted {
            return Err(staged::disabled());
        }
        if !args.is_object() {
            return Err(Error::new(
                "invalid_input",
                "",
                "arguments must be an object",
            ));
        }
        if name == "slopsearx_preview_staged_search" {
            return self.service.preview(&Input {
                query: args["query"]
                    .as_str()
                    .ok_or_else(|| Error::new("invalid_input", "query", "query is required"))?
                    .into(),
                objectives: args["objectives"].clone(),
                initial_scope: args["initial_scope"].clone(),
                fallback_scope: optional(args, "fallback_scope").cloned(),
                allow_scope_expansion: allow_expansion(args)?,
                filters: optional(args, "filters").cloned(),
            });
        }
        let tenant = tenant.ok_or_else(|| {
            Error::new(
                "tool_disabled",
                "",
                "staged search requires a trusted tenant",
            )
        })?;
        let (record, view) = match name {
            "slopsearx_search_staged" => {
                // Validate the response view before submitting a durable write.
                let view = self.view(args)?;
                let query = optional(args, "query")
                    .map(|value| {
                        value.as_str().map(str::to_owned).ok_or_else(|| {
                            Error::new("invalid_input", "query", "query must be a string")
                        })
                    })
                    .transpose()?;
                let record = self
                    .service
                    .submit(
                        tenant,
                        &Submission {
                            query,
                            objectives: args["objectives"].clone(),
                            initial_scope: args["initial_scope"].clone(),
                            fallback_scope: optional(args, "fallback_scope").cloned(),
                            allow_scope_expansion: allow_expansion(args)?,
                            filters: optional(args, "filters").cloned(),
                            idempotency_key: args["idempotency_key"]
                                .as_str()
                                .unwrap_or_default()
                                .into(),
                            source: optional(args, "source").cloned(),
                        },
                    )
                    .await?;
                self.start(stop).await;
                (record, view)
            }
            "slopsearx_get_staged_search" => (
                self.service.get(tenant, &operation_id(args)?).await?,
                self.view(args)?,
            ),
            "slopsearx_retry_staged_search" => {
                let record = self
                    .service
                    .retry(
                        tenant,
                        &operation_id(args)?,
                        args["retry_key"].as_str().unwrap_or_default(),
                    )
                    .await?;
                self.start(stop).await;
                (record, View::parse(None, None, self.max_results)?)
            }
            _ => return Err(Error::new("invalid_input", "", "unknown staged tool")),
        };
        self.service
            .render(&record, &view, |result, id, payload| {
                crate::projection::wire_result_card(result, Some(&id.to_string()), payload)
            })
            .await
    }

    fn view(&self, args: &Value) -> Result<View, Error> {
        View::parse(
            optional(args, "include"),
            optional(args, "max_results"),
            self.max_results,
        )
    }
}

fn optional<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|value| !value.is_null())
}

fn allow_expansion(args: &Value) -> Result<bool, Error> {
    match args.get("allow_scope_expansion") {
        None => Ok(false),
        Some(Value::Bool(allowed)) => Ok(*allowed),
        Some(_) => Err(Error::new(
            "invalid_input",
            "allow_scope_expansion",
            "allow_scope_expansion must be a boolean",
        )),
    }
}

fn operation_id(args: &Value) -> Result<StagedSearchId, Error> {
    args["operation_id"]
        .as_str()
        .and_then(|id| StagedSearchId::new(id).ok())
        .ok_or_else(|| Error::new("invalid_operation_id", "", "unknown staged operation"))
}
