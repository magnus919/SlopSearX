//! Native MCP bindings for retained dependency dossiers.
use ssx_application::{composition::Error, receipts::Cancellation};
use ssx_domain::{ArtifactRef, JobId, TenantId, WallClockTimestamp, research::ResearchJob};
use ssx_infra::{
    dependency_dossier::{DossierService, Input, NativeSourceValidator},
    research_planning::resolve_deadline_at,
    research_runner::SourceValidator,
};
use ssx_json::Value;
use std::collections::BTreeMap;
use tokio::sync::watch;

pub(crate) const TOOL_NAME: &str = "slopsearx_get_dependency_dossier";
pub(crate) const START_TOOL_NAME: &str = "slopsearx_start_dependency_dossier";

pub(crate) enum Operation {
    Read,
    Admit { default_deadline_seconds: u64 },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AdmissionArguments {
    ecosystem: String,
    package: String,
    version: Option<String>,
    repository: Option<String>,
    deadline: Option<String>,
    idempotency_key: Option<String>,
    source: Option<Value>,
}

pub(crate) fn descriptor(name: &str) -> serde_json::Value {
    let source: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/python-sse.json"))
            .expect("frozen dossier tool descriptor");
    source["observations"]["public_tools"]
        .as_array()
        .expect("frozen public tool catalog")
        .iter()
        .find(|entry| entry["name"].as_str() == Some(name))
        .expect("frozen dossier tool")
        .clone()
}

pub(crate) struct ProvisionedSources(pub BTreeMap<TenantId, NativeSourceValidator>);

impl SourceValidator for ProvisionedSources {
    fn validate<'a>(
        &'a self,
        tenant: &'a TenantId,
        job: &'a ResearchJob,
    ) -> ssx_application::PortFuture<'a, Result<(), Error>> {
        Box::pin(async move {
            let validator = self.0.get(tenant).ok_or_else(|| {
                Error::new(
                    "source_policy_denied",
                    "tenant has no provisioned source authority",
                )
            })?;
            validator.validate(tenant, job).await
        })
    }
}

pub(crate) enum Bindings {
    ReadOnly(DossierRead),
    Single {
        tenant: TenantId,
        dossier: DossierRead,
    },
    Provisioned(BTreeMap<TenantId, DossierRead>),
}

impl Bindings {
    pub(crate) fn admission(&self) -> bool {
        !matches!(self, Self::ReadOnly(_))
    }

    pub(crate) fn authorizes_research(&self, tenant: &TenantId) -> bool {
        match self {
            Self::ReadOnly(_) => true,
            Self::Single { tenant: owner, .. } => tenant == owner,
            Self::Provisioned(tenants) => tenants.contains_key(tenant),
        }
    }

    pub(crate) async fn execute(
        &self,
        operation: Operation,
        args: &Value,
        requested: Option<&TenantId>,
        stop: watch::Receiver<bool>,
    ) -> Value {
        let binding = match self {
            Self::ReadOnly(dossier) | Self::Single { dossier, .. } => requested
                .or(dossier.fallback_tenant.as_ref())
                .map(|tenant| (dossier, tenant)),
            Self::Provisioned(tenants) => {
                requested.and_then(|tenant| tenants.get(tenant).map(|dossier| (dossier, tenant)))
            }
        };
        let Some((dossier, tenant)) = binding.filter(|(_, tenant)| {
            !matches!(operation, Operation::Admit { .. }) || self.authorizes_research(tenant)
        }) else {
            return Error::new(
                "tool_disabled",
                "dependency dossier requires a trusted tenant",
            )
            .value();
        };
        dossier.execute(operation, args, tenant, stop).await
    }
}

pub struct DossierRead {
    service: DossierService,
    fallback_tenant: Option<TenantId>,
}

impl DossierRead {
    /// A fallback tenant is for a transport explicitly bound by its owner.
    /// The dossier service checks current authority even for that tenant.
    pub fn new(service: DossierService, fallback_tenant: Option<TenantId>) -> Self {
        Self {
            service,
            fallback_tenant,
        }
    }

    pub(crate) async fn execute(
        &self,
        operation: Operation,
        args: &Value,
        tenant: &TenantId,
        mut stop: watch::Receiver<bool>,
    ) -> Value {
        let cancellation = Cancellation::default();
        if *stop.borrow() {
            cancellation.cancel();
        }
        let call = async {
            match operation {
                Operation::Read => self.read(args, tenant, &cancellation).await,
                Operation::Admit {
                    default_deadline_seconds,
                } => {
                    self.admit(args, tenant, default_deadline_seconds, &cancellation)
                        .await
                }
            }
        };
        tokio::pin!(call);
        let result = tokio::select! {
            result = &mut call => result,
            _ = stop.changed() => {
                cancellation.cancel();
                call.await
            }
        };
        result.unwrap_or_else(|error| error.value())
    }

    async fn admit(
        &self,
        args: &Value,
        tenant: &TenantId,
        default_deadline_seconds: u64,
        cancellation: &Cancellation,
    ) -> Result<Value, Error> {
        let input: AdmissionArguments = ssx_json::from_value(args.clone())
            .map_err(|error| Error::new("invalid_input", error.to_string()))?;
        let deadline = WallClockTimestamp::new(
            resolve_deadline_at(
                args.get("deadline"),
                self.service.clock.now().seconds(),
                default_deadline_seconds,
            )
            .map_err(|error| Error::new("invalid_input", error.message))?,
        )
        .map_err(|error| Error::new("invalid_input", error.to_string()))?;
        let source = input
            .source
            .as_ref()
            .map(ArtifactRef::from_value)
            .transpose()
            .map_err(|error| Error::new("source_malformed", error.to_string()))?;
        self.service
            .start(
                tenant,
                Input {
                    ecosystem: &input.ecosystem,
                    package: &input.package,
                    version: input.version.as_deref(),
                    repository: input.repository.as_deref(),
                    requested_deadline: input.deadline.as_deref(),
                    deadline,
                    idempotency_key: input.idempotency_key.as_deref(),
                    source: source.as_ref(),
                },
                cancellation,
            )
            .await
    }

    async fn read(
        &self,
        args: &Value,
        tenant: &TenantId,
        cancellation: &Cancellation,
    ) -> Result<Value, Error> {
        let object = args
            .as_object()
            .ok_or_else(|| Error::new("invalid_input", "arguments must be an object"))?;
        if object
            .keys()
            .any(|key| key != "job_id" && key != "max_results")
        {
            return Err(Error::new(
                "invalid_input",
                "undeclared dossier read argument",
            ));
        }
        let job = args["job_id"]
            .as_str()
            .and_then(|id| JobId::new(id).ok())
            .ok_or_else(|| Error::new("invalid_job_id", "unknown dependency dossier"))?;
        let max_results = match args.get("max_results") {
            None | Some(Value::Null) => None,
            Some(Value::Number(number))
                if number.as_str().bytes().all(|digit| digit.is_ascii_digit())
                    && number.as_str() != "0" =>
            {
                Some(number.as_str().parse::<usize>().unwrap_or(usize::MAX))
            }
            Some(_) => {
                return Err(Error::new(
                    "invalid_input",
                    "max_results must be a positive integer",
                ));
            }
        };
        self.service
            .get(
                tenant,
                &job,
                max_results,
                &|result, id| crate::projection::wire_result_card(result, Some(id), false),
                cancellation,
            )
            .await
    }
}
