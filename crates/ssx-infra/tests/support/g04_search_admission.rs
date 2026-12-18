//! Authoritative TTLs and a controlled leg of quota writer drain.
use crate::{
    fixture::*,
    persistence::{Binary, Store, server_ms},
};
use serde_json::json;
use ssx_domain::rate::{EngineKey, QuotaConfig, QuotaReceipt, SharedCooldown};
use ssx_infra::valkey::rate::DistributedQuota;
use std::{collections::BTreeSet, time::Duration};

const ENGINE: &str = "g04-admission";
const LEGACY: &str = "ratelimit:g04-admission:7";
const COOLDOWN: &str = "ratelimit:upstream-cooldown:g04-admission";

fn deadline_ms(runtime: &Store<'_>, key: &str) -> u64 {
    redis::cmd("PEXPIRETIME")
        .arg(key)
        .query(&mut runtime.connection())
        .unwrap()
}

fn clock_ms(runtime: &Store<'_>) -> u64 {
    server_ms(&mut runtime.connection()).try_into().unwrap()
}

struct BucketObservation {
    acquire: QuotaReceipt,
    before_ms: u64,
    after_ms: u64,
    deadline_ms: u64,
}

impl BucketObservation {
    async fn read(
        runtime: &Store<'_>,
        quota: &DistributedQuota,
        engine: &EngineKey,
        cost: u64,
    ) -> Self {
        let before_ms = clock_ms(runtime);
        let acquire = quota.acquire(engine, cost).await.unwrap();
        let after_ms = clock_ms(runtime);
        assert!((before_ms..=after_ms).contains(&acquire.server_time.milliseconds()));
        let deadline_ms = deadline_ms(runtime, &acquire.bucket_key);
        Self {
            acquire,
            before_ms,
            after_ms,
            deadline_ms,
        }
    }

    fn assert_creating_retention(&self, config: QuotaConfig) {
        let retention = config.retention_ms();
        let lower = self.acquire.server_time.milliseconds() + retention;
        let upper = self.after_ms + retention;
        assert!((lower..=upper).contains(&self.deadline_ms));
    }

    fn evidence(&self) -> serde_json::Value {
        json!({
            "key":self.acquire.bucket_key,"count":self.acquire.count,"allowed":self.acquire.allowed,
            "before_ms":self.before_ms,"after_ms":self.after_ms,
            "server_ms":self.acquire.server_time.milliseconds(),"deadline_ms":self.deadline_ms
        })
    }
}

fn fixture_drain(runtime: &Store<'_>, allowed: &BTreeSet<String>) -> Result<(), &'static str> {
    let image = inventory(runtime, allowed).map_err(|_| "unverified fixture inventory")?;
    match image.get(LEGACY) {
        Some((_, deadline)) if *deadline > 0 => Err("retained legacy quota window"),
        Some(_) => Err("legacy quota window has no finite deadline"),
        None => Ok(()),
    }
}

#[tokio::test]
#[ignore = "run the G04 gate with pinned private Valkey"]
async fn g04_search_admission_drain_and_cooldown() {
    let binary = Binary::pinned();
    let mut primary = Store::start(&binary, None);
    let engine = EngineKey::new(ENGINE).unwrap();
    let config = QuotaConfig::new(1.0, 120.0).unwrap();
    let quota = DistributedQuota::new(primary.native(), config);
    let mut allowed = BTreeSet::from([LEGACY.into(), COOLDOWN.into()]);
    // A captured legacy-shaped counter has known provenance only in this
    // fixture. Reading its name cannot identify its writer on an operator store.
    redis::cmd("SET")
        .arg(LEGACY)
        .arg("2")
        .query::<()>(&mut primary.connection())
        .unwrap();
    assert_eq!(
        fixture_drain(&primary, &allowed),
        Err("legacy quota window has no finite deadline")
    );
    assert!(
        redis::cmd("EXPIRE")
            .arg(LEGACY)
            .arg(240)
            .query::<bool>(&mut primary.connection())
            .unwrap()
    );
    redis::cmd("SETEX")
        .arg(COOLDOWN)
        .arg(60)
        .arg("1")
        .query::<()>(&mut primary.connection())
        .unwrap();
    let retained = inventory(&primary, &allowed).unwrap();
    assert_eq!(
        fixture_drain(&primary, &allowed),
        Err("retained legacy quota window")
    );
    assert!(matches!(
        quota.cooldown(&engine).await.unwrap(),
        SharedCooldown::Active { .. }
    ));
    assert!(quota.publish_cooldown(&engine, 1.0).await.unwrap() > 1);
    assert_eq!(inventory(&primary, &allowed).unwrap(), retained);
    drop(quota);

    // Keep the exact legacy deadline when restarting the writer-free fixture.
    let first_generation = primary.run_id();
    drop(primary.checkpoint());
    primary.stop();
    primary.launch();
    assert_ne!(primary.run_id(), first_generation);
    assert_eq!(inventory(&primary, &allowed).unwrap(), retained);
    assert_eq!(
        fixture_drain(&primary, &allowed),
        Err("retained legacy quota window")
    );
    let expiry = server_ms(&mut primary.connection()) + 100;
    assert!(
        redis::cmd("PEXPIREAT")
            .arg(LEGACY)
            .arg(expiry)
            .query::<bool>(&mut primary.connection())
            .unwrap()
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while redis::cmd("EXISTS")
            .arg(LEGACY)
            .query::<bool>(&mut primary.connection())
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fixture_drain(&primary, &allowed), Ok(()));
    assert_eq!(
        inventory(&primary, &allowed).unwrap(),
        Inventory::from([(COOLDOWN.into(), retained[COOLDOWN].clone())]),
    );

    // The new native writer is constructed only after the legacy fixture key
    // has expired. The shared cooldown remains enforced by the composed path.
    // The storage probe below tests accounting separately from that adapter gate.
    let quota = DistributedQuota::new(primary.native(), config);
    let initial_cooldown_deadline = u64::try_from(retained[COOLDOWN].1).unwrap();
    let cooldown_seconds = 120_u32;
    let cooldown_before_ms = clock_ms(&primary);
    let published_seconds = quota
        .publish_cooldown(&engine, f64::from(cooldown_seconds))
        .await
        .unwrap();
    let cooldown_after_ms = clock_ms(&primary);
    let extended_deadline = deadline_ms(&primary, COOLDOWN);
    assert_eq!(published_seconds, u64::from(cooldown_seconds));
    assert!(extended_deadline > initial_cooldown_deadline);
    let cooldown_ms = u64::from(cooldown_seconds) * 1000;
    assert!(
        (cooldown_before_ms + cooldown_ms..=cooldown_after_ms + cooldown_ms)
            .contains(&extended_deadline)
    );

    let first = BucketObservation::read(&primary, &quota, &engine, 1).await;
    assert!(first.acquire.allowed);
    assert_eq!(first.acquire.count, 1);
    first.assert_creating_retention(config);
    let denied = BucketObservation::read(&primary, &quota, &engine, 2).await;
    assert!(!denied.acquire.allowed);
    if first.acquire.bucket_key == denied.acquire.bucket_key {
        assert_eq!(denied.acquire.count, 3);
        assert_eq!(denied.deadline_ms, first.deadline_ms);
    } else {
        assert_eq!(denied.acquire.count, 2);
        denied.assert_creating_retention(config);
    }
    for observation in [&first, &denied] {
        let key = &observation.acquire.bucket_key;
        assert_eq!(
            key,
            &format!(
                "ratelimit:{ENGINE}:{}",
                observation.acquire.server_time.milliseconds() / config.window_ms()
            )
        );
        assert_ne!(key, LEGACY);
        allowed.insert(key.clone());
    }
    drop(quota);
    let active = inventory(&primary, &allowed).unwrap();
    assert_eq!(
        active[COOLDOWN].1,
        i64::try_from(extended_deadline).unwrap()
    );
    assert_eq!(raw(&primary, COOLDOWN), b"1");
    for observation in [&first, &denied] {
        let receipt = &observation.acquire;
        assert_eq!(
            active[&receipt.bucket_key].1,
            i64::try_from(observation.deadline_ms).unwrap()
        );
        let final_count = if receipt.bucket_key == denied.acquire.bucket_key {
            denied.acquire.count
        } else {
            receipt.count
        };
        assert_eq!(
            raw(&primary, &receipt.bucket_key),
            final_count.to_string().as_bytes()
        );
    }
    let (restored, proof) = recover(&binary, &mut primary, &allowed);
    let recovery = DistributedQuota::new(restored.native(), config);
    assert_eq!(inventory(&restored, &allowed).unwrap(), active);
    assert!(matches!(
        recovery.cooldown(&engine).await.unwrap(),
        SharedCooldown::Active { .. }
    ));
    assert_eq!(fixture_drain(&restored, &allowed), Ok(()));

    // A recognizably prefixed but unattributed key cannot grant a clean drain.
    let unattributed = format!("ratelimit:{ENGINE}:8");
    redis::cmd("SETEX")
        .arg(&unattributed)
        .arg(60)
        .arg("1")
        .query::<()>(&mut restored.connection())
        .unwrap();
    assert_eq!(
        fixture_drain(&restored, &allowed),
        Err("unverified fixture inventory")
    );
    assert_eq!(
        redis::cmd("DEL")
            .arg(&unattributed)
            .query::<usize>(&mut restored.connection())
            .unwrap(),
        1
    );
    assert_eq!(inventory(&restored, &allowed).unwrap(), active);

    // Verify persistence was not mistaken for a missing shared key.
    assert!(
        redis::cmd("PERSIST")
            .arg(COOLDOWN)
            .query::<bool>(&mut restored.connection())
            .unwrap()
    );
    assert!(recovery.cooldown(&engine).await.is_err());
    assert_eq!(
        redis::cmd("DEL")
            .arg(COOLDOWN)
            .query::<usize>(&mut restored.connection())
            .unwrap(),
        1
    );
    assert_eq!(
        recovery.cooldown(&engine).await.unwrap(),
        SharedCooldown::Missing
    );
    publish(
        "admission_drain",
        proof,
        json!({
            "engine":ENGINE, "legacy_key":LEGACY, "legacy_deadline_ms":retained[LEGACY].1,
            "native_bucket_key":denied.acquire.bucket_key,"native_count":denied.acquire.count,
            "native_server_ms":denied.acquire.server_time.milliseconds(),"window_ms":config.window_ms(),
            "native_bucket_deadline_ms":active[&denied.acquire.bucket_key].1,
            "first_acquire":first.evidence(),"denied_acquire":denied.evidence(),
            "cooldown_key":COOLDOWN,"cooldown_deadline_ms":active[COOLDOWN].1,
            "cooldown_publication":{
                "before_ms":cooldown_before_ms,"after_ms":cooldown_after_ms,
                "original_deadline_ms":initial_cooldown_deadline,"requested_ms":cooldown_ms,
                "published_seconds":published_seconds
            },
            "legacy_writer_attempted":false,"controlled_fixture_only":true,
            "controls":["persistent_legacy_blocks_drain","legacy_restart_preserves_deadline",
                "natural_legacy_expiry_before_native","denial_charged","extended_cooldown_deadline",
                "native_bucket_deadline", "unattributed_bucket_blocks_drain",
                "persistent_cooldown_rejected","missing_cooldown_distinct"]
        }),
    );
}
