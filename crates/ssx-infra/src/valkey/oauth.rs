//! T04 authority. No local fallback, implicit retries or endpoint validation.
pub use super::census_support::TtlObservation;
use super::{Failure, Read, Valkey};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use ssx_domain::oauth::*;
use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
};
const TRANSITION: &str = include_str!("oauth/transition.lua");
const SCHEMA: u8 = 1;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record<T> {
    schema: u8,
    kind: String,
    expires_at: u64,
    data: T,
}
struct Snapshot<T> {
    raw: String,
    record: Record<T>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredClient {
    client_id: String,
    client_secret: Option<String>,
    metadata: serde_json::Map<String, serde_json::Value>,
}
impl From<ClientRegistration> for StoredClient {
    fn from(v: ClientRegistration) -> Self {
        Self {
            client_id: v.client_id,
            client_secret: v.client_secret.map(|s| s.expose().into()),
            metadata: v.metadata,
        }
    }
}
impl StoredClient {
    fn validate(&self) -> bool {
        valid_text(&self.client_id)
            && self.metadata.len() <= 64
            && !self.metadata.contains_key("client_id")
            && !self.metadata.contains_key("client_secret")
            && self
                .client_secret
                .as_ref()
                .is_none_or(|v| !v.is_empty() && v.len() <= 4096)
    }
    fn public(self) -> Result<ClientRegistration, OAuthError> {
        Ok(ClientRegistration {
            client_id: self.client_id,
            client_secret: self
                .client_secret
                .map(Secret::new)
                .transpose()
                .map_err(|_| OAuthError::Malformed)?,
            metadata: self.metadata,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Linked {
    grant: TokenGrant,
    counterpart: String,
    counterpart_expires_at: u64,
}
struct Change {
    key: String,
    before: String,
    after: String,
    expires: u64,
    authorize: u64,
}
impl Change {
    fn retain<T>(key: String, v: &Snapshot<T>, authorize: bool) -> Self {
        Self {
            key,
            before: v.raw.clone(),
            after: v.raw.clone(),
            expires: v.record.expires_at,
            authorize: if authorize { v.record.expires_at } else { 0 },
        }
    }
    fn delete<T>(key: String, v: &Snapshot<T>, authorize: bool) -> Self {
        Self {
            key,
            before: v.raw.clone(),
            after: String::new(),
            expires: 0,
            authorize: if authorize { v.record.expires_at } else { 0 },
        }
    }
    fn absent(key: String) -> Self {
        Self {
            key,
            before: String::new(),
            after: String::new(),
            expires: 0,
            authorize: 0,
        }
    }
}
#[derive(Clone)]
pub struct OAuthStore {
    store: Arc<Valkey>,
    prefix: String,
    ttls: OAuthTtls,
}

/// One bounded read-only observation from the legacy Python OAuth namespace.
/// Values, raw keys, and identifiers are never included in the returned rows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LegacyOAuthCensusPage {
    pub kind: LegacyOAuthKind,
    pub has_more: bool,
    pub returned_records: usize,
    pub records: Vec<LegacyOAuthCensusRecord>,
    /// A sequential scan and reads, not a transactional snapshot.
    pub consistency: &'static str,
}

/// Process-local continuation for one legacy family scan.
///
/// This deliberately has no `Debug`, `Clone`, or serialization implementation.
/// It can contain raw legacy keys until the current SCAN reply has been drained.
pub struct LegacyOAuthCensusContinuation {
    kind: LegacyOAuthKind,
    owner_store: Arc<Valkey>,
    owner_prefix: String,
    next_scan_cursor: Option<u64>,
    staged_scan_cursor: Option<u64>,
    pending_keys: VecDeque<String>,
    poisoned: bool,
}

impl LegacyOAuthCensusContinuation {
    fn new(kind: LegacyOAuthKind, owner_store: Arc<Valkey>, owner_prefix: String) -> Self {
        Self {
            kind,
            owner_store,
            owner_prefix,
            next_scan_cursor: Some(0),
            staged_scan_cursor: None,
            pending_keys: VecDeque::new(),
            poisoned: false,
        }
    }

    fn scan_request_cursor(&self) -> Option<u64> {
        if self.poisoned || self.staged_scan_cursor.is_some() || !self.pending_keys.is_empty() {
            None
        } else {
            self.next_scan_cursor
        }
    }

    fn stage_scan_reply(
        &mut self,
        reply: redis::Value,
        expected_prefix: &str,
    ) -> Result<(), Failure> {
        if self.poisoned
            || self.staged_scan_cursor.is_some()
            || !self.pending_keys.is_empty()
            || self.next_scan_cursor.is_none()
        {
            self.poison();
            return Err(Failure::InvalidInput);
        }

        let (next_cursor, names) = match decode_legacy_scan_reply(reply, expected_prefix) {
            Ok(decoded) => decoded,
            Err(error) => {
                self.poison();
                return Err(error);
            }
        };

        self.pending_keys = VecDeque::from(names);
        self.staged_scan_cursor = Some(next_cursor);
        Ok(())
    }

    fn page_keys(&self) -> impl Iterator<Item = &String> {
        self.pending_keys.iter().take(LEGACY_OAUTH_MAX_PAGE_KEYS)
    }

    fn commit_page(&mut self, count: usize) -> Result<(), Failure> {
        if count > LEGACY_OAUTH_MAX_PAGE_KEYS || count > self.pending_keys.len() {
            self.poison();
            return Err(Failure::InvalidInput);
        }
        for _ in 0..count {
            self.pending_keys.pop_front();
        }
        if self.pending_keys.is_empty() {
            let next = self
                .staged_scan_cursor
                .take()
                .ok_or(Failure::InvalidInput)?;
            self.next_scan_cursor = (next != 0).then_some(next);
        }
        Ok(())
    }

    fn has_more(&self) -> bool {
        !self.poisoned
            && (self.staged_scan_cursor.is_some()
                || !self.pending_keys.is_empty()
                || self.next_scan_cursor.is_some())
    }

    fn poison(&mut self) {
        self.poisoned = true;
        self.next_scan_cursor = None;
        self.staged_scan_cursor = None;
        self.pending_keys.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyOAuthKind {
    Client,
    Code,
    Access,
    Refresh,
}

impl LegacyOAuthKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Code => "code",
            Self::Access => "access",
            Self::Refresh => "refresh",
        }
    }

    fn embedded_id_field(self) -> &'static str {
        match self {
            Self::Client => "client_id",
            Self::Code => "code",
            Self::Access | Self::Refresh => "token",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LegacyOAuthCensusRecord {
    /// SHA-256 of the exact legacy key bytes; the raw identifier is omitted.
    pub record_id: String,
    /// SHA-256 of exact persisted value bytes when a bounded string read succeeded.
    pub content_sha256: Option<String>,
    pub value_status: LegacyOAuthValueStatus,
    pub record_ttl: TtlObservation,
    /// Hashes allow cross-page binding checks without disclosing OAuth values.
    pub identity_id_sha256: Option<String>,
    pub identity_matches_key: Option<bool>,
    pub client_id_sha256: Option<String>,
    pub counterpart_id_sha256: Option<String>,
    pub logical_expiry_seconds: Option<f64>,
    pub logically_expired: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyOAuthValueStatus {
    IdentityMatchesKey,
    MissingDuringObservation,
    WrongType,
    Oversized,
    MalformedJson,
    MalformedRecord,
    IdentityMismatch,
}

const LEGACY_OAUTH_SCAN_COUNT: usize = 32;
const LEGACY_OAUTH_MAX_PAGE_KEYS: usize = 128;
const LEGACY_OAUTH_MAX_SCAN_REPLY_KEYS: usize = 4_096;
const LEGACY_OAUTH_MAX_SCAN_REPLY_BYTES: usize = 1_048_576;
const LEGACY_OAUTH_MAX_KEY_BYTES: usize = 8_192;
const LEGACY_OAUTH_MAX_RECORD_BYTES: usize = 65_536;

fn decode_legacy_scan_reply(
    reply: redis::Value,
    expected_prefix: &str,
) -> Result<(u64, Vec<String>), Failure> {
    let (cursor_value, keys_value) = match reply {
        redis::Value::Array(mut values) if values.len() == 2 => {
            let keys = values.pop().ok_or(Failure::Malformed)?;
            let cursor = values.pop().ok_or(Failure::Malformed)?;
            (cursor, keys)
        }
        _ => return Err(Failure::Malformed),
    };
    let cursor: u64 = redis::from_redis_value(cursor_value).map_err(|_| Failure::Malformed)?;
    let keys = match keys_value {
        redis::Value::Array(keys) => keys,
        _ => return Err(Failure::Malformed),
    };
    if keys.len() > LEGACY_OAUTH_MAX_SCAN_REPLY_KEYS {
        return Err(Failure::Malformed);
    }

    let mut total_key_bytes = 0usize;
    let mut names = Vec::with_capacity(keys.len());
    for key in keys {
        let key_bytes = match &key {
            redis::Value::BulkString(bytes) => bytes.len(),
            redis::Value::SimpleString(text) => text.len(),
            _ => return Err(Failure::Malformed),
        };
        total_key_bytes = total_key_bytes
            .checked_add(key_bytes)
            .filter(|total| *total <= LEGACY_OAUTH_MAX_SCAN_REPLY_BYTES)
            .ok_or(Failure::Malformed)?;
        if key_bytes > LEGACY_OAUTH_MAX_KEY_BYTES {
            return Err(Failure::Malformed);
        }
        let name = match key {
            redis::Value::BulkString(bytes) => {
                String::from_utf8(bytes).map_err(|_| Failure::Malformed)?
            }
            redis::Value::SimpleString(text) => text,
            _ => return Err(Failure::Malformed),
        };
        if !name.starts_with(expected_prefix) {
            return Err(Failure::Malformed);
        }
        names.push(name);
    }
    Ok((cursor, names))
}

fn error(e: Failure) -> OAuthError {
    match e {
        Failure::Closed => OAuthError::Closed,
        Failure::Unavailable => OAuthError::Unavailable,
        Failure::CompletionUnknown | Failure::ScriptErrorMayHaveWritten => {
            OAuthError::CompletionUnknown
        }
        Failure::Malformed => OAuthError::Malformed,
        Failure::InvalidInput => OAuthError::InvalidInput,
    }
}
fn valid_text(v: &str) -> bool {
    !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control)
}
fn validate_grant(v: &TokenGrant) -> Result<(), OAuthError> {
    if !valid_text(&v.client_id)
        || v.scopes.len() > 128
        || v.scopes.iter().any(|s| !valid_text(s))
        || v.resource
            .as_ref()
            .is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control))
        || v.subject
            .as_ref()
            .is_some_and(|s| s.len() > 4096 || s.chars().any(char::is_control))
    {
        Err(OAuthError::InvalidInput)
    } else {
        Ok(())
    }
}
fn validate_code(v: &CodeGrant) -> Result<(), OAuthError> {
    validate_grant(&TokenGrant::from(v))?;
    if !valid_text(&v.code_challenge) || !valid_text(&v.redirect_uri) {
        return Err(OAuthError::InvalidInput);
    }
    Ok(())
}
fn mint() -> Result<Secret, OAuthError> {
    let mut b = [0u8; 40];
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(&mut b)
        .map_err(|_| OAuthError::Unavailable)?;
    Secret::new(b.iter().map(|b| format!("{b:02x}")).collect())
        .map_err(|_| OAuthError::InvalidInput)
}
impl OAuthStore {
    /// Scope is a deployment authority identifier, not tenant membership. Sharing it
    /// shares machine OAuth authority; legacy Python keys are deliberately disjoint.
    pub fn new(store: Arc<Valkey>, authority: &str, ttls: OAuthTtls) -> Result<Self, OAuthError> {
        if !valid_text(authority) {
            return Err(OAuthError::InvalidInput);
        };
        Ok(Self {
            store,
            prefix: format!("mcp:oauth:v1:{{{}}}", fingerprint(authority.as_bytes())),
            ttls: ttls.validate().map_err(|_| OAuthError::InvalidInput)?,
        })
    }
    fn key(&self, kind: &str, id: &str) -> String {
        format!("{}:{kind}:{id}", self.prefix)
    }
    fn client_key(&self, id: &str) -> String {
        self.key("client", &fingerprint(id.as_bytes()))
    }
    async fn now(&self) -> Result<u64, OAuthError> {
        Ok(self.store.quota_time().await.map_err(error)?.milliseconds())
    }

    /// Start an opaque scan continuation bound to this connection and authority.
    pub fn legacy_census_continuation(
        &self,
        kind: LegacyOAuthKind,
    ) -> LegacyOAuthCensusContinuation {
        LegacyOAuthCensusContinuation::new(kind, Arc::clone(&self.store), self.prefix.clone())
    }

    /// Inspect one bounded page of legacy Python OAuth records. The old
    /// namespace is global and has no authority partition, so this method
    /// does not infer tenant or authority ownership. Use one process-local
    /// continuation per family and repeat the full pass before reconciliation.
    pub async fn legacy_census_page(
        &self,
        continuation: &mut LegacyOAuthCensusContinuation,
    ) -> Result<LegacyOAuthCensusPage, Failure> {
        if !Arc::ptr_eq(&self.store, &continuation.owner_store)
            || self.prefix != continuation.owner_prefix
        {
            return Err(Failure::InvalidInput);
        }
        if continuation.poisoned {
            return Err(Failure::InvalidInput);
        }
        let kind = continuation.kind;
        let prefix = format!("mcp:oauth:{}:", kind.as_str());
        if let Some(cursor) = continuation.scan_request_cursor() {
            let mut scan = redis::cmd("SCAN");
            scan.arg(cursor)
                .arg("MATCH")
                .arg(super::keys::literal_scan_prefix(&prefix))
                .arg("COUNT")
                .arg(LEGACY_OAUTH_SCAN_COUNT);
            let reply = self.store.execute(scan, false).await?;
            continuation.stage_scan_reply(reply, &prefix)?;
        } else if continuation.pending_keys.is_empty() {
            return Err(Failure::InvalidInput);
        }
        if continuation.pending_keys.is_empty() {
            continuation.commit_page(0)?;
            return Ok(LegacyOAuthCensusPage {
                kind,
                has_more: continuation.has_more(),
                returned_records: 0,
                records: Vec::new(),
                consistency: "sequential_read_only_not_transactional",
            });
        }
        let now = self.store.quota_time().await?.milliseconds();
        let page_count = continuation
            .pending_keys
            .len()
            .min(LEGACY_OAUTH_MAX_PAGE_KEYS);
        let mut records = Vec::with_capacity(page_count);
        for name in continuation.page_keys() {
            let suffix = name.strip_prefix(&prefix).ok_or(Failure::Malformed)?;
            records.push(self.observe_legacy_record(kind, name, suffix, now).await?);
        }
        continuation.commit_page(records.len())?;
        Ok(LegacyOAuthCensusPage {
            kind,
            has_more: continuation.has_more(),
            returned_records: records.len(),
            records,
            consistency: "sequential_read_only_not_transactional",
        })
    }

    async fn observe_legacy_record(
        &self,
        kind: LegacyOAuthKind,
        key: &str,
        key_id: &str,
        now_ms: u64,
    ) -> Result<LegacyOAuthCensusRecord, Failure> {
        let mut observation = LegacyOAuthCensusRecord {
            record_id: super::census_support::digest(key.as_bytes()),
            content_sha256: None,
            value_status: LegacyOAuthValueStatus::MissingDuringObservation,
            record_ttl: super::census_support::ttl(self.store.as_ref(), key).await?,
            identity_id_sha256: None,
            identity_matches_key: None,
            client_id_sha256: None,
            counterpart_id_sha256: None,
            logical_expiry_seconds: None,
            logically_expired: None,
        };
        let mut type_cmd = redis::cmd("TYPE");
        type_cmd.arg(key);
        let key_type: String = redis::from_redis_value(self.store.execute(type_cmd, false).await?)
            .map_err(|_| Failure::Malformed)?;
        match key_type.as_str() {
            "none" => {}
            "string" => {
                let mut value_cmd = redis::cmd("GETRANGE");
                value_cmd.arg(key).arg(0).arg(LEGACY_OAUTH_MAX_RECORD_BYTES);
                let raw: Vec<u8> =
                    redis::from_redis_value(self.store.execute(value_cmd, false).await?)
                        .map_err(|_| Failure::Malformed)?;
                let mut after_cmd = redis::cmd("TYPE");
                after_cmd.arg(key);
                let after_type: String =
                    redis::from_redis_value(self.store.execute(after_cmd, false).await?)
                        .map_err(|_| Failure::Malformed)?;
                match after_type.as_str() {
                    "none" => {}
                    "string" if raw.len() > LEGACY_OAUTH_MAX_RECORD_BYTES => {
                        observation.value_status = LegacyOAuthValueStatus::Oversized;
                    }
                    "string" => {
                        observation.content_sha256 = Some(super::census_support::digest(&raw));
                        let value = match serde_json::from_slice::<serde_json::Value>(&raw) {
                            Ok(value) if value.is_object() => value,
                            Ok(_) => {
                                observation.value_status = LegacyOAuthValueStatus::MalformedRecord;
                                return Ok(observation);
                            }
                            Err(_) => {
                                observation.value_status = LegacyOAuthValueStatus::MalformedJson;
                                return Ok(observation);
                            }
                        };
                        let embedded = value[kind.embedded_id_field()]
                            .as_str()
                            .filter(|value| !value.is_empty());
                        observation.identity_id_sha256 =
                            embedded.map(|v| super::census_support::digest(v.as_bytes()));
                        observation.identity_matches_key = embedded.map(|value| value == key_id);
                        observation.value_status = match observation.identity_matches_key {
                            None => LegacyOAuthValueStatus::MalformedRecord,
                            Some(false) => LegacyOAuthValueStatus::IdentityMismatch,
                            Some(true) => LegacyOAuthValueStatus::IdentityMatchesKey,
                        };
                        observation.client_id_sha256 = value["client_id"]
                            .as_str()
                            .filter(|value| !value.is_empty())
                            .map(|v| super::census_support::digest(v.as_bytes()));
                        let counterpart_field = match kind {
                            LegacyOAuthKind::Access => Some("refresh_token"),
                            LegacyOAuthKind::Refresh => Some("access_token"),
                            _ => None,
                        };
                        observation.counterpart_id_sha256 = counterpart_field
                            .and_then(|field| value[field].as_str())
                            .filter(|value| !value.is_empty())
                            .map(|v| super::census_support::digest(v.as_bytes()));
                        let expiry = if kind == LegacyOAuthKind::Client {
                            None
                        } else {
                            value["expires_at"]
                                .as_f64()
                                .filter(|v| v.is_finite() && *v >= 0.0)
                        };
                        observation.logical_expiry_seconds = expiry;
                        observation.logically_expired = expiry.map(|v| v <= now_ms as f64 / 1000.0);
                    }
                    _ => observation.value_status = LegacyOAuthValueStatus::WrongType,
                }
            }
            _ => observation.value_status = LegacyOAuthValueStatus::WrongType,
        }
        Ok(observation)
    }
    async fn read<T: DeserializeOwned>(
        &self,
        key: &str,
        kind: &str,
    ) -> Result<Snapshot<T>, OAuthError> {
        let raw = match self.store.get(key).await {
            Read::Found(v) => v,
            Read::Missing => return Err(OAuthError::Denied(Denial::Missing)),
            Read::Unavailable => return Err(OAuthError::Unavailable),
            Read::Closed => return Err(OAuthError::Closed),
            Read::Malformed => return Err(OAuthError::Malformed),
        };
        if raw.len() > 65536 {
            return Err(OAuthError::Malformed);
        };
        let raw = String::from_utf8(raw).map_err(|_| OAuthError::Malformed)?;
        let record: Record<T> = serde_json::from_str(&raw).map_err(|_| OAuthError::Malformed)?;
        if record.schema != SCHEMA
            || record.kind != kind
            || record.expires_at > 9_007_199_254_740_991
        {
            return Err(OAuthError::Malformed);
        };
        if record.expires_at <= self.now().await? {
            return Err(OAuthError::Denied(Denial::Expired));
        };
        Ok(Snapshot { raw, record })
    }
    fn create<T: Serialize>(
        &self,
        key: String,
        kind: &str,
        data: T,
        now: u64,
        ttl: u64,
    ) -> Result<Change, OAuthError> {
        let expires = now
            .checked_add(ttl * 1000)
            .ok_or(OAuthError::InvalidInput)?;
        let after = serde_json::to_string(&Record {
            schema: SCHEMA,
            kind: kind.into(),
            expires_at: expires,
            data,
        })
        .map_err(|_| OAuthError::InvalidInput)?;
        if after.len() > 65536 {
            return Err(OAuthError::InvalidInput);
        };
        Ok(Change {
            key,
            before: String::new(),
            after,
            expires,
            authorize: 0,
        })
    }
    async fn commit(&self, changes: Vec<Change>) -> Result<(), OAuthError> {
        let keys: Vec<_> = changes.iter().map(|v| &v.key).collect();
        if keys.iter().collect::<BTreeSet<_>>().len() != keys.len() {
            return Err(OAuthError::InvalidInput);
        };
        let before: Vec<_> = changes.iter().map(|v| &v.before).collect();
        let after: Vec<_> = changes.iter().map(|v| &v.after).collect();
        let expiry: Vec<_> = changes.iter().map(|v| v.expires).collect();
        let auth: Vec<_> = changes.iter().map(|v| v.authorize).collect();
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(TRANSITION).arg(keys.len()).arg(keys);
        for arg in [
            serde_json::to_string(&before),
            serde_json::to_string(&after),
            serde_json::to_string(&expiry),
            serde_json::to_string(&auth),
        ] {
            cmd.arg(arg.map_err(|_| OAuthError::InvalidInput)?);
        }
        let result: i64 =
            redis::from_redis_value(self.store.execute(cmd, true).await.map_err(error)?)
                .map_err(|_| OAuthError::Malformed)?;
        match result {
            1 => Ok(()),
            -1 => Err(OAuthError::Denied(Denial::Conflict)),
            -2 => Err(OAuthError::Denied(Denial::Expired)),
            _ => Err(OAuthError::Malformed),
        }
    }
    async fn client(&self, id: &str) -> Result<Snapshot<StoredClient>, OAuthError> {
        if id.len() > 4096 || id.chars().any(char::is_control) {
            return Err(OAuthError::InvalidInput);
        };
        let v = self
            .read::<StoredClient>(&self.client_key(id), "client")
            .await?;
        if v.record.data.client_id != id || !v.record.data.validate() {
            return Err(OAuthError::Malformed);
        };
        Ok(v)
    }
    pub async fn register_client(&self, client: ClientRegistration) -> Result<(), OAuthError> {
        let stored = StoredClient::from(client);
        if !stored.validate() {
            return Err(OAuthError::InvalidInput);
        }
        let change = self.create(
            self.client_key(&stored.client_id),
            "client",
            &stored,
            self.now().await?,
            self.ttls.client,
        )?;
        self.commit(vec![change]).await
    }

    pub async fn get_client(&self, id: &str) -> Result<ClientRegistration, OAuthError> {
        self.client(id).await?.record.data.public()
    }
    pub async fn create_code(&self, grant: CodeGrant) -> Result<IssuedCode, OAuthError> {
        validate_code(&grant)?;
        let client = self.client(&grant.client_id).await?;
        if !client
            .record
            .data
            .metadata
            .get("redirect_uris")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|uris| {
                uris.iter()
                    .any(|uri| uri.as_str() == Some(grant.redirect_uri.as_str()))
            })
        {
            return Err(OAuthError::Denied(Denial::Binding));
        };
        let code = mint()?;
        let new = self.create(
            self.key("code", &code.fingerprint()),
            "code",
            grant.clone(),
            self.now().await?,
            self.ttls.code,
        )?;
        let expires_at = new.expires;
        self.commit(vec![
            Change::retain(self.client_key(&grant.client_id), &client, true),
            new,
        ])
        .await?;
        Ok(IssuedCode {
            code,
            grant,
            expires_at,
        })
    }
    pub async fn load_code(&self, code: &Secret) -> Result<IssuedCode, OAuthError> {
        let v = self
            .read::<CodeGrant>(&self.key("code", &code.fingerprint()), "code")
            .await?;
        validate_code(&v.record.data).map_err(|_| OAuthError::Malformed)?;
        Ok(IssuedCode {
            code: code.clone(),
            grant: v.record.data,
            expires_at: v.record.expires_at,
        })
    }
    fn pair(&self, grant: TokenGrant, now: u64) -> Result<(TokenPair, Vec<Change>), OAuthError> {
        let access = mint()?;
        let refresh = mint()?;
        let access_expires = now + self.ttls.access * 1000;
        let refresh_expires = now + self.ttls.refresh * 1000;
        let a = self.create(
            self.key("access", &access.fingerprint()),
            "access",
            Linked {
                grant: grant.clone(),
                counterpart: refresh.fingerprint(),
                counterpart_expires_at: refresh_expires,
            },
            now,
            self.ttls.access,
        )?;
        let r = self.create(
            self.key("refresh", &refresh.fingerprint()),
            "refresh",
            Linked {
                grant: grant.clone(),
                counterpart: access.fingerprint(),
                counterpart_expires_at: access_expires,
            },
            now,
            self.ttls.refresh,
        )?;
        Ok((
            TokenPair {
                access_token: access,
                refresh_token: refresh,
                grant,
                expires_in: self.ttls.access,
            },
            vec![a, r],
        ))
    }
    pub async fn redeem_code(
        &self,
        code: &Secret,
        expected: &CodeGrant,
    ) -> Result<TokenPair, OAuthError> {
        let key = self.key("code", &code.fingerprint());
        let current = self.read::<CodeGrant>(&key, "code").await?;
        validate_code(&current.record.data).map_err(|_| OAuthError::Malformed)?;
        if &current.record.data != expected {
            return Err(OAuthError::Denied(Denial::Binding));
        };
        validate_grant(&TokenGrant::from(expected))?;
        let client = self.client(&expected.client_id).await?;
        let (pair, mut changes) = self.pair(TokenGrant::from(expected), self.now().await?)?;
        changes.push(Change::delete(key, &current, true));
        changes.push(Change::retain(
            self.client_key(&expected.client_id),
            &client,
            true,
        ));
        self.commit(changes).await?;
        Ok(pair)
    }
    async fn linked(
        &self,
        kind: TokenKind,
        token: &Secret,
    ) -> Result<(Snapshot<Linked>, Vec<Change>), OAuthError> {
        let (name, other) = match kind {
            TokenKind::Access => ("access", "refresh"),
            TokenKind::Refresh => ("refresh", "access"),
        };
        let id = token.fingerprint();
        let key = self.key(name, &id);
        let current = self.read::<Linked>(&key, name).await?;
        validate_grant(&current.record.data.grant).map_err(|_| OAuthError::Malformed)?;
        let linked = &current.record.data;
        if linked.counterpart.len() != 64
            || !linked.counterpart.bytes().all(|v| v.is_ascii_hexdigit())
        {
            return Err(OAuthError::Malformed);
        };
        let other_key = self.key(other, &linked.counterpart);
        let mut changes = vec![Change::delete(key, &current, true)];
        match self.read::<Linked>(&other_key, other).await {
            Ok(peer) => {
                if peer.record.data.counterpart != id
                    || peer.record.data.grant != linked.grant
                    || peer.record.expires_at != linked.counterpart_expires_at
                    || peer.record.data.counterpart_expires_at != current.record.expires_at
                {
                    return Err(OAuthError::Malformed);
                };
                changes.push(Change::delete(other_key, &peer, false));
            }
            Err(OAuthError::Denied(Denial::Missing | Denial::Expired)) => {
                if linked.counterpart_expires_at > self.now().await? {
                    return Err(OAuthError::Malformed);
                };
                changes.push(Change::absent(other_key));
            }
            Err(e) => return Err(e),
        };
        Ok((current, changes))
    }
    pub async fn load_token(
        &self,
        kind: TokenKind,
        token: &Secret,
    ) -> Result<LoadedGrant, OAuthError> {
        let (record, _) = self.linked(kind, token).await?;
        Ok(LoadedGrant {
            grant: record.record.data.grant,
            expires_at: record.record.expires_at,
        })
    }
    pub async fn rotate_refresh(
        &self,
        token: &Secret,
        expected: &TokenGrant,
        scopes: &[String],
    ) -> Result<TokenPair, OAuthError> {
        let (current, mut changes) = self.linked(TokenKind::Refresh, token).await?;
        if &current.record.data.grant != expected {
            return Err(OAuthError::Denied(Denial::Binding));
        };
        if scopes.iter().any(|s| !expected.scopes.contains(s)) {
            return Err(OAuthError::Denied(Denial::Scope));
        };
        let mut grant = expected.clone();
        if !scopes.is_empty() {
            grant.scopes = scopes.to_vec()
        };
        validate_grant(&grant)?;
        let client = self.client(&grant.client_id).await?;
        let (pair, new) = self.pair(grant, self.now().await?)?;
        changes.extend(new);
        changes.push(Change::retain(
            self.client_key(&expected.client_id),
            &client,
            true,
        ));
        self.commit(changes).await?;
        Ok(pair)
    }
    pub async fn revoke(
        &self,
        kind: TokenKind,
        token: &Secret,
        client_id: &str,
    ) -> Result<(), OAuthError> {
        let (current, changes) = self.linked(kind, token).await?;
        if current.record.data.grant.client_id != client_id {
            return Err(OAuthError::Denied(Denial::Binding));
        };
        self.commit(changes).await
    }
}
impl ssx_application::oauth::OAuthState for OAuthStore {
    fn now_ms(&self) -> ssx_application::PortFuture<'_, Result<u64, OAuthError>> {
        Box::pin(self.now())
    }
    fn register_client(
        &self,
        v: ClientRegistration,
    ) -> ssx_application::PortFuture<'_, Result<(), OAuthError>> {
        Box::pin(self.register_client(v))
    }
    fn get_client<'a>(
        &'a self,
        id: &'a str,
    ) -> ssx_application::PortFuture<'a, Result<ClientRegistration, OAuthError>> {
        Box::pin(self.get_client(id))
    }
    fn create_code(
        &self,
        v: CodeGrant,
    ) -> ssx_application::PortFuture<'_, Result<IssuedCode, OAuthError>> {
        Box::pin(self.create_code(v))
    }
    fn load_code<'a>(
        &'a self,
        v: &'a Secret,
    ) -> ssx_application::PortFuture<'a, Result<IssuedCode, OAuthError>> {
        Box::pin(self.load_code(v))
    }
    fn redeem_code<'a>(
        &'a self,
        v: &'a Secret,
        b: &'a CodeGrant,
    ) -> ssx_application::PortFuture<'a, Result<TokenPair, OAuthError>> {
        Box::pin(self.redeem_code(v, b))
    }
    fn load_token<'a>(
        &'a self,
        k: TokenKind,
        v: &'a Secret,
    ) -> ssx_application::PortFuture<'a, Result<LoadedGrant, OAuthError>> {
        Box::pin(self.load_token(k, v))
    }
    fn rotate_refresh<'a>(
        &'a self,
        v: &'a Secret,
        b: &'a TokenGrant,
        s: &'a [String],
    ) -> ssx_application::PortFuture<'a, Result<TokenPair, OAuthError>> {
        Box::pin(self.rotate_refresh(v, b, s))
    }
    fn revoke<'a>(
        &'a self,
        k: TokenKind,
        v: &'a Secret,
        c: &'a str,
    ) -> ssx_application::PortFuture<'a, Result<(), OAuthError>> {
        Box::pin(self.revoke(k, v, c))
    }
}

#[cfg(test)]
mod census_tests {
    use super::*;

    fn scan_reply(cursor: u64, names: Vec<String>) -> redis::Value {
        redis::Value::Array(vec![
            redis::Value::BulkString(cursor.to_string().into_bytes()),
            redis::Value::Array(
                names
                    .into_iter()
                    .map(|name| redis::Value::BulkString(name.into_bytes()))
                    .collect(),
            ),
        ])
    }

    fn test_store() -> OAuthStore {
        let valkey = Arc::new(
            Valkey::new(
                "redis://127.0.0.1:6379",
                std::time::Duration::from_millis(100),
            )
            .unwrap(),
        );
        OAuthStore::new(valkey, "census-test-authority", OAuthTtls::default()).unwrap()
    }

    #[test]
    fn legacy_scan_reply_spills_without_loss_or_rescan() {
        let prefix = "mcp:oauth:code:";
        let expected = (0..LEGACY_OAUTH_MAX_PAGE_KEYS + 1)
            .map(|index| format!("{prefix}synthetic-code-{index:03}"))
            .collect::<Vec<_>>();
        let store = test_store();
        let mut continuation = store.legacy_census_continuation(LegacyOAuthKind::Code);

        let mut scan_requests = vec![continuation.scan_request_cursor().unwrap()];
        continuation
            .stage_scan_reply(scan_reply(41, expected.clone()), prefix)
            .unwrap();
        assert_eq!(continuation.scan_request_cursor(), None);

        let first_page = continuation.page_keys().cloned().collect::<Vec<_>>();
        assert_eq!(first_page.len(), LEGACY_OAUTH_MAX_PAGE_KEYS);
        continuation.commit_page(first_page.len()).unwrap();
        assert_eq!(continuation.scan_request_cursor(), None);

        let second_page = continuation.page_keys().cloned().collect::<Vec<_>>();
        assert_eq!(second_page.len(), 1);
        continuation.commit_page(second_page.len()).unwrap();
        assert_eq!(continuation.scan_request_cursor(), Some(41));
        scan_requests.push(continuation.scan_request_cursor().unwrap());

        let mut returned = first_page;
        returned.extend(second_page);
        assert_eq!(returned, expected);
        assert_eq!(scan_requests, [0, 41]);

        continuation
            .stage_scan_reply(scan_reply(0, Vec::new()), prefix)
            .unwrap();
        continuation.commit_page(0).unwrap();
        assert!(!continuation.has_more());
        assert_eq!(continuation.scan_request_cursor(), None);

        let mut entry_overflow = test_store().legacy_census_continuation(LegacyOAuthKind::Code);
        let too_many = (0..LEGACY_OAUTH_MAX_SCAN_REPLY_KEYS + 1)
            .map(|index| format!("{prefix}entry-{index:04}"))
            .collect();
        assert_eq!(
            entry_overflow.stage_scan_reply(scan_reply(17, too_many), prefix),
            Err(Failure::Malformed)
        );
        assert!(!entry_overflow.has_more());
        assert!(entry_overflow.pending_keys.is_empty());

        let mut byte_overflow = test_store().legacy_census_continuation(LegacyOAuthKind::Code);
        let long_suffix = "x".repeat(LEGACY_OAUTH_MAX_KEY_BYTES - prefix.len());
        let too_many_bytes = (0..129).map(|_| format!("{prefix}{long_suffix}")).collect();
        assert_eq!(
            byte_overflow.stage_scan_reply(scan_reply(17, too_many_bytes), prefix),
            Err(Failure::Malformed)
        );
        assert!(!byte_overflow.has_more());
        assert!(byte_overflow.pending_keys.is_empty());

        let mut invalid_key = test_store().legacy_census_continuation(LegacyOAuthKind::Code);
        assert_eq!(
            invalid_key.stage_scan_reply(
                scan_reply(17, vec!["mcp:oauth:refresh:private".into()]),
                prefix
            ),
            Err(Failure::Malformed)
        );
        assert!(!invalid_key.has_more());
        assert!(invalid_key.pending_keys.is_empty());
    }

    #[tokio::test]
    async fn census_continuation_is_bound_to_store_and_authority() {
        let store = test_store();
        let mut continuation = store.legacy_census_continuation(LegacyOAuthKind::Code);
        let different_authority = OAuthStore {
            store: Arc::clone(&store.store),
            prefix: "mcp:oauth:v1:{different-authority}".into(),
            ttls: store.ttls,
        };
        assert_eq!(
            different_authority
                .legacy_census_page(&mut continuation)
                .await,
            Err(Failure::InvalidInput)
        );

        let different_store = test_store();
        assert_eq!(
            different_store.legacy_census_page(&mut continuation).await,
            Err(Failure::InvalidInput)
        );
        assert_eq!(continuation.scan_request_cursor(), Some(0));
    }
}
