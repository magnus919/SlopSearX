//! The first W10 workflow family. Reads and controls retained definitions only.
use crate::{
    saved_events::{EventPrincipal, EventPublisher, EventService, SavedBrowserControl},
    valkey::{
        Failure, Valkey,
        saved::{Error, SavedStore},
    },
};
use ssx_application::{
    PortFuture,
    browser_identity::{BrowserMutation, BrowserSavedSearch, BrowserWorkflow, BrowserWorkflowPage},
    policy::PolicyService,
    saved::{SavedLimits, SavedPolicy},
};
use ssx_domain::{
    SavedSearchId, TenantId,
    browser_identity::{BrowserContext, BrowserError},
    saved::SavedDefinition,
};
use std::{collections::BTreeMap, sync::Arc};

pub struct SavedBrowserWorkflows {
    store: Arc<Valkey>,
    search_policy: PolicyService,
    auth_configured: BTreeMap<String, bool>,
    publisher: EventPublisher,
    limits: SavedLimits,
}

impl SavedBrowserWorkflows {
    pub fn new(
        store: Arc<Valkey>,
        search_policy: PolicyService,
        auth_configured: BTreeMap<String, bool>,
        publisher: EventPublisher,
    ) -> Self {
        Self {
            store,
            search_policy,
            auth_configured,
            publisher,
            limits: SavedLimits::default(),
        }
    }

    fn saved_granted(&self) -> bool {
        self.search_policy.policy.grants.contains("saved_searches")
    }

    fn visible(&self, row: &SavedDefinition) -> bool {
        self.saved_granted()
            && !matches!(row.search_id.as_str(), "." | "..")
            && self
                .search_policy
                .retained_engine_rejection(&row.engines, "engines")
                .is_ok()
    }
}

fn projection(row: SavedDefinition) -> BrowserSavedSearch {
    BrowserSavedSearch {
        id: row.search_id,
        query: row.query,
        revision: row.revision,
        paused: row.paused,
    }
}

fn browser_error(error: Error) -> BrowserError {
    match error {
        Error::Missing => BrowserError::Missing,
        Error::Conflict => BrowserError::Conflict,
        Error::Store(Failure::CompletionUnknown | Failure::ScriptErrorMayHaveWritten) => {
            BrowserError::CompletionUnknown
        }
        Error::Invalid(_) | Error::Malformed => BrowserError::Missing,
        _ => BrowserError::Unavailable,
    }
}

impl BrowserWorkflow for SavedBrowserWorkflows {
    fn read<'a>(
        &'a self,
        context: &'a BrowserContext,
        kind: Option<&'a str>,
        id: Option<&'a str>,
    ) -> PortFuture<'a, Result<BrowserWorkflowPage, BrowserError>> {
        Box::pin(async move {
            let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
            let store = SavedStore::new(self.store.clone(), tenant);
            match (kind, id) {
                (None, None) if !self.saved_granted() => {
                    Ok(BrowserWorkflowPage::SavedSearches(vec![]))
                }
                (None, None) => {
                    let rows = store.list_recent(None, 20).await.map_err(browser_error)?;
                    Ok(BrowserWorkflowPage::SavedSearches(
                        rows.into_iter()
                            .filter(|row| self.visible(row))
                            .map(projection)
                            .collect(),
                    ))
                }
                (Some("saved_search"), Some(id)) => {
                    if matches!(id, "." | "..") {
                        return Err(BrowserError::Missing);
                    }
                    let id = SavedSearchId::new(id).map_err(|_| BrowserError::Missing)?;
                    let row = store
                        .load(&id)
                        .await
                        .map_err(browser_error)?
                        .filter(|row| self.visible(row))
                        .ok_or(BrowserError::Missing)?;
                    Ok(BrowserWorkflowPage::SavedSearch(projection(row)))
                }
                _ => Err(BrowserError::Missing),
            }
        })
    }

    fn mutate<'a>(
        &'a self,
        context: &'a BrowserContext,
        command: BrowserMutation<'a>,
    ) -> PortFuture<'a, Result<(), BrowserError>> {
        Box::pin(async move {
            let paused = match (command.kind, command.action) {
                ("saved_search", "pause") => true,
                ("saved_search", "resume") => false,
                _ => return Err(BrowserError::Missing),
            };
            if !context.grants.contains("workflow.saved.control")
                || matches!(command.id, "." | "..")
            {
                return Err(BrowserError::Missing);
            }
            let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
            let principal = EventPrincipal::new(tenant.clone(), context.principal_id.clone())
                .map_err(|_| BrowserError::Missing)?;
            let id = SavedSearchId::new(command.id).map_err(|_| BrowserError::Missing)?;
            let events = EventService::new(
                SavedStore::new(self.store.clone(), tenant),
                &principal,
                self.publisher.clone(),
            );
            events
                .control_from_browser(
                    &SavedBrowserControl {
                        id: &id,
                        principal: principal.subject(),
                        idempotency: command.idempotency,
                        revision: command.revision,
                        paused,
                    },
                    &SavedPolicy {
                        search: &self.search_policy,
                        saved_granted: self.saved_granted(),
                        auth_configured: &self.auth_configured,
                        limits: &self.limits,
                    },
                )
                .await
                .map_err(browser_error)
        })
    }
}
