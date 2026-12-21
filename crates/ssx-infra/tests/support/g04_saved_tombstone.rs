//! Persistent saved identity denial on private native recovery checkpoints.
use super::{
    Binary, Store, Workspace, hash, legacy_stage, payload_and_deadline, publish, search_policy,
    staged_record, tenant,
};
use serde_json::{Value, json};
use ssx_application::saved::{SavedLimits, SavedPolicy, prepare_create};
use ssx_domain::{SavedSearchId, TenantId};
use ssx_infra::valkey::{
    keys,
    saved::{Error, SavedStore},
};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const LIVE: &str = "g04-tombstone-live";
const RETIRED: &str = "g04-tombstone-retired";
const FOREIGN: &str = "g04-tombstone-foreign";
const FORBIDDEN: &str = "forbidden-rollback.capsule";

fn original(store: &Store<'_>, owner: &TenantId, action: &str, definition: &str) -> Value {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let peer = std::env::var_os("G04_ORIGINAL_TOMBSTONE_PEER").expect("original peer path");
    let digest = std::env::var("G04_ORIGINAL_TOMBSTONE_PEER_SHA256").expect("original peer digest");
    assert_eq!(hash(&fs::read(&peer).unwrap()), digest);
    let output = Command::new(std::env::var_os("G04_ORIGINAL_PYTHON").expect("original Python"))
        .args(["-I", "-B"])
        .arg(peer)
        .arg(root.canonicalize().unwrap())
        .arg(store.socket())
        .args([owner.as_str(), RETIRED, LIVE, action, definition])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn image(store: &Store<'_>) -> BTreeMap<String, (Vec<u8>, i64)> {
    // This database is newly launched and owned exclusively by this fixture.
    let rows: Vec<(String, Vec<u8>, i64)> = redis::cmd("EVAL_RO")
        .arg(
            "if redis.call('DBSIZE') > 64 then return redis.error_reply('fixture inventory limit') end
            local rows = {}
            for _, key in ipairs(redis.call('KEYS', '*')) do
              local bytes = redis.call('DUMP', key)
              if not bytes or #bytes > 8192 then return redis.error_reply('fixture image limit') end
              rows[#rows+1] = {key, bytes, redis.call('PEXPIRETIME', key)}
            end
            return rows",
        )
        .arg(0)
        .query(&mut store.connection())
        .unwrap();
    rows.into_iter()
        .map(|(key, bytes, expiry)| (key, (bytes, expiry)))
        .collect()
}

fn rollback_held(workspace: &Workspace, checkpoint: &[u8], input: &str, capsule: &str) -> String {
    workspace.write(input, checkpoint);
    let exported = workspace.run("workflows:export", input, &[capsule]);
    assert_eq!(exported["observations"]["workflows"]["saved_tombstones"], 1);
    let capsule_digest = workspace.sha(capsule);
    workspace.refused(
        "workflows:migrate",
        capsule,
        &["rollback", FORBIDDEN],
        "legacy_writer_hold_saved_tombstone",
    );
    assert!(!workspace.0.join(FORBIDDEN).exists());
    assert_eq!(workspace.sha(capsule), capsule_digest);
    assert_eq!(workspace.sha(input), hash(checkpoint));
    capsule_digest
}

#[tokio::test]
#[ignore = "run with pinned private Valkey, state operator and original Python peer"]
async fn persistent_tombstone_holds_rollback() {
    let binary = Binary::pinned();
    let workspace = Workspace::new();
    let catalog = search_policy();
    let auth = BTreeMap::from([("wikipedia".into(), false)]);
    let limits = SavedLimits::default();
    let policy = SavedPolicy {
        search: &catalog,
        saved_granted: true,
        auth_configured: &auth,
        limits: &limits,
    };
    let owner = tenant();
    let foreign = TenantId::new(FOREIGN).unwrap();
    let retired = SavedSearchId::new(RETIRED).unwrap();
    let live = SavedSearchId::new(LIVE).unwrap();
    let marker = keys::saved("deleted", &owner, Some(RETIRED)).unwrap();
    let definition = keys::saved("definition", &owner, Some(RETIRED)).unwrap();
    let mut source = Store::start(&binary, None);
    let native = SavedStore::new(source.native(), owner.clone());
    let (report, _) = publish(&native, &policy, LIVE).await;
    let epoch = native.now().await.unwrap().floor() - 2.0;
    let staged = staged_record(&report, &catalog, epoch, "staged-g04-tombstone");
    legacy_stage(&source, &staged, epoch, "g04-tombstone-stage");
    let prepare = |tenant: &TenantId| {
        prepare_create(
            &policy,
            tenant.as_str(),
            RETIRED,
            &ssx_json::json!({"query":"isolated retained deletion","engines":["wikipedia"],
                "interval_seconds":3600,"start_immediately":true,"expires_in_seconds":7200}),
            epoch,
        )
        .unwrap()
    };
    let candidate = prepare(&owner);
    assert!(native.create(&candidate).await.unwrap());
    let original_definition =
        String::from_utf8(payload_and_deadline(&source, &definition).0).unwrap();
    let before_delete = original(&source, &owner, "read-only", "");
    assert_eq!(before_delete, json!({"retired":RETIRED,"live":LIVE}));
    native.delete(&retired, 1).await.unwrap();
    let ordinary = payload_and_deadline(&source, &marker);
    assert_eq!(ordinary.0, b"1");
    assert!(ordinary.1 > 0);
    let expiring_checkpoint = source.checkpoint();
    // Promote only this synthetic control to a retained permanent marker.
    assert!(
        redis::cmd("PERSIST")
            .arg(&marker)
            .query::<bool>(&mut source.connection())
            .unwrap()
    );
    let permanent = payload_and_deadline(&source, &marker);
    assert_eq!(permanent.0, ordinary.0);
    assert_eq!(permanent.1, -1);
    assert!(
        SavedStore::new(source.native(), foreign.clone())
            .create(&prepare(&foreign))
            .await
            .unwrap()
    );

    let same_owner_image = image(&source);
    assert!(!native.create(&candidate).await.unwrap());
    assert_eq!(image(&source), same_owner_image);
    let checkpoint = source.checkpoint();
    let checkpoint_digest = hash(&checkpoint);
    let source_generation = source.run_id();
    source.stop();
    source.launch();
    let restarted_generation = source.run_id();
    assert_ne!(restarted_generation, source_generation);
    assert_eq!(image(&source), same_owner_image);
    let restarted = SavedStore::new(source.native(), owner.clone());
    assert!(!restarted.create(&candidate).await.unwrap());
    assert_eq!(image(&source), same_owner_image);
    source.stop();

    let mut recovered = Store::start(&binary, Some(&checkpoint));
    let recovered_generation = recovered.run_id();
    assert_ne!(recovered_generation, source_generation);
    assert_ne!(recovered_generation, restarted_generation);
    assert_eq!(image(&recovered), same_owner_image);
    let continuation = SavedStore::new(recovered.native(), owner.clone());
    assert!(continuation.load(&retired).await.unwrap().is_none());
    assert!(continuation.load(&live).await.unwrap().is_some());
    assert!(continuation.claim_fresh(&retired).await.unwrap().is_none());
    assert!(matches!(
        continuation.delete(&retired, 1).await,
        Err(Error::Missing)
    ));
    assert!(!continuation.create(&candidate).await.unwrap());
    assert!(
        SavedStore::new(recovered.native(), foreign.clone())
            .load(&retired)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        original(&recovered, &owner, "read-only", ""),
        json!({"retired":null,"live":LIVE})
    );
    assert_eq!(
        original(&recovered, &foreign, "read-only", ""),
        json!({"retired":RETIRED,"live":null})
    );
    assert_eq!(image(&recovered), same_owner_image);

    let capsule_digest = rollback_held(
        &workspace,
        &checkpoint,
        "tombstone-latest.rdb",
        "tombstone-latest.capsule",
    );
    assert_eq!(image(&recovered), same_owner_image);
    assert_eq!(payload_and_deadline(&recovered, &marker), permanent);
    recovered.stop();

    // Only the separate disposable control permits an old writer to attempt
    // creation. Never expose the verified checkpoint store to that writer.
    let control = Store::start(&binary, Some(&checkpoint));
    let control_generation = control.run_id();
    assert_ne!(control.socket(), recovered.socket());
    assert_ne!(control_generation, recovered_generation);
    assert_eq!(image(&control), same_owner_image);
    assert_eq!(
        original(
            &control,
            &owner,
            "negative-control-create",
            &original_definition
        ),
        json!({"created":"created","retired":RETIRED})
    );
    assert_eq!(payload_and_deadline(&control, &marker), permanent);
    assert!(image(&control).contains_key(&definition));
    drop(control);

    // The old hold applies to the finite image too, but this new native create
    // guard must leave that marker's existing behavior and deadline intact.
    let expiring_capsule_digest = rollback_held(
        &workspace,
        &expiring_checkpoint,
        "tombstone-expiring.rdb",
        "tombstone-expiring.capsule",
    );
    let expiring = Store::start(&binary, Some(&expiring_checkpoint));
    let expiring_generation = expiring.run_id();
    assert_ne!(expiring_generation, control_generation);
    assert_eq!(payload_and_deadline(&expiring, &marker), ordinary);
    let ordinary_store = SavedStore::new(expiring.native(), owner.clone());
    assert!(ordinary_store.create(&candidate).await.unwrap());
    assert!(ordinary_store.load(&retired).await.unwrap().is_some());
    assert_eq!(payload_and_deadline(&expiring, &marker), ordinary);

    println!(
        "G04_SAVED_TOMBSTONE_HANDOVER {}",
        json!({
            "schema":"g04-saved-tombstone-handover/1","tenant":owner.as_str(),"saved_id":RETIRED,
            "generations":[source_generation,restarted_generation,recovered_generation,control_generation,expiring_generation],
            "ordinary_delete_deadline_ms":ordinary.1,"permanent_deadline_ms":permanent.1,
            "marker_sha256":hash(&permanent.0),"checkpoint_sha256":checkpoint_digest,
            "capsule_sha256":capsule_digest,"expiring_capsule_sha256":expiring_capsule_digest,
            "expiring_create_preserved":true,"expiring_rollback_held":true,
            "operator_sha256":hash(&fs::read(env!("CARGO_BIN_EXE_ssx-state-migrate")).unwrap()),
            "native_create_refused":true,"native_replay_refused":true,"foreign_identity_unaffected":true,
            "original_read_only_verified":true,"retained_images_unchanged":true,
            "rollback_refusal":"legacy_writer_hold_saved_tombstone","rollback_output_created":false,
            "original_writer_admitted":false,"original_create_negative_copy_only":true,
            "external_provider_calls":0,"production_promotion":false
        })
    );
}
