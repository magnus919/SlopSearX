//! Bounded report polling against one tenant-owned definition snapshot.
use super::{Error, Failure, Read, SavedDefinition, SavedPolicy, SavedSearchId, SavedStore};
use ssx_application::policy::PolicyError;
use ssx_domain::saved::validate_saved_id;
use ssx_json::{MAX_JSON_BYTES, Value};

pub struct SavedReportPage {
    pub definition: SavedDefinition,
    pub reports: Vec<Value>,
}

pub enum SavedReportPageError {
    Storage(Error),
    EnginePolicy(PolicyError),
    UnverifiableScope,
    OutputBound,
}

impl From<Error> for SavedReportPageError {
    fn from(error: Error) -> Self {
        Self::Storage(error)
    }
}

impl SavedStore {
    pub async fn report_page(
        &self,
        id: &SavedSearchId,
        limit: u64,
        policy: &SavedPolicy<'_>,
    ) -> Result<Option<SavedReportPage>, SavedReportPageError> {
        if !policy.saved_granted || !(1..=policy.limits.reports.min(100)).contains(&limit) {
            return Err(Error::Invalid(ssx_domain::DomainError(
                "invalid saved report page authority or bound",
            ))
            .into());
        }
        if validate_saved_id(id.as_str()).is_err() {
            return Ok(None);
        }
        let (initial, definition) = match self.raw(id).await {
            Ok(row) => row,
            Err(Error::Missing) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let now = self.now().await?;
        if definition.deleted || definition.expires_at.get() <= now {
            return Ok(None);
        }
        policy
            .search
            .retained_engine_rejection(&definition.engines, "engines")
            .map_err(SavedReportPageError::EnginePolicy)?;

        let bound = limit.min(definition.max_reports);
        if bound == 0 {
            return Err(Error::Malformed.into());
        }
        let mut command = redis::cmd("ZREVRANGE");
        command
            .arg(self.key("reports", id.as_str()))
            .arg(0)
            .arg(bound - 1);
        let reply = self
            .backend
            .execute(command, false)
            .await
            .map_err(Error::from)?;
        let ids: Vec<String> = redis::from_redis_value(reply).map_err(|_| Error::Malformed)?;
        if ids.len() as u64 > bound {
            return Err(Error::Malformed.into());
        }
        // The response includes both text and structured content. Leave room
        // below the transport limit for both copies and the added wire fields.
        let mut remaining_bytes = 2 * MAX_JSON_BYTES;
        let mut retained = Vec::with_capacity(ids.len());
        for run in ids {
            validate_saved_id(&run).map_err(|_| Error::Malformed)?;
            let key = self.key("report", &format!("{}:{run}", id.as_str()));
            let raw = match self.backend.get(&key).await {
                Read::Found(raw) => raw,
                Read::Missing => continue,
                Read::Malformed => return Err(Error::Malformed.into()),
                Read::Unavailable => return Err(Error::Store(Failure::Unavailable).into()),
                Read::Closed => return Err(Error::Store(Failure::Closed).into()),
            };
            let report: Value = ssx_json::from_slice(&raw).map_err(|_| Error::Malformed)?;
            if report["search_id"].as_str() != Some(id.as_str())
                || report["run_id"].as_str() != Some(run.as_str())
            {
                return Err(Error::Malformed.into());
            }
            let expiry = report["expires_at"].as_f64().ok_or(Error::Malformed)?;
            if expiry <= now {
                continue;
            }
            remaining_bytes = remaining_bytes
                .checked_sub(raw.len())
                .ok_or(SavedReportPageError::OutputBound)?;
            retained.push((expiry, report));
        }

        let now = self.now().await?;
        if definition.expires_at.get() <= now {
            return Ok(None);
        }
        // No response can mix reports with the summary of a different saved
        // definition revision. This exact read also fences pause and deletion.
        match self.raw(id).await {
            Ok((raw, _)) if raw == initial => {}
            Ok(_) => return Err(Error::Conflict.into()),
            Err(Error::Missing) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
        let mut reports = Vec::new();
        for (expiry, report) in retained {
            if expiry <= now {
                continue;
            }
            let engines = report["observation"]["window"]["engines"]
                .as_array()
                .filter(|engines| !engines.is_empty())
                .and_then(|engines| {
                    engines
                        .iter()
                        .map(|engine| engine.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                })
                .ok_or(SavedReportPageError::UnverifiableScope)?;
            policy
                .search
                .retained_engine_rejection(&engines, "engines")
                .map_err(SavedReportPageError::EnginePolicy)?;
            reports.push(report);
        }
        Ok(Some(SavedReportPage {
            definition,
            reports,
        }))
    }
}
