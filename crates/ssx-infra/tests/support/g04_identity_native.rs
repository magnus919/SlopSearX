//! Native OAuth and portal store calls on the caller's exclusive private fixture.
use super::persistence::{Store, server_ms, sha256};
use aws_lc_rs::hmac;
use serde_json::{Value, json};
use ssx_application::browser_identity::BrowserIdentity;
use ssx_domain::{
    browser_identity::{
        BrowserAuditAction, BrowserAuditOutcome, BrowserAuditReason, BrowserError,
        BrowserMembership, BrowserPrincipal, BrowserSecret,
    },
    oauth::{
        ClientRegistration, CodeGrant, Denial, OAuthError, OAuthTtls, Secret, TokenKind,
        fingerprint,
    },
};
use ssx_infra::{
    browser_identity::{
        BrowserAuthority, BrowserAuthorityConfig, BrowserKeys, OidcSettings, StaticBrowserDirectory,
    },
    valkey::{browser_identity::BrowserStore, oauth::OAuthStore},
};
use std::{collections::BTreeSet, sync::Arc};

const ISSUER: &str = "https://issuer.example.invalid";
const CLIENT: &str = "g04-native-browser";
const CALLBACK: &str = "https://portal.example.invalid/auth/callback";
const BROWSER_KEY: &str = "g04-native-browser-hmac-key-for-test-only";
const OAUTH_SCOPE: &str = "g04-native-oauth-authority";
const NATIVE_CLIENT_ID: &str = "g04-native-oauth-client";
const BROWSER_HANDLE: &str = "g04-native-browser-opaque-session-handle";
const PENDING_TRANSACTION: &str = "g04-native-pending-oidc-transaction";

fn browser_secret(value: &str) -> BrowserSecret {
    BrowserSecret::new(value.into()).unwrap()
}

fn oauth(store: &Store<'_>) -> OAuthStore {
    OAuthStore::new(store.native(), OAUTH_SCOPE, OAuthTtls::default()).unwrap()
}

pub struct NativeIdentity {
    pub session_key: String,
    pub audit_prefix: String,
    pub quota_key: String,
    pub quota_deadline: i64,
    pub retained_code: Secret,
    pub retained_access: Secret,
    pub retained_refresh: Secret,
}

fn missing<T>(result: Result<T, OAuthError>) {
    assert!(matches!(result, Err(OAuthError::Denied(Denial::Missing))));
}

fn actions() -> BTreeSet<String> {
    BTreeSet::from(["workflow.read".into()])
}

fn portal_prefix() -> String {
    format!(
        "portal:native:v1:{}",
        sha256(format!("{ISSUER}\0{CLIENT}\0{CALLBACK}").as_bytes())
    )
}

fn handle_key(kind: &str, handle: &str) -> String {
    let tag = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, BROWSER_KEY.as_bytes()),
        handle.as_bytes(),
    );
    let keyed: String = tag
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}:{kind}:{keyed}", portal_prefix())
}

async fn portal(store: &Store<'_>, revision: u64) -> BrowserAuthority {
    let directory = StaticBrowserDirectory::new(vec![BrowserPrincipal {
        principal_id: "g04-principal".into(),
        issuer: ISSUER.into(),
        subject: "g04-subject".into(),
        revision,
        enabled: true,
        memberships: vec![BrowserMembership {
            tenant_id: "g04-tenant".into(),
            display_name: "Fixture tenant".into(),
            grants: actions(),
            revision: 1,
            enabled: true,
        }],
    }])
    .unwrap();
    let options = BrowserAuthorityConfig::new(
        OidcSettings::new(
            ISSUER.into(),
            CLIENT.into(),
            browser_secret("g04-idp-fixture-only"),
            CALLBACK.into(),
        )
        .unwrap(),
        BrowserKeys::new(browser_secret(BROWSER_KEY), None).unwrap(),
        browser_secret("g04-native-audit-fixture-key-not-a-secret"),
        Vec::new(),
    );
    BrowserAuthority::new(
        BrowserStore::new(store.native()),
        Arc::new(directory),
        options,
    )
    .await
    .unwrap()
}

pub async fn denies_legacy(store: &Store<'_>, legacy: &Value) {
    let tokens = oauth(store);
    let name = |kind: &str| legacy["names"][kind].as_str().unwrap();
    let secret = |kind: &str| Secret::new(name(kind).into()).unwrap();
    missing(tokens.get_client(name("client")).await);
    missing(tokens.load_code(&secret("code")).await);
    missing(
        tokens
            .load_token(TokenKind::Access, &secret("access"))
            .await,
    );
    missing(
        tokens
            .load_token(TokenKind::Refresh, &secret("refresh"))
            .await,
    );
    let portal = portal(store, 1).await;
    let handle = browser_secret(legacy["handle"].as_str().unwrap());
    assert!(matches!(
        portal.resolve(&handle, &actions()).await,
        Err(BrowserError::Missing)
    ));
}

pub async fn exercise(store: &Store<'_>) -> NativeIdentity {
    let tokens = oauth(store);
    tokens
        .register_client(ClientRegistration {
            client_id: NATIVE_CLIENT_ID.into(),
            metadata: json!({
                "redirect_uris":["http://localhost/cb"],
                "token_endpoint_auth_method":"none",
                "grant_types":["authorization_code","refresh_token"],
                "response_types":["code"],
            })
            .as_object()
            .unwrap()
            .clone(),
            client_secret: None,
        })
        .await
        .unwrap();
    let grant = CodeGrant {
        client_id: NATIVE_CLIENT_ID.into(),
        scopes: vec!["read".into()],
        code_challenge: "g04-synthetic-pkce-challenge".into(),
        redirect_uri: "http://localhost/cb".into(),
        redirect_uri_provided_explicitly: true,
        resource: Some("https://issuer.example.invalid/mcp".into()),
        subject: Some("g04-machine".into()),
    };
    let code = tokens.create_code(grant.clone()).await.unwrap();
    let (first, second) = tokio::join!(
        tokens.redeem_code(&code.code, &grant),
        tokens.redeem_code(&code.code, &grant),
    );
    let pair = match (first, second) {
        (Ok(pair), Err(OAuthError::Denied(Denial::Missing | Denial::Conflict)))
        | (Err(OAuthError::Denied(Denial::Missing | Denial::Conflict)), Ok(pair)) => pair,
        _ => panic!("expected one native OAuth redemption"),
    };
    missing(tokens.load_code(&code.code).await);
    let rotated = tokens
        .rotate_refresh(&pair.refresh_token, &pair.grant, &[])
        .await
        .unwrap();
    missing(
        tokens
            .load_token(TokenKind::Refresh, &pair.refresh_token)
            .await,
    );
    missing(
        tokens
            .load_token(TokenKind::Access, &pair.access_token)
            .await,
    );
    tokens
        .revoke(TokenKind::Access, &rotated.access_token, NATIVE_CLIENT_ID)
        .await
        .unwrap();
    missing(
        tokens
            .load_token(TokenKind::Access, &rotated.access_token)
            .await,
    );
    missing(
        tokens
            .load_token(TokenKind::Refresh, &rotated.refresh_token)
            .await,
    );
    let code = tokens.create_code(grant.clone()).await.unwrap();
    let retained = tokens.redeem_code(&code.code, &grant).await.unwrap();
    tokens
        .load_token(TokenKind::Access, &retained.access_token)
        .await
        .unwrap();
    let unredeemed = tokens.create_code(grant.clone()).await.unwrap();
    let short_codes = OAuthStore::new(
        store.native(),
        OAUTH_SCOPE,
        OAuthTtls {
            code: 1,
            ..OAuthTtls::default()
        },
    )
    .unwrap();
    let expiring = short_codes.create_code(grant).await.unwrap();
    tokens.load_code(&expiring.code).await.unwrap();
    let expiring_key = format!(
        "mcp:oauth:v1:{{{}}}:code:{}",
        fingerprint(OAUTH_SCOPE.as_bytes()),
        expiring.code.fingerprint()
    );
    assert_eq!(
        super::deadline(store, &expiring_key),
        expiring.expires_at as i64
    );
    super::expires(store, &expiring_key).await;
    missing(tokens.load_code(&expiring.code).await);

    let browser_store = BrowserStore::new(store.native());
    let epoch = u64::try_from(server_ms(&mut store.connection())).unwrap();
    let transaction_handle = "g04-native-oidc-state";
    let transaction_key = handle_key("oidc", transaction_handle);
    let transaction = json!({
        "schema":1,"created_ms":epoch,"expires_ms":epoch+600_000,
        "state":"s".repeat(43),"nonce":"n".repeat(43),"verifier":"v".repeat(43),
        "return_to":"/workflows",
    });
    let authority = portal(store, 1).await;
    let transaction_secret = browser_secret(transaction_handle);
    browser_store
        .change(
            "create",
            &[&transaction_key],
            "",
            &transaction,
            epoch + 600_000,
        )
        .await
        .unwrap();
    assert!(matches!(
        authority
            .complete("code=fixture&state=wrong", &transaction_secret, None)
            .await,
        Err(BrowserError::Denied)
    ));
    let (_, raw) = browser_store.read::<Value>(&transaction_key).await.unwrap();
    assert_eq!(
        browser_store
            .change(
                "consume",
                &[&transaction_key],
                "stale",
                &transaction,
                epoch + 600_000
            )
            .await,
        Err(BrowserError::Conflict)
    );
    browser_store
        .change(
            "consume",
            &[&transaction_key],
            &raw,
            &transaction,
            epoch + 600_000,
        )
        .await
        .unwrap();
    assert_eq!(
        browser_store
            .change(
                "consume",
                &[&transaction_key],
                &raw,
                &transaction,
                epoch + 600_000
            )
            .await,
        Err(BrowserError::Missing)
    );

    let query = format!("code=fixture&state={}", "s".repeat(43));
    assert!(matches!(
        authority.complete(&query, &transaction_secret, None).await,
        Err(BrowserError::Missing)
    ));

    let pending_key = handle_key("oidc", PENDING_TRANSACTION);
    browser_store
        .change("create", &[&pending_key], "", &transaction, epoch + 600_000)
        .await
        .unwrap();

    let session = json!({
        "schema":1, "principal_id":"g04-principal", "issuer":ISSUER, "active_tenant":"g04-tenant",
        "authenticated_ms":epoch, "created_ms":epoch, "last_seen_ms":epoch,
        "idle_expires_ms":epoch+60_000, "absolute_expires_ms":epoch+300_000,
        "principal_revision":1, "membership_revision":1, "csrf_secret":"s".repeat(43),
        "generation":1, "refresh_revision":0,
    });
    let expired_handle = "g04-native-expired-session-fixture";
    let expired_key = handle_key("session", expired_handle);
    let mut expired_session = session.clone();
    expired_session["idle_expires_ms"] = json!(epoch);
    browser_store
        .change(
            "create",
            &[&expired_key],
            "",
            &expired_session,
            epoch + 300_000,
        )
        .await
        .unwrap();
    assert!(matches!(
        authority
            .resolve(&browser_secret(expired_handle), &actions())
            .await,
        Err(BrowserError::Expired)
    ));
    browser_store.revoke(&[&expired_key]).await.unwrap();

    let revoked_key = handle_key("session", "g04-native-revocation-fixture");
    browser_store
        .change("create", &[&revoked_key], "", &session, epoch + 300_000)
        .await
        .unwrap();
    let old_handle = browser_secret("g04-native-revocation-fixture");
    assert!(
        portal(store, 1)
            .await
            .resolve(&old_handle, &actions())
            .await
            .is_ok()
    );
    assert!(matches!(
        portal(store, 2)
            .await
            .resolve(&old_handle, &actions())
            .await,
        Err(BrowserError::Revoked)
    ));
    assert!(matches!(
        portal(store, 1)
            .await
            .resolve(&old_handle, &actions())
            .await,
        Err(BrowserError::Missing)
    ));
    let session_key = handle_key("session", BROWSER_HANDLE);
    browser_store
        .change("create", &[&session_key], "", &session, epoch + 300_000)
        .await
        .unwrap();
    let active = authority
        .resolve(&browser_secret(BROWSER_HANDLE), &actions())
        .await
        .unwrap();
    let context = active.context.unwrap();
    assert_eq!(context.tenant_id, "g04-tenant");
    let audit_prefix = format!("{}:audit", portal_prefix());
    authority
        .audit(
            "g04-native-audit",
            BrowserAuditAction::Login,
            BrowserAuditOutcome::Succeeded,
            BrowserAuditReason::Ok,
            Some(&context),
            None,
        )
        .await
        .unwrap();
    let quota_prefix = handle_key("rate", "g04-native-browser-login");
    let quota_wait = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while server_ms(&mut store.connection()).rem_euclid(3000) > 2500 {
        assert!(
            std::time::Instant::now() < quota_wait,
            "fixture rate bucket did not advance"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(browser_store.rate(&quota_prefix, 1, 3).await.unwrap());
    assert!(!browser_store.rate(&quota_prefix, 1, 3).await.unwrap());
    let newest = server_ms(&mut store.connection()).div_euclid(3000);
    let quota_key = format!("{quota_prefix}:{newest}");
    let quota_deadline = super::deadline(store, &quota_key);
    assert!(quota_deadline > 0);

    NativeIdentity {
        session_key,
        audit_prefix,
        quota_key,
        quota_deadline,
        retained_code: unredeemed.code,
        retained_access: retained.access_token,
        retained_refresh: retained.refresh_token,
    }
}

impl NativeIdentity {
    pub fn keys(&self) -> BTreeSet<String> {
        let prefix = format!("mcp:oauth:v1:{{{}}}", fingerprint(OAUTH_SCOPE.as_bytes()));
        BTreeSet::from([
            format!(
                "{prefix}:client:{}",
                fingerprint(NATIVE_CLIENT_ID.as_bytes())
            ),
            format!("{prefix}:code:{}", self.retained_code.fingerprint()),
            format!("{prefix}:access:{}", self.retained_access.fingerprint()),
            format!("{prefix}:refresh:{}", self.retained_refresh.fingerprint()),
            self.session_key.clone(),
            handle_key("oidc", PENDING_TRANSACTION),
        ])
    }

    pub fn original_reader_probe(&self) -> Value {
        json!({
            "names":{
                "client":NATIVE_CLIENT_ID,"code":self.retained_code.expose(),
                "access":self.retained_access.expose(),"refresh":self.retained_refresh.expose(),
            },
            "handle":BROWSER_HANDLE,
            "transaction":PENDING_TRANSACTION,
        })
    }

    pub async fn denies_after_rollback(&self, store: &Store<'_>) {
        let tokens = oauth(store);
        missing(tokens.get_client(NATIVE_CLIENT_ID).await);
        missing(tokens.load_code(&self.retained_code).await);
        missing(
            tokens
                .load_token(TokenKind::Access, &self.retained_access)
                .await,
        );
        missing(
            tokens
                .load_token(TokenKind::Refresh, &self.retained_refresh)
                .await,
        );
        let portal = portal(store, 1).await;
        assert!(matches!(
            portal
                .resolve(&browser_secret(BROWSER_HANDLE), &actions())
                .await,
            Err(BrowserError::Missing)
        ));
        let query = format!("code=fixture&state={}", "s".repeat(43));
        assert!(matches!(
            portal
                .complete(&query, &browser_secret(PENDING_TRANSACTION), None)
                .await,
            Err(BrowserError::Missing)
        ));
    }
}
