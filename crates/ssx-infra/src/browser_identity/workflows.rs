//! Tenant-scoped retained workflow reads and actions.
mod compose;
mod evidence;
use self::evidence::Evidence;
use super::{equals, hex, mac};
use crate::{
    saved_events::{
        EventPrincipal, EventPublisher, EventService, SavedBrowserAck, SavedBrowserControl,
        codec::{ConsumerId, Cursor},
    },
    valkey::{
        Failure, Valkey,
        research::{
            self, ResearchStore,
            browser::{BrowserResearchAction, BrowserResearchAdmission, BrowserResearchCommand},
        },
        saved::{
            self, SavedStore,
            events::{EventError, SavedReportPageError},
        },
        staged::{RecordRead, StagedStore},
    },
};
use aws_lc_rs::digest;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ssx_application::{
    PortFuture,
    browser_identity::{
        BrowserEvidenceSection, BrowserMutation, BrowserResearchControl,
        BrowserSavedControl as Control, BrowserSavedInbox, BrowserStagedCompose, BrowserWorkflow,
        BrowserWorkflowDetail, BrowserWorkflowItem, BrowserWorkflowKind as Kind,
        BrowserWorkflowPage, BrowserWorkflowRead,
    },
    policy::{PolicyService, ScopeProposal},
    saved::{SavedLimits, SavedPolicy},
    staged::{self, Limits as StagedLimits},
};
use ssx_domain::{
    JobId, SavedSearchId, StagedSearchId, TenantId, WallClockTimestamp,
    browser_identity::{BrowserContext, BrowserError, BrowserSecret},
    research::ResearchJob,
    saved::SavedDefinition,
    staged::Record,
};
use ssx_json::{Value, json};
use std::{cmp::Ordering, collections::BTreeMap, sync::Arc};

const PAGE_SIZE: usize = 20;
const CURSOR_BYTES: usize = 4096;

pub struct BrowserWorkflows {
    store: Arc<Valkey>,
    search_policy: PolicyService,
    auth_configured: BTreeMap<String, bool>,
    publisher: EventPublisher,
    limits: SavedLimits,
    staged_limits: StagedLimits,
    cursor_key: BrowserSecret,
}

struct Position(f64, String, Kind);

impl Position {
    fn compare(&self, other: &Self) -> Ordering {
        self.0
            .partial_cmp(&other.0)
            .expect("retained workflow and cursor timestamps are finite")
            .then_with(|| self.1.cmp(&other.1))
            .then_with(|| self.2.cmp(&other.2))
    }
}

enum Retained {
    Research(Box<ResearchJob>, Kind),
    Saved(Box<SavedDefinition>),
    Staged(Record),
}
impl Retained {
    fn position(&self) -> Position {
        match self {
            Self::Research(job, kind) => Position(job.created_at.get(), job.job_id.clone(), *kind),
            Self::Saved(row) => Position(
                row.created_at.get(),
                row.search_id.clone(),
                Kind::SavedSearch,
            ),
            Self::Staged(row) => Position(
                row.value()["accepted_at"].as_f64().unwrap(),
                row.id().to_string(),
                Kind::StagedSearch,
            ),
        }
    }

    fn item(&self) -> BrowserWorkflowItem {
        let Position(_, id, kind) = self.position();
        let (title, state, summary) = match self {
            Self::Research(job, _) => (
                job.question.clone(),
                job.state.clone(),
                format!("{} planned searches", job.queries.len()),
            ),
            Self::Saved(row) => (
                row.query.clone(),
                if row.paused { "Paused" } else { "Active" }.into(),
                format!("Every {} seconds", row.interval_seconds),
            ),
            Self::Staged(row) => (
                row.value()["plan"]["query"].as_str().unwrap().into(),
                row.value()["state"].as_str().unwrap().into(),
                format!(
                    "{} search stages",
                    row.value()["stages"].as_array().unwrap().len()
                ),
            ),
        };
        BrowserWorkflowItem {
            kind,
            id,
            title,
            state,
            summary,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 512
        && !matches!(id, "." | "..")
        && !id.chars().any(char::is_control)
}

fn saved_consumer(context: &BrowserContext) -> Result<ConsumerId, BrowserError> {
    let subject = digest::digest(&digest::SHA256, context.principal_id.as_bytes());
    ConsumerId::new(format!("portal-{}", hex(&subject.as_ref()[..12])))
        .map_err(|_| BrowserError::Missing)
}

fn saved_ack_scope(consumer: &ConsumerId, id: &SavedSearchId, revision: u64) -> String {
    format!(
        "saved-event-ack:{}:{}:{}:{revision}",
        consumer.as_str(),
        id.as_str().len(),
        id.as_str()
    )
}

fn research_kind(job: &ResearchJob) -> Kind {
    if job.workflow.get("kind").and_then(Value::as_str) == Some("dependency_dossier") {
        Kind::DependencyDossier
    } else {
        Kind::Research
    }
}

impl BrowserWorkflows {
    pub fn new(
        store: Arc<Valkey>,
        search_policy: PolicyService,
        auth_configured: BTreeMap<String, bool>,
        publisher: EventPublisher,
        staged_limits: StagedLimits,
        cursor_key: BrowserSecret,
    ) -> Self {
        Self {
            store,
            search_policy,
            auth_configured,
            publisher,
            limits: SavedLimits::default(),
            staged_limits,
            cursor_key,
        }
    }

    fn granted(&self, grant: &str) -> bool {
        self.search_policy.policy.grants.contains(grant)
    }

    fn saved_granted(&self) -> bool {
        self.granted("saved_searches")
    }

    fn saved_policy(&self) -> SavedPolicy<'_> {
        SavedPolicy {
            search: &self.search_policy,
            saved_granted: self.saved_granted(),
            auth_configured: &self.auth_configured,
            limits: &self.limits,
        }
    }

    fn kind_granted(&self, kind: Kind) -> bool {
        match kind {
            Kind::Research => self.granted("research"),
            Kind::DependencyDossier => {
                self.granted("research")
                    && self.granted("security")
                    && self.granted("dependency_dossier")
            }
            Kind::SavedSearch => self.saved_granted(),
            Kind::StagedSearch => self.staged_limits.granted && self.granted("staged_search"),
        }
    }

    fn permitted(&self, row: &Retained, now: WallClockTimestamp) -> bool {
        let Position(_, id, kind) = row.position();
        if !valid_id(&id) || !self.kind_granted(kind) {
            return false;
        }
        match row {
            Retained::Research(job, _) => self.permitted_research(job),
            Retained::Saved(row) => {
                !row.deleted
                    && row.expires_at.get() > now.seconds()
                    && self
                        .search_policy
                        .retained_engine_rejection(&row.engines, "engines")
                        .is_ok()
            }
            Retained::Staged(row) => {
                staged::revalidate(&self.search_policy, &self.staged_limits, row).is_ok()
                    && row.value()["stages"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|stage| {
                            stage["scope"]["selected_engines"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .all(|engine| {
                                    engine.as_str().is_some_and(|name| self.auth_ready(name))
                                })
                        })
            }
        }
    }

    fn permitted_research(&self, job: &ResearchJob) -> bool {
        self.search_policy.validate_research_workflow(job).is_ok()
            && job.queries.iter().all(|query| {
                self.search_policy
                    .authorize(ScopeProposal::from_research_query(query))
                    .is_ok_and(|scope| {
                        let approved = &scope.preview().scope.selected_engines;
                        query
                            .engines
                            .iter()
                            .all(|engine| approved.contains(engine) && self.auth_ready(engine))
                            && approved.iter().all(|engine| query.engines.contains(engine))
                    })
                    && self
                        .search_policy
                        .retained_engine_rejection(&query.evidence_engines, "engines")
                        .is_ok()
            })
    }

    fn auth_ready(&self, engine: &str) -> bool {
        self.search_policy
            .catalog
            .get(engine)
            .is_some_and(|capability| capability.auth_ready)
    }

    fn cursor_tag(&self, tenant: &TenantId, scope: &str, payload: &str) -> String {
        mac(
            &self.cursor_key,
            format!(
                "{}:{}:{scope}:{payload}",
                tenant.as_str().len(),
                tenant.as_str()
            )
            .as_bytes(),
        )
    }

    fn seal_cursor(&self, tenant: &TenantId, scope: &str, bytes: &[u8]) -> String {
        let payload = URL_SAFE_NO_PAD.encode(bytes);
        format!("{payload}.{}", self.cursor_tag(tenant, scope, &payload))
    }

    fn open_cursor(
        &self,
        tenant: &TenantId,
        scope: &str,
        value: &str,
    ) -> Result<Vec<u8>, BrowserError> {
        let (payload, tag) = value.split_once('.').ok_or(BrowserError::Missing)?;
        if value.len() > CURSOR_BYTES
            || tag.len() != 64
            || !equals(&self.cursor_tag(tenant, scope, payload), tag)
        {
            return Err(BrowserError::Missing);
        }
        URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| BrowserError::Missing)
    }

    fn encode_cursor(
        &self,
        tenant: &TenantId,
        position: &Position,
    ) -> Result<String, BrowserError> {
        // Carry the same timestamp the record comparison used, without decimal re-parsing.
        let bytes = ssx_json::to_vec(&(position.0.to_bits(), &position.1, position.2.path()))
            .map_err(|_| BrowserError::Unavailable)?;
        Ok(self.seal_cursor(tenant, "index", &bytes))
    }

    fn decode_cursor(&self, tenant: &TenantId, value: &str) -> Result<Position, BrowserError> {
        let bytes = self.open_cursor(tenant, "index", value)?;
        let (bits, id, kind): (u64, String, String) =
            ssx_json::from_slice(&bytes).map_err(|_| BrowserError::Missing)?;
        let time = f64::from_bits(bits);
        if !time.is_finite() || !valid_id(&id) {
            return Err(BrowserError::Missing);
        }
        let kind = Kind::parse(&kind).ok_or(BrowserError::Missing)?;
        Ok(Position(time, id, kind))
    }

    async fn index(
        &self,
        tenant: &TenantId,
        now: WallClockTimestamp,
        cursor: Option<Position>,
    ) -> Result<BrowserWorkflowPage, BrowserError> {
        let research = ResearchStore::new(self.store.clone(), tenant.clone());
        let saved = SavedStore::new(self.store.clone(), tenant.clone());
        let staged = StagedStore::new(&self.store);
        let (jobs, definitions, stages) = tokio::try_join!(
            async {
                if self.granted("research") {
                    research.workflow_recent().await.map_err(research_error)
                } else {
                    Ok(vec![])
                }
            },
            async {
                if self.saved_granted() {
                    saved.workflow_recent().await.map_err(browser_error)
                } else {
                    Ok(vec![])
                }
            },
            async {
                if self.kind_granted(Kind::StagedSearch) {
                    staged
                        .workflow_recent(tenant, now)
                        .await
                        .map_err(store_error)
                } else {
                    Ok(vec![])
                }
            },
        )?;
        let mut rows = jobs
            .into_iter()
            .map(|job| {
                let kind = research_kind(&job);
                Retained::Research(Box::new(job), kind)
            })
            .chain(
                definitions
                    .into_iter()
                    .map(|row| Retained::Saved(Box::new(row))),
            )
            .chain(stages.into_iter().map(Retained::Staged))
            .map(|row| (row.position(), row))
            .filter(|(position, _)| {
                cursor
                    .as_ref()
                    .is_none_or(|anchor| position.compare(anchor).is_lt())
            })
            .collect::<Vec<_>>();
        rows.sort_unstable_by(|(a, _), (b, _)| b.compare(a));
        let mut items = Vec::with_capacity(PAGE_SIZE);
        let mut last = None;
        let mut next_cursor = None;
        let evidence = Evidence::new(self, tenant);
        for (position, row) in rows {
            if !self.permitted(&row, now) {
                continue;
            }
            match evidence.validate_source(&row).await {
                Ok(()) => (),
                Err(BrowserError::Missing) => continue,
                Err(error) => return Err(error),
            }
            if items.len() == PAGE_SIZE {
                next_cursor = last
                    .as_ref()
                    .map(|position| self.encode_cursor(tenant, position))
                    .transpose()?;
                break;
            }
            items.push(row.item());
            last = Some(position);
        }
        Ok(BrowserWorkflowPage::Index { items, next_cursor })
    }

    async fn detail(
        &self,
        context: &BrowserContext,
        tenant: &TenantId,
        now: WallClockTimestamp,
        kind: Kind,
        id: &str,
        event_cursor: Option<&str>,
    ) -> Result<BrowserWorkflowPage, BrowserError> {
        if !valid_id(id) || !self.kind_granted(kind) {
            return Err(BrowserError::Missing);
        }
        let (row, mut research_control, staged_compose) = match kind {
            Kind::Research | Kind::DependencyDossier => {
                let id = JobId::new(id).map_err(|_| BrowserError::Missing)?;
                let snapshot = ResearchStore::new(self.store.clone(), tenant.clone())
                    .browser_snapshot(&id)
                    .await
                    .map_err(research_error)?;
                if research_kind(&snapshot.job) != kind {
                    return Err(BrowserError::Missing);
                }
                let control = (kind == Kind::Research).then(|| BrowserResearchControl {
                    revision: snapshot.revision(),
                    can_cancel: snapshot.can_cancel(now),
                    can_retry: context.grants.contains("workflow.research.retry")
                        && snapshot.can_retry(now),
                    cancellation_requested: snapshot.job.cancel_requested
                        && matches!(snapshot.job.state.as_str(), "queued" | "running"),
                });
                (Retained::Research(snapshot.job, kind), control, None)
            }
            Kind::SavedSearch => {
                let id = SavedSearchId::new(id).map_err(|_| BrowserError::Missing)?;
                return self
                    .saved_detail(context, tenant, now, &id, event_cursor)
                    .await;
            }
            Kind::StagedSearch if self.can_compose(context) => {
                let id = StagedSearchId::new(id).map_err(|_| BrowserError::Missing)?;
                let staged = ResearchStore::new(self.store.clone(), tenant.clone())
                    .browser_staged_source(&id, now)
                    .await
                    .map_err(research_error)?;
                let control = BrowserStagedCompose {
                    revision: staged.revision(),
                    max_question_length: self.search_policy.policy.max_query_length,
                };
                (
                    Retained::Staged(staged.record),
                    None,
                    Some(Box::new(control)),
                )
            }
            Kind::StagedSearch => {
                let id = StagedSearchId::new(id).map_err(|_| BrowserError::Missing)?;
                match StagedStore::new(&self.store)
                    .read(tenant, &id, now)
                    .await
                    .map_err(store_error)?
                {
                    RecordRead::Found(row) => (Retained::Staged(row), None, None),
                    _ => return Err(BrowserError::Missing),
                }
            }
        };
        if !self.permitted(&row, now) {
            return Err(BrowserError::Missing);
        }
        let evidence = Evidence::new(self, tenant);
        evidence.validate_source(&row).await?;
        let sections = evidence.sections(&row).await?;
        if let Some(control) = &mut research_control
            && control.can_retry
        {
            let id = JobId::new(id).map_err(|_| BrowserError::Missing)?;
            control.can_retry = ResearchStore::new(self.store.clone(), tenant.clone())
                .browser_retry_unleased(&id)
                .await;
        }
        Ok(BrowserWorkflowPage::Detail(BrowserWorkflowDetail {
            item: row.item(),
            evidence: sections,
            research_control,
            staged_compose,
            saved_control: None,
            saved_inbox: None,
        }))
    }

    async fn saved_detail(
        &self,
        context: &BrowserContext,
        tenant: &TenantId,
        now: WallClockTimestamp,
        id: &SavedSearchId,
        event_cursor: Option<&str>,
    ) -> Result<BrowserWorkflowPage, BrowserError> {
        let store = SavedStore::new(self.store.clone(), tenant.clone());
        let page = store
            .report_page(id, self.limits.reports.min(20), &self.saved_policy())
            .await
            .map_err(|error| match error {
                SavedReportPageError::Storage(error) => browser_error(error),
                SavedReportPageError::EnginePolicy(_) | SavedReportPageError::UnverifiableScope => {
                    BrowserError::Missing
                }
                SavedReportPageError::OutputBound => BrowserError::Unavailable,
            })?
            .ok_or(BrowserError::Missing)?;
        let revision = page.definition.revision;
        let saved_control = Some(Control {
            revision,
            paused: page.definition.paused,
        });
        let definition = section(
            "Schedule",
            json!({
                "engines": page.definition.engines,
                "interval_seconds": page.definition.interval_seconds,
                "next_due": page.definition.next_due,
                "retention_seconds": page.definition.retention_seconds,
            }),
        );
        let row = Retained::Saved(Box::new(page.definition));
        if !self.permitted(&row, now) {
            return Err(BrowserError::Missing);
        }
        let reports = page
            .reports
            .iter()
            .map(|report| {
                json!({
                    "finished_at": report["finished_at"],
                    "status": report["status"],
                    "incomparable_reasons": report["incomparable_reasons"],
                    "observation": {
                        "window": report["observation"]["window"],
                        "records": report["observation"]["records"],
                    },
                    "changes": report["events"],
                })
            })
            .collect::<Vec<_>>();
        let evidence = vec![definition, section("Retained reports", json!(reports))];
        let saved_inbox = if self.granted("saved_search_events") {
            let principal = EventPrincipal::new(tenant.clone(), context.principal_id.clone())
                .map_err(|_| BrowserError::Missing)?;
            let events = EventService::new(store, &principal, self.publisher.clone());
            let consumer = saved_consumer(context)?;
            let scope = format!("saved-events:{}", consumer.as_str());
            let cursor = event_cursor
                .map(|value| {
                    let bytes = self.open_cursor(tenant, &scope, value)?;
                    let raw = String::from_utf8(bytes).map_err(|_| BrowserError::Missing)?;
                    Cursor::new(raw).map_err(|_| BrowserError::Missing)
                })
                .transpose()?;
            let inbox = events
                .browse(&consumer, cursor.as_ref(), PAGE_SIZE)
                .await
                .map_err(|_| BrowserError::Unavailable)?;
            let events = inbox.value["events"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|event| {
                    let mut event = event.clone();
                    if let Some(object) = event.as_object_mut() {
                        object.shift_remove("cursor");
                    }
                    event
                })
                .collect();
            let next_cursor = inbox
                .continuation
                .map(|cursor| self.seal_cursor(tenant, &scope, cursor.as_str().as_bytes()));
            let acknowledgement = inbox.acknowledgement.map(|cursor| {
                self.seal_cursor(
                    tenant,
                    &saved_ack_scope(&consumer, id, revision),
                    cursor.as_str().as_bytes(),
                )
            });
            Some(BrowserSavedInbox {
                events,
                next_cursor,
                acknowledgement,
            })
        } else if event_cursor.is_some() {
            return Err(BrowserError::Missing);
        } else {
            None
        };
        Ok(BrowserWorkflowPage::Detail(BrowserWorkflowDetail {
            item: row.item(),
            evidence,
            research_control: None,
            staged_compose: None,
            saved_control,
            saved_inbox,
        }))
    }

    async fn research_mutation(
        &self,
        context: &BrowserContext,
        command: BrowserMutation<'_>,
        action: BrowserResearchAction,
        grant: &str,
    ) -> Result<(), BrowserError> {
        if !context.grants.contains("workflow.read")
            || !context.grants.contains(grant)
            || !self.kind_granted(Kind::Research)
            || !valid_id(command.id)
        {
            return Err(BrowserError::Missing);
        }
        let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
        let id = JobId::new(command.id).map_err(|_| BrowserError::Missing)?;
        let store = ResearchStore::new(self.store.clone(), tenant.clone());
        let clock = SavedStore::new(self.store.clone(), tenant.clone());
        let command = BrowserResearchCommand {
            id: &id,
            action,
            revision: command.revision,
            principal: &context.principal_id,
            idempotency: command.idempotency,
        };
        // A drift reply happens before any write. Recheck current object, policy
        // and source before asking Valkey to match a receipt or admit the request.
        for _ in 0..3 {
            let now = clock.now().await.map_err(browser_error)?;
            let now = WallClockTimestamp::new(now).map_err(|_| BrowserError::Unavailable)?;
            let snapshot = store.browser_snapshot(&id).await.map_err(research_error)?;
            if research_kind(&snapshot.job) != Kind::Research {
                return Err(BrowserError::Missing);
            }
            let row = Retained::Research(snapshot.job.clone(), Kind::Research);
            if !self.permitted(&row, now) {
                return Err(BrowserError::Missing);
            }
            Evidence::new(self, &tenant).validate_source(&row).await?;
            match store
                .browser_mutate(&snapshot, command, now)
                .await
                .map_err(research_error)?
            {
                BrowserResearchAdmission::Accepted => return Ok(()),
                BrowserResearchAdmission::Drifted => (),
            }
        }
        Err(BrowserError::Unavailable)
    }
}

fn event_ack_error(error: EventError) -> BrowserError {
    match error {
        EventError::Store(error) => browser_error(error),
        EventError::CursorExpired | EventError::FutureCursor => BrowserError::Conflict,
        EventError::ConsumerCapacity => BrowserError::SavedEventConsumerCapacity,
        _ => BrowserError::Missing,
    }
}

fn section(title: &'static str, value: Value) -> BrowserEvidenceSection {
    BrowserEvidenceSection { title, value }
}

fn browser_error(error: saved::Error) -> BrowserError {
    match error {
        saved::Error::Missing => BrowserError::Missing,
        saved::Error::Conflict => BrowserError::Conflict,
        saved::Error::Store(Failure::CompletionUnknown | Failure::ScriptErrorMayHaveWritten) => {
            BrowserError::CompletionUnknown
        }
        saved::Error::Invalid(_) | saved::Error::Malformed => BrowserError::Missing,
        _ => BrowserError::Unavailable,
    }
}

fn research_error(error: research::Error) -> BrowserError {
    match error {
        research::Error::Invalid(_) | research::Error::Missing | research::Error::Expired => {
            BrowserError::Missing
        }
        research::Error::Conflict => BrowserError::Conflict,
        research::Error::Store(Failure::CompletionUnknown | Failure::ScriptErrorMayHaveWritten) => {
            BrowserError::CompletionUnknown
        }
        research::Error::Store(error) => store_error(error),
        _ => BrowserError::Unavailable,
    }
}

fn store_error(error: Failure) -> BrowserError {
    match error {
        Failure::Malformed | Failure::InvalidInput => BrowserError::Missing,
        _ => BrowserError::Unavailable,
    }
}

impl BrowserWorkflow for BrowserWorkflows {
    fn atomic_staged_composition(&self) -> bool {
        true
    }

    fn atomic_research_actions(&self) -> bool {
        true
    }

    fn read<'a>(
        &'a self,
        context: &'a BrowserContext,
        request: BrowserWorkflowRead<'a>,
    ) -> PortFuture<'a, Result<BrowserWorkflowPage, BrowserError>> {
        Box::pin(async move {
            let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
            let now = SavedStore::new(self.store.clone(), tenant.clone())
                .now()
                .await
                .map_err(browser_error)?;
            let now = WallClockTimestamp::new(now).map_err(|_| BrowserError::Unavailable)?;
            match request {
                BrowserWorkflowRead::Index { cursor } => {
                    let cursor = cursor
                        .map(|value| self.decode_cursor(&tenant, value))
                        .transpose()?;
                    self.index(&tenant, now, cursor).await
                }
                BrowserWorkflowRead::Detail {
                    kind,
                    id,
                    event_cursor,
                } => {
                    self.detail(context, &tenant, now, kind, id, event_cursor)
                        .await
                }
            }
        })
    }

    fn mutate<'a>(
        &'a self,
        context: &'a BrowserContext,
        command: BrowserMutation<'a>,
    ) -> PortFuture<'a, Result<(), BrowserError>> {
        Box::pin(async move {
            let grant = match (command.kind, command.action) {
                ("research", "cancel") => {
                    return self
                        .research_mutation(
                            context,
                            command,
                            BrowserResearchAction::Cancel,
                            "workflow.research.cancel",
                        )
                        .await;
                }
                ("research", "retry") => {
                    return self
                        .research_mutation(
                            context,
                            command,
                            BrowserResearchAction::Retry,
                            "workflow.research.retry",
                        )
                        .await;
                }
                ("staged_search", "compose") => return self.compose(context, command).await,
                ("saved_search", "pause" | "resume") => "workflow.saved.control",
                ("saved_search", "ack") => "workflow.saved.ack",
                _ => return Err(BrowserError::Missing),
            };
            if !context.grants.contains(grant) || !valid_id(command.id) {
                return Err(BrowserError::Missing);
            }
            let tenant = TenantId::new(&context.tenant_id).map_err(|_| BrowserError::Missing)?;
            let principal = EventPrincipal::new(tenant.clone(), context.principal_id.clone())
                .map_err(|_| BrowserError::Missing)?;
            let id = SavedSearchId::new(command.id).map_err(|_| BrowserError::Missing)?;
            let events = EventService::new(
                SavedStore::new(self.store.clone(), tenant.clone()),
                &principal,
                self.publisher.clone(),
            );
            if command.action == "ack" {
                if !context.grants.contains("workflow.read") || !self.granted("saved_search_events")
                {
                    return Err(BrowserError::Missing);
                }
                let consumer = saved_consumer(context)?;
                let submitted = command
                    .fields
                    .iter()
                    .find(|(key, _)| key == "cursor")
                    .map(|(_, value)| value.as_str())
                    .ok_or(BrowserError::Missing)?;
                let raw = self.open_cursor(
                    &tenant,
                    &saved_ack_scope(&consumer, &id, command.revision),
                    submitted,
                )?;
                let raw = String::from_utf8(raw).map_err(|_| BrowserError::Missing)?;
                let cursor = Cursor::new(raw).map_err(|_| BrowserError::Missing)?;
                return events
                    .ack_from_browser(
                        &SavedBrowserAck {
                            id: &id,
                            consumer: &consumer,
                            cursor: &cursor,
                            idempotency: command.idempotency,
                            revision: command.revision,
                        },
                        &self.saved_policy(),
                    )
                    .await
                    .map_err(event_ack_error);
            }
            events
                .control_from_browser(
                    &SavedBrowserControl {
                        id: &id,
                        principal: principal.subject(),
                        idempotency: command.idempotency,
                        revision: command.revision,
                        paused: command.action == "pause",
                    },
                    &self.saved_policy(),
                )
                .await
                .map_err(browser_error)
        })
    }
}
