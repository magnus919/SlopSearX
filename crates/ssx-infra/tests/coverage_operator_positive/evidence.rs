//! Qualify the separate native evidence tool against the existing isolated fixture.
use super::{custodian::FixtureCustodian, *};

const EVIDENCE_BINARY: &str = env!("CARGO_BIN_EXE_ssx-coverage-evidence");
const IMAGE_CUSTODY: &str = "verified-running-image-on-read-only-mount";

fn json_line(value: &Value) -> Vec<u8> {
    let mut raw = serde_json::to_vec(value).unwrap();
    raw.push(b'\n');
    raw
}

fn hash_file(path: &Path) -> String {
    sha256(&fs::read(path).unwrap())
}

pub(super) fn check(
    issuer: &FixtureCustodian,
    retained_input: &Path,
    active_pin: &str,
    derived_output: &[u8],
) {
    assert_private_network();
    let checkout = repository_root();
    let evidence =
        PathBuf::from(std::env::var_os("SSX_O07_EVIDENCE").unwrap()).join("O08-selector-evidence");
    private_tree(&evidence);
    let build_path = PathBuf::from(std::env::var_os("SSX_O08_LOCKED_BUILD").unwrap());
    let witness = checkout
        .join("crates/ssx-infra/tests/coverage_operator_positive/selector-oracle-witness.json");
    assert_eq!(
        hash_file(&witness),
        "d55e610417c63efc52891a52bb6220ff68e2e4c4c1711db1c7fee210383d315f"
    );
    let inputs = json_at(&issuer.output.join("selector-stage-inputs.json"));
    let expected = json_line(&json!({
        "schema":"slopsearx-coverage-registered-selector-derivation/1",
        "status":"derived-awaiting-independent-admission",
        "stage_uuid":issuer.stage(),
        "source_revision":issuer.config["source_revision"],
        "source_closure_sha256":hash_file(&issuer.artifacts["qualified_source_closure"]),
        "config_sha256":issuer.config_pin,
        "retained_input_sha256":hash_file(retained_input),
        "pool_input_mode":"frozen-pool/1",
        "initial_registration_sha256":hash_file(&issuer.artifacts["initial_registration"]),
        "active_registration_sha256":active_pin,
        "capture_manifest_sha256":issuer.active().pointer("/pins/source_capture_manifest").unwrap(),
        "operation_input_map":{
            "snapshot_index_sha256":inputs["snapshot_index_sha256"],
            "acquisition_manifest_sha256":inputs["stage_manifest_sha256"],
            "task_input_manifest_sha256":issuer.active().pointer("/pins/task_input_manifest").unwrap(),
            "operations":json_at(&witness)["operations"],
        },
        "selector_dispatches":0,
        "authority_created":false,
        "quality_credit":false,
    }));
    assert_eq!(
        serde_json::from_slice::<Value>(derived_output).unwrap(),
        serde_json::from_slice::<Value>(&expected).unwrap(),
        "historical witness and independently known bindings must match the native projection"
    );
    assert_eq!(
        derived_output, expected,
        "published projection raw bytes are part of the reservation"
    );
    let expected_pin = write_private(
        &evidence.join("independent-expected-output.json"),
        &expected,
    );
    let build_pin = hash_file(&build_path);
    write_private(
        &evidence.join("locked-build.json"),
        &fs::read(&build_path).unwrap(),
    );
    let wire = issuer.wire.join("wire.jsonl");
    let wire_before = hash_file(&wire);
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 300_000;
    let mut reservation = json!({
        "schema":"slopsearx-o08-selector-reservation/1",
        "plan_id":"O08-SELECTOR-FIXTURE",
        "run_id":"o08-isolated-selector-proof",
        "operation":"derive-registered-selector",
        "issuer":"synthetic-fixture-custodian",
        "reservation_id":"o08-test-reservation",
        "source_revision":issuer.config["source_revision"],
        "checkout":checkout,
        "executable":BINARY,
        "config":{"path":issuer.config_path,"sha256":issuer.config_pin},
        "retained_input":{"path":retained_input,"sha256":hash_file(retained_input)},
        "locked_build":{"path":build_path,"sha256":build_pin},
        "max_requests":0,"max_cost_microusd":0,
        "deadline_unix_ms":deadline,
        "comparison":{"status":"pinned","output_sha256":expected_pin},
    });
    let invoke = |verb: &str,
                  reservation: &Path,
                  reservation_pin: &str,
                  bundle: &Path,
                  observed: Option<&str>| {
        let mut child = Command::new(EVIDENCE_BINARY);
        child
            .env_clear()
            .arg(verb)
            .arg("--reservation")
            .arg(reservation)
            .args(["--reservation-sha256", reservation_pin])
            .arg("--bundle")
            .arg(bundle);
        if let Some(pin) = observed {
            child.args(["--observation-sha256", pin]);
        }
        child.output().unwrap()
    };
    let writable_operator = issuer.root.join("ssx-coverage-replay");
    write_private(&writable_operator, b"\x7fELF");
    fs::set_permissions(&writable_operator, fs::Permissions::from_mode(0o500)).unwrap();
    let mut wrong_mount = reservation.clone();
    wrong_mount["executable"] = json!(writable_operator);

    let substituted_build_path = evidence.join("substituted-build.json");
    let mut substituted_build = json_at(&build_path);
    substituted_build["binary_sha256"] = json!("1".repeat(64));
    let substituted_build_pin =
        write_private(&substituted_build_path, &json_line(&substituted_build));
    let mut wrong_digest = reservation.clone();
    wrong_digest["locked_build"] =
        json!({"path":substituted_build_path,"sha256":substituted_build_pin});

    for (case, input, expected_error) in [
        (
            "writable-image",
            wrong_mount,
            "operator executable path requires read-only mounts",
        ),
        (
            "substituted-image",
            wrong_digest,
            "locked build image digest mismatch",
        ),
    ] {
        let path = evidence.join(format!("{case}-reservation.json"));
        let pin = write_private(&path, &json_line(&input));
        let bundle = evidence.join(format!("{case}-must-not-exist"));
        let denied = invoke("issue", &path, &pin, &bundle, None);
        assert!(!denied.status.success() && denied.stdout.is_empty() && !bundle.exists());
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains(expected_error),
            "{case}: {denied:?}"
        );
    }
    fs::remove_file(&writable_operator).unwrap();

    const CLEAN_CONFIG: &str = "[core]\n\trepositoryFormatVersion = 0\n";
    const INERT_CONFIG: &str = "[core]\n\tsparseCheckout = false\n\tsparseCheckoutCone = false\n[index]\n\tsparse = false\n";
    const INERT_REFUSAL: &str =
        "inactive source Git worktree config must contain each disabled sparse setting once";
    let config_controls = [
        (
            "promisor",
            "[remote \"fixture\"]\n\tpromisor = true\n",
            None,
            "partial clone or promisor",
        ),
        (
            "partial-clone",
            "[extensions]\n\tpartialClone = fixture\n",
            None,
            "partial clone or promisor",
        ),
        (
            "partial-filter",
            "[remote \"fixture\"]\n\tpartialCloneFilter = blob:none\n",
            None,
            "partial clone or promisor",
        ),
        (
            "include",
            "[include]\n\tpath = /o08-fixture-absent\n",
            None,
            "unsupported includes, filters, or worktree",
        ),
        (
            "external-filter",
            "[filter \"fixture\"]\n\tclean = /o08-fixture-absent\n",
            None,
            "unsupported includes, filters, or worktree",
        ),
        (
            "active-worktree-config",
            "[extensions]\n\tworktreeConfig = true\n",
            Some(INERT_CONFIG.to_owned()),
            "source Git worktree config extension unsupported",
        ),
        (
            "enabled-sparse-setting",
            CLEAN_CONFIG,
            Some(INERT_CONFIG.replacen("false", "true", 1)),
            INERT_REFUSAL,
        ),
        (
            "unknown-inert-setting",
            CLEAN_CONFIG,
            Some(format!(
                "{INERT_CONFIG}[include]\n\tpath = /o08-fixture-absent\n"
            )),
            INERT_REFUSAL,
        ),
        (
            "missing-inert-setting",
            CLEAN_CONFIG,
            Some(INERT_CONFIG.replace("\tsparseCheckoutCone = false\n", "")),
            INERT_REFUSAL,
        ),
        (
            "duplicate-inert-setting",
            CLEAN_CONFIG,
            Some(format!("{INERT_CONFIG}\tsparse = false\n")),
            INERT_REFUSAL,
        ),
        (
            "symlink-worktree-config",
            CLEAN_CONFIG,
            Some(INERT_CONFIG.to_owned()),
            "evidence file open failed",
        ),
        (
            "foreign-gitdir",
            CLEAN_CONFIG,
            None,
            "source Git metadata indirection unsupported: commondir",
        ),
    ];
    let mut config_refusals = BTreeMap::new();
    for (case, config, worktree_config, refusal) in config_controls {
        // There is deliberately no fetch URL, commit or object database.
        // Git configuration must be refused before repo-aware commands.
        let root = issuer.root.join(format!("o08-source-{case}"));
        let git_dir = root.join(".git");
        private_tree(&git_dir);
        write_private(&git_dir.join("config"), config.as_bytes());
        if let Some(worktree_config) = worktree_config {
            let path = git_dir.join("config.worktree");
            if case == "symlink-worktree-config" {
                let target = root.join("inert-config-copy");
                write_private(&target, worktree_config.as_bytes());
                std::os::unix::fs::symlink(target, path).unwrap();
            } else {
                write_private(&path, worktree_config.as_bytes());
            }
        }
        if case == "foreign-gitdir" {
            write_private(&git_dir.join("commondir"), b"/o08-fixture-absent\n");
        }
        fs::copy(checkout.join("Cargo.lock"), root.join("Cargo.lock")).unwrap();
        let mut denied_reservation = reservation.clone();
        denied_reservation["checkout"] = json!(root);
        let path = root.join("reservation.json");
        let pin = write_private(&path, &json_line(&denied_reservation));
        let bundle = root.join("must-not-exist");
        let denied = invoke("issue", &path, &pin, &bundle, None);
        assert!(!denied.status.success() && denied.stdout.is_empty() && !bundle.exists());
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains(refusal),
            "{case}: {denied:?}"
        );
        config_refusals.insert(case, true);
    }
    let mut control = None;
    for (outcome, comparison) in [
        (
            "accepted",
            json!({"status":"pinned","output_sha256":expected_pin}),
        ),
        (
            "rejected",
            json!({"status":"pinned","output_sha256":"1".repeat(64)}),
        ),
        ("inconclusive", json!({"status":"unavailable"})),
    ] {
        reservation["comparison"] = comparison;
        let reservation_path = evidence.join(format!("{outcome}-reservation.json"));
        let reservation_pin = write_private(&reservation_path, &json_line(&reservation));
        let bundle = evidence.join(outcome);
        let issued = invoke("issue", &reservation_path, &reservation_pin, &bundle, None);
        assert!(
            issued.status.success(),
            "{outcome}: {}",
            String::from_utf8_lossy(&issued.stderr)
        );
        assert_eq!(issued.stdout, fs::read(bundle.join("bundle.json")).unwrap());
        let manifest: Value = serde_json::from_slice(&issued.stdout).unwrap();
        assert_eq!(manifest["image_custody"], IMAGE_CUSTODY);
        let observed = json_at(&bundle.join("observation.json"));
        assert_eq!(observed["image_custody"], IMAGE_CUSTODY);
        assert_eq!(observed["executable_sha256"], issuer.executable_pin);
        let observed_pin = hash_file(&bundle.join("observation.json"));
        let verified = invoke(
            "verify",
            &reservation_path,
            &reservation_pin,
            &bundle,
            Some(&observed_pin),
        );
        assert!(
            verified.status.success(),
            "{outcome}: {}",
            String::from_utf8_lossy(&verified.stderr)
        );
        let verification: Value = serde_json::from_slice(&verified.stdout).unwrap();
        assert_eq!(verification["outcome"], outcome);
        assert_eq!(verification["independent_replay_matches"], true);
        assert_eq!(verification["issuer_authenticated"], false);
        assert_eq!(verification["image_custody"], IMAGE_CUSTODY);
        assert_eq!(verification["verified_output_sha256"], expected_pin);
        assert_eq!(
            verification["verified_executable_sha256"],
            issuer.executable_pin
        );
        assert_eq!(verification["observation_sha256"], observed_pin);
        let runtime = json_at(&bundle.join("runtime.json"));
        assert_eq!(runtime["accounting"]["requests_dispatched"], 0);
        assert_eq!(
            runtime["accounting"]["actual_cost"],
            json!({"status":"known","microusd":0})
        );
        assert_eq!(runtime["clock"]["source"], "system");
        let source = json_at(&bundle.join("source.json"));
        assert_eq!(source["git_commit"], issuer.config["source_revision"]);
        assert_eq!(source["binary"]["sha256"], issuer.executable_pin);
        assert!(source["files"].as_array().unwrap().len() > 9_000);
        write_private(
            &evidence.join(format!("{outcome}-verification.json")),
            &verified.stdout,
        );
        if outcome == "inconclusive" {
            control = Some((reservation_path, reservation_pin, bundle, observed_pin));
        }
    }

    let (reservation_path, reservation_pin, bundle, observed_pin) = control.unwrap();
    let corrupt = evidence.join("corrupt");
    private_tree(&corrupt);
    for name in [
        "source.json",
        "runtime.json",
        "qualification.json",
        "bundle.json",
        "observation.json",
        "selector-output.json",
    ] {
        write_private(&corrupt.join(name), &fs::read(bundle.join(name)).unwrap());
    }
    let mut altered = json_at(&corrupt.join("selector-output.json"));
    altered["operation_input_map"]["operations"]
        .as_array_mut()
        .unwrap()
        .swap(0, 1);
    let altered_raw = json_line(&altered);
    fs::write(corrupt.join("selector-output.json"), &altered_raw).unwrap();
    let altered_pin = sha256(&altered_raw);
    let mut observed = json_at(&corrupt.join("observation.json"));
    observed["output_sha256"] = json!(altered_pin);
    let observed_raw = json_line(&observed);
    fs::write(corrupt.join("observation.json"), &observed_raw).unwrap();
    let substituted_observation = sha256(&observed_raw);
    let mut qualification = json_at(&corrupt.join("qualification.json"));
    qualification["checks"][1]["evidence_sha256"] = json!(substituted_observation);
    qualification["checks"][2]["evidence_sha256"] = json!(altered_pin);
    let qualification_raw = json_line(&qualification);
    fs::write(corrupt.join("qualification.json"), &qualification_raw).unwrap();
    let qualification_pin = sha256(&qualification_raw);
    let mut manifest = json_at(&corrupt.join("bundle.json"));
    manifest["observation_sha256"] = json!(substituted_observation);
    manifest["output_sha256"] = json!(altered_pin);
    manifest["qualification_sha256"] = json!(qualification_pin);
    fs::write(corrupt.join("bundle.json"), json_line(&manifest)).unwrap();

    let pinned = invoke(
        "verify",
        &reservation_path,
        &reservation_pin,
        &corrupt,
        Some(&observed_pin),
    );
    assert!(!pinned.status.success() && pinned.stdout.is_empty());
    assert!(String::from_utf8_lossy(&pinned.stderr).contains("evidence digest mismatch"));
    // Even coherently rebuilt local hashes and an explicitly supplied new
    // observation pin cannot make substituted result bytes pass the replay.
    let substituted = invoke(
        "verify",
        &reservation_path,
        &reservation_pin,
        &corrupt,
        Some(&substituted_observation),
    );
    assert!(!substituted.status.success() && substituted.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&substituted.stderr)
            .contains("retained output differs from independently executed O07 selector"),
        "{substituted:?}"
    );
    let over_cap = evidence.join("over-cap");
    private_tree(&over_cap);
    let mut too_long = json_at(&bundle.join("observation.json"));
    too_long["monotonic_elapsed_ms"] = json!(45_001);
    let too_long_pin = write_private(&over_cap.join("observation.json"), &json_line(&too_long));
    write_private(&over_cap.join("selector-output.json"), &expected);
    let capped = invoke(
        "verify",
        &reservation_path,
        &reservation_pin,
        &over_cap,
        Some(&too_long_pin),
    );
    assert!(!capped.status.success() && capped.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&capped.stderr)
            .contains("observation does not bind a completed in-budget O07 execution")
    );
    let blocked = evidence.join("must-not-exist");
    let symlink = evidence.join("symlink-reservation.json");
    std::os::unix::fs::symlink(&reservation_path, &symlink).unwrap();
    let alias = invoke("issue", &symlink, &reservation_pin, &blocked, None);
    assert!(!alias.status.success() && alias.stdout.is_empty() && !blocked.exists());
    assert!(String::from_utf8_lossy(&alias.stderr).contains("evidence file open failed"));
    fs::remove_file(&symlink).unwrap();

    let forbidden = evidence.join("forbidden-reservation.json");
    let forbidden_pin = write_private(&forbidden, &fs::read(&reservation_path).unwrap());
    let file = fs::OpenOptions::new().write(true).open(&forbidden).unwrap();
    let requested = 0o4600;
    let configured = file
        .set_permissions(fs::Permissions::from_mode(requested))
        .is_ok();
    let path_mode = fs::symlink_metadata(&forbidden)
        .unwrap()
        .permissions()
        .mode()
        & 0o7777;
    let fd_mode = file.metadata().unwrap().permissions().mode() & 0o7777;
    let custody_result = if configured && path_mode == requested && fd_mode == requested {
        let refusal = invoke("issue", &forbidden, &forbidden_pin, &blocked, None);
        assert!(!refusal.status.success() && refusal.stdout.is_empty() && !blocked.exists());
        assert!(
            String::from_utf8_lossy(&refusal.stderr)
                .contains("file ownership, mode, kind, or size invalid")
        );
        "rejected"
    } else {
        "setup_inconclusive"
    };
    drop(file);
    fs::remove_file(&forbidden).unwrap();
    assert_eq!(
        hash_file(&wire),
        wire_before,
        "O08 cannot send requests to the fixture peers"
    );
    write_private(
        &evidence.join("summary.json"),
        &json_line(&json!({
            "schema":"slopsearx-o08-selector-proof/1",
            "source_revision":issuer.config["source_revision"],
            "operation":"derive-registered-selector",
            "binary_sha256":issuer.executable_pin,
            "image_custody":IMAGE_CUSTODY,
            "writable_operator_mount_refused":true,"substituted_operator_digest_refused":true,
            "verifier_sha256":hash_file(Path::new(EVIDENCE_BINARY)),
            "independent_expected_output_sha256":expected_pin,
            "accepted":true,"rejected":true,"inconclusive":true,
            "corrupt_pin_refused":true,"substituted_output_refused_after_rehash":true,
            "private_network_verified":true,"wire_before_sha256":wire_before,"wire_after_sha256":hash_file(&wire),
            "symlink_reservation_refused":true,"overlong_observation_refused":true,"git_config_refusals":config_refusals,
            "inactive_worktree_config_present":checkout.join(".git/config.worktree").is_file(),
            "forbidden_reservation_mode":{"result":custody_result,"requested":requested,"path_mode":path_mode,"fd_mode":fd_mode},
            "issuer_authenticated":false,"production_authority":false,
        })),
    );
}
