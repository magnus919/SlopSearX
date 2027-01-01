//! Exact historical caller bindings for narrow test fixture changes.
//! Historical captures/fixtures stay byte-exact; this proves current file custody
//! before reconstructing the old observation operand. It never executes Python.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Output, Stdio},
};
type Result<T> = std::result::Result<T, String>;
const SOURCE: &str = "tests/test_coverage_pipeline_inputs.py";
const OPERATOR_HANDOFF_SOURCE: &str = "tests/test_coverage_operator_handoff.py";
const OPERATOR_HANDOFF_CAPSULE: &str =
    "docs/rust-rewrite/snapshot-fixture-amendment/operator-handoff-wait-v1.json";
const OPERATOR_HANDOFF_SHA: &str =
    "2236d8b8bf98313c7e3e0d085c74bc03468d1c278332c1b0e813584ba744d752";
const CAPSULE: &str = "docs/rust-rewrite/snapshot-fixture-amendment/capsule.json";
include!("capsule-sha.rs");
fn need(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}
fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
fn document(raw: &[u8]) -> Result<Value> {
    need(
        digest(raw) == SHA,
        "snapshot fixture sealed capsule differs",
    )?;
    let doc: Value = serde_json::from_slice(raw).map_err(|e| e.to_string())?;
    need(
        doc["schema"] == "PORTABLE_SNAPSHOT_FIXTURE_SOURCE_V1"
            && doc["baseline_commit"] == "e12744511013bd05370173e777daaef471bf9527"
            && doc["bindings"]
                .as_array()
                .is_some_and(|rows| rows.len() == 3)
            && doc["source"]["prior"]["path"] == SOURCE
            && doc["source"]["current"]["path"] == SOURCE,
        "snapshot fixture capsule closed scope differs",
    )?;
    Ok(doc)
}
#[cfg(unix)]
pub(crate) fn regular_with_bound(root: &Path, relative: &str, limit: usize) -> Result<Vec<u8>> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = root.join(relative);
    let before = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
    need(
        before.is_file() && before.permissions().mode() & 0o7777 == 0o644,
        "snapshot fixture requires regular0644 source",
    )?;
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    need(
        opened.is_file()
            && opened.permissions().mode() & 0o7777 == 0o644
            && before.dev() == opened.dev()
            && before.ino() == opened.ino(),
        "snapshot fixture source custody changed",
    )?;
    let mut raw = Vec::new();
    file.take(
        limit
            .checked_add(1)
            .ok_or("snapshot fixture read limit overflow")? as u64,
    )
    .read_to_end(&mut raw)
    .map_err(|e| e.to_string())?;
    need(
        raw.len() <= limit && raw.len() as u64 == opened.len(),
        "snapshot fixture bounded source read differs",
    )?;
    Ok(raw)
}
#[cfg(not(unix))]
pub(crate) fn regular_with_bound(_: &Path, _: &str, _: usize) -> Result<Vec<u8>> {
    Err("snapshot fixture custody requires Unix".into())
}
fn regular(root: &Path, relative: &str) -> Result<Vec<u8>> {
    regular_with_bound(root, relative, 1_048_576)
}
fn load(root: &Path) -> Result<Value> {
    document(&regular(root, CAPSULE)?)
}
fn load_for_source(root: &Path, path: &str) -> Result<Option<Value>> {
    match path {
        SOURCE => load(root).map(Some),
        OPERATOR_HANDOFF_SOURCE => {
            let raw = regular(root, OPERATOR_HANDOFF_CAPSULE)?;
            need(
                digest(&raw) == OPERATOR_HANDOFF_SHA,
                "operator handoff sealed capsule differs",
            )?;
            let doc: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
            need(
                doc["schema"] == "OPERATOR_HANDOFF_WAIT_SOURCE_V1"
                    && doc["baseline_commit"] == "369526acf4b0ab95ab1b6f66a90bd8a9542a6a84"
                    && doc["bindings"]
                        .as_array()
                        .is_some_and(|rows| rows.len() == 2)
                    && doc["source"]["prior"]["path"] == OPERATOR_HANDOFF_SOURCE
                    && doc["source"]["current"]["path"] == OPERATOR_HANDOFF_SOURCE,
                "operator handoff capsule closed scope differs",
            )?;
            Ok(Some(doc))
        }
        _ => Ok(None),
    }
}
fn material(row: &Value, raw: &[u8], mode: &str) -> Result<()> {
    need(
        row["mode"] == mode
            && row["bytes"].as_u64() == Some(raw.len() as u64)
            && row["sha256"] == digest(raw),
        "snapshot fixture material identity differs",
    )
}
fn input_and_wait(mut child: std::process::Child, raw: &[u8]) -> Result<std::process::Output> {
    // Closing stdin and joining the owned child precede every error return.
    let write_result: Result<()> = (|| {
        let mut input = child
            .stdin
            .take()
            .ok_or("snapshot fixture Git stdin absent")?;
        input.write_all(raw).map_err(|e| e.to_string())
    })();
    if write_result.is_err() {
        let _ = child.kill();
    }
    let completed = child.wait_with_output().map_err(|e| e.to_string());
    write_result?;
    completed
}
fn git_blob(root: &Path, raw: &[u8]) -> Result<String> {
    let child = Command::new("git")
        .args(["hash-object", "--stdin"])
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let output = input_and_wait(child, raw)?;
    need(
        output.status.success(),
        "snapshot fixture Git blob calculation failed",
    )?;
    Ok(String::from_utf8(output.stdout)
        .map_err(|e| e.to_string())?
        .trim()
        .to_owned())
}
fn source_payload(root: &Path, source: &Value, current: &[u8], mode: &str) -> Result<Vec<u8>> {
    need(
        matches!(
            source["current"]["path"].as_str(),
            Some(SOURCE | OPERATOR_HANDOFF_SOURCE)
        ) && source["prior"]["path"] == source["current"]["path"],
        "snapshot fixture source path differs",
    )?;
    material(&source["current"], current, mode)?;
    need(
        source["current"]["git_blob"] == git_blob(root, current)?,
        "snapshot fixture current Git blob differs",
    )?;
    let at = source["edit"]["at"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("snapshot fixture offset absent")?;
    let old = source["edit"]["remove_utf8"]
        .as_str()
        .ok_or("snapshot fixture old line absent")?
        .as_bytes();
    let new = source["edit"]["insert_utf8"]
        .as_str()
        .ok_or("snapshot fixture new line absent")?
        .as_bytes();
    let end = at
        .checked_add(new.len())
        .ok_or("snapshot fixture edit span overflow")?;
    need(
        !old.is_empty() && !new.is_empty() && current.get(at..end) == Some(new),
        "snapshot fixture exact replacement span differs",
    )?;
    let mut prior = current[..at].to_vec();
    prior.extend_from_slice(old);
    prior.extend_from_slice(&current[end..]);
    material(&source["prior"], &prior, "0644")?;
    need(
        source["prior"]["git_blob"] == git_blob(root, &prior)?,
        "snapshot fixture historical Git blob differs",
    )?;
    let mut forward = prior[..at].to_vec();
    forward.extend_from_slice(new);
    forward.extend_from_slice(&prior[at + old.len()..]);
    need(
        forward == current,
        "snapshot fixture forward reconstruction differs",
    )?;
    Ok(prior)
}
fn binding<'a>(doc: &'a Value, kind: &str) -> Result<&'a Value> {
    let rows: Vec<_> = doc["bindings"]
        .as_array()
        .ok_or("snapshot fixture bindings absent")?
        .iter()
        .filter(|row| row["kind"] == kind)
        .collect();
    need(
        rows.len() == 1,
        "snapshot fixture caller missing or duplicated",
    )?;
    Ok(rows[0])
}
fn prove(root: &Path, doc: &Value, kind: &str, claimed: &Value) -> Result<Vec<u8>> {
    let row = binding(doc, kind)?;
    need(
        row["row"] == *claimed,
        "snapshot fixture exact caller shape or pin differs",
    )?;
    let path = row["container"]["path"]
        .as_str()
        .ok_or("snapshot fixture container path absent")?;
    // The sealed A06 frame is 1,201,634 bytes; source/capsule reads retain
    // their 1 MiB ceiling while these three exact containers allow at most 2 MiB.
    let raw = regular_with_bound(root, path, 2_097_152)?;
    material(&row["container"], &raw, "0644")?;
    let container: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    need(
        container.pointer(
            row["pointer"]
                .as_str()
                .ok_or("snapshot fixture pointer absent")?,
        ) == Some(&row["row"]),
        "snapshot fixture original caller row moved or changed",
    )?;
    let source = &doc["source"];
    let path = source["current"]["path"]
        .as_str()
        .ok_or("snapshot fixture source path absent")?;
    let current = if path == OPERATOR_HANDOFF_SOURCE {
        verified_prior(root, &O07_HANDOFF_SUCCESSOR)?
    } else {
        regular(root, path)?
    };
    source_payload(root, source, &current, "0644")
}
// EXP-124 changes two tracked Python files while these migration checks still
// consume the historical versions. The current file must match the reviewed
// successor before any historical bytes can be returned.
struct SourceSuccessor {
    path: &'static str,
    old_blob: &'static str,
    old_sha: &'static str,
    old_size: usize,
    new_sha: &'static str,
    new_size: usize,
}

const SCHOLARLY_SUCCESSORS: [SourceSuccessor; 2] = [
    SourceSuccessor {
        path: "slopsearx/mcp/result_serialization.py",
        old_blob: "d4b3b42b9a08caafd09d946dcae05fba59374ec1",
        old_sha: "170d358b3d0b7da2b5aa61c18736ca424b3764f82c8d81d8e0d54329066fe669",
        old_size: 10729,
        new_sha: "347336f96e3ccfeab9dac48651a002b454c57061f9d0a5e99f76c2dd713f67b0",
        new_size: 11523,
    },
    SourceSuccessor {
        path: "tests/test_mcp_tools.py",
        old_blob: "9804b31ace1575fc1253dd82549d4f3a17bcebda",
        old_sha: "f503f109d706f7808132baf9a1cdd5975f27202604524937953b5aa212d89549",
        old_size: 46334,
        new_sha: "7f1630f069c5969fc7c73f8f70d3ae77522d955cb740f2ff42b1e08fc6d91793",
        new_size: 49296,
    },
];

const O07_AUTHORITY_SUCCESSORS: [SourceSuccessor; 2] = [
    SourceSuccessor {
        path: "scripts/coverage_external_issuer.py",
        old_blob: "5224746f3ff83f9ef46ec590710df3c193f08f5e",
        old_sha: "cc4a92fcf97cd3f45f6b7ebc09230ded9a5e3b73bc9348ec4dbf9f7f8f4e9470",
        old_size: 16982,
        new_sha: "af80e0aec08a3995be3ae4b94ba7c9c95c6419a7f141dfa7f1cca9b1587dbb7d",
        new_size: 21096,
    },
    SourceSuccessor {
        path: "scripts/coverage_local_authority.py",
        old_blob: "742b7b88f21a196de1a72457f41c34a004dd01d9",
        old_sha: "388e240e7042c03e46f9df97f12d03ab693501a78036ac8f0d0083c9f0d59f91",
        old_size: 130844,
        new_sha: "6feb9cba7a268ae2bb21f22315ab56f9fd4075e688b8a4f40fb9016c92c986c9",
        new_size: 136277,
    },
];

// The existing handoff capsule authenticates this immediate predecessor, then
// reconstructs the original F01 and W03 operand.
const O07_HANDOFF_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: OPERATOR_HANDOFF_SOURCE,
    old_blob: "255bd85e537f940810a8d8b1c3a79bf62734a068",
    old_sha: "de7874beabf83fdad2857be78b5d6c6d692ec48d00c77152d3dc1ace6751fada",
    old_size: 103874,
    new_sha: "e86feef67bcbc8452e12716d520cadd092129c95859efb7de94b48d92d6181f8",
    new_size: 120878,
};

const O07_REPLAY_INVENTORY_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "docs/rust-rewrite/inventory/o03-active-tooling.json",
    old_blob: "92416a57a087d5f2e1b13f04c94dfd8cbd5b49e7",
    old_sha: "1d24f38e437b149523a069a0f05cbffa89b8d74235b4cb0b14ab4f05df631821",
    old_size: 231348,
    new_sha: "ce0f07cf1f27c02ae7b92ee000992273eb21431561aea6f946794bc39e995b01",
    new_size: 231402,
};

const O07_ISSUER_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_external_issuer.py",
    old_blob: "731bf6aca1cc5c4d48b3cc8f29152ad7b96e730b",
    old_sha: "369ec13d141f25b9bf97a1e71f85d0cd40b63be21a3bc1ec83a2ee57d1878e2a",
    old_size: 18204,
    new_sha: "c35bec6e0c256666ac18c7ed3fd7918f5f0278e4a62825c388b72dbab6014dd7",
    new_size: 24661,
};

const O07_RESOURCE_READER_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "scripts/coverage_resource_evidence.py",
    old_blob: "0ec65f35cb2fae6e7fedfb9898a71b7d677f4806",
    old_sha: "713af4d33909246d6ca879d34b3cfcc90d7783f052f8d94aad6ca38366217165",
    old_size: 152131,
    new_sha: "d5faeaac072418e685461995e51198de75c8b77f77766d4e93c4146f00deb4bd",
    new_size: 162665,
};

const O07_RESOURCE_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_resource_evidence.py",
    old_blob: "a4ab27588ae01d85902cb7fbd9d6509bbd77669f",
    old_sha: "12d4a10ff1e1b776727c2a11850f5e2152eb4c65c575e41daa8c318081a729fd",
    old_size: 82229,
    new_sha: "f5ade563afc43f041da1bc018bc81fc205a089e886ebae291c020f9d7058bd20",
    new_size: 96333,
};

const O07_OPERATOR_SCRIPTS: [SourceSuccessor; 14] = [
    SourceSuccessor {
        path: "scripts/coverage_answer_execution.py",
        old_blob: "7b840fd852562b0f7a879c2544b53ca999911ea5",
        old_sha: "7ba670f9465a1dc892f979437bb3f5ac0f2f5785108947133c65e544e55858a3",
        old_size: 43279,
        new_sha: "622598bb68e2522a932cc13509d3c9161a92567af9548c2fd4e9897e7418cd08",
        new_size: 51560,
    },
    SourceSuccessor {
        path: "scripts/coverage_study_core.py",
        old_blob: "743b41e5c2b8164e28fd08f7c3851ec6c848a7da",
        old_sha: "d27bc0a5c3376d74db48ac3270255f82454703dc2c56d3bf1b0364ee68ecd292",
        old_size: 37476,
        new_sha: "26d8b00823c9cbbdc9236e1cf237e398afc992ad82a78251022e07a2c914dc8a",
        new_size: 37740,
    },
    SourceSuccessor {
        path: "scripts/coverage_live_acquire.py",
        old_blob: "206aa54c759b040acbeeb8d65e8ae2af53d5a86b",
        old_sha: "f2738c0ea55372d5c5751922bb26073ec666b9beda060dd9abfa4f3f884d3b3d",
        old_size: 57230,
        new_sha: "692f573f17757bffe6f9a0fbd0fc51c9cc5f7825c292dfca218be1eca1939749",
        new_size: 57285,
    },
    SourceSuccessor {
        path: "scripts/coverage_study_acquire.py",
        old_blob: "3cbdbc96cf001d9d9f5bb46b083866f14df236d4",
        old_sha: "ab0e7f61952f0f891e333a22b8eaf9540ddc260e901d8300fe3c07241eaaead5",
        old_size: 43629,
        new_sha: "efd5f2a8672befc7d269316acb4b40ebcbe70595562ce864ebb958f2016e52ac",
        new_size: 43709,
    },
    SourceSuccessor {
        path: "scripts/coverage_assessment_packets.py",
        old_blob: "b62d32345facc4e46551df4a3560d8353277fe8d",
        old_sha: "5772c9dfb767114907267ec1b24cf1679ca7b8d901a47e70f41e11b10a4781fd",
        old_size: 53360,
        new_sha: "494499d834e2e1d7e3863b3ee993cd351a11599e8d83b9beeb2e28e8529ebcfa",
        new_size: 53924,
    },
    SourceSuccessor {
        path: "scripts/coverage_late_registration.py",
        old_blob: "aa54225377b6544d5bca6101e09dcd92346c075f",
        old_sha: "2eeb6ff6f5b3cac9a0b0131b71affc690c2b5cd2540312f19838c083d7577e28",
        old_size: 37051,
        new_sha: "7a5bf3a02abedf52eda1b7093f972d3fdd6bc7572fd7c1c3600a39072c0b5773",
        new_size: 37909,
    },
    SourceSuccessor {
        path: "scripts/coverage_jev_execution.py",
        old_blob: "006f35e2fb60bc94e8289c4a82d8e5b0f4f9b02c",
        old_sha: "7cc85c149b2c9fde612f1581a9db51c173d0291e684215822bf0edff706ddd04",
        old_size: 76064,
        new_sha: "cd625440522cc624346ea7fc68f9be8c07cb52147cd298ecd567205fea71ea31",
        new_size: 85683,
    },
    SourceSuccessor {
        path: "scripts/coverage_frozen_pool_inputs.py",
        old_blob: "232d86c516a86b8c07d5597fbf7bc14f6d042d33",
        old_sha: "a0701001b871223ea92c82d3860e28a28a647ffa313960e886c96c7d42f5bc2e",
        old_size: 32631,
        new_sha: "80d5566b6ee8d67d283afa5759066ee03252b2279de03dd08061c2e731a7618e",
        new_size: 39432,
    },
    SourceSuccessor {
        path: "scripts/coverage_pipeline_inputs.py",
        old_blob: "4e0d62831929634d32392798db2f05f3ec766669",
        old_sha: "86150ea6a0c9eddfa3709834143f801c0002c89fc3f81cd5df6af49df1894587",
        old_size: 21121,
        new_sha: "f6ba855cebfc18813e75f59276e7a9063975a125950717754ebed6a8f1eb0932",
        new_size: 24119,
    },
    SourceSuccessor {
        path: "scripts/coverage_selector_input_map.py",
        old_blob: "9ff0157743ffa29f59c72eabe8f8dd751fb4960a",
        old_sha: "a6adb00b2e9852c7c291b76520465e1204105c4f529377a6391115fda6533944",
        old_size: 35715,
        new_sha: "16315158644ffca559bb951cce71015ed45da11f2d0008639b882324fe07269b",
        new_size: 36887,
    },
    SourceSuccessor {
        path: "scripts/coverage_frozen_pool_collect.py",
        old_blob: "4edb4b618d2d2b3abcaedd88e694a5db4ad3254a",
        old_sha: "5bdaeaaacda96f4870baba56abb4163bcb22cbe2e4ac37dd651c3a05a2c47d60",
        old_size: 48589,
        new_sha: "9c4df1495c935b6be4f04b08dc65c7b38353ac7940436b9d88d4edbdf99c378d",
        new_size: 50271,
    },
    SourceSuccessor {
        path: "scripts/coverage_operator_runner.py",
        old_blob: "c209c917a8682f79e53e22925e5ad0e47b292f0a",
        old_sha: "e58431f31141afeda2b9e0622a869b2e4d7dd7c555bb6daae731ab36311349b9",
        old_size: 105616,
        new_sha: "649b8cfee99cb25e88042d6bb7d5840de7a86e44d6a68b26513f997df6009324",
        new_size: 111452,
    },
    SourceSuccessor {
        path: "scripts/coverage_stage_runtime.py",
        old_blob: "69988f15e53ab87c114ff8fbb195849f9ad2c3b8",
        old_sha: "fabf95a1a2a58c356cf03e0fad32d8c609c9c404972be17d8e05b84ad0a8dea8",
        old_size: 24203,
        new_sha: "41fef83c33f3877d4ce17c02946837dac2cd29b95a91bc97398d9e9456317855",
        new_size: 81138,
    },
    SourceSuccessor {
        path: "scripts/coverage_stage_orchestration.py",
        old_blob: "13997a6df6173dcf043ffc02d76319f4dfc2294e",
        old_sha: "a0674ef1400fef78d6f2e92143b252c24c7d3999389d5ae1819895abdd54542d",
        old_size: 109843,
        new_sha: "6a66c11440e1022e9b258a280113299c272957d1c1f1c5b3c399ba24f88ef8c5",
        new_size: 119136,
    },
];

const O07_FROZEN_POOL_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_frozen_pool_collect.py",
    old_blob: "48770286e9763150534101b20d62554b6f86ed5b",
    old_sha: "561f8b6870f552a95bd77be07a2b3fd5cf824c37fb39a8269d55e1d48ff492f5",
    old_size: 15481,
    new_sha: "9e412ec9e0e26c7d14de2e0b8475c92dec3cd4bafbcfe01c25a8d9886eb37a9f",
    new_size: 17827,
};

const O07_STAGE_ORCHESTRATION_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_stage_orchestration.py",
    old_blob: "0f5c264c01086f75ec2aa4f2942a0ea4e4ef1dce",
    old_sha: "aee6d5e72ff76e106a7d99015b53ebb2798495db2ee2788c444e4e74cbc8aaba",
    old_size: 116913,
    new_sha: "72a8e945581dd321121a733d339e8f4d6c0866d61e356c7497743f479fd3cd81",
    new_size: 132134,
};

const O07_STUDY_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_study_core.py",
    old_blob: "7b395d8cf40f2c581126e4b79f8a5b20bbd54d93",
    old_sha: "2f5f8b6c23779f8e930d91b7ae5a015a8ab1bd2b48fdae8c4341d4f8df1e1066",
    old_size: 29524,
    new_sha: "e693420cd63351964baa87b7e833357930b7e2aff118cb02370f02bbcf03246e",
    new_size: 67051,
};

pub(crate) const fn o07_study_test_afterimage() -> (&'static str, &'static str, usize) {
    let source = &O07_STUDY_TEST_SUCCESSOR;
    (source.path, source.new_sha, source.new_size)
}

const O07_SAVED_SELECTOR_TEST_SUCCESSOR: SourceSuccessor = SourceSuccessor {
    path: "tests/test_coverage_selector_map_saved_authority.py",
    old_blob: "9c036359650da34a3a63893008c920eb5799fe3c",
    old_sha: "280e7ab18cf5763e9c9e45bf84dfa7932bf6eee2d28378607a00c8a2a73df53b",
    old_size: 19359,
    new_sha: "4ef7bba582b4645cb47069339e342dfff46a853d8d342d6ade5e3324851f8e5f",
    new_size: 19951,
};

pub(crate) const fn o07_saved_selector_test_afterimage() -> (&'static str, &'static str, usize) {
    let source = &O07_SAVED_SELECTOR_TEST_SUCCESSOR;
    (source.path, source.new_sha, source.new_size)
}

const O07_OPERATOR_TESTS: [SourceSuccessor; 6] = [
    O07_SAVED_SELECTOR_TEST_SUCCESSOR,
    O07_STUDY_TEST_SUCCESSOR,
    SourceSuccessor {
        path: "tests/test_coverage_jev_execution.py",
        old_blob: "aa46d521e27663a15b00782d7659e673aa28fd73",
        old_sha: "61a8120b10003c062b45bfdab36fcf9c958e86aa559e4ffd7fedeec6363f5eb5",
        old_size: 38368,
        new_sha: "b3389499ad2a701ab7fdc40a198ed116b5ad887ce90648bcdc8c35363df2a353",
        new_size: 44912,
    },
    O07_STAGE_ORCHESTRATION_TEST_SUCCESSOR,
    O07_FROZEN_POOL_TEST_SUCCESSOR,
    SourceSuccessor {
        path: "tests/test_coverage_stage_runtime.py",
        old_blob: "8afea2673a7874b8848ce05486efb6d60a9593ec",
        old_sha: "df3f81a39e305851ad5c08941f54c77fb63ab3ec30af2c451871b2de7a794e50",
        old_size: 15835,
        new_sha: "b8879fcb44770ea7fa70f050e03075833adc550276ff8cda4e660872d7c35b3c",
        new_size: 75126,
    },
];

fn operator_test_prior(root: &Path, row: &Value, source: &SourceSuccessor) -> Result<Vec<u8>> {
    need(
        *row == json!({"path": source.path, "sha256": source.old_sha}),
        "O07 historical test source pin differs",
    )?;
    verified_prior(root, source)
}

fn scholarly_successor(path: &str) -> Option<&'static SourceSuccessor> {
    SCHOLARLY_SUCCESSORS
        .iter()
        .find(|source| source.path == path)
}

pub(crate) enum ScholarlyPriorReadEvent<'a> {
    Started,
    Finished(&'a std::io::Result<Output>),
}

fn verified_prior(root: &Path, source: &SourceSuccessor) -> Result<Vec<u8>> {
    verified_prior_with_observer(root, source, |_| {})
}

fn verified_prior_with_observer(
    root: &Path,
    source: &SourceSuccessor,
    mut observer: impl FnMut(ScholarlyPriorReadEvent<'_>),
) -> Result<Vec<u8>> {
    let current = regular_with_bound(root, source.path, source.new_size)?;
    need(
        current.len() == source.new_size && digest(&current) == source.new_sha,
        "current source differs from its reviewed successor",
    )?;
    observer(ScholarlyPriorReadEvent::Started);
    let old = Command::new("git")
        .args(["cat-file", "blob", source.old_blob])
        .current_dir(root)
        .output();
    observer(ScholarlyPriorReadEvent::Finished(&old));
    let old = old.map_err(|error| error.to_string())?;
    need(
        old.status.success()
            && old.stdout.len() == source.old_size
            && digest(&old.stdout) == source.old_sha,
        "historical Git object differs from its pinned source",
    )?;
    Ok(old.stdout)
}

pub(crate) fn scholarly_prior_sha(root: &Path, path: &str, sha: &str) -> Result<Option<Vec<u8>>> {
    let Some(source) = scholarly_successor(path) else {
        return Ok(None);
    };
    need(
        sha == source.old_sha,
        "EXP-124 historical source SHA differs",
    )?;
    verified_prior(root, source).map(Some)
}

pub(crate) fn scholarly_prior_blob(root: &Path, path: &str, blob: &str) -> Result<Option<Vec<u8>>> {
    scholarly_prior_blob_with_observer(root, path, blob, |_| {})
}

pub(crate) fn scholarly_prior_blob_with_observer(
    root: &Path,
    path: &str,
    blob: &str,
    observer: impl FnMut(ScholarlyPriorReadEvent<'_>),
) -> Result<Option<Vec<u8>>> {
    let Some(source) = scholarly_successor(path) else {
        return Ok(None);
    };
    need(
        blob == source.old_blob,
        "EXP-124 historical Git blob differs",
    )?;
    verified_prior_with_observer(root, source, observer).map(Some)
}

pub(crate) fn o07_script_successor(root: &Path, path: &str, blob: &str) -> Result<bool> {
    if let Some(source) = O07_AUTHORITY_SUCCESSORS
        .iter()
        .chain([&O07_RESOURCE_READER_SUCCESSOR])
        .chain(&O07_OPERATOR_SCRIPTS)
        .find(|source| source.path == path)
    {
        need(
            blob == source.old_blob,
            "O07 historical Python Git blob differs",
        )?;
        verified_prior(root, source)?;
        return Ok(true);
    }
    Ok(false)
}

pub(crate) fn f01(root: &Path, path: &str, blob: &str) -> Result<Option<()>> {
    if o07_script_successor(root, path, blob)? {
        return Ok(Some(()));
    }
    if let Some(source) = [
        &O07_ISSUER_TEST_SUCCESSOR,
        &O07_RESOURCE_TEST_SUCCESSOR,
        &O07_REPLAY_INVENTORY_SUCCESSOR,
    ]
    .into_iter()
    .chain(&O07_OPERATOR_TESTS)
    .find(|source| source.path == path)
    {
        need(
            blob == source.old_blob,
            "O07 historical source Git blob differs",
        )?;
        verified_prior(root, source)?;
        return Ok(Some(()));
    }
    if scholarly_prior_blob(root, path, blob)?.is_some() {
        return Ok(Some(()));
    }
    let Some(doc) = load_for_source(root, path)? else {
        return Ok(None);
    };
    prove(root, &doc, "F01", &json!({"path":path,"git_blob":blob}))?;
    Ok(Some(()))
}
pub(crate) fn a06(root: &Path, row: &Value) -> Result<Option<()>> {
    if let Some(source) = [
        &O07_STUDY_TEST_SUCCESSOR,
        &O07_RESOURCE_TEST_SUCCESSOR,
        &O07_FROZEN_POOL_TEST_SUCCESSOR,
        &O07_STAGE_ORCHESTRATION_TEST_SUCCESSOR,
    ]
    .into_iter()
    .find(|source| row["path"] == source.path)
    {
        return operator_test_prior(root, row, source).map(|_| Some(()));
    }
    if row["path"] != SOURCE {
        return Ok(None);
    }
    let doc = load(root)?;
    prove(root, &doc, "A06", row)?;
    Ok(Some(()))
}
pub(crate) fn w03(root: &Path, row: &Value) -> Result<Option<Vec<u8>>> {
    let Some(path) = row["path"].as_str() else {
        return Ok(None);
    };
    if let Some(source) = [&O07_ISSUER_TEST_SUCCESSOR]
        .into_iter()
        .chain(&O07_OPERATOR_TESTS)
        .find(|source| source.path == path)
    {
        return operator_test_prior(root, row, source).map(Some);
    }
    if path == O07_RESOURCE_TEST_SUCCESSOR.path {
        return operator_test_prior(root, row, &O07_RESOURCE_TEST_SUCCESSOR).map(Some);
    }
    if scholarly_successor(path).is_some() {
        return scholarly_prior_sha(
            root,
            path,
            row["sha256"]
                .as_str()
                .ok_or("EXP-124 W03 source SHA absent")?,
        );
    }
    let Some(doc) = load_for_source(root, path)? else {
        return Ok(None);
    };
    prove(root, &doc, "W03", row).map(Some)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }
    #[test]
    fn scholarly_successor_rejects_wrong_pin_and_unreviewed_source() {
        let root = root();
        for source in &SCHOLARLY_SUCCESSORS {
            let prior = scholarly_prior_sha(&root, source.path, source.old_sha)
                .unwrap()
                .unwrap();
            assert_eq!(git_blob(&root, &prior).unwrap(), source.old_blob);
            assert!(scholarly_prior_sha(&root, source.path, "wrong").is_err());
            assert!(scholarly_prior_blob(&root, source.path, "wrong").is_err());
            let mut invalid_successor = SourceSuccessor {
                new_sha: source.old_sha,
                ..*source
            };
            assert!(verified_prior(&root, &invalid_successor).is_err());
            invalid_successor.new_sha = source.new_sha;
            invalid_successor.new_size -= 1;
            assert!(verified_prior(&root, &invalid_successor).is_err());
        }
        assert!(
            scholarly_prior_blob(&root, "unlisted.py", "wrong")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn native_replay_inventory_preserves_f01_source_binding() {
        let root = root();
        let source = &O07_REPLAY_INVENTORY_SUCCESSOR;
        assert_eq!(f01(&root, source.path, source.old_blob).unwrap(), Some(()));
        assert!(f01(&root, source.path, "wrong").is_err());
        let wrong = SourceSuccessor {
            new_sha: "wrong",
            ..*source
        };
        assert!(verified_prior(&root, &wrong).is_err());
    }

    #[test]
    fn native_capture_authority_preserves_historical_source_operands() {
        let root = root();
        for source in O07_AUTHORITY_SUCCESSORS
            .iter()
            .chain([&O07_ISSUER_TEST_SUCCESSOR])
        {
            assert_eq!(f01(&root, source.path, source.old_blob).unwrap(), Some(()));
            assert!(f01(&root, source.path, "wrong").is_err());
            let wrong_source = SourceSuccessor {
                new_sha: "wrong",
                ..*source
            };
            assert!(verified_prior(&root, &wrong_source).is_err());
        }
        let issuer_test = &O07_ISSUER_TEST_SUCCESSOR;
        let issuer_row = json!({"path": issuer_test.path,"sha256": issuer_test.old_sha});
        assert_eq!(
            digest(&w03(&root, &issuer_row).unwrap().unwrap()),
            issuer_test.old_sha
        );
        assert!(w03(&root, &json!({"path": issuer_test.path,"sha256":"wrong"})).is_err());
        let capsule = load_for_source(&root, OPERATOR_HANDOFF_SOURCE)
            .unwrap()
            .unwrap();
        let f01_row = &binding(&capsule, "F01").unwrap()["row"];
        let w03_row = &binding(&capsule, "W03").unwrap()["row"];
        let prior = w03(&root, w03_row).unwrap().unwrap();
        assert_eq!(digest(&prior), w03_row["sha256"]);
        assert_eq!(
            f01(
                &root,
                OPERATOR_HANDOFF_SOURCE,
                f01_row["git_blob"].as_str().unwrap()
            )
            .unwrap(),
            Some(())
        );
    }

    #[test]
    fn native_capture_operator_preserves_frozen_source_operands() {
        let root = root();
        for source in &O07_OPERATOR_SCRIPTS {
            assert!(o07_script_successor(&root, source.path, source.old_blob).unwrap());
            assert!(o07_script_successor(&root, source.path, "wrong").is_err());
            assert_eq!(f01(&root, source.path, source.old_blob).unwrap(), Some(()));
        }
        for source in &O07_OPERATOR_TESTS {
            let row = json!({"path": source.path, "sha256": source.old_sha});
            assert_eq!(f01(&root, source.path, source.old_blob).unwrap(), Some(()));
            assert_eq!(digest(&w03(&root, &row).unwrap().unwrap()), source.old_sha);
            assert!(w03(&root, &json!({"path":source.path,"sha256":"wrong"})).is_err());
        }
        for source in [
            &O07_STUDY_TEST_SUCCESSOR,
            &O07_FROZEN_POOL_TEST_SUCCESSOR,
            &O07_STAGE_ORCHESTRATION_TEST_SUCCESSOR,
        ] {
            let row = json!({"path": source.path, "sha256": source.old_sha});
            assert_eq!(a06(&root, &row).unwrap(), Some(()));
            let wrong = json!({"path": source.path, "sha256": source.new_sha});
            assert!(a06(&root, &wrong).is_err());
        }
    }

    #[test]
    fn native_capture_resource_evidence_preserves_historical_source_operands() {
        let root = root();
        for source in [&O07_RESOURCE_READER_SUCCESSOR, &O07_RESOURCE_TEST_SUCCESSOR] {
            assert_eq!(f01(&root, source.path, source.old_blob).unwrap(), Some(()));
            assert!(f01(&root, source.path, "wrong").is_err());
        }
        let source = &O07_RESOURCE_TEST_SUCCESSOR;
        let row = json!({"path": source.path, "sha256": source.old_sha});
        assert_eq!(a06(&root, &row).unwrap(), Some(()));
        assert_eq!(digest(&w03(&root, &row).unwrap().unwrap()), source.old_sha);
        let wrong = json!({"path": source.path, "sha256": "wrong"});
        assert!(a06(&root, &wrong).is_err());
        assert!(w03(&root, &wrong).is_err());
    }

    #[test]
    fn snapshot_fixture_amendment_finite_container_and_source_read_bounds() {
        let root = root();
        let doc = load(&root).unwrap();
        let frame = &binding(&doc, "A06").unwrap()["container"];
        let path = frame["path"].as_str().unwrap();
        let size = frame["bytes"].as_u64().unwrap() as usize;
        assert!(size > 1_048_576 && size < 2_097_152);
        assert!(regular(&root, path).is_err());
        assert!(regular_with_bound(&root, path, size - 1).is_err());
        let actual = regular_with_bound(&root, path, size).unwrap();
        material(frame, &actual, "0644").unwrap();
        let size = doc["source"]["current"]["bytes"].as_u64().unwrap() as usize;
        assert!(regular_with_bound(&root, SOURCE, size - 1).is_err());
        assert_eq!(
            regular_with_bound(&root, SOURCE, size).unwrap(),
            regular(&root, SOURCE).unwrap()
        );
    }
    #[cfg(unix)]
    #[test]
    fn snapshot_fixture_amendment_failed_pipe_write_reaps_owned_git_child() {
        let child = Command::new("git")
            .args([
                "hash-object",
                "--deliberately-invalid-snapshot-fixture-option",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(input_and_wait(child, &vec![0; 1_048_576]).is_err());
        let alive = Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "failed Git writer retained an unreaped child");
    }
    #[test]
    fn snapshot_fixture_amendment_actual_f01_source_consumer() {
        crate::source_check(&root(), "F01", &mut vec![]).unwrap();
    }
    #[test]
    fn snapshot_fixture_amendment_closed_callers_and_source_controls() {
        let root = root();
        let doc = load(&root).unwrap();
        let current = regular(&root, SOURCE).unwrap();
        let prior = source_payload(&root, &doc["source"], &current, "0644").unwrap();
        assert!(source_payload(&root, &doc["source"], &prior, "0644").is_err());
        for mode in ["0600", "0755", "4644"] {
            assert!(source_payload(&root, &doc["source"], &current, mode).is_err());
        }
        for kind in ["F01", "A06", "W03"] {
            let row = &binding(&doc, kind).unwrap()["row"];
            assert_eq!(prove(&root, &doc, kind, row).unwrap(), prior);
            for field in ["extra", "sha256", "git_blob", "bytes", "mode"] {
                let mut bad = row.clone();
                bad[field] = json!("wrong");
                assert!(prove(&root, &doc, kind, &bad).is_err());
            }
            let mut wrong = doc.clone();
            let index = wrong["bindings"]
                .as_array()
                .unwrap()
                .iter()
                .position(|r| r["kind"] == kind)
                .unwrap();
            wrong["bindings"][index]["pointer"] = json!("/sources/0");
            assert!(prove(&root, &wrong, kind, row).is_err());
            wrong["bindings"][index]["container"]["sha256"] = json!("wrong");
            assert!(prove(&root, &wrong, kind, row).is_err());
            let mut duplicate = doc.clone();
            duplicate["bindings"]
                .as_array_mut()
                .unwrap()
                .push(binding(&doc, kind).unwrap().clone());
            assert!(binding(&duplicate, kind).is_err());
            let mut missing = doc.clone();
            missing["bindings"]
                .as_array_mut()
                .unwrap()
                .retain(|r| r["kind"] != kind);
            assert!(binding(&missing, kind).is_err());
        }
        let mut changed = current.clone();
        changed.push(b'\n');
        let mut rehashed = doc["source"].clone();
        rehashed["current"]["sha256"] = json!(digest(&changed));
        rehashed["current"]["bytes"] = json!(changed.len());
        rehashed["current"]["git_blob"] = json!(git_blob(&root, &changed).unwrap());
        assert!(source_payload(&root, &rehashed, &changed, "0644").is_err());
        let at = doc["source"]["edit"]["at"].as_u64().unwrap() as usize;
        let line = doc["source"]["edit"]["insert_utf8"]
            .as_str()
            .unwrap()
            .as_bytes();
        for mutation in 0..3 {
            let mut changed = current.clone();
            match mutation {
                0 => {
                    changed.drain(at..at + line.len());
                }
                1 => {
                    changed.splice(at..at, line.iter().copied());
                }
                _ => {
                    changed.drain(at..at + line.len());
                    changed.extend_from_slice(line);
                }
            }
            let mut candidate = doc["source"].clone();
            candidate["current"]["sha256"] = json!(digest(&changed));
            candidate["current"]["bytes"] = json!(changed.len());
            candidate["current"]["git_blob"] = json!(git_blob(&root, &changed).unwrap());
            assert!(source_payload(&root, &candidate, &changed, "0644").is_err());
        }
        let handoff = load_for_source(&root, OPERATOR_HANDOFF_SOURCE)
            .unwrap()
            .unwrap();
        let f01_row = &binding(&handoff, "F01").unwrap()["row"];
        let w03_row = &binding(&handoff, "W03").unwrap()["row"];
        let f01_source = prove(&root, &handoff, "F01", f01_row).unwrap();
        assert_eq!(w03(&root, w03_row).unwrap().unwrap(), f01_source);
        assert!(f01(&root, OPERATOR_HANDOFF_SOURCE, "wrong").is_err());
        let mut unbound = w03_row.clone();
        unbound["sha256"] = json!("wrong");
        assert!(w03(&root, &unbound).is_err());
        assert!(a06(&root, w03_row).unwrap().is_none());
        assert!(f01(&root, "unlisted.py", "wrong").unwrap().is_none());
        assert!(
            a06(&root, &json!({"path":"unlisted.py"}))
                .unwrap()
                .is_none()
        );
        assert!(
            w03(&root, &json!({"path":"unlisted.py"}))
                .unwrap()
                .is_none()
        );
        let mut raw = regular(&root, CAPSULE).unwrap();
        raw.push(b'\n');
        assert!(document(&raw).is_err());
        assert!(load(Path::new("/missing-snapshot-fixture-root")).is_err());
    }
}
