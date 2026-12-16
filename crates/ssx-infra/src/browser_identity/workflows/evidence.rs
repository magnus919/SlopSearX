use super::{BrowserError, BrowserEvidenceSection, BrowserWorkflows, Kind, Retained, section};
use crate::{
    dependency_dossier::{
        DossierService, NativeSourceValidator, RandomJobIds, saved_reports::NativeSavedReports,
    },
    research_runner::SourceValidator,
    valkey::{
        research::ResearchStore,
        retrieval::lineage::{self, NativeRecords},
        snapshot::{RandomSnapshotIds, SystemSnapshotClock, ValkeySnapshots},
    },
};
use ssx_application::{
    composition::{self, Destination, SourceResolver},
    entity_projection::Collector,
    lineage::resolver::{Entities, EntityGroup},
    receipts::{Cancellation, service::Clock},
    snapshot::{SnapshotClock, SnapshotLookup, SnapshotService, SnapshotTtl},
};
use ssx_domain::{
    ArtifactRef, JobId, SearchResult, SearchSnapshot, SnapshotId, TenantId, WallClockTimestamp,
    research::ResearchJob, staged::Record,
};
use ssx_json::{Value, json};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

const RESULT_LIMIT: usize = 5;
// Native research admits at most 20 attempts. Older records can exceed this budget.
const RESEARCH_EVIDENCE_LIMIT: usize = 20;

#[derive(Default)]
struct ResearchSnapshots<'a> {
    lookup: BTreeMap<&'a str, (SnapshotLookup, Option<usize>)>,
    rendered: Vec<Value>,
}

pub(super) struct Evidence<'a> {
    owner: &'a BrowserWorkflows,
    tenant: &'a TenantId,
    sources: Arc<SourceResolver>,
}

#[derive(Clone)]
struct Authority {
    composition: Arc<composition::AuthoritySnapshot>,
    auth: std::collections::BTreeMap<String, bool>,
    limits: ssx_application::saved::SavedLimits,
}

impl composition::Authority for Authority {
    fn current(&self) -> composition::AuthoritySnapshot {
        composition::AuthoritySnapshot {
            tenant: self.composition.tenant.clone(),
            policy: self.composition.policy.clone(),
            staged_limits: self.composition.staged_limits.clone(),
            saved_max_reports: self.composition.saved_max_reports,
        }
    }
}

impl lineage::Authority for Authority {
    fn current(&self) -> lineage::AuthoritySnapshot {
        lineage::AuthoritySnapshot {
            search: self.composition.policy.clone(),
            limits: self.limits.clone(),
            auth_configured: self.auth.clone(),
        }
    }
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> WallClockTimestamp {
        SystemSnapshotClock.now()
    }
}

struct EntityProjection;

impl Entities for EntityProjection {
    fn groups(&self, snapshot: &SearchSnapshot, version: u8) -> Vec<EntityGroup> {
        let mut collector = Collector::new(snapshot.id().as_str(), version);
        for (index, result) in snapshot.results().iter().enumerate() {
            collector.feed(index, result);
        }
        collector.lineage_groups()
    }
}

impl<'a> Evidence<'a> {
    pub(super) fn new(owner: &'a BrowserWorkflows, tenant: &'a TenantId) -> Self {
        let authority = Arc::new(Authority {
            composition: Arc::new(composition::AuthoritySnapshot {
                tenant: Some(tenant.clone()),
                policy: owner.search_policy.clone(),
                staged_limits: owner.staged_limits.clone(),
                saved_max_reports: owner.limits.reports as usize,
            }),
            auth: owner.auth_configured.clone(),
            limits: owner.limits.clone(),
        });
        let backend = &owner.store;
        let sources = SourceResolver {
            snapshots: SnapshotService::new(
                Arc::new(ValkeySnapshots::new(backend.clone())),
                Arc::new(SystemSnapshotClock),
                Arc::new(RandomSnapshotIds),
                tenant.clone(),
                SnapshotTtl::new(600).expect("valid snapshot TTL"),
            ),
            records: Arc::new(NativeRecords {
                backend: backend.clone(),
                authority: authority.clone(),
            }),
            saved_reports: Arc::new(NativeSavedReports {
                backend: backend.clone(),
                authority: authority.clone(),
                principal: authority.clone(),
            }),
            entities: Arc::new(EntityProjection),
            authority,
            clock: Arc::new(SystemClock),
        };
        Self {
            owner,
            tenant,
            sources: Arc::new(sources),
        }
    }

    pub(super) fn sources(&self) -> Arc<SourceResolver> {
        self.sources.clone()
    }

    pub(super) async fn validate_source(&self, row: &Retained) -> Result<(), BrowserError> {
        match row {
            Retained::Research(job, _) if job.workflow.contains_key("composition") => {
                NativeSourceValidator {
                    sources: self.sources.clone(),
                }
                .validate(self.tenant, job)
                .await
                .map_err(source_error)
            }
            Retained::Staged(record) if !record.value()["composition"].is_null() => {
                let stored = &record.value()["composition"]["source"];
                let artifact = ArtifactRef::from_value(&stored["artifact"])
                    .map_err(|_| BrowserError::Missing)?;
                let source = self
                    .sources
                    .resolve(
                        self.tenant,
                        &artifact,
                        Destination::StagedSearch,
                        &Cancellation::default(),
                    )
                    .await
                    .map_err(source_error)?;
                if *stored != source.stored() {
                    return Err(BrowserError::Missing);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn sections(
        &self,
        row: &Retained,
    ) -> Result<Vec<BrowserEvidenceSection>, BrowserError> {
        match row {
            Retained::Research(job, Kind::DependencyDossier) => self.dossier(job).await,
            Retained::Research(job, _) => self.research(job).await,
            Retained::Staged(record) => self.staged(record).await,
            Retained::Saved(_) => unreachable!("saved detail uses its atomic report page"),
        }
    }

    async fn dossier(
        &self,
        job: &ResearchJob,
    ) -> Result<Vec<BrowserEvidenceSection>, BrowserError> {
        let service = DossierService {
            jobs: Arc::new(ResearchStore::new(
                self.owner.store.clone(),
                self.tenant.clone(),
            )),
            sources: self.sources.clone(),
            clock: Arc::new(SystemClock),
            ids: Arc::new(RandomJobIds),
            limits: ssx_application::dependency_dossier::Limits {
                queries: 20,
                results: 500,
                max_results: RESULT_LIMIT,
            },
        };
        let id = JobId::new(&job.job_id).map_err(|_| BrowserError::Missing)?;
        let report = service
            .get(
                self.tenant,
                &id,
                Some(RESULT_LIMIT),
                &|result, _| card(result),
                &Cancellation::default(),
            )
            .await
            .map_err(source_error)?;
        Ok(vec![
            section(
                "Package and repository identity",
                json!({
                    "requested":report["requested_identity"],
                    "resolved_package":report["resolved_package_identity"],
                    "repository":report["repository_identity"],
                }),
            ),
            section(
                "Package information",
                dossier_section(&report["sections"]["package_information"]),
            ),
            section(
                "Repository records",
                dossier_section(&report["sections"]["repository_records"]),
            ),
            section(
                "Advisory leads",
                dossier_section(&report["sections"]["advisory_leads"]),
            ),
            section(
                "Coverage and limitations",
                json!({
                    "missing_coverage":report["missing_source_coverage"],
                    "limitations":report["limitations"],
                }),
            ),
        ])
    }

    async fn research(
        &self,
        job: &ResearchJob,
    ) -> Result<Vec<BrowserEvidenceSection>, BrowserError> {
        let mut snapshots = ResearchSnapshots::default();
        // Preserve current evidence across all queries before considering older history.
        let mut current = Vec::with_capacity(job.queries.len());
        for query in &job.queries {
            current.push(
                self.research_snapshot(
                    &mut snapshots,
                    query.cursor.as_deref(),
                    query.query_id.as_deref(),
                    &query.engines,
                )
                .await?,
            );
        }
        let mut queries = Vec::with_capacity(job.queries.len());
        for (query, current) in job.queries.iter().zip(current) {
            let mut attempts = Vec::new();
            for (index, attempt) in query
                .attempts
                .iter()
                .enumerate()
                .rev()
                .take(RESEARCH_EVIDENCE_LIMIT)
            {
                let evidence = match self
                    .research_snapshot(
                        &mut snapshots,
                        attempt.cursor.as_deref(),
                        attempt.query_id.as_deref(),
                        &query.engines,
                    )
                    .await
                {
                    Ok(evidence) => evidence,
                    Err(BrowserError::Missing) => json!({"status":"not_available"}),
                    Err(error) => return Err(error),
                };
                attempts.push(json!({
                    "attempt":index + 1, "state":attempt.state,
                    "captured_result_count":attempt.result_count, "evidence":evidence,
                }));
            }
            queries.push(json!({
                "query":query.query, "state":query.state, "intent":query.intent, "engines":query.engines,
                "captured_result_count":query.result_count, "attempt_count":query.attempts.len(),
                "evidence":current, "attempts":attempts,
                "attempts_omitted":query.attempts.len().saturating_sub(attempts.len()),
            }));
        }
        let mut summary = json!({
            "stop_reason":job.stop_reason, "budget":job.budget_summary(),
            "subquestions":job.subquestions, "completion_rationale":job.completion_rationale,
        });
        if let Some(composition) = job.workflow.get("composition") {
            summary["source_status"] = composition["source"]["status"].clone();
            if composition["source"]["artifact"]["kind"] == "staged_search" {
                summary["derived_from"] = composition["source"]["artifact"].clone();
                summary["warnings"] = json!(job.warnings);
            }
        }
        let mut evidence = vec![
            section("Research progress", summary),
            section("Subquestion evidence", json!(queries)),
        ];
        if !snapshots.rendered.is_empty() {
            evidence.push(section("Captured snapshots", json!(snapshots.rendered)));
        }
        Ok(evidence)
    }

    async fn research_snapshot<'attempt>(
        &self,
        snapshots: &mut ResearchSnapshots<'attempt>,
        cursor: Option<&'attempt str>,
        query_id: Option<&str>,
        engines: &[String],
    ) -> Result<Value, BrowserError> {
        let Some(cursor) = cursor else {
            return Ok(json!({"status":"not_available"}));
        };
        if !snapshots.lookup.contains_key(cursor)
            && snapshots.lookup.len() >= RESEARCH_EVIDENCE_LIMIT
        {
            return Ok(json!({"status":"display_limit"}));
        }
        let (lookup, reference) = match snapshots.lookup.entry(cursor) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let id = SnapshotId::new(cursor).map_err(|_| BrowserError::Missing)?;
                entry.insert((self.sources.snapshots.read(&id).await, None))
            }
        };
        match lookup {
            SnapshotLookup::Found(snapshot) => {
                self.authorize_snapshot(snapshot, query_id, engines)?;
                let number = *reference.get_or_insert_with(|| {
                    let number = snapshots.rendered.len() + 1;
                    let mut page = snapshot_page(snapshot);
                    page["snapshot"] = json!(number);
                    snapshots.rendered.push(page);
                    number
                });
                Ok(json!({"status":"available","snapshot":number}))
            }
            SnapshotLookup::Expired { .. } => Ok(json!({"status":"expired"})),
            SnapshotLookup::Missing => Ok(json!({"status":"not_available"})),
            SnapshotLookup::Unavailable => Err(BrowserError::Unavailable),
        }
    }

    async fn staged(&self, record: &Record) -> Result<Vec<BrowserEvidenceSection>, BrowserError> {
        let row = record.value();
        let mut stages = Vec::new();
        let mut selected_evidence = json!({"status":"not_available"});
        for stage in row["stages"].as_array().expect("validated stage list") {
            let engines = stage["scope"]["selected_engines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let attempts = stage["attempts"]
                .as_array()
                .expect("validated attempt list");
            for attempt in attempts {
                if let Some(selected) = row["selected_result_attempt_id"].as_str()
                    && attempt["attempt_id"].as_str() == Some(selected)
                {
                    selected_evidence = self
                        .snapshot(
                            attempt["cursor"].as_str(),
                            attempt["query_id"].as_str(),
                            &engines,
                        )
                        .await?;
                }
            }
            stages.push(json!({
                "index":stage["index"], "state":stage["state"], "engines":engines,
                "attempts":attempts.iter().map(|attempt| json!({
                    "state":attempt["state"], "result_count":attempt["result_count"],
                    "engine_outcomes":attempt["engine_outcomes"],
                })).collect::<Vec<_>>(),
            }));
        }
        Ok(vec![
            section(
                "Execution budget",
                json!({
                    "stop_reason":row["stop_reason"],
                    "limit":row["budget"]["limit"],"reserved":row["budget"]["reserved"],
                    "unit":row["budget"]["unit"],
                    "source_status":row["composition"]["source"]["status"],
                }),
            ),
            section("Search stages", json!(stages)),
            section("Selected result evidence", selected_evidence),
        ])
    }

    async fn snapshot(
        &self,
        cursor: Option<&str>,
        query_id: Option<&str>,
        engines: &[String],
    ) -> Result<Value, BrowserError> {
        let Some(cursor) = cursor else {
            return Ok(json!({"status":"not_available"}));
        };
        let id = SnapshotId::new(cursor).map_err(|_| BrowserError::Missing)?;
        match self.sources.snapshots.read(&id).await {
            SnapshotLookup::Found(snapshot) => {
                self.authorize_snapshot(&snapshot, query_id, engines)?;
                Ok(snapshot_page(&snapshot))
            }
            SnapshotLookup::Expired { .. } => Ok(json!({"status":"expired"})),
            SnapshotLookup::Missing => Ok(json!({"status":"not_available"})),
            SnapshotLookup::Unavailable => Err(BrowserError::Unavailable),
        }
    }
    fn authorize_snapshot(
        &self,
        snapshot: &SearchSnapshot,
        query_id: Option<&str>,
        engines: &[String],
    ) -> Result<(), BrowserError> {
        let observed = &snapshot.scope().selected_engines;
        if query_id != Some(snapshot.query_id().as_str())
            || observed.is_empty()
            || !observed.iter().all(|engine| engines.contains(engine))
            || self
                .owner
                .search_policy
                .retained_engine_rejection(observed, "engines")
                .is_err()
        {
            return Err(BrowserError::Missing);
        }
        Ok(())
    }
}

fn snapshot_page(snapshot: &SearchSnapshot) -> Value {
    json!({
        "status":"available",
        "total":snapshot.total(),
        "results":snapshot.results().iter().take(RESULT_LIMIT).map(card).collect::<Vec<_>>(),
    })
}

fn dossier_section(value: &Value) -> Value {
    json!({
        "state":value["state"], "coverage":value["coverage"], "results":value["results"],
        "error":value["error"], "applicability":value["applicability"],
    })
}

fn card(result: &SearchResult) -> Value {
    json!({"title":result.title, "url":result.url, "excerpt":result.content, "engine":result.engine})
}

fn source_error(error: composition::Error) -> BrowserError {
    match error.code {
        "store_unavailable" | "source_unavailable" => BrowserError::Unavailable,
        _ => BrowserError::Missing,
    }
}
