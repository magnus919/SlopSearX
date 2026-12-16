//! Native tenant-bound outbox. Real Valkey scripts own every mutation and clock.
use super::*;
use crate::saved_events::codec::{ConsumerId, Cursor, Event};
use ssx_json::{Value, json};
mod report_page;
pub use report_page::{SavedReportPage, SavedReportPageError};
#[derive(Debug, Clone, Copy)]
pub struct EventLimits {
    capacity: u32,
    retention_seconds: u32,
    consumers: u32,
}
impl EventLimits {
    pub fn new(capacity: u32, retention_seconds: u32, consumers: u32) -> Result<Self, DomainError> {
        if !(1..=100000).contains(&capacity)
            || !(1..=31536000).contains(&retention_seconds)
            || !(1..=100000).contains(&consumers)
        {
            return Err(DomainError("invalid saved event limits"));
        }
        Ok(Self {
            capacity,
            retention_seconds,
            consumers,
        })
    }
    pub fn capacity(self) -> u32 {
        self.capacity
    }
    pub fn retention_seconds(self) -> u32 {
        self.retention_seconds
    }
}
impl Default for EventLimits {
    fn default() -> Self {
        Self {
            capacity: 1000,
            retention_seconds: 604800,
            consumers: 100,
        }
    }
}
pub struct Publication<'a> {
    pub event: &'a Event,
    pub limits: EventLimits,
}
#[derive(Debug)]
pub struct CommitOutcome {
    pub committed: bool,
    pub cursor: Option<Cursor>,
}
impl CommitOutcome {
    pub(super) fn lost() -> Self {
        Self {
            committed: false,
            cursor: None,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckStatus {
    Advanced,
    Idempotent,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventError {
    Store(Error),
    Invalid(DomainError),
    CursorExpired,
    FutureCursor,
    ConsumerCapacity,
    LegacyAckAmbiguous,
}
impl From<Error> for EventError {
    fn from(e: Error) -> Self {
        Self::Store(e)
    }
}
impl From<DomainError> for EventError {
    fn from(e: DomainError) -> Self {
        Self::Invalid(e)
    }
}
impl From<Failure> for EventError {
    fn from(e: Failure) -> Self {
        Self::Store(Error::Store(e))
    }
}
pub struct Ack {
    pub status: AckStatus,
    pub cursor: Cursor,
}
pub struct Batch {
    pub requested: Cursor,
    pub acknowledged: Cursor,
    pub first: Option<Cursor>,
    pub events: Vec<(Cursor, Event)>,
    pub now: f64,
    pub legacy_recovery: bool,
}
impl Batch {
    pub fn gap(&self) -> bool {
        self.requested != Cursor::zero() && self.first.as_ref().is_none_or(|c| &self.requested < c)
    }
    pub fn metadata(&self) -> Value {
        let mut value = json!({"requested_cursor":self.requested.as_str(),"acknowledged_cursor":self.acknowledged.as_str(),"next_cursor":self.events.last().map_or(self.requested.as_str(),|(c,_)|c.as_str()),"gap":{"detected":self.gap(),"reason":if self.gap(){json!("retention_expired")}else{Value::Null},"first_available_cursor":self.first.as_ref().map(|c|c.as_str())}});
        if self.legacy_recovery {
            value["acknowledgement_recovery"] =
                json!({"state":"legacy_ambiguous_ignored","action":"acknowledge_a_retained_event"});
        }
        value
    }
}
const READ: &str = concat!(
    include_str!("../saved_scripts/events/common.lua"),
    include_str!("../saved_scripts/events/read.lua")
);
const ACK: &str = concat!(
    include_str!("../saved_scripts/events/common.lua"),
    include_str!("../saved_scripts/events/ack.lua")
);
const BROWSER_ACK: &str = concat!(
    include_str!("../saved_scripts/events/common.lua"),
    "\nlocal function acknowledge(KEYS, ARGV)\n",
    include_str!("../saved_scripts/events/ack.lua"),
    "\nend\n",
    include_str!("../saved_scripts/events/browser_ack.lua")
);

struct AckFence<'a> {
    id: &'a SavedSearchId,
    raw: &'a [u8],
    expiry: f64,
    receipt: &'a str,
    digest: &'a str,
    revision_matches: bool,
}

fn browser_fingerprint(parts: &[&str]) -> Result<String, Error> {
    use sha2::{Digest, Sha256};
    let bytes = ssx_json::to_vec(&ssx_json::json!(parts)).map_err(|_| Error::Malformed)?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Unambiguous native authority, independent of delimiters inside accepted IDs.
pub fn acknowledgement_key(tenant: &TenantId, consumer: &ConsumerId) -> String {
    format!(
        "mcp:saved:v2:event-ack:{}:{}:{}",
        tenant.as_str().len(),
        tenant.as_str(),
        consumer.as_str()
    )
}
/// A legacy cursor is attributed only when its complete suffix admits exactly
/// one partition under both accepted grammars. Index hints are not ownership.
pub fn legacy_acknowledgement_unambiguous(tenant: &TenantId, consumer: &ConsumerId) -> bool {
    let suffix = format!("{}:{}", tenant.as_str(), consumer.as_str());
    suffix
        .match_indices(':')
        .filter(|(at, _)| {
            TenantId::new(&suffix[..*at]).is_ok() && ConsumerId::new(&suffix[*at + 1..]).is_ok()
        })
        .take(2)
        .count()
        == 1
}
impl SavedStore {
    pub async fn commit_event(
        &self,
        claim: &Claim,
        report: &Value,
        replacement: Option<&Value>,
        next_due: f64,
        fingerprint: &str,
        publication: Publication<'_>,
    ) -> Result<CommitOutcome, Error> {
        let event = publication.event;
        // Bind the generated payload to this exact validated report and claim.
        let expected = Event::report(
            claim.definition(),
            report,
            event.payload()["event_id"]
                .as_str()
                .ok_or(Error::Malformed)?,
        )?;
        if expected.payload() != event.payload() {
            return Err(Error::Malformed);
        }
        self.commit_publication(
            claim,
            report,
            replacement,
            next_due,
            fingerprint,
            Some(publication),
        )
        .await
    }
    pub async fn read_events(
        &self,
        consumer: &ConsumerId,
        cursor: Option<&Cursor>,
        limit: usize,
        limits: EventLimits,
    ) -> Result<Batch, EventError> {
        self.event_batch(consumer, cursor, limit, limits, true)
            .await
    }

    pub(crate) async fn preview_events(
        &self,
        consumer: &ConsumerId,
        cursor: Option<&Cursor>,
        limit: usize,
        limits: EventLimits,
    ) -> Result<Batch, EventError> {
        self.event_batch(consumer, cursor, limit, limits, false)
            .await
    }

    async fn event_batch(
        &self,
        consumer: &ConsumerId,
        cursor: Option<&Cursor>,
        limit: usize,
        limits: EventLimits,
        trim: bool,
    ) -> Result<Batch, EventError> {
        if !(1..=100).contains(&limit) {
            return Err(DomainError("limit must be an integer between 1 and 100").into());
        }
        let mut cmd = redis::cmd(if trim { "EVAL" } else { "EVAL_RO" });
        cmd.arg(READ)
            .arg(3)
            .arg(self.index("events"))
            .arg(acknowledgement_key(&self.tenant, consumer))
            .arg(self.key("event-ack", consumer.as_str()))
            .arg(cursor.map_or("", Cursor::as_str))
            .arg(limit)
            .arg(limits.retention_seconds)
            .arg(
                if legacy_acknowledgement_unambiguous(&self.tenant, consumer) {
                    "1"
                } else {
                    "0"
                },
            )
            .arg(if trim { "1" } else { "0" });
        type Row = (String, Vec<Vec<u8>>);
        let (status, requested, ack, first, rows, now, recovery): (
            i64,
            String,
            String,
            String,
            Vec<Row>,
            String,
            String,
        ) = redis::from_redis_value(self.backend.execute(cmd, trim).await?)
            .map_err(|_| Error::Malformed)?;
        if status == -7 {
            return Err(EventError::LegacyAckAmbiguous);
        }
        if status != 1 || !matches!(recovery.as_str(), "0" | "1") {
            return Err(Error::Malformed.into());
        }
        let mut events = Vec::with_capacity(rows.len());
        for (cursor, fields) in rows {
            if fields.len() % 2 != 0 {
                return Err(Error::Malformed.into());
            }
            let mut payload = None;
            for pair in fields.as_chunks::<2>().0 {
                if pair[0] == b"payload" && payload.replace(pair[1].as_slice()).is_some() {
                    return Err(Error::Malformed.into());
                }
            }
            let bytes = payload.ok_or(Error::Malformed)?;
            if bytes.len() > crate::saved_events::codec::MAX_EVENT_BYTES {
                return Err(Error::Malformed.into());
            }
            let value = ssx_json::from_slice(bytes).map_err(|_| Error::Malformed)?;
            events.push((Cursor::new(cursor)?, Event::from_payload(value)?));
        }
        let now = now.parse::<f64>().map_err(|_| Error::Malformed)?;
        if !now.is_finite() {
            return Err(Error::Malformed.into());
        }
        Ok(Batch {
            requested: Cursor::new(requested)?,
            acknowledged: Cursor::new(ack)?,
            first: if first.is_empty() {
                None
            } else {
                Some(Cursor::new(first)?)
            },
            events,
            now,
            legacy_recovery: recovery == "1",
        })
    }
    pub async fn acknowledge_event(
        &self,
        consumer: &ConsumerId,
        cursor: &Cursor,
        limits: EventLimits,
    ) -> Result<Ack, EventError> {
        self.commit_acknowledgement(consumer, cursor, limits, None)
            .await
    }

    pub(crate) async fn acknowledge_from_browser(
        &self,
        request: &crate::saved_events::SavedBrowserAck<'_>,
        policy: &SavedPolicy<'_>,
        limits: EventLimits,
    ) -> Result<Ack, EventError> {
        let (raw, current) = self.raw(request.id).await?;
        if current.deleted
            || !policy.saved_granted
            || policy
                .search
                .retained_engine_rejection(&current.engines, "engines")
                .is_err()
        {
            return Err(Error::Missing.into());
        }
        let identity = browser_fingerprint(&[
            self.tenant.as_str(),
            request.consumer.as_str(),
            request.idempotency,
        ])?;
        let receipt = format!("portal:saved-ack:v1:{identity}");
        let digest = browser_fingerprint(&[
            request.id.as_str(),
            &request.revision.to_string(),
            request.cursor.as_str(),
        ])?;
        self.commit_acknowledgement(
            request.consumer,
            request.cursor,
            limits,
            Some(AckFence {
                id: request.id,
                raw: &raw,
                expiry: current.expires_at.get(),
                receipt: &receipt,
                digest: &digest,
                revision_matches: current.revision == request.revision,
            }),
        )
        .await
    }

    async fn commit_acknowledgement(
        &self,
        consumer: &ConsumerId,
        cursor: &Cursor,
        limits: EventLimits,
        fence: Option<AckFence<'_>>,
    ) -> Result<Ack, EventError> {
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(if fence.is_some() { BROWSER_ACK } else { ACK })
            .arg(if fence.is_some() { 6 } else { 4 })
            .arg(acknowledgement_key(&self.tenant, consumer))
            .arg(self.key("event-ack", consumer.as_str()))
            .arg(self.index("event-consumers"))
            .arg(self.index("events"));
        if let Some(fence) = &fence {
            cmd.arg(self.key("definition", fence.id.as_str()))
                .arg(fence.receipt);
        }
        cmd.arg(cursor.as_str())
            .arg(consumer.as_str())
            .arg(limits.retention_seconds)
            .arg(limits.consumers)
            .arg(
                if legacy_acknowledgement_unambiguous(&self.tenant, consumer) {
                    "1"
                } else {
                    "0"
                },
            );
        if let Some(fence) = fence {
            cmd.arg(fence.raw)
                .arg(fence.expiry)
                .arg(fence.digest)
                .arg(if fence.revision_matches { "1" } else { "0" });
        }
        let (status, ack): (i64, String) =
            redis::from_redis_value(self.backend.execute(cmd, true).await?)
                .map_err(|_| Error::Malformed)?;
        let status = match status {
            1 => AckStatus::Advanced,
            0 => AckStatus::Idempotent,
            -1 => return Err(EventError::ConsumerCapacity),
            -2 => return Err(EventError::FutureCursor),
            -3 | -6 => return Err(EventError::CursorExpired),
            -7 => return Err(Error::Missing.into()),
            -8 => return Err(Error::Conflict.into()),
            _ => return Err(Error::Malformed.into()),
        };
        Ok(Ack {
            status,
            cursor: Cursor::new(ack)?,
        })
    }
}
const PAUSE: &str = concat!(
    include_str!("../saved_scripts/events/common.lua"),
    include_str!("../saved_scripts/events/pause.lua")
);
const EXPIRY: &str = concat!(
    include_str!("../saved_scripts/events/common.lua"),
    include_str!("../saved_scripts/events/expiry.lua")
);
#[derive(Debug)]
pub struct ExpiryProgress {
    pub cursor: u64,
    pub published: usize,
    pub failure: Option<Error>,
}
impl SavedStore {
    pub async fn pause_event(
        &self,
        id: &SavedSearchId,
        revision: u64,
        policy: &SavedPolicy<'_>,
        limits: EventLimits,
    ) -> Result<(SavedDefinition, Cursor), Error> {
        let (raw, current) = self.raw(id).await?;
        if current.revision != revision {
            return Err(Error::Conflict);
        }
        let now = self.now().await?;
        if current.deleted || current.expires_at.get() <= now {
            return Err(Error::Missing);
        }
        let next = prepare_pause(policy, &current, true, now)?;
        let cursor = self
            .commit_saved_control(&next, &raw, now, Some(limits), None)
            .await?
            .flatten()
            .ok_or(Error::Malformed)?;
        Ok((next, cursor))
    }

    pub(crate) async fn control_from_browser(
        &self,
        request: &crate::saved_events::SavedBrowserControl<'_>,
        policy: &SavedPolicy<'_>,
        limits: Option<EventLimits>,
    ) -> Result<bool, Error> {
        let (raw, current) = self.raw(request.id).await?;
        let now = self.now().await?;
        if current.deleted
            || current.expires_at.get() <= now
            || !policy.saved_granted
            || policy
                .search
                .retained_engine_rejection(&current.engines, "engines")
                .is_err()
        {
            return Err(Error::Missing);
        }
        let identity =
            browser_fingerprint(&[self.tenant.as_str(), request.principal, request.idempotency])?;
        let key = format!("portal:saved-control:v1:{identity}");
        let transition = if request.paused { "pause" } else { "resume" };
        let revision = request.revision.to_string();
        let digest = browser_fingerprint(&[request.id.as_str(), &revision, transition])?;
        match self.backend.get(&key).await {
            Read::Found(bytes) if bytes == digest.as_bytes() => return Ok(false),
            Read::Found(_) => return Err(Error::Conflict),
            Read::Missing => (),
            Read::Unavailable => return Err(Error::Store(Failure::Unavailable)),
            Read::Closed => return Err(Error::Store(Failure::Closed)),
            Read::Malformed => return Err(Error::Malformed),
        }
        if current.revision != request.revision {
            return Err(Error::Conflict);
        }
        let next = prepare_pause(policy, &current, request.paused, now)?;
        Ok(self
            .commit_saved_control(&next, &raw, now, limits, Some((&key, &digest)))
            .await?
            .is_some())
    }

    /// Outer None is a durable replay. Inner None is an applied change without an outbox event.
    async fn commit_saved_control(
        &self,
        next: &SavedDefinition,
        raw: &[u8],
        now: f64,
        limits: Option<EventLimits>,
        receipt: Option<(&str, &str)>,
    ) -> Result<Option<Option<Cursor>>, Error> {
        let id = next.search_id.as_str();
        let event = if next.paused && limits.is_some() {
            Event::definition(
                next,
                crate::saved_events::codec::EventType::DefinitionPaused,
                now,
                &crate::saved_events::codec::event_id()?,
            )?
            .bytes()?
        } else {
            Vec::new()
        };
        let limits = limits.unwrap_or_default();
        let bytes = ssx_json::to_vec(&next.stored_payload()?).map_err(|_| Error::Malformed)?;
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(PAUSE)
            .arg(6 + usize::from(receipt.is_some()))
            .arg(self.key("definition", id))
            .arg(self.index("due"))
            .arg(self.key("lease", id))
            .arg(self.key("baseline", id))
            .arg(self.index("recent"))
            .arg(self.index("events"));
        if let Some((key, _)) = receipt {
            cmd.arg(key);
        }
        cmd.arg(raw)
            .arg(bytes)
            .arg(next.expires_at.get())
            .arg(next.created_at.get())
            .arg(next.next_due.get())
            .arg(id)
            .arg(event)
            .arg(limits.retention_seconds)
            .arg(limits.capacity)
            .arg(if next.paused { "1" } else { "0" });
        if let Some((_, digest)) = receipt {
            cmd.arg(digest);
        }
        let (status, cursor): (i64, String) =
            redis::from_redis_value(self.backend.execute(cmd, true).await?)
                .map_err(|_| Error::Malformed)?;
        match status {
            1 if cursor.is_empty() => Ok(Some(None)),
            1 => Ok(Some(Some(Cursor::new(cursor)?))),
            2 if receipt.is_some() => Ok(None),
            -1 => Err(Error::Missing),
            -2 => Err(Error::Conflict),
            -5 => Err(Error::OutboxCapacity),
            _ => Err(Error::Malformed),
        }
    }
    pub async fn publish_expired_event_page(
        &self,
        cursor: u64,
        count: usize,
        limits: EventLimits,
    ) -> Result<ExpiryProgress, Error> {
        self.publish_expired_page_matching(cursor, count, limits, false)
            .await
    }

    pub async fn publish_tenant_expired_event_page(
        &self,
        cursor: u64,
        count: usize,
        limits: EventLimits,
    ) -> Result<ExpiryProgress, Error> {
        self.publish_expired_page_matching(cursor, count, limits, true)
            .await
    }

    async fn publish_expired_page_matching(
        &self,
        cursor: u64,
        count: usize,
        limits: EventLimits,
        tenant_only: bool,
    ) -> Result<ExpiryProgress, Error> {
        let pattern = if tenant_only {
            keys::literal_scan_prefix(&self.key("definition", ""))
        } else {
            "mcp:saved:v1:definition:*".into()
        };
        let (next, keys) = self.scan(cursor, &pattern, count).await?;
        let mut published = 0;
        for key in keys {
            let attempt = async {
                let (tenant, id) = key
                    .strip_prefix("mcp:saved:v1:definition:")
                    .and_then(|s| s.rsplit_once(':'))
                    .ok_or(Error::Malformed)?;
                // A longer tenant can share this Redis key prefix.
                if tenant_only && tenant != self.tenant().as_str() {
                    return Ok(false);
                }
                let target = self.for_tenant(TenantId::new(tenant)?);
                let id = SavedSearchId::new(id)?;
                let (raw, d) = match target.raw(&id).await {
                    Err(Error::Missing) => return Ok(false),
                    r => r?,
                };
                if d.expires_at.get() > target.now().await? {
                    return Ok(false);
                }
                let event = Event::definition(
                    &d,
                    crate::saved_events::codec::EventType::DefinitionExpired,
                    d.expires_at.get(),
                    &crate::saved_events::codec::event_id()?,
                )?;
                let mut cmd = redis::cmd("EVAL");
                cmd.arg(EXPIRY)
                    .arg(3)
                    .arg(&key)
                    .arg(target.key("event-expired", id.as_str()))
                    .arg(target.index("events"))
                    .arg(raw)
                    .arg(d.expires_at.get())
                    .arg(event.bytes()?)
                    .arg(limits.retention_seconds)
                    .arg(limits.capacity);
                let (status, _): (i64, String) =
                    redis::from_redis_value(target.backend.execute(cmd, true).await?)
                        .map_err(|_| Error::Malformed)?;
                match status {
                    1 => Ok(true),
                    0 => Ok(false),
                    -5 => Err(Error::OutboxCapacity),
                    _ => Err(Error::Malformed),
                }
            }
            .await;
            match attempt {
                Ok(true) => published += 1,
                Ok(false) => {}
                Err(error) => {
                    return Ok(ExpiryProgress {
                        cursor,
                        published,
                        failure: Some(error),
                    });
                }
            }
        }
        Ok(ExpiryProgress {
            cursor: next,
            published,
            failure: None,
        })
    }
}
