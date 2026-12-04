//! Read-only MCP binding for retained dependency dossiers.
use ssx_application::{composition::Error, receipts::Cancellation};
use ssx_domain::{JobId, TenantId};
use ssx_infra::dependency_dossier::DossierService;
use ssx_json::Value;
use tokio::sync::watch;

pub(crate) const TOOL_NAME: &str = "slopsearx_get_dependency_dossier";

pub(crate) fn descriptor() -> serde_json::Value {
    let source: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/python-sse.json"))
            .expect("frozen dossier tool descriptor");
    source["observations"]["public_tools"]
        .as_array()
        .expect("frozen public tool catalog")
        .iter()
        .find(|entry| entry["name"].as_str() == Some(TOOL_NAME))
        .expect("frozen dossier read tool")
        .clone()
}

pub struct DossierRead {
    service: DossierService,
    pub(crate) fallback_tenant: Option<TenantId>,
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
        args: &Value,
        tenant: Option<&TenantId>,
        mut stop: watch::Receiver<bool>,
    ) -> Value {
        let cancellation = Cancellation::default();
        if *stop.borrow() {
            cancellation.cancel();
        }
        let read = self.read(args, tenant, &cancellation);
        tokio::pin!(read);
        let result = tokio::select! {
            result = &mut read => result,
            _ = stop.changed() => {
                cancellation.cancel();
                read.await
            }
        };
        result.unwrap_or_else(|error| error.value())
    }

    async fn read(
        &self,
        args: &Value,
        tenant: Option<&TenantId>,
        cancellation: &Cancellation,
    ) -> Result<Value, Error> {
        let tenant = tenant.ok_or_else(|| {
            Error::new(
                "tool_disabled",
                "dependency dossier requires a trusted tenant",
            )
        })?;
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
