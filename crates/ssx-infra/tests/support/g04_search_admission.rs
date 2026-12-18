//! Authoritative TTLs and a controlled leg of quota writer drain.
use crate::{
    fixture::*,
    persistence::{Binary, Store, server_ms},
};
use serde_json::json;
use ssx_domain::rate::{EngineKey, QuotaConfig, SharedCooldown};
use ssx_infra::valkey::rate::DistributedQuota;
use std::{collections::BTreeSet, time::Duration};

const ENGINE: &str = "g04-admission";
const LEGACY: &str = "ratelimit:g04-admission:7";
const COOLDOWN: &str = "ratelimit:upstream-cooldown:g04-admission";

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
    let checkpoint = primary.checkpoint();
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
    assert_eq!(quota.publish_cooldown(&engine, 120.0).await.unwrap(), 120);
    let first = quota.acquire(&engine, 1).await.unwrap();
    assert!(first.allowed);
    assert_eq!(first.count, 1);
    assert_eq!(
        first.bucket_key,
        format!(
            "ratelimit:{ENGINE}:{}",
            first.server_time.milliseconds() / config.window_ms()
        )
    );
    assert_ne!(first.bucket_key, LEGACY);
    let denied = quota.acquire(&engine, 2).await.unwrap();
    assert!(!denied.allowed);
    assert_eq!(
        denied.count,
        if first.bucket_key == denied.bucket_key {
            3
        } else {
            2
        }
    );
    allowed.insert(first.bucket_key.clone());
    allowed.insert(denied.bucket_key.clone());
    drop(quota);
    let active = inventory(&primary, &allowed).unwrap();
    assert_eq!(
        raw(&primary, &denied.bucket_key),
        denied.count.to_string().as_bytes()
    );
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
            "native_bucket_key":denied.bucket_key,"native_count":denied.count,
            "native_server_ms":denied.server_time.milliseconds(),"window_ms":config.window_ms(),
            "native_bucket_deadline_ms":active[&denied.bucket_key].1,
            "cooldown_key":COOLDOWN,"cooldown_deadline_ms":active[COOLDOWN].1,
            "legacy_writer_attempted":false,"controlled_fixture_only":true,
            "controls":["persistent_legacy_blocks_drain","legacy_restart_preserves_deadline",
                "natural_legacy_expiry_before_native","denial_charged","unattributed_bucket_blocks_drain",
                "persistent_cooldown_rejected","missing_cooldown_distinct"]
        }),
    );
}
