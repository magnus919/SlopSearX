//! Offline operator for bounded Valkey compatibility profiles.
#[cfg(unix)]
mod private;
#[cfg(unix)]
mod research;

#[cfg(unix)]
use base64::{Engine as _, engine::general_purpose::STANDARD};
#[cfg(unix)]
use private::{CAPSULE_LIMIT, CHECKPOINT_LIMIT, Store, ValkeyBinary, Workspace, check_checkpoint};
#[cfg(unix)]
use research::{Census, Direction, Summary, Witness};
#[cfg(unix)]
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(unix)]
#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
enum Profile {
    #[serde(rename = "research-snapshot-v1")]
    Research,
    #[serde(rename = "saved-staged-workflows-v1")]
    Workflows,
    #[serde(rename = "mixed-state-v1")]
    Mixed,
}
#[cfg(unix)]
impl Profile {
    fn workflows(self) -> bool {
        matches!(self, Self::Workflows | Self::Mixed)
    }
}
#[cfg(unix)]
const USAGE: &str = "\
Usage:
  ssx-state-migrate inspect WORKSPACE VALKEY_BINARY VALKEY_SHA256 CHECKPOINT CHECKPOINT_SHA256
  ssx-state-migrate export WORKSPACE VALKEY_BINARY VALKEY_SHA256 CHECKPOINT CHECKPOINT_SHA256 CAPSULE
  ssx-state-migrate mixed check-old-writer WORKSPACE VALKEY_BINARY VALKEY_SHA256 CAPSULE CAPSULE_SHA256 WITNESS WITNESS_SHA256
  ssx-state-migrate validate WORKSPACE VALKEY_BINARY VALKEY_SHA256 CAPSULE CAPSULE_SHA256
  ssx-state-migrate migrate WORKSPACE VALKEY_BINARY VALKEY_SHA256 CAPSULE CAPSULE_SHA256 DIRECTION OUTPUT
  ssx-state-migrate reconcile WORKSPACE VALKEY_BINARY VALKEY_SHA256 CAPSULE CAPSULE_SHA256 OUTPUT OUTPUT_SHA256

Use owner-only WORKSPACE (0700) and owner-only input files (0600).
Artifact arguments are file names in WORKSPACE. DIRECTION is forward or rollback.
Prefix a command with 'workflows' for saved/staged workflows or 'mixed' for
the bounded mixed-state profile.
Use the same profile throughout the checkpoint lifecycle.
Inputs must be captured after all writers drain. These commands use private
offline copies and never promote a checkpoint.
";

#[cfg(unix)]
#[derive(Debug)]
struct Failure(&'static str);
#[cfg(unix)]
type Result<T> = std::result::Result<T, Failure>;

#[cfg(unix)]
fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(unix)]
fn input_hash(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .filter(|value| {
            value.len() == 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or(Failure("invalid_sha256"))
}

#[cfg(unix)]
#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Lineage {
    input_capsule_sha256: String,
    direction: Direction,
    aliases_added: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    acknowledgement_aliases_projected: usize,
}

#[cfg(unix)]
fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[cfg(unix)]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capsule {
    profile: Profile,
    checkpoint_sha256: String,
    checkpoint_base64: String,
    observations: Summary,
    lineage: Option<Lineage>,
}

#[cfg(unix)]
impl Capsule {
    fn new(raw: &[u8], census: &Census, lineage: Option<Lineage>) -> Self {
        Self {
            profile: census.profile,
            checkpoint_sha256: hash(raw),
            checkpoint_base64: STANDARD.encode(raw),
            observations: census.summary(),
            lineage,
        }
    }

    fn decode(bytes: &[u8], profile: Profile) -> Result<(Self, Vec<u8>)> {
        let capsule: Self =
            serde_json::from_slice(bytes).map_err(|_| Failure("invalid_capsule"))?;
        if capsule.profile != profile
            || capsule.lineage.as_ref().is_some_and(|lineage| {
                input_hash(OsStr::new(&lineage.input_capsule_sha256)).is_err()
            })
        {
            return Err(Failure("invalid_capsule"));
        }
        let raw = STANDARD
            .decode(&capsule.checkpoint_base64)
            .map_err(|_| Failure("invalid_capsule"))?;
        check_checkpoint(&raw)?;
        if hash(&raw) != capsule.checkpoint_sha256 {
            return Err(Failure("checkpoint_digest_mismatch"));
        }
        Ok((capsule, raw))
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|_| Failure("invalid_capsule"))?;
        if bytes.len() > CAPSULE_LIMIT {
            return Err(Failure("capsule_bound"));
        }
        Ok(bytes)
    }

    fn validate(
        workspace: &Workspace,
        binary: &ValkeyBinary,
        bytes: &[u8],
        profile: Profile,
    ) -> Result<(Self, Census)> {
        let (capsule, raw) = Self::decode(bytes, profile)?;
        let census = inspect(workspace, binary, &raw, profile)?;
        if census.summary() != capsule.observations {
            return Err(Failure("capsule_inventory_differs"));
        }
        Ok((capsule, census))
    }
}

#[cfg(unix)]
fn inspect(
    workspace: &Workspace,
    binary: &ValkeyBinary,
    raw: &[u8],
    profile: Profile,
) -> Result<Census> {
    let store = Store::start(workspace, binary, raw)?;
    let census = Census::capture(&mut store.connection()?, profile)?;
    store.stop()?;
    Ok(census)
}

#[cfg(unix)]
fn verified_input(
    workspace: &Workspace,
    name: &OsStr,
    expected: &str,
    limit: usize,
) -> Result<Vec<u8>> {
    let bytes = workspace.read(name, limit)?;
    if hash(&bytes) != expected {
        return Err(Failure("input_digest_mismatch"));
    }
    Ok(bytes)
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum Action<'a> {
    Inspect,
    Export(&'a OsStr),
    Validate,
    CheckOldWriter(&'a OsStr, &'a OsStr),
    Migrate(Direction, &'a OsStr),
    Reconcile(&'a OsStr, &'a OsStr),
}

#[cfg(unix)]
fn action<'a>(name: &OsStr, trailing: &[&'a OsStr]) -> Result<Action<'a>> {
    match (name.to_str(), trailing) {
        (Some("inspect"), []) => Ok(Action::Inspect),
        (Some("export"), [output]) => Ok(Action::Export(output)),
        (Some("validate"), []) => Ok(Action::Validate),
        (Some("check-old-writer"), [witness, digest]) => {
            Ok(Action::CheckOldWriter(witness, digest))
        }
        (Some("migrate"), [direction, output]) => {
            let direction = match direction.to_str() {
                Some("forward") => Direction::Forward,
                Some("rollback") => Direction::Rollback,
                _ => return Err(Failure("invalid_direction")),
            };
            Ok(Action::Migrate(direction, output))
        }
        (Some("reconcile"), [candidate, digest]) => Ok(Action::Reconcile(candidate, digest)),
        _ => Err(Failure("invalid_arguments")),
    }
}

#[cfg(unix)]
struct Qualified {
    profile: Profile,
    status: &'static str,
    sha256: String,
    summary: Summary,
    aliases_added: usize,
    acknowledgement_aliases_projected: usize,
    witness_sha256: Option<String>,
}

#[cfg(unix)]
fn verify_projection(
    workspace: &Workspace,
    binary: &ValkeyBinary,
    expected_lineage: &Lineage,
    source: &Census,
    candidate: &[u8],
    status: &'static str,
) -> Result<Qualified> {
    let (capsule, census) = Capsule::validate(workspace, binary, candidate, source.profile)?;
    if capsule.lineage.as_ref() != Some(expected_lineage) {
        return Err(Failure("checkpoint_lineage_mismatch"));
    }
    let migration = source.migration(expected_lineage.direction)?;
    if migration.count() != expected_lineage.aliases_added
        || migration.acknowledgement_count() != expected_lineage.acknowledgement_aliases_projected
    {
        return Err(Failure("checkpoint_lineage_mismatch"));
    }
    migration.reconcile(&census)?;
    Ok(Qualified {
        profile: census.profile,
        status,
        sha256: hash(candidate),
        summary: census.summary(),
        aliases_added: migration.count(),
        acknowledgement_aliases_projected: migration.acknowledgement_count(),
        witness_sha256: None,
    })
}

#[cfg(unix)]
fn migrate(
    workspace: &Workspace,
    binary: &ValkeyBinary,
    input: &[u8],
    direction: Direction,
    output: &OsStr,
    profile: Profile,
) -> Result<Qualified> {
    let (capsule, raw) = Capsule::decode(input, profile)?;
    let isolated = Store::start(workspace, binary, &raw)?;
    let mut connection = isolated.connection()?;
    let original = Census::capture(&mut connection, profile)?;
    if original.summary() != capsule.observations {
        return Err(Failure("capsule_inventory_differs"));
    }
    let migration = original.migration(direction)?;
    let lineage = Lineage {
        input_capsule_sha256: hash(input),
        direction,
        aliases_added: migration.count(),
        acknowledgement_aliases_projected: migration.acknowledgement_count(),
    };
    let verify_existing = |bytes: &[u8]| {
        let output = verify_projection(
            workspace,
            binary,
            &lineage,
            &original,
            bytes,
            "already_reconciled",
        )?;
        // The publisher may have exited after linking the file but before
        // syncing its parent. Re-establish that durability before success.
        workspace.sync_directory()?;
        Ok(output)
    };
    match workspace.read(output, CAPSULE_LIMIT) {
        Ok(existing) => {
            isolated.stop()?;
            return verify_existing(&existing);
        }
        Err(Failure("missing_artifact")) => (),
        Err(error) => return Err(error),
    }

    migration.apply(&mut connection)?;
    let changed = Census::capture(&mut connection, profile)?;
    migration.reconcile(&changed)?;
    let checkpoint = isolated.checkpoint(&mut connection)?;
    isolated.stop()?;

    // Reopen the actual candidate image before it has any visible output name.
    let output_bytes = Capsule::new(&checkpoint, &changed, Some(lineage.clone())).encode()?;
    let verified = verify_projection(
        workspace,
        binary,
        &lineage,
        &original,
        &output_bytes,
        "candidate_published",
    )?;
    binary.verify()?;
    if workspace.publish(output, &output_bytes)? {
        Ok(verified)
    } else {
        let existing = workspace.read(output, CAPSULE_LIMIT)?;
        verify_existing(&existing)
    }
}

#[cfg(unix)]
fn run(args: &[&OsStr]) -> Result<Qualified> {
    let (profile, args) = match args.first().and_then(|name| name.to_str()) {
        Some("workflows") => (Profile::Workflows, &args[1..]),
        Some("mixed") => (Profile::Mixed, &args[1..]),
        _ => (Profile::Research, args),
    };
    let [
        name,
        root,
        binary,
        binary_digest,
        input,
        digest,
        trailing @ ..,
    ] = args
    else {
        return Err(Failure("invalid_arguments"));
    };
    let command = action(name, trailing)?;
    let workspace = Workspace::open(PathBuf::from(*root))?;
    let binary = ValkeyBinary::open(&workspace, Path::new(binary), input_hash(binary_digest)?)?;
    let limit = if matches!(command, Action::Inspect | Action::Export(_)) {
        CHECKPOINT_LIMIT
    } else {
        CAPSULE_LIMIT
    };
    let bytes = verified_input(&workspace, input, input_hash(digest)?, limit)?;
    match command {
        Action::Inspect | Action::Export(_) => {
            let census = inspect(&workspace, &binary, &bytes, profile)?;
            if let Action::Export(output) = command {
                let data = Capsule::new(&bytes, &census, None).encode()?;
                binary.verify()?;
                if !workspace.publish(output, &data)? {
                    return Err(Failure("output_exists"));
                }
                Ok(Qualified {
                    profile,
                    status: "exported",
                    sha256: hash(&data),
                    summary: census.summary(),
                    aliases_added: 0,
                    acknowledgement_aliases_projected: 0,
                    witness_sha256: None,
                })
            } else {
                Ok(Qualified {
                    profile,
                    status: "inspected",
                    sha256: hash(&bytes),
                    summary: census.summary(),
                    aliases_added: 0,
                    acknowledgement_aliases_projected: 0,
                    witness_sha256: None,
                })
            }
        }
        Action::Validate => {
            let (_, census) = Capsule::validate(&workspace, &binary, &bytes, profile)?;
            Ok(Qualified {
                profile,
                status: "validated",
                sha256: hash(&bytes),
                summary: census.summary(),
                aliases_added: 0,
                acknowledgement_aliases_projected: 0,
                witness_sha256: None,
            })
        }
        Action::CheckOldWriter(witness, digest) => {
            if profile != Profile::Mixed {
                return Err(Failure("old_writer_requires_mixed_profile"));
            }
            let (capsule, census) = Capsule::validate(&workspace, &binary, &bytes, profile)?;
            if capsule.lineage.map(|lineage| lineage.direction) != Some(Direction::Rollback) {
                return Err(Failure("old_writer_requires_rollback_projection"));
            }
            let witness = verified_input(&workspace, witness, input_hash(digest)?, 65_536)?;
            let input: Witness = serde_json::from_slice(&witness)
                .map_err(|_| Failure("old_writer_witness_invalid"))?;
            census.check_old_writer(&input)?;
            Ok(Qualified {
                profile,
                status: "retained_saved_pause_outcomes_resolved",
                sha256: hash(&bytes),
                summary: census.summary(),
                aliases_added: 0,
                acknowledgement_aliases_projected: 0,
                witness_sha256: Some(hash(&witness)),
            })
        }
        Action::Migrate(direction, output) => {
            migrate(&workspace, &binary, &bytes, direction, output, profile)
        }
        Action::Reconcile(output, output_digest) => {
            let candidate = verified_input(
                &workspace,
                output,
                input_hash(output_digest)?,
                CAPSULE_LIMIT,
            )?;
            let (capsule, _) = Capsule::decode(&candidate, profile)?;
            let lineage = capsule
                .lineage
                .ok_or(Failure("checkpoint_lineage_missing"))?;
            if lineage.input_capsule_sha256 != hash(&bytes) {
                return Err(Failure("checkpoint_lineage_mismatch"));
            }
            let (_, source) = Capsule::validate(&workspace, &binary, &bytes, profile)?;
            verify_projection(
                &workspace,
                &binary,
                &lineage,
                &source,
                &candidate,
                "reconciled",
            )
        }
    }
}

#[cfg(unix)]
fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.is_empty() || (args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h"))) {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    let args = args
        .iter()
        .map(|argument| argument.as_os_str())
        .collect::<Vec<_>>();
    match run(&args) {
        Ok(output) => {
            let mut receipt = serde_json::json!({
                "status": output.status,
                "scope": output.profile,
                "authority": "offline_nonpromoting",
                "sha256": output.sha256,
                "observations": output.summary,
                "aliases_added": output.aliases_added,
            });
            if output.profile.workflows() {
                receipt["acknowledgement_aliases_projected"] =
                    serde_json::json!(output.acknowledgement_aliases_projected);
            }
            if let Some(witness_sha256) = output.witness_sha256 {
                receipt["witness_sha256"] = serde_json::json!(witness_sha256);
            }
            println!("{receipt}");
            ExitCode::SUCCESS
        }
        Err(Failure(reason)) => {
            eprintln!(
                "{}",
                serde_json::json!({"status":"refused","reason":reason})
            );
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() {
    eprintln!("ssx-state-migrate requires a private Unix-socket Valkey instance.");
    std::process::exit(1);
}
