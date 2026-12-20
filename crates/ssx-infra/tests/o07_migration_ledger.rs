use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const LEDGER: &str =
    include_str!("../../../docs/rust-rewrite/o07/o07-command-evidence-ledger.json");
const O03: &str = include_str!("../../../docs/rust-rewrite/inventory/o03-active-tooling.json");
const O07_GATE: &str = include_str!("../../xtask/src/o07.rs");
const COVERAGE_REPLAY_MAIN: &str = include_str!("../src/bin/ssx-coverage-replay/main.rs");
const SAVED_PACKAGE: &str = include_str!("../src/bin/ssx-coverage-replay/saved_package.rs");
#[path = "o07_migration_ledger/test_links.rs"]
mod test_links;
use test_links::{REVIEWED_TEST_LINKS, ReviewedTestLink};
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const EXPECTED_REGRESSION_TESTS: &[&str] = &[
    "o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help",
    "o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows",
    "o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields",
    "o07_migration_ledger_cli_distinguishes_known_and_unknown_commands",
    "o07_migration_ledger_rejects_unsafe_component_paths",
    "o07_migration_ledger_rejects_component_source_hash_drift",
    "o07_migration_ledger_rejects_reviewed_test_source_hash_drift",
    "o07_migration_ledger_rejects_component_symlinks",
];
const REVIEWED_COMPONENTS: &[(&str, &str, &str)] = &[
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_live_stage.rs",
        "run_ordered",
        "eff7c4cee0d39d84860fa1683ce816ea9944f94b38f1ec13efe228622f954761",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/live_acquisition.rs",
        "pipeline_material",
        "da7e88f677fbab0709e42772213254e1f2ab1944ce231b67e826cecd3defc71a",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/live_acquisition.rs",
        "run",
        "da7e88f677fbab0709e42772213254e1f2ab1944ce231b67e826cecd3defc71a",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_stage.rs",
        "live_acquisition_cli",
        "88687a4367727287457e4564be9f66e7d3419fe45ec364a7373a69ecbdcc7c07",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_import.rs",
        "cli",
        "b4e6da5fbced144b5018e433953fb472c715a28055e27433d6af2aa4601892cd",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_import_collection.rs",
        "verify",
        "2f32d1d74ac7c969c68812ee6a16b22822d809cb942b8034da72782e7dd7fa9c",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_import_capture.rs",
        "verify",
        "8868da2546c21c6e6736f6c8fc2e23e78041814bb8447ebb350a9de824847eea",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_package.rs",
        "verify_import_package",
        "d8e2901ae613b018a4ec966876047e4d178e7356b3b522c9b96a118b1343f189",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_http.rs",
        "scoped_roots",
        "681d5f4810cd5cc56d6e9233e33024b5dace8c7cef975152d220205073fc33f0",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_authority.rs",
        "Authority::request",
        "12cbe3c9f6f475e07ec45bf5e3da9534268af9eca63e261321f3abdcbfbbc723",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_stage.rs",
        "Stage::run",
        "88687a4367727287457e4564be9f66e7d3419fe45ec364a7373a69ecbdcc7c07",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_operator.rs",
        "OperatorSelector::execute",
        "59744bb691e9f314ed2e3b7353938d6847d6b79ac20d110f0427c03d833c08d7",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_schedule.rs",
        "eligible_source_key",
        "08e9b86f31619e86d4f8fe6bfea1cda3a64c389eaacffa55f0320c370c278205",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_contexts.rs",
        "project_bound_raw",
        "440aea4cb524e470b61d107c330e29759732120099688b4f1248c22b6594c682",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_collection_selector.rs",
        "prepare_registered_stage",
        "74b90c02cd4c97f89c3ee2116de97f66ccd775a32adc899ec72f7c1d8716ee41",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_pipeline.rs",
        "compose_pair_input",
        "2c9c807b0e251632aac214be2938c906aad02ad37ddea2c867e359f385b17ff4",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/offline_stage.rs",
        "registered_cli",
        "e2429a29fcdcb74302ed956e53e4228e7f51264075029a9098e9ca2923613a80",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/registered_stage.rs",
        "pair_input",
        "1e288796d51f0fc50862e0b072777d6f420b904298c630aa4665986ecfcd02fb",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/registered_stage.rs",
        "publish_phases",
        "1e288796d51f0fc50862e0b072777d6f420b904298c630aa4665986ecfcd02fb",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/registered_stage.rs",
        "replay_projection",
        "1e288796d51f0fc50862e0b072777d6f420b904298c630aa4665986ecfcd02fb",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_stage.rs",
        "replay_verified",
        "a708fadd8c4fe072a18951dae16fe9fb653768b69c78285f07725a5643b31126",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_pipeline.rs",
        "prepare_consumer",
        "2c9c807b0e251632aac214be2938c906aad02ad37ddea2c867e359f385b17ff4",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_pipeline.rs",
        "consumer_cli",
        "2c9c807b0e251632aac214be2938c906aad02ad37ddea2c867e359f385b17ff4",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_pipeline.rs",
        "Pipeline::finish",
        "2c9c807b0e251632aac214be2938c906aad02ad37ddea2c867e359f385b17ff4",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_collection_selector.rs",
        "prepare_pipeline",
        "74b90c02cd4c97f89c3ee2116de97f66ccd775a32adc899ec72f7c1d8716ee41",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_contexts.rs",
        "project_bound",
        "440aea4cb524e470b61d107c330e29759732120099688b4f1248c22b6594c682",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/study_preflight.rs",
        "cli",
        "54142197dc0b79dfaabf0284b97a6fe8375bca83be61cca17c2e592b32df75a3",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/study_preflight.rs",
        "selector_inventory",
        "54142197dc0b79dfaabf0284b97a6fe8375bca83be61cca17c2e592b32df75a3",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/study_preflight.rs",
        "verify",
        "54142197dc0b79dfaabf0284b97a6fe8375bca83be61cca17c2e592b32df75a3",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "inspect-answer-stage-handoff",
        "c16514f7925e1f8646fe722a1d16a09cd47aa9685e447178ec6b8897f9ed1d52",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_authority.rs",
        "VerifiedAnswerPermit::verify",
        "963fa690ca168c3f398d849542395a53750960332c261623f0328d400aad43a8",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_stage.rs",
        "inspect_handoff",
        "9540a38c78e07a4b69ee1971d80f8b3ff6154bf1c2329c4e40bc98b293420480",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition.rs",
        "cli",
        "2a9c86b3dcfcce1cf6a980cf07e3b63e045bc1463406f2255db69e3ce84f0a7c",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_execution.rs",
        "cli",
        "297f987d45eaa7d09cc1545ddbbef762af384754ce8c73b05f556d1e74889f50",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_live_stage.rs",
        "PreparedLiveStage",
        "eff7c4cee0d39d84860fa1683ce816ea9944f94b38f1ec13efe228622f954761",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_stage.rs",
        "cli",
        "710d73fc6150e0d8ae437ddf5b317f6eb9c8feb0bfddb1680c2385977ae25226",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs",
        "material_cli",
        "72d0ed6779042209d95666c0e56b9a56afaec43eaca8a1fc0ffa32c5a3c042b8",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs",
        "cli",
        "72d0ed6779042209d95666c0e56b9a56afaec43eaca8a1fc0ffa32c5a3c042b8",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs",
        "request_cli",
        "72d0ed6779042209d95666c0e56b9a56afaec43eaca8a1fc0ffa32c5a3c042b8",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_replay.rs",
        "cli",
        "b60209fd54f2ab16f7b3ec3f0461196e0d2dd818ce84f7cf30a665710fd0a25e",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_wire.rs",
        "cli",
        "8adb18b62ab16caa5247f05ad1cf43cad3acfe652a995c9e5a3252658633fc57",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_contexts.rs",
        "cli",
        "440aea4cb524e470b61d107c330e29759732120099688b4f1248c22b6594c682",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_execution.rs",
        "cli",
        "81e758b2da85ed432cc16261159e142913c82fc9d32e167bdbd413dca794e8eb",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_live.rs",
        "cli",
        "c05b89ecd76891be65bcb8a6c2c58f3999ad40b17f40a124c5f1753901649ae4",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_schedule.rs",
        "cli",
        "08e9b86f31619e86d4f8fe6bfea1cda3a64c389eaacffa55f0320c370c278205",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/coverage_request.rs",
        "cli",
        "f5e0b5742d30d32b0eeb3445ec8017cfa443487479b3248e6d719f29c82ceb6b",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/coverage_response.rs",
        "cli",
        "17f31d1394abacdf417e51a598fc6ed99f7cad8f030595dc74d5c9d28aada2f5",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_collection_receipts.rs",
        "cli",
        "42a3e366e8b12e24170c36b5a07ee06b228697f38cb7d1e2544b7e591bf898e7",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_collection_receipts.rs",
        "publish_cli",
        "42a3e366e8b12e24170c36b5a07ee06b228697f38cb7d1e2544b7e591bf898e7",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/frozen_collection_selector.rs",
        "cli",
        "74b90c02cd4c97f89c3ee2116de97f66ccd775a32adc899ec72f7c1d8716ee41",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/guarded_driver.rs",
        "pub(super) fn inspect",
        "804e3a615506a7889c0bbbd1d6aa59d09f99265866c13003439c60862f12dfc1",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/intent_replay.rs",
        "cli",
        "eea17bf2fc4a8fd0d8016235e5acca159a9e00a364250f2c9808642f053fcb2a",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "GUARDED_DRIVER_USAGE",
        "c16514f7925e1f8646fe722a1d16a09cd47aa9685e447178ec6b8897f9ed1d52",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "replay_command",
        "c16514f7925e1f8646fe722a1d16a09cd47aa9685e447178ec6b8897f9ed1d52",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/offline_stage.rs",
        "cli",
        "e2429a29fcdcb74302ed956e53e4228e7f51264075029a9098e9ca2923613a80",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_checkout.rs",
        "verify_checkout_sources_with_pins",
        "abbdc1e9638c1532067fb100e85fa09c7d90aa87eec72a0438130f60d17030b7",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_inputs.rs",
        "cli",
        "921390feb365b25222050fc4c8755c84758be2f50bcefca6e37c02b85ae5c77d",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_package.rs",
        "cli",
        "d8e2901ae613b018a4ec966876047e4d178e7356b3b522c9b96a118b1343f189",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_package.rs",
        "inspect_registered_origin_cli",
        "d8e2901ae613b018a4ec966876047e4d178e7356b3b522c9b96a118b1343f189",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_inputs.rs",
        "cli",
        "81c5c11fe11f0187865f5cd988431bdbb1d43fc22cc28000ec97a0b721be8eea",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_stage.rs",
        "cli",
        "a708fadd8c4fe072a18951dae16fe9fb653768b69c78285f07725a5643b31126",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/w0_request.rs",
        "cli",
        "de62abd7dfca462d57b8bb471c84822c2df1ac7c9aa788ff90f19a113cc38660",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/w0_response.rs",
        "cli",
        "57415261f87d4140037c0f1f1e3b6bbc13dc6106c98bbc0e18713e691a99e5a1",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/transport.rs",
        "EngineReplay",
        "0c7539a6466db6f25b8fb4f64e8b8a353668c87ab7699a8e4b6a98d8d3a6c703",
    ),
    (
        "crates/ssx-infra/src/coverage_guarded_driver.rs",
        "status_report",
        "41513795ae3af57f467bb5464a27ec9b75725be44aca550587aa8fc6744f4447",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_coordinator.rs",
        "execute",
        "05d5e3b84342fe79d2b92a770626f78a6375ead7837158543d5b9763e2a319a7",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/late_registration.rs",
        "verify",
        "50117fcc6140a598dc6a43a02a932dd3822b1b2e27e8d37f503f0a3be576bb2c",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "prepare-registered-frozen-pairs",
        "c16514f7925e1f8646fe722a1d16a09cd47aa9685e447178ec6b8897f9ed1d52",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/private_artifacts.rs",
        "read_pinned_file",
        "6da2e09f608bcde26e926130d74314478225532e0979268b3fbda5c486e899ea",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/retained_pairs.rs",
        "prepare",
        "67991b486a9dffc21094cc65cb9207347f057cb9d12fa0b4a31f56f512a47340",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/response_archive.rs",
        "verify_receipt",
        "c0546dfcadbf589e7174ad2c4f745c4f02061eab4a82f4bcfa5f3315684ae130",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/retained_selector.rs",
        "replay_retained",
        "a19dfd0741a31e20a7c8a8b774191162fc388a94833b2f8710b58c1191c31594",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/registered_selector.rs",
        "cli",
        "398f6914139191626ddb4faf413693d8028d2986bdd09b742bf0e5ab64638292",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/live_acquisition.rs",
        "rederive_retained",
        "da7e88f677fbab0709e42772213254e1f2ab1944ce231b67e826cecd3defc71a",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_import.rs",
        "prepare_registered",
        "b4e6da5fbced144b5018e433953fb472c715a28055e27433d6af2aa4601892cd",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_operator.rs",
        "OperatorSelector::approval_material",
        "59744bb691e9f314ed2e3b7353938d6847d6b79ac20d110f0427c03d833c08d7",
    ),
];

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .expect("configure SLOPSEARX_TEST_TEMP_ROOT for migration ledger tests");
        assert!(root.is_absolute(), "test temp root must be absolute");
        let metadata = fs::symlink_metadata(&root).expect("inspect test temp root");
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "ssx-o07-ledger-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create private test scratch");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn checked_repo_source(root: &Path, source_path: &str, prefix: &str) -> Result<PathBuf, String> {
    if !source_path.starts_with(prefix)
        || source_path.contains('\\')
        || source_path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err("native-source-path-invalid".into());
    }
    let relative = Path::new(source_path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("native-source-path-invalid".into());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "native-source-root-unavailable")?;
    let mut path = canonical_root.clone();
    let segments = source_path.split('/').collect::<Vec<_>>();
    for (index, segment) in segments.iter().enumerate() {
        path.push(segment);
        let metadata = fs::symlink_metadata(&path).map_err(|_| "native-source-file-missing")?;
        if metadata.file_type().is_symlink() {
            return Err("native-source-path-symlink".into());
        }
        let final_segment = index + 1 == segments.len();
        if (final_segment && !metadata.is_file()) || (!final_segment && !metadata.is_dir()) {
            return Err("native-source-path-type-invalid".into());
        }
    }
    let canonical_path = path
        .canonicalize()
        .map_err(|_| "native-source-file-missing")?;
    if !canonical_path.starts_with(&canonical_root) {
        return Err("native-source-path-invalid".into());
    }
    Ok(canonical_path)
}

fn selected_targets(o07_source: &str) -> Result<BTreeSet<String>, String> {
    let targets = [
        "bin:ssx-coverage-replay",
        "integration:coverage_engine_replay",
        "integration:coverage_acquisition_schedule",
        "integration:coverage_operator_inputs",
        "integration:coverage_study_preflight",
        "integration:coverage_operator_checkout",
        "integration:o07_migration_ledger",
    ];
    for target in targets {
        if o07_source
            .matches(&format!("ledger_name: \"{target}\""))
            .count()
            != 1
        {
            return Err("o07-command-target-set-invalid".into());
        }
    }
    if o07_source.matches("ledger_name: \"").count() != targets.len()
        || o07_source.matches("for target in TEST_TARGETS {").count() != 1
    {
        return Err("o07-command-target-set-not-executed".into());
    }
    Ok(targets.into_iter().map(str::to_owned).collect())
}

fn source_matches_target(source_path: &str, target: &str) -> bool {
    match target {
        "bin:ssx-coverage-replay" => source_path
            .starts_with("crates/ssx-infra/src/bin/ssx-coverage-replay/")
            || (source_path == "crates/ssx-infra/src/coverage_guarded_driver.rs"
                && COVERAGE_REPLAY_MAIN.contains(
                    "#[path = \"../../coverage_guarded_driver.rs\"]\nmod coverage_guarded_driver;",
                ))
            || (source_path == "crates/ssx-infra/tests/support/test_temp_root.rs"
                && SAVED_PACKAGE
                    .contains("include!(\"../../../tests/support/test_temp_root.rs\");")),
        target if target.starts_with("integration:") => {
            let target = &target[12..];
            source_path == format!("crates/ssx-infra/tests/{target}.rs")
                || source_path.starts_with(&format!("crates/ssx-infra/tests/{target}/"))
        }
        _ => false,
    }
}

fn reviewed_test_link(
    name: &str,
    target: &str,
    source_path: &str,
    platform: &str,
) -> Result<ReviewedTestLink, String> {
    REVIEWED_TEST_LINKS
        .iter()
        .copied()
        .find(|link| {
            link.name == name
                && link.target == target
                && link.source == source_path
                && link.platform == platform
        })
        .ok_or_else(|| "required-test-link-not-reviewed".into())
}

fn validate_test_link<'a>(
    test: &'a Value,
    o07_source: &str,
    targets: &BTreeSet<String>,
    native_root: &Path,
) -> Result<&'a str, String> {
    object_keys(
        test,
        &["name", "target", "source", "platform"],
        "required-test",
    )?;
    let name = string(&test["name"], "required-test-name")?;
    let target = string(&test["target"], "required-test-target")?;
    let source_path = string(&test["source"], "required-test-source")?;
    let platform = string(&test["platform"], "required-test-platform")?;
    if !matches!(platform, "any" | "unix" | "linux" | "non-unix") {
        return Err("required-test-platform-invalid".into());
    }
    if !targets.contains(target) {
        return Err("required-test-target-not-selected".into());
    }
    if !source_matches_target(source_path, target) {
        return Err("required-test-source-target-mismatch".into());
    }
    if o07_source.matches(&format!("\"{name}\"")).count() != 1 {
        return Err("required-test-not-uniquely-registered-in-o07".into());
    }
    let reviewed = reviewed_test_link(name, target, source_path, platform)?;
    validate_test_source_hash(native_root, source_path, reviewed.source_sha256)?;
    Ok(name)
}

fn validate_test_source_hash(
    native_root: &Path,
    source_path: &str,
    expected_sha256: &str,
) -> Result<(), String> {
    let source_path = checked_repo_source(native_root, source_path, "crates/ssx-infra/")?;
    let source = fs::read(&source_path).map_err(|_| "required-test-source-missing")?;
    let actual_sha256 = sha256_hex(&source);
    if actual_sha256 != expected_sha256 {
        return Err("required-test-source-hash-mismatch".into());
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(64);
    for byte in Sha256::digest(bytes).iter().copied() {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn validate_test_link_registry_coverage(ledger: &Value) -> Result<(), String> {
    let mut expected = BTreeMap::new();
    for link in REVIEWED_TEST_LINKS {
        *expected
            .entry((
                link.name.to_owned(),
                link.target.to_owned(),
                link.source.to_owned(),
                link.platform.to_owned(),
            ))
            .or_insert(0usize) += 1;
    }
    let mut actual = BTreeMap::new();
    for entry in ledger["entries"]
        .as_array()
        .ok_or("ledger-entries-not-array")?
    {
        for link in entry["required_o07_tests"]
            .as_array()
            .ok_or("required-tests-not-array")?
        {
            *actual
                .entry((
                    string(&link["name"], "required-test-name")?.to_owned(),
                    string(&link["target"], "required-test-target")?.to_owned(),
                    string(&link["source"], "required-test-source")?.to_owned(),
                    string(&link["platform"], "required-test-platform")?.to_owned(),
                ))
                .or_insert(0usize) += 1;
        }
    }
    for link in ledger["regression_tests"]
        .as_array()
        .ok_or("ledger-regression-tests-not-array")?
    {
        *actual
            .entry((
                string(&link["name"], "required-test-name")?.to_owned(),
                string(&link["target"], "required-test-target")?.to_owned(),
                string(&link["source"], "required-test-source")?.to_owned(),
                string(&link["platform"], "required-test-platform")?.to_owned(),
            ))
            .or_insert(0usize) += 1;
    }
    if actual != expected {
        return Err("reviewed-test-link-inventory-mismatch".into());
    }
    Ok(())
}

fn validate_native_source_anchor(
    native_root: &Path,
    source_path: &str,
    symbol: &str,
) -> Result<(), String> {
    let (_, _, expected_sha256) = REVIEWED_COMPONENTS
        .iter()
        .find(|(expected_path, expected_symbol, _)| {
            *expected_path == source_path && *expected_symbol == symbol
        })
        .ok_or("native-component-anchor-not-reviewed")?;
    let path = checked_repo_source(native_root, source_path, "crates/ssx-infra/src/")?;
    let source = std::fs::read(path).map_err(|_| "native-component-file-missing")?;
    let actual_sha256 = sha256_hex(&source);
    if actual_sha256 != *expected_sha256 {
        return Err("native-component-source-hash-mismatch".into());
    }
    Ok(())
}

fn validate_components(surface: &Value, native_root: &Path) -> Result<(), String> {
    let components = surface["components"]
        .as_array()
        .filter(|items| !items.is_empty())
        .ok_or("native-components-empty")?;
    let mut seen = BTreeSet::new();
    for component in components {
        object_keys(component, &["path", "symbol"], "native-component")?;
        let path = string(&component["path"], "component-path")?;
        let symbol = string(&component["symbol"], "component-symbol")?;
        if !seen.insert((path, symbol)) {
            return Err("duplicate-native-component-anchor".into());
        }
        validate_native_source_anchor(native_root, path, symbol)?;
    }
    Ok(())
}

fn validate_regression_tests(
    ledger: &Value,
    o07_source: &str,
    native_root: &Path,
) -> Result<(), String> {
    let targets = selected_targets(o07_source)?;
    let tests = ledger["regression_tests"]
        .as_array()
        .ok_or("ledger-regression-tests-not-array")?;
    if tests.len() != EXPECTED_REGRESSION_TESTS.len() {
        return Err("ledger-regression-test-set-invalid".into());
    }
    let mut observed = BTreeSet::new();
    for test in tests {
        let name = validate_test_link(test, o07_source, &targets, native_root)?;
        if !observed.insert(name) {
            return Err("duplicate-ledger-regression-test".into());
        }
    }
    let expected = EXPECTED_REGRESSION_TESTS.iter().copied().collect();
    if observed != expected {
        return Err("ledger-regression-test-set-invalid".into());
    }
    Ok(())
}

fn probe_cli_surface(surface: &Value) -> Result<(), String> {
    let command = string(&surface["command"], "native-command")?;
    let args = command.split_whitespace().collect::<Vec<_>>();
    if args.is_empty() {
        return Err("native-command-empty".into());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .args(args)
        .output()
        .map_err(|_| "native-command-probe-failed")?;
    match surface["probe"].as_str() {
        Some("missing-arguments-refusal") => {
            if output.status.success() || !output.stdout.is_empty() || output.stderr.is_empty() {
                return Err("native-command-did-not-refuse-missing-arguments".into());
            }
        }
        Some("read-only-status") => {
            if !output.status.success() || !output.stderr.is_empty() {
                return Err("native-status-command-failed".into());
            }
            let value: Value = serde_json::from_slice(&output.stdout)
                .map_err(|_| "native-status-command-output-invalid")?;
            if value["status_scope"] != "coverage-guarded-driver-only"
                || value["provider_dispatch"] != false
            {
                return Err("native-status-command-output-invalid".into());
            }
        }
        Some("read-only-diagnostic") => {
            let output_text =
                String::from_utf8(output.stdout).map_err(|_| "native-diagnostic-output-invalid")?;
            if !output.status.success()
                || !output.stderr.is_empty()
                || output_text.trim().len() != 64
                || !output_text
                    .trim()
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit())
            {
                return Err("native-diagnostic-output-invalid".into());
            }
        }
        _ => return Err("native-command-probe-kind-invalid".into()),
    }
    Ok(())
}

fn object_keys(value: &Value, expected: &[&str], label: &str) -> Result<(), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{label}-not-object"))?;
    let actual: BTreeSet<_> = object.keys().map(String::as_str).collect();
    let expected: BTreeSet<_> = expected.iter().copied().collect();
    if actual != expected {
        return Err(format!("{label}-field-inventory"));
    }
    Ok(())
}

fn string<'a>(value: &'a Value, label: &str) -> Result<&'a str, String> {
    value.as_str().ok_or_else(|| format!("{label}-not-string"))
}

fn validate(
    ledger: &Value,
    inventory: &Value,
    help: &str,
    o07_source: &str,
    probe_commands: bool,
) -> Result<(), String> {
    object_keys(
        ledger,
        &[
            "schema",
            "source_inventory",
            "inventory_semantics",
            "owner",
            "entry_count",
            "python_retirement_accepted",
            "o08_accepted",
            "entries",
            "regression_tests",
        ],
        "ledger",
    )?;
    if ledger["schema"] != "slopsearx-o07-command-evidence-ledger/2"
        || ledger["source_inventory"] != "docs/rust-rewrite/inventory/o03-active-tooling.json"
        || ledger["owner"] != "O07"
        || ledger["entry_count"] != 20
        || ledger["python_retirement_accepted"] != false
        || ledger["o08_accepted"] != false
    {
        return Err("ledger-scope-invalid".into());
    }
    let owner_rows: Vec<_> = inventory["scripts"]
        .as_array()
        .ok_or("o03-scripts-not-array")?
        .iter()
        .filter(|row| row["owner"] == "O07")
        .collect();
    if owner_rows.len() != 20 {
        return Err("o03-o07-owner-inventory-invalid".into());
    }
    let expected: BTreeMap<_, _> = owner_rows
        .iter()
        .map(|row| (row["path"].as_str().unwrap_or_default().to_owned(), row))
        .collect();
    if expected.len() != 20 {
        return Err("o03-o07-owner-inventory-invalid".into());
    }
    let native_root = PathBuf::from(ROOT).join("../..");
    let targets = selected_targets(o07_source)?;
    let entries = ledger["entries"]
        .as_array()
        .ok_or("ledger-entries-not-array")?;
    if entries.len() != 20 {
        return Err("ledger-entry-count-invalid".into());
    }
    let mut seen = BTreeSet::new();
    let mut probed_commands = BTreeSet::new();
    let mut native_anchors = BTreeSet::new();
    for entry in entries {
        object_keys(
            entry,
            &[
                "legacy_path",
                "legacy_source_blob",
                "legacy_entrypoint_kind",
                "legacy_current_entrypoint",
                "legacy_symbols",
                "excluded_legacy_symbols",
                "completion_claim",
                "native_surfaces",
                "required_o07_tests",
                "parity_boundary",
                "residual_gaps",
                "python_retirement_accepted",
                "o08_accepted",
            ],
            "entry",
        )?;
        let path = string(&entry["legacy_path"], "legacy-path")?;
        if !seen.insert(path.to_owned()) {
            return Err("duplicate-o07-script-row".into());
        }
        let frozen = expected.get(path).ok_or("unknown-o07-script-row")?;
        if entry["legacy_source_blob"] != frozen["source_blob"]
            || entry["legacy_entrypoint_kind"] != frozen["entrypoint_kind"]
            || entry["legacy_current_entrypoint"] != frozen["current_entrypoint"]
        {
            return Err("frozen-o03-row-drift".into());
        }
        let legacy_names: BTreeSet<String> = frozen["entrypoint_functions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(
                frozen["api_signatures"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| row["name"].as_str()),
            )
            .map(str::to_owned)
            .collect();
        let symbols = entry["legacy_symbols"]
            .as_array()
            .ok_or("legacy-symbols-not-array")?;
        let mapped_symbols = symbols
            .iter()
            .map(|symbol| string(symbol, "legacy-symbol").map(str::to_owned))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if symbols.is_empty()
            || mapped_symbols.len() != symbols.len()
            || mapped_symbols
                .iter()
                .any(|symbol| !legacy_names.contains(symbol))
        {
            return Err("legacy-api-link-invalid".into());
        }
        let exclusions = entry["excluded_legacy_symbols"]
            .as_array()
            .ok_or("legacy-symbol-exclusions-not-array")?;
        let mut excluded_symbols = BTreeSet::new();
        for exclusion in exclusions {
            object_keys(exclusion, &["name", "reason"], "legacy-symbol-exclusion")?;
            let name = string(&exclusion["name"], "excluded-legacy-symbol")?;
            let reason = string(&exclusion["reason"], "legacy-symbol-exclusion-reason")?;
            if !legacy_names.contains(name)
                || mapped_symbols.contains(name)
                || !excluded_symbols.insert(name.to_owned())
                || !matches!(
                    reason,
                    "private_supporting_callable_not_independent_workflow_entrypoint"
                        | "additional_public_callable_not_separately_mapped_in_this_ledger"
                        | "test_only_binary_local_verifier_seam_has_no_production_importable_replacement"
                )
            {
                return Err("legacy-symbol-exclusion-invalid".into());
            }
            if (name == "prepare_no_call_selector_stage")
                != (reason
                    == "test_only_binary_local_verifier_seam_has_no_production_importable_replacement")
            {
                return Err("legacy-symbol-exclusion-reason-mismatch".into());
            }
            if name.starts_with('_')
                != (reason == "private_supporting_callable_not_independent_workflow_entrypoint")
            {
                return Err("legacy-symbol-exclusion-reason-mismatch".into());
            }
        }
        if mapped_symbols
            .union(&excluded_symbols)
            .cloned()
            .collect::<BTreeSet<_>>()
            != legacy_names
            || mapped_symbols.len() + excluded_symbols.len() != legacy_names.len()
        {
            return Err("legacy-symbol-coverage-incomplete".into());
        }
        let status = string(&entry["completion_claim"], "completion-claim")?;
        let expected_parity = match status {
            "documented_native_successor" => "native-fixture-no-cross-language-golden",
            "partial_native_subset" => "tested-subset-only",
            "no_native_successor" => "none",
            _ => return Err("unsupported-completion-claim".into()),
        };
        if entry["parity_boundary"] != expected_parity
            || entry["python_retirement_accepted"] != false
            || entry["o08_accepted"] != false
        {
            return Err("completion-boundary-overclaim".into());
        }
        let surfaces = entry["native_surfaces"]
            .as_array()
            .ok_or("native-surfaces-not-array")?;
        if status == "no_native_successor" && !surfaces.is_empty() {
            return Err("unported-row-has-native-surface".into());
        }
        let mut native_commands = BTreeSet::new();
        for surface in surfaces {
            match surface["kind"].as_str() {
                Some("cli") => {
                    object_keys(
                        surface,
                        &[
                            "kind",
                            "executable",
                            "command",
                            "argument_contract",
                            "help_line",
                            "platform",
                            "probe",
                            "components",
                        ],
                        "native-cli-surface",
                    )?;
                    if surface["executable"] != "ssx-coverage-replay"
                        || !matches!(surface["platform"].as_str(), Some("any" | "unix" | "linux"))
                    {
                        return Err("native-cli-contract-invalid".into());
                    }
                    let command = string(&surface["command"], "native-command")?;
                    if !native_commands.insert(command) {
                        return Err("duplicate-native-command-link".into());
                    }
                    let help_line = string(&surface["help_line"], "native-help-line")?;
                    let expected_prefix = format!("ssx-coverage-replay {command}");
                    let command_suffix = help_line
                        .strip_prefix(&expected_prefix)
                        .ok_or("native-help-contract-command-mismatch")?;
                    let actual_arguments = match command_suffix.chars().next() {
                        None => "",
                        Some(separator) if separator.is_whitespace() => command_suffix.trim(),
                        Some(_) => return Err("native-help-contract-command-mismatch".into()),
                    };
                    if surface["argument_contract"] != actual_arguments {
                        return Err("native-command-arguments-drift".into());
                    }
                    let normalized_help = help
                        .lines()
                        .map(|line| line.trim().strip_prefix("Usage: ").unwrap_or(line.trim()));
                    if !normalized_help.into_iter().any(|line| line == help_line) {
                        return Err("native-command-not-in-binary-help".into());
                    }
                    if probe_commands && probed_commands.insert(command.to_owned()) {
                        probe_cli_surface(surface)?;
                    }
                    for component in surface["components"]
                        .as_array()
                        .ok_or("native-components-empty")?
                    {
                        native_anchors.insert((
                            string(&component["path"], "component-path")?.to_owned(),
                            string(&component["symbol"], "component-symbol")?.to_owned(),
                        ));
                    }
                    validate_components(surface, &native_root)?;
                }
                Some("library") => {
                    object_keys(
                        surface,
                        &[
                            "kind",
                            "crate",
                            "path",
                            "symbol",
                            "platform",
                            "contract_boundary",
                        ],
                        "native-library-surface",
                    )?;
                    if surface["crate"] != "ssx-infra"
                        || !matches!(surface["platform"].as_str(), Some("any" | "unix" | "linux"))
                        || string(&surface["contract_boundary"], "library-boundary")?.is_empty()
                    {
                        return Err("native-library-contract-invalid".into());
                    }
                    let path = string(&surface["path"], "library-path")?;
                    let symbol = string(&surface["symbol"], "library-symbol")?;
                    native_anchors.insert((path.to_owned(), symbol.to_owned()));
                    validate_native_source_anchor(&native_root, path, symbol)?;
                }
                _ => return Err("native-surface-kind-invalid".into()),
            }
        }
        let tests = entry["required_o07_tests"]
            .as_array()
            .ok_or("required-tests-not-array")?;
        if status != "no_native_successor" && tests.is_empty() {
            return Err("native-row-without-test-links".into());
        }
        let mut test_names = BTreeSet::new();
        for test in tests {
            let test = validate_test_link(test, o07_source, &targets, &native_root)?;
            if !test_names.insert(test) {
                return Err("duplicate-required-test-link".into());
            }
        }
        if entry["residual_gaps"].as_array().is_none_or(|gaps| {
            gaps.is_empty()
                || gaps
                    .iter()
                    .any(|gap| gap.as_str().is_none_or(|text| text.trim().is_empty()))
        }) {
            return Err("residual-gap-required".into());
        }
    }
    let expected_paths: BTreeSet<_> = expected.keys().cloned().collect();
    if seen != expected_paths {
        return Err("o07-owner-set-not-exact".into());
    }
    let expected_anchors = REVIEWED_COMPONENTS
        .iter()
        .map(|(path, symbol, _)| ((*path).to_owned(), (*symbol).to_owned()))
        .collect::<BTreeSet<_>>();
    if native_anchors != expected_anchors {
        return Err("native-source-anchor-inventory-invalid".into());
    }
    validate_regression_tests(ledger, o07_source, &native_root)?;
    validate_test_link_registry_coverage(ledger)?;
    Ok(())
}

fn inputs() -> (Value, Value) {
    (
        serde_json::from_str(LEDGER).unwrap(),
        serde_json::from_str(O03).unwrap(),
    )
}

#[test]
fn o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    validate(&ledger, &inventory, &help, O07_GATE, true).unwrap();
}

#[test]
fn o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    let mut duplicate = ledger.clone();
    let duplicate_path = duplicate["entries"][0]["legacy_path"].clone();
    duplicate["entries"][1]["legacy_path"] = duplicate_path;
    assert_eq!(
        validate(&duplicate, &inventory, &help, O07_GATE, false).unwrap_err(),
        "duplicate-o07-script-row"
    );

    let mut unknown = ledger.clone();
    unknown["entries"][0]["legacy_path"] = json!("scripts/not-in-o03.py");
    assert_eq!(
        validate(&unknown, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unknown-o07-script-row"
    );

    let mut unregistered = ledger.clone();
    unregistered["entries"][0]["required_o07_tests"][0]["name"] = json!("test_not_in_o07_gate");
    assert_eq!(
        validate(&unregistered, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-not-uniquely-registered-in-o07"
    );

    let mut unselected = ledger.clone();
    unselected["regression_tests"][0]["target"] = json!("integration:not-selected");
    assert_eq!(
        validate(&unselected, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-target-not-selected"
    );

    let mut wrong_module = ledger.clone();
    wrong_module["entries"][0]["required_o07_tests"][0]["source"] =
        json!("crates/ssx-infra/tests/coverage_operator_inputs/other.rs");
    assert_eq!(
        validate(&wrong_module, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-source-target-mismatch"
    );

    let mut wrong_target = ledger.clone();
    wrong_target["entries"][0]["required_o07_tests"][0]["target"] =
        json!("integration:coverage_engine_replay");
    wrong_target["entries"][0]["required_o07_tests"][0]["source"] =
        json!("crates/ssx-infra/tests/coverage_engine_replay.rs");
    assert_eq!(
        validate(&wrong_target, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-link-not-reviewed"
    );

    let mut wrong_platform = ledger.clone();
    wrong_platform["entries"][0]["required_o07_tests"][0]["platform"] = json!("linux");
    assert_eq!(
        validate(&wrong_platform, &inventory, &help, O07_GATE, false).unwrap_err(),
        "required-test-link-not-reviewed"
    );

    let mut missing_test_link = ledger.clone();
    let guarded_entry = missing_test_link["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/coverage_guarded_driver.py")
        .unwrap();
    guarded_entry["required_o07_tests"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        validate(&missing_test_link, &inventory, &help, O07_GATE, false).unwrap_err(),
        "reviewed-test-link-inventory-mismatch"
    );

    let mut duplicate_test_link = ledger.clone();
    let guarded_entry = duplicate_test_link["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/coverage_guarded_driver.py")
        .unwrap();
    let first_link = guarded_entry["required_o07_tests"][0].clone();
    duplicate_test_link["entries"][0]["required_o07_tests"]
        .as_array_mut()
        .unwrap()
        .push(first_link);
    assert_eq!(
        validate(&duplicate_test_link, &inventory, &help, O07_GATE, false).unwrap_err(),
        "reviewed-test-link-inventory-mismatch"
    );

    let mut globally_registered_but_wrong_test = ledger.clone();
    globally_registered_but_wrong_test["regression_tests"][0]["target"] =
        json!("integration:coverage_engine_replay");
    globally_registered_but_wrong_test["regression_tests"][0]["source"] =
        json!("crates/ssx-infra/tests/coverage_engine_replay.rs");
    assert_eq!(
        validate(
            &globally_registered_but_wrong_test,
            &inventory,
            &help,
            O07_GATE,
            false
        )
        .unwrap_err(),
        "required-test-link-not-reviewed"
    );

    let mut missing_source_anchor = ledger.clone();
    let engine_entry = missing_source_anchor["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/coverage_engine_replay.py")
        .unwrap();
    engine_entry["native_surfaces"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|surface| surface["command"] == "replay")
        .unwrap()["components"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        validate(&missing_source_anchor, &inventory, &help, O07_GATE, false).unwrap_err(),
        "native-source-anchor-inventory-invalid"
    );

    let mut incomplete_symbols = ledger.clone();
    incomplete_symbols["entries"][0]["excluded_legacy_symbols"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        validate(&incomplete_symbols, &inventory, &help, O07_GATE, false).unwrap_err(),
        "legacy-symbol-coverage-incomplete"
    );

    let mut misclassified_test_api = ledger.clone();
    let guarded_entry = misclassified_test_api["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/coverage_guarded_driver.py")
        .unwrap();
    let exclusion = guarded_entry["excluded_legacy_symbols"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|exclusion| exclusion["name"] == "prepare_no_call_selector_stage")
        .unwrap();
    exclusion["reason"] = json!("additional_public_callable_not_separately_mapped_in_this_ledger");
    assert_eq!(
        validate(&misclassified_test_api, &inventory, &help, O07_GATE, false).unwrap_err(),
        "legacy-symbol-exclusion-reason-mismatch"
    );

    let mut duplicate_inventory = inventory.clone();
    let duplicate_row = duplicate_inventory["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["owner"] == "O07")
        .unwrap()
        .clone();
    duplicate_inventory["scripts"]
        .as_array_mut()
        .unwrap()
        .push(duplicate_row);
    assert_eq!(
        validate(&ledger, &duplicate_inventory, &help, O07_GATE, false).unwrap_err(),
        "o03-o07-owner-inventory-invalid"
    );
}

#[test]
fn o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields() {
    let output = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8(output.stdout).unwrap();
    let (ledger, inventory) = inputs();
    let mut overclaim = ledger.clone();
    overclaim["entries"][0]["completion_claim"] = json!("complete");
    assert_eq!(
        validate(&overclaim, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unsupported-completion-claim"
    );

    let mut fake_cli = ledger.clone();
    fake_cli["entries"][1]["native_surfaces"][0] = json!({
        "kind":"cli","executable":"ssx-coverage-replay","command":"prepare-inputs",
        "argument_contract":"--plan ID --input PATH --output PATH","help_line":"ssx-coverage-replay prepare-inputs --plan ID --input PATH --output PATH",
        "platform":"any","probe":"missing-arguments-refusal","components":[{"path":"crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs","symbol":"prepare-inputs"}]
    });
    assert_eq!(
        validate(&fake_cli, &inventory, &help, O07_GATE, false).unwrap_err(),
        "native-command-not-in-binary-help"
    );

    let mut suffix_only_help = ledger.clone();
    let replay_surface = suffix_only_help["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/coverage_engine_replay.py")
        .unwrap()["native_surfaces"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|surface| surface["command"] == "replay")
        .unwrap();
    replay_surface["help_line"] = json!(
        "ssx-coverage-replay replay-acquisition-stage MANIFEST SHA256 ACQUISITION_PLAN INDEX SHA256 [--snapshots DIRECTORY] [--admission DESCRIPTOR SHA256 LEASE_DIRECTORY]"
    );
    replay_surface["argument_contract"] = json!(
        "-acquisition-stage MANIFEST SHA256 ACQUISITION_PLAN INDEX SHA256 [--snapshots DIRECTORY] [--admission DESCRIPTOR SHA256 LEASE_DIRECTORY]"
    );
    assert_eq!(
        validate(&suffix_only_help, &inventory, &help, O07_GATE, false).unwrap_err(),
        "native-help-contract-command-mismatch"
    );

    for invalid_gaps in [json!([]), json!([""]), json!(["  	  "]), json!([42])] {
        let mut invalid_residual = ledger.clone();
        invalid_residual["entries"][0]["residual_gaps"] = invalid_gaps;
        assert_eq!(
            validate(&invalid_residual, &inventory, &help, O07_GATE, false).unwrap_err(),
            "residual-gap-required"
        );
    }

    let mut duplicate_surface = ledger.clone();
    let surface = duplicate_surface["entries"][0]["native_surfaces"][0].clone();
    duplicate_surface["entries"][0]["native_surfaces"]
        .as_array_mut()
        .unwrap()
        .push(surface);
    assert_eq!(
        validate(&duplicate_surface, &inventory, &help, O07_GATE, false).unwrap_err(),
        "duplicate-native-command-link"
    );

    let mut unknown_field = ledger;
    unknown_field["entries"][0]["accepted_for_retirement"] = json!(true);
    assert_eq!(
        validate(&unknown_field, &inventory, &help, O07_GATE, false).unwrap_err(),
        "entry-field-inventory"
    );

    let mut unsupported_golden = inputs().0;
    let ranking_entry = unsupported_golden["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["legacy_path"] == "scripts/intent_ranking_replay.py")
        .unwrap();
    ranking_entry["completion_claim"] = json!("exact_replay_fixture");
    ranking_entry["parity_boundary"] = json!("independent-golden-fixture");
    assert_eq!(
        validate(&unsupported_golden, &inventory, &help, O07_GATE, false).unwrap_err(),
        "unsupported-completion-claim"
    );

    let mut invalid_revision = inputs().0;
    invalid_revision["baseline_revision"] = json!("not-a-commit");
    assert_eq!(
        validate(&invalid_revision, &inventory, &help, O07_GATE, false).unwrap_err(),
        "ledger-field-inventory"
    );
}

#[test]
fn o07_migration_ledger_cli_distinguishes_known_and_unknown_commands() {
    let known = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("verify-operator-inputs")
        .output()
        .unwrap();
    assert!(!known.status.success());
    assert!(known.stdout.is_empty());
    assert!(String::from_utf8_lossy(&known.stderr).contains("usage: verify-operator-inputs"));

    let unknown = Command::new(env!("CARGO_BIN_EXE_ssx-coverage-replay"))
        .arg("not-a-registered-command")
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    assert!(unknown.stdout.is_empty());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("Usage: ssx-coverage-replay"));
    assert!(!String::from_utf8_lossy(&unknown.stderr).contains("usage: verify-operator-inputs"));
}

#[test]
fn o07_migration_ledger_rejects_unsafe_component_paths() {
    let root = PathBuf::from(ROOT).join("../..");
    for path in [
        "crates/ssx-infra/src/../../../../Cargo.toml",
        "/etc/passwd",
        "crates\\ssx-infra\\src\\main.rs",
    ] {
        assert_eq!(
            checked_repo_source(&root, path, "crates/ssx-infra/src/").unwrap_err(),
            "native-source-path-invalid"
        );
    }
}

#[test]
fn o07_migration_ledger_rejects_component_source_hash_drift() {
    let scratch = Scratch::new();
    let source = "crates/ssx-infra/src/bin/ssx-coverage-replay/comment_only.rs";
    let path = scratch.0.join(source);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "//! cli is only a comment, not a declaration.\n/* pub fn cli() {} */\nconst TEXT: &str = r#\"pub fn cli() {}\"#;\n",
    )
    .unwrap();
    let surface = json!({"components":[{"path":source,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-component-anchor-not-reviewed"
    );

    let known_path = "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs";
    let deceptive = scratch.0.join(known_path);
    fs::create_dir_all(deceptive.parent().unwrap()).unwrap();
    fs::write(&deceptive, "fn cli() {}\n").unwrap();
    let surface = json!({"components":[{"path":known_path,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-component-source-hash-mismatch"
    );
}

#[test]
fn o07_migration_ledger_rejects_reviewed_test_source_hash_drift() {
    let reviewed = REVIEWED_TEST_LINKS[0];
    let root = PathBuf::from(ROOT).join("../..");
    let wrong_hash = "0".repeat(64);
    assert_eq!(
        validate_test_source_hash(&root, reviewed.source, &wrong_hash).unwrap_err(),
        "required-test-source-hash-mismatch"
    );
}

#[cfg(unix)]
#[test]
fn o07_migration_ledger_rejects_component_symlinks() {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new();
    let source = "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs";
    let link = scratch.0.join(source);
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    let outside = scratch.0.join("outside.rs");
    fs::write(&outside, "pub(super) fn cli() {}\n").unwrap();
    symlink(&outside, &link).unwrap();
    let surface = json!({"components":[{"path":source,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-source-path-symlink"
    );
}
