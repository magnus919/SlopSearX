//! Native synthetic seed, using source-shaped JSON and the original Lua bytes.
use super::{
    OWNER, deadline,
    persistence::{Store, server_ms, sha256},
};
use aws_lc_rs::hmac;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const HMAC_KEY: &[u8] = b"g04-original-browser-key-for-test-only";
const ISSUER: &str = "https://issuer.example.invalid";
const BROWSER: &str = include_str!("../../../../slopsearx/portal_oidc.py");
const RATE: &str = include_str!("../../../../slopsearx/portal_rate_limit.py");

fn keyed(value: &str) -> String {
    hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, HMAC_KEY),
        value.as_bytes(),
    )
    .as_ref()
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect()
}

fn script(source: &'static str, name: &str) -> &'static str {
    source
        .split_once(name)
        .unwrap()
        .1
        .split_once("\"\"\"")
        .unwrap()
        .0
}

const SEED: &str = r#"
if redis.call('GET',KEYS[1])~=ARGV[1] then return 0 end
for i=2,#KEYS do
    if redis.call('EXISTS',KEYS[i])~=0 then return -1 end
end
for i=2,#KEYS do redis.call('SET',KEYS[i],ARGV[i],'PXAT',ARGV[#KEYS+1]) end
return 1
"#;

pub struct Legacy {
    pub handle: String,
    pub transaction: String,
    names: Value,
    pub keys: BTreeSet<String>,
    pub audit: String,
    pub quota: String,
    read_second: i64,
}

impl Legacy {
    pub fn seed(store: &Store<'_>, fresh_after_rollback: bool) -> Option<Self> {
        let (suffix, owner) = if fresh_after_rollback {
            ("rollback", "legacy:5")
        } else {
            ("source", "legacy:1")
        };
        let epoch_ms = server_ms(&mut store.connection());
        let read_second = epoch_ms.div_euclid(1_000);
        let deadline_ms = epoch_ms + 600_000;
        let horizon = read_second + 600;
        let handle = format!("g04-{suffix}-legacy-session-handle");
        let transaction = format!("g04-{suffix}-legacy-transaction-handle");
        let client = format!("g04-{suffix}-client");
        let code = format!("g04-{suffix}-code");
        let access = format!("g04-{suffix}-access");
        let refresh = format!("g04-{suffix}-refresh");
        let names = json!({"client":client,"code":code,"access":access,"refresh":refresh});
        let session_key = format!("portal:session:v1:{}", keyed(&handle));
        let transaction_key = format!("portal:oidc:v1:{}", keyed(&transaction));
        let transaction_data = json!({
            "state":"g04-state","nonce":"g04-nonce","verifier":"g04-test-only-verifier",
            "return_to":"/workflows","created_at":read_second
        });
        let rows = [
            (
                format!("mcp:oauth:client:{client}"),
                json!({
                    "client_id":client,"redirect_uris":["http://localhost/cb"],"client_secret":null,
                    "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
                    "token_endpoint_auth_method":"none",
                }),
            ),
            (
                format!("mcp:oauth:code:{code}"),
                json!({
                    "code":code,"client_id":client,"scopes":["read"],"expires_at":horizon,
                    "code_challenge":"g04-pkce-challenge","redirect_uri":"http://localhost/cb",
                    "redirect_uri_provided_explicitly":true,"resource":null,"subject":"fixture-machine",
                }),
            ),
            (
                format!("mcp:oauth:access:{access}"),
                json!({
                    "token":access,"client_id":client,"scopes":["read"],"expires_at":horizon,
                    "refresh_token":refresh,"resource":null,"subject":"fixture-machine",
                }),
            ),
            (
                format!("mcp:oauth:refresh:{refresh}"),
                json!({
                    "token":refresh,"client_id":client,"scopes":["read"],"expires_at":horizon,
                    "access_token":access,"subject":"fixture-machine",
                }),
            ),
            (
                session_key,
                json!({
                    "principal_id":"g04-principal","issuer":ISSUER,"active_tenant":"g04-tenant",
                    "authenticated_at":read_second,"created_at":read_second,"last_seen_at":read_second,
                    "idle_expires_at":horizon,"absolute_expires_at":horizon,"principal_revision":1,
                    "membership_revision":1,"csrf_secret":"g04-csrf-fixture","generation":1,"refresh_revision":0,
                }),
            ),
            (transaction_key, transaction_data.clone()),
        ];
        let mut connection = store.connection();
        let mut publish = redis::cmd("EVAL");
        publish.arg(SEED).arg(rows.len() + 1).arg(OWNER);
        for (key, _) in &rows {
            publish.arg(key);
        }
        publish.arg(owner);
        for (_, value) in &rows {
            publish.arg(value.to_string());
        }
        let result: i64 = publish.arg(deadline_ms).query(&mut connection).unwrap();
        if result == 0 {
            return None;
        }
        assert_eq!(result, 1, "exact legacy seed collided");
        let keys: BTreeSet<_> = rows.into_iter().map(|(key, _)| key).collect();
        assert!(keys.iter().all(|key| deadline(store, key) == deadline_ms));

        // The exercised transaction is different from the pending one the
        // controlled drain must retire.
        let consumed = format!(
            "portal:oidc:v1:{}",
            keyed(&format!("g04-{suffix}-consumed"))
        );
        let raw = transaction_data.to_string();
        assert_eq!(
            redis::cmd("SET")
                .arg(&consumed)
                .arg(&raw)
                .arg("NX")
                .arg("PXAT")
                .arg(deadline_ms)
                .query::<String>(&mut connection)
                .unwrap(),
            "OK"
        );
        let consume = || {
            let mut cmd = redis::cmd("EVAL");
            cmd.arg(script(BROWSER, "_CLAIM_TRANSACTION = \"\"\""))
                .arg(1)
                .arg(&consumed)
                .arg(&raw);
            cmd
        };
        assert_eq!(consume().query::<i64>(&mut connection).unwrap(), 1);
        assert_eq!(consume().query::<i64>(&mut connection).unwrap(), 0);

        let quota_input = format!("login\0{suffix}\0{}", read_second.div_euclid(3));
        let quota = format!("portal:limit:v1:login:{}", keyed(&quota_input));
        let charge = || {
            let mut cmd = redis::cmd("EVAL");
            cmd.arg(script(RATE, "_INCREMENT = \"\"\""))
                .arg(1)
                .arg(&quota)
                .arg(4);
            cmd
        };
        assert_eq!(charge().query::<i64>(&mut connection).unwrap(), 1);
        assert_eq!(charge().query::<i64>(&mut connection).unwrap(), 2);

        let date = time::OffsetDateTime::from_unix_timestamp(read_second)
            .unwrap()
            .date();
        let audit = format!("portal:audit:v1:{date}");
        if !fresh_after_rollback {
            let (principal, tenant, generation, none) = (
                keyed("g04-principal"),
                keyed("g04-tenant"),
                keyed("1"),
                keyed("none"),
            );
            let mut transaction = redis::pipe();
            transaction
                .atomic()
                .cmd("XADD")
                .arg(&audit)
                .arg("MAXLEN")
                .arg("~")
                .arg(10_000)
                .arg("*")
                .arg("timestamp")
                .arg(read_second)
                .arg("request_id")
                .arg("g04-audit")
                .arg("action")
                .arg("login")
                .arg("outcome")
                .arg("succeeded")
                .arg("reason")
                .arg("ok")
                .arg("principal")
                .arg(&principal[..24])
                .arg("tenant")
                .arg(&tenant[..24])
                .arg("session_generation")
                .arg(&generation[..24])
                .arg("object_kind")
                .arg("none")
                .arg("object")
                .arg(&none[..24])
                .ignore()
                .cmd("EXPIRE")
                .arg(&audit)
                .arg(7_776_000)
                .ignore();
            transaction.query::<()>(&mut connection).unwrap();
        }
        Some(Self {
            handle,
            transaction,
            names,
            keys,
            audit,
            quota,
            read_second,
        })
    }

    pub fn handles(&self) -> Value {
        json!({"names": self.names, "handle":self.handle, "transaction":self.transaction})
    }

    pub fn reader_input(&self, store: &Store<'_>) -> Value {
        let mut connection = store.connection();
        let material: Vec<_> = self.keys.iter().map(|key| {
            let raw: String = redis::cmd("GET").arg(key).query(&mut connection).unwrap();
            json!({"name":key,"sha256":sha256(raw.as_bytes()),"deadline_ms":deadline(store,key),"raw":raw})
        }).collect();
        json!({"handles":self.handles(),"read_second":self.read_second,"records":material})
    }
}
