//! Consumer-owned browser ports. No machine OAuth or backend transport types.
use crate::PortFuture;
use ssx_domain::browser_identity::*;
use std::collections::BTreeSet;
pub trait BrowserDirectory: Send + Sync {
    fn subject<'a>(
        &'a self,
        issuer: &'a str,
        subject: &'a str,
    ) -> PortFuture<'a, Result<Option<BrowserPrincipal>, BrowserError>>;
    fn principal<'a>(
        &'a self,
        id: &'a str,
    ) -> PortFuture<'a, Result<Option<BrowserPrincipal>, BrowserError>>;
}
pub trait BrowserIdentity: Send + Sync {
    fn begin<'a>(
        &'a self,
        return_to: &'a str,
    ) -> PortFuture<'a, Result<BrowserLogin, BrowserError>>;
    fn complete<'a>(
        &'a self,
        query: &'a str,
        transaction: &'a BrowserSecret,
        old: Option<&'a BrowserSecret>,
    ) -> PortFuture<'a, Result<BrowserAuthenticated, BrowserError>>;
    fn resolve<'a>(
        &'a self,
        handle: &'a BrowserSecret,
        actions: &'a BTreeSet<String>,
    ) -> PortFuture<'a, Result<BrowserSession, BrowserError>>;
    fn tenants<'a>(
        &'a self,
        session: &'a BrowserSession,
    ) -> PortFuture<'a, Result<Vec<BrowserMembership>, BrowserError>>;
    fn rotate<'a>(
        &'a self,
        handle: &'a BrowserSecret,
        session: &'a BrowserSession,
        tenant: &'a str,
    ) -> PortFuture<'a, Result<BrowserAuthenticated, BrowserError>>;
    fn revoke<'a>(&'a self, handle: &'a BrowserSecret) -> PortFuture<'a, Result<(), BrowserError>>;
    fn claim_mutation<'a>(
        &'a self,
        context: &'a BrowserContext,
        action: &'a str,
        idempotency: &'a str,
        digest: &'a str,
    ) -> PortFuture<'a, Result<BrowserAdmission, BrowserError>>;
    fn finish_mutation<'a>(
        &'a self,
        context: &'a BrowserContext,
        action: &'a str,
        idempotency: &'a str,
        digest: &'a str,
        claim: &'a BrowserSecret,
    ) -> PortFuture<'a, Result<(), BrowserError>>;
    fn csrf(&self, expected: &BrowserSecret, submitted: &str) -> bool;
    fn rate<'a>(
        &'a self,
        bucket: BrowserRate,
        identities: &'a [&'a str],
    ) -> PortFuture<'a, Result<bool, BrowserError>>;
    fn audit<'a>(
        &'a self,
        request_id: &'a str,
        action: BrowserAuditAction,
        outcome: BrowserAuditOutcome,
        reason: BrowserAuditReason,
        context: Option<&'a BrowserContext>,
        object: Option<(&'a str, &'a str)>,
    ) -> PortFuture<'a, Result<(), BrowserError>>;
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BrowserWorkflowKind {
    DependencyDossier,
    Research,
    SavedSearch,
    StagedSearch,
}

impl BrowserWorkflowKind {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "dependency_dossier" => Self::DependencyDossier,
            "research" => Self::Research,
            "saved_search" => Self::SavedSearch,
            "staged_search" => Self::StagedSearch,
            _ => return None,
        })
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::DependencyDossier => "dependency_dossier",
            Self::Research => "research",
            Self::SavedSearch => "saved_search",
            Self::StagedSearch => "staged_search",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::DependencyDossier => "Dependency dossier",
            Self::Research => "Research",
            Self::SavedSearch => "Saved search",
            Self::StagedSearch => "Staged search",
        }
    }
}

pub enum BrowserWorkflowRead<'a> {
    Index {
        cursor: Option<&'a str>,
    },
    Detail {
        kind: BrowserWorkflowKind,
        id: &'a str,
        event_cursor: Option<&'a str>,
    },
}

pub enum BrowserWorkflowPage {
    Summary(String),
    Index {
        items: Vec<BrowserWorkflowItem>,
        next_cursor: Option<String>,
    },
    Detail(BrowserWorkflowDetail),
}

pub struct BrowserWorkflowItem {
    pub kind: BrowserWorkflowKind,
    pub id: String,
    pub title: String,
    pub state: String,
    pub summary: String,
}

pub struct BrowserWorkflowDetail {
    pub item: BrowserWorkflowItem,
    pub evidence: Vec<BrowserEvidenceSection>,
    pub research_control: Option<BrowserResearchControl>,
    pub staged_compose: Option<Box<BrowserStagedCompose>>,
    pub saved_control: Option<BrowserSavedControl>,
    pub saved_inbox: Option<BrowserSavedInbox>,
}

pub struct BrowserSavedInbox {
    pub events: Vec<ssx_json::Value>,
    pub next_cursor: Option<String>,
    pub acknowledgement: Option<String>,
}

pub struct BrowserEvidenceSection {
    pub title: &'static str,
    pub value: ssx_json::Value,
}

pub struct BrowserResearchControl {
    pub revision: u64,
    pub can_cancel: bool,
    pub can_retry: bool,
    pub cancellation_requested: bool,
}

pub struct BrowserStagedCompose {
    pub revision: u64,
    pub max_question_length: usize,
}

pub struct BrowserSavedControl {
    pub revision: u64,
    pub paused: bool,
}

/// W10 implements actual workflow operations. This seam never supplies tenant grants.
pub trait BrowserWorkflow: Send + Sync {
    /// Research mutations can own admission alongside their authoritative writes.
    fn atomic_research_actions(&self) -> bool {
        false
    }

    /// Compose admission can fence its retained source with the research write.
    fn atomic_staged_composition(&self) -> bool {
        false
    }

    fn read<'a>(
        &'a self,
        context: &'a BrowserContext,
        request: BrowserWorkflowRead<'a>,
    ) -> PortFuture<'a, Result<BrowserWorkflowPage, BrowserError>>;
    fn mutate<'a>(
        &'a self,
        context: &'a BrowserContext,
        command: BrowserMutation<'a>,
    ) -> PortFuture<'a, Result<(), BrowserError>>;
}

pub struct BrowserMutation<'a> {
    pub kind: &'a str,
    pub id: &'a str,
    pub action: &'a str,
    pub revision: u64,
    pub idempotency: &'a str,
    pub fields: &'a [(String, String)],
}

impl std::fmt::Debug for BrowserMutation<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BrowserMutation([REDACTED])")
    }
}
