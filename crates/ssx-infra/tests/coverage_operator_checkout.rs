//! Exercise native checkout-source and private-root checks on disposable repos.
#[path = "../src/bin/ssx-coverage-replay/operator_checkout.rs"]
mod operator_checkout;
#[allow(dead_code)] // This harness consumes only the checkout source inventory.
#[path = "../src/bin/ssx-coverage-replay/operator_frozen_data.rs"]
mod operator_frozen_data;

use operator_checkout::{PrivateRootState, inspect_private_directories, verify_checkout_sources};
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::process::{Command, Output};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static SCRATCH_SEQUENCE: AtomicU64 = AtomicU64::new(0);
#[cfg(unix)]
const SOURCE_FILES: &[(&str, &str, &[u8])] = &[
    (
        "coverage_source",
        "scripts/intent_ranking_coverage.py",
        b"sentinel source material; never import or execute\n",
    ),
    (
        "production_rerank_source",
        "slopsearx/rerank.py",
        b"sentinel production source material\n",
    ),
    ("dependency_lock", "uv.lock", b"sentinel lock material\n"),
];
#[cfg(unix)]
const FROZEN_SOURCE: &str = "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt";
const ROOT_NAMES: &[&str] = &[
    "answer_archive",
    "answer_results",
    "capture_receipts",
    "grader_handoff",
    "lease_root",
    "operator_handoff",
    "selector_archive",
    "selector_results",
    "stage_inventory",
];

struct Scratch(PathBuf);

fn configured_scratch_root(value: Option<OsString>) -> Result<PathBuf, &'static str> {
    let message = "SLOPSEARX_TEST_TEMP_ROOT must be non-empty, absolute, and an existing non-symlink directory";
    let raw = value.filter(|value| !value.is_empty()).ok_or(message)?;
    let root = PathBuf::from(raw);
    if !root.is_absolute() {
        return Err(message);
    }
    let info = fs::symlink_metadata(&root).map_err(|_| message)?;
    if !info.is_dir() || info.file_type().is_symlink() {
        return Err(message);
    }
    Ok(root)
}

impl Scratch {
    fn new() -> Self {
        let base = configured_scratch_root(std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT"))
            .expect("configure SLOPSEARX_TEST_TEMP_ROOT for checkout tests");
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let sequence = SCRATCH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "ssx-operator-checkout-{}-{unique}-{sequence}",
            std::process::id(),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn checkout_scratch_root_requires_absolute_existing_real_directory() {
    assert!(configured_scratch_root(None).is_err());
    assert!(configured_scratch_root(Some(OsString::new())).is_err());
    assert!(configured_scratch_root(Some(OsString::from("relative-root"))).is_err());
    let configured = std::env::var_os("SLOPSEARX_TEST_TEMP_ROOT").unwrap();
    assert!(configured_scratch_root(Some(configured.clone())).is_ok());
    let missing = PathBuf::from(configured).join("missing-checkout-temp-root");
    assert!(configured_scratch_root(Some(missing.into_os_string())).is_err());
}

#[cfg(unix)]
#[test]
fn checkout_scratch_root_rejects_symlink_directory() {
    let scratch = Scratch::new();
    let link = scratch.0.join("temp-root-link");
    symlink(&scratch.0, &link);
    assert!(configured_scratch_root(Some(link.into_os_string())).is_err());
}

#[cfg(unix)]
fn git(root: &Path, args: &[&str]) -> Output {
    let test_path = if cfg!(windows) {
        std::env::var_os("PATH").unwrap_or_default()
    } else {
        OsString::from("/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
    };
    let global_config = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let output = Command::new("git")
        .env_clear()
        .env("PATH", test_path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", global_config)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git fixture command failed: {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[cfg(unix)]
struct Repo {
    root: PathBuf,
    revision: String,
    paths: BTreeMap<String, PathBuf>,
    bytes: BTreeMap<String, Vec<u8>>,
    #[cfg(unix)]
    filter_marker: PathBuf,
}

#[cfg(unix)]
impl Repo {
    fn new(scratch: &Scratch) -> Self {
        Self::create(scratch, false)
    }

    fn new_with_frozen_source(scratch: &Scratch) -> Self {
        Self::create(scratch, true)
    }

    fn create(scratch: &Scratch, include_frozen_source: bool) -> Self {
        let root = scratch.0.join("checkout");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        git(&root, &["config", "user.name", "Operator Checkout Test"]);
        git(
            &root,
            &["config", "user.email", "operator-checkout@example.invalid"],
        );

        #[cfg(unix)]
        let filter_marker = scratch.0.join("filter-invocations");
        #[cfg(unix)]
        {
            fs::write(root.join(".gitattributes"), "*.py filter=operator-test\n").unwrap();
            fs::write(root.join("unrelated.txt"), b"unrelated tracked file\n").unwrap();
        }

        let mut paths = BTreeMap::new();
        let mut bytes = BTreeMap::new();
        for (name, relative, contents) in SOURCE_FILES {
            let path = root.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            paths.insert((*name).to_string(), path);
            bytes.insert((*name).to_string(), contents.to_vec());
        }
        if include_frozen_source {
            let frozen = root.join(FROZEN_SOURCE);
            fs::create_dir_all(frozen.parent().unwrap()).unwrap();
            fs::write(&frozen, b"frozen source material; never execute\n").unwrap();
        }
        git(&root, &["add", "."]);
        git(
            &root,
            &[
                "-c",
                "user.name=Operator Checkout Test",
                "-c",
                "user.email=operator-checkout@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "fixture",
            ],
        );
        let revision = String::from_utf8_lossy(&git(&root, &["rev-parse", "HEAD"]).stdout)
            .trim()
            .to_string();
        Self {
            root,
            revision,
            paths,
            bytes,
            #[cfg(unix)]
            filter_marker,
        }
    }
}

#[test]
#[cfg(unix)]
fn native_checkout_binds_clean_working_material_to_committed_blobs() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let report =
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap();
    assert_eq!(report.source_revision, repo.revision);
    assert_eq!(report.source_sha256.len(), SOURCE_FILES.len());
    assert_eq!(
        report
            .source_sha256
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "coverage_source",
            "dependency_lock",
            "production_rerank_source",
        ]
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_accepts_clean_linked_worktree() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let linked = scratch.0.join("linked-checkout");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            &linked.display().to_string(),
            &repo.revision,
        ],
    );
    let linked_paths = repo
        .paths
        .iter()
        .map(|(name, path)| {
            (
                name.clone(),
                linked.join(path.strip_prefix(&repo.root).unwrap()),
            )
        })
        .collect();

    verify_checkout_sources(&linked, &repo.revision, &linked_paths, &repo.bytes, false).unwrap();
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_linked_worktree_config_include() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    git(&repo.root, &["config", "extensions.worktreeConfig", "true"]);
    let linked = scratch.0.join("linked-checkout");
    git(
        &repo.root,
        &[
            "worktree",
            "add",
            "--detach",
            &linked.display().to_string(),
            &repo.revision,
        ],
    );
    let missing = scratch.0.join("missing-worktree-include.gitconfig");
    git(
        &linked,
        &[
            "config",
            "--worktree",
            "include.path",
            &missing.display().to_string(),
        ],
    );
    let linked_paths = repo
        .paths
        .iter()
        .map(|(name, path)| {
            (
                name.clone(),
                linked.join(path.strip_prefix(&repo.root).unwrap()),
            )
        })
        .collect();

    assert_eq!(
        verify_checkout_sources(&linked, &repo.revision, &linked_paths, &repo.bytes, false)
            .unwrap_err(),
        "operator-checkout-git-config-include-unsupported"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_assume_unchanged_unrelated_file() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false).unwrap();
    git(
        &repo.root,
        &["update-index", "--assume-unchanged", "unrelated.txt"],
    );
    fs::write(repo.root.join("unrelated.txt"), b"hidden tracked change\n").unwrap();

    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap_err(),
        "operator-checkout-index-flags-unsupported"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_skip_worktree_unrelated_file() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false).unwrap();
    git(
        &repo.root,
        &["update-index", "--skip-worktree", "unrelated.txt"],
    );
    fs::write(repo.root.join("unrelated.txt"), b"hidden tracked change\n").unwrap();

    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap_err(),
        "operator-checkout-index-flags-unsupported"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_config_parser_drains_output_larger_than_pipe_buffer() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(repo.root.join(".git/config"))
        .unwrap();
    writeln!(config, "\n[large-output-regression]").unwrap();
    for index in 0..10_000 {
        writeln!(config, "key-{index:05} = value").unwrap();
    }

    verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false).unwrap();
}

#[test]
#[cfg(unix)]
fn native_checkout_accepts_only_the_registered_frozen_source_exception() {
    let scratch = Scratch::new();
    let mut repo = Repo::new_with_frozen_source(&scratch);
    repo.paths.insert(
        "production_rerank_source".to_string(),
        repo.root.join(FROZEN_SOURCE),
    );
    repo.bytes.insert(
        "production_rerank_source".to_string(),
        b"frozen source material; never execute\n".to_vec(),
    );
    verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, true).unwrap();
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-source-path-mismatch"
    );
}

#[test]
#[cfg(unix)]
fn native_checkout_rejects_wrong_revision_path_and_source_material() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    assert_eq!(
        verify_checkout_sources(&repo.root, &"f".repeat(40), &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-revision-mismatch"
    );

    let mut wrong_path = repo.paths.clone();
    wrong_path.insert("coverage_source".to_string(), repo.root.join("uv.lock"));
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &wrong_path, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-source-path-mismatch"
    );

    let mut wrong_bytes = repo.bytes.clone();
    wrong_bytes.insert(
        "coverage_source".to_string(),
        b"wrong registered bytes".to_vec(),
    );
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &wrong_bytes, false,)
            .unwrap_err(),
        "operator-checkout-source-material-mismatch"
    );
}

#[test]
#[cfg(unix)]
fn native_checkout_uses_original_blobs_not_replace_refs() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let original = String::from_utf8_lossy(
        &git(
            &repo.root,
            &[
                "rev-parse",
                &format!("{}:scripts/intent_ranking_coverage.py", repo.revision),
            ],
        )
        .stdout,
    )
    .trim()
    .to_string();
    let alternate = scratch.0.join("alternate-blob");
    fs::write(&alternate, b"replacement object must be ignored\n").unwrap();
    let replacement = String::from_utf8_lossy(
        &git(
            &repo.root,
            &["hash-object", "-w", "--", alternate.to_str().unwrap()],
        )
        .stdout,
    )
    .trim()
    .to_string();
    git(&repo.root, &["replace", &original, &replacement]);

    verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false).unwrap();
}

#[test]
#[cfg(unix)]
fn native_checkout_rejects_partial_clone_configuration_without_fetching() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    git(&repo.root, &["config", "extensions.partialClone", "origin"]);
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-partial-clone-unsupported"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_gitlinks_without_invoking_submodule_helpers() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let helper_marker = scratch.0.join("submodule-helper-invoked");
    let helper = scratch.0.join("submodule-update-helper");
    fs::write(
        &helper,
        format!("#!/bin/sh\nprintf called > '{}'\n", helper_marker.display()),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &repo.root,
        &[
            "config",
            "submodule.fixture.update",
            &format!("!{}", helper.display()),
        ],
    );
    git(
        &repo.root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},fixture-submodule", repo.revision),
        ],
    );
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-submodule-unsupported"
    );
    assert!(!helper_marker.exists());
}

#[test]
#[cfg(unix)]
fn native_checkout_rejects_dirty_and_untracked_files_without_mutating_checkout() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let source = repo.paths["coverage_source"].clone();
    fs::write(&source, b"modified source bytes\n").unwrap();
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-not-clean"
    );
    fs::write(&source, &repo.bytes["coverage_source"]).unwrap();
    fs::write(repo.root.join("untracked.txt"), b"untracked fixture\n").unwrap();
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-not-clean"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_does_not_run_local_fsmonitor_hooks_or_clean_filters() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let marker = repo.filter_marker.clone();
    let filter_script = scratch.0.join("configured-filter");
    let hostile_fsmonitor = scratch.0.join("configured-fsmonitor");
    fs::write(
        &filter_script,
        format!(
            "#!/bin/sh\nprintf 'called\\n' >> '{}'\ncat\n",
            marker.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&filter_script, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &repo.root,
        &[
            "config",
            "--local",
            "filter.operator-test.clean",
            &filter_script.display().to_string(),
        ],
    );
    git(
        &repo.root,
        &["config", "--local", "filter.operator-test.smudge", "cat"],
    );
    let dirty_tracked = repo.paths["coverage_source"].clone();
    fs::write(&dirty_tracked, b"changed tracked source\n").unwrap();
    let error =
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap_err();
    assert_eq!(error, "operator-checkout-external-filter-configured");
    assert!(
        !marker.exists(),
        "checkout verification ran configured Git helpers"
    );

    git(
        &repo.root,
        &[
            "config",
            "--local",
            "--remove-section",
            "filter.operator-test",
        ],
    );
    fs::write(&dirty_tracked, &repo.bytes["coverage_source"]).unwrap();
    fs::write(
        &hostile_fsmonitor,
        format!("#!/bin/sh\nprintf called >> '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&hostile_fsmonitor, fs::Permissions::from_mode(0o700)).unwrap();
    git(
        &repo.root,
        &[
            "config",
            "core.fsmonitor",
            &hostile_fsmonitor.display().to_string(),
        ],
    );
    fs::write(&dirty_tracked, b"another tracked change\n").unwrap();
    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false,)
            .unwrap_err(),
        "operator-checkout-not-clean"
    );
    assert!(
        !marker.exists(),
        "checkout verification ran configured fsmonitor"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_missing_config_include_before_repo_git() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let missing = scratch.0.join("does-not-exist.gitconfig");
    git(
        &repo.root,
        &[
            "config",
            "--local",
            "include.path",
            &missing.display().to_string(),
        ],
    );

    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap_err(),
        "operator-checkout-git-config-include-unsupported"
    );
}

#[cfg(unix)]
#[test]
fn native_checkout_rejects_unparseable_config_include_without_reading_target() {
    let scratch = Scratch::new();
    let repo = Repo::new(&scratch);
    let malformed = scratch.0.join("malformed.gitconfig");
    fs::write(&malformed, b"this is not valid Git config\n").unwrap();
    let mut config = fs::OpenOptions::new()
        .append(true)
        .open(repo.root.join(".git/config"))
        .unwrap();
    writeln!(
        config,
        "\n[includeIf \"gitdir:/never-matches\"]\npath = {}",
        malformed.display()
    )
    .unwrap();

    assert_eq!(
        verify_checkout_sources(&repo.root, &repo.revision, &repo.paths, &repo.bytes, false)
            .unwrap_err(),
        "operator-checkout-git-config-include-unsupported"
    );
}

#[cfg(not(unix))]
#[test]
fn native_checkout_fails_closed_before_filesystem_or_git_access() {
    assert_eq!(
        verify_checkout_sources(
            Path::new("relative-checkout"),
            "invalid-revision",
            &BTreeMap::new(),
            &BTreeMap::new(),
            false,
        )
        .unwrap_err(),
        "operator-checkout-verification-unavailable"
    );
}

fn directory_map(root: &Path) -> BTreeMap<String, PathBuf> {
    ROOT_NAMES
        .iter()
        .map(|name| ((*name).to_string(), root.join(name)))
        .collect()
}

#[test]
fn private_root_inspection_reports_missing_without_creating_roots() {
    let scratch = Scratch::new();
    let directories = directory_map(&scratch.0);
    let report = inspect_private_directories(&directories).unwrap();
    assert_eq!(report.roots.len(), ROOT_NAMES.len());
    assert!(
        report
            .roots
            .values()
            .all(|state| *state == PrivateRootState::Missing)
    );
    assert!(directories.values().all(|path| !path.exists()));
}

#[cfg(unix)]
#[test]
fn private_root_inspection_accepts_owned_mode_0700_roots() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let directories = directory_map(&scratch.0);
    for path in directories.values() {
        fs::create_dir(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let report = inspect_private_directories(&directories).unwrap();
    assert!(
        report
            .roots
            .values()
            .all(|state| *state == PrivateRootState::Verified)
    );
}

#[cfg(unix)]
#[test]
fn private_root_inspection_rejects_symlink_file_and_wrong_mode() {
    use std::os::unix::fs::PermissionsExt;
    let scratch = Scratch::new();
    let directories = directory_map(&scratch.0);
    let target = scratch.0.join("target");
    fs::create_dir(&target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).unwrap();

    let symlink_dirs = {
        let dirs = directories.clone();
        symlink(&target, &scratch.0.join("answer_archive"));
        dirs
    };
    assert_eq!(
        inspect_private_directories(&symlink_dirs).unwrap_err(),
        "operator-private-root-unsafe"
    );
    fs::remove_file(scratch.0.join("answer_archive")).unwrap();

    let file_dirs = {
        let dirs = directories.clone();
        fs::write(scratch.0.join("answer_archive"), b"file").unwrap();
        dirs
    };
    assert_eq!(
        inspect_private_directories(&file_dirs).unwrap_err(),
        "operator-private-root-unsafe"
    );
    fs::remove_file(scratch.0.join("answer_archive")).unwrap();

    fs::create_dir(scratch.0.join("answer_archive")).unwrap();
    fs::set_permissions(
        scratch.0.join("answer_archive"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(
        inspect_private_directories(&directories).unwrap_err(),
        "operator-private-root-unsafe"
    );
}

#[cfg(unix)]
#[test]
fn private_root_inspection_rejects_unsafe_parent_without_creating_roots() {
    let scratch = Scratch::new();
    let target = scratch.0.join("target-parent");
    fs::create_dir(&target).unwrap();
    let link = scratch.0.join("parent-link");
    symlink(&target, &link);
    let mut directories = directory_map(&scratch.0);
    directories.insert("answer_archive".to_string(), link.join("answer_archive"));
    assert_eq!(
        inspect_private_directories(&directories).unwrap_err(),
        "operator-private-root-parent-unsafe"
    );
    assert!(!target.join("answer_archive").exists());
}

#[test]
fn private_root_inspection_rejects_missing_or_non_directory_parent() {
    let scratch = Scratch::new();
    let parent_file = scratch.0.join("parent-file");
    fs::write(&parent_file, b"not a parent directory").unwrap();
    let mut directories = directory_map(&scratch.0);
    directories.insert(
        "answer_archive".to_string(),
        parent_file.join("answer_archive"),
    );
    assert_eq!(
        inspect_private_directories(&directories).unwrap_err(),
        "operator-private-root-parent-unsafe"
    );

    directories.insert(
        "answer_archive".to_string(),
        scratch.0.join("missing-parent/answer_archive"),
    );
    assert_eq!(
        inspect_private_directories(&directories).unwrap_err(),
        "operator-private-root-parent-unavailable"
    );
}

#[cfg(not(unix))]
#[test]
fn private_root_inspection_fails_closed_when_owner_cannot_be_verified() {
    let scratch = Scratch::new();
    let directories = directory_map(&scratch.0);
    fs::create_dir(&directories["answer_archive"]).unwrap();
    assert_eq!(
        inspect_private_directories(&directories).unwrap_err(),
        "operator-private-root-ownership-unavailable"
    );
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}
