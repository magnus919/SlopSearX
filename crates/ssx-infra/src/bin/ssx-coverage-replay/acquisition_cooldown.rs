//! Stage-local cooldown authority for observed acquisition HTTP 429 responses.
use serde::Serialize;
use ssx_application::{PortFuture, rate::RateStore};
use ssx_domain::rate::{EngineKey, QuotaReceipt, RateFailure, SharedCooldown};
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Default)]
pub(super) struct StageCooldown {
    observed: Mutex<BTreeMap<String, ObservedRateLimit>>,
}

#[derive(Clone, Serialize)]
pub(super) struct ObservedRateLimit {
    engine: String,
    operation_id: String,
    request_sequence: Option<usize>,
    observed_status: u16,
}

impl StageCooldown {
    pub(super) fn record(&self, engine: &str, operation: &str, sequence: Option<usize>) {
        self.observed
            .lock()
            .expect("acquisition cooldown mutex")
            .entry(engine.to_owned())
            .or_insert_with(|| ObservedRateLimit {
                engine: engine.to_owned(),
                operation_id: operation.to_owned(),
                request_sequence: sequence,
                observed_status: 429,
            });
    }

    pub(super) fn prior_observations(&self, engines: &[String]) -> Vec<ObservedRateLimit> {
        self.observed
            .lock()
            .expect("acquisition cooldown mutex")
            .values()
            .filter(|observation| engines.contains(&observation.engine))
            .cloned()
            .collect()
    }
}

impl RateStore for StageCooldown {
    fn acquire<'a>(
        &'a self,
        _engine: &'a EngineKey,
        _cost: u64,
    ) -> PortFuture<'a, Result<QuotaReceipt, RateFailure>> {
        Box::pin(async { Err(RateFailure::InvalidInput) })
    }

    fn cooldown<'a>(
        &'a self,
        engine: &'a EngineKey,
    ) -> PortFuture<'a, Result<SharedCooldown, RateFailure>> {
        Box::pin(async move {
            let observed = self.observed.lock().expect("acquisition cooldown mutex");
            Ok(if observed.contains_key(engine.as_str()) {
                SharedCooldown::Active { seconds: 1 }
            } else {
                SharedCooldown::Missing
            })
        })
    }

    fn publish_cooldown<'a>(
        &'a self,
        _engine: &'a EngineKey,
        _seconds: f64,
    ) -> PortFuture<'a, Result<u64, RateFailure>> {
        // Physical response observations are the only authority for this stage.
        Box::pin(async { Err(RateFailure::InvalidInput) })
    }

    fn warmup(&self) -> PortFuture<'_, Result<(), RateFailure>> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> PortFuture<'_, ()> {
        Box::pin(async {})
    }
}
