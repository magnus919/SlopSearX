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
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const EXPECTED_REGRESSION_TESTS: &[&str] = &[
    "o07_migration_ledger_matches_exact_frozen_owner_set_and_native_help",
    "o07_migration_ledger_rejects_duplicate_unknown_and_unregistered_rows",
    "o07_migration_ledger_rejects_overclaims_fake_cli_and_unknown_fields",
    "o07_migration_ledger_cli_distinguishes_known_and_unknown_commands",
    "o07_migration_ledger_rejects_unsafe_component_paths",
    "o07_migration_ledger_rejects_component_comment_symbols",
    "o07_migration_ledger_rejects_component_symlinks",
];
const REVIEWED_COMPONENTS: &[(&str, &str, &str)] = &[
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition.rs",
        "cli",
        "0e1e59d4d140d5ea573b9881e327ca9deb121056b98f71820dbcb38f8db7d214",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_execution.rs",
        "cli",
        "297f987d45eaa7d09cc1545ddbbef762af384754ce8c73b05f556d1e74889f50",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_live_stage.rs",
        "PreparedLiveStage",
        "9bebb2c67c735933ba07872de212262b2c1d3b06b6d422ce548c767f2492f788",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/acquisition_stage.rs",
        "cli",
        "710d73fc6150e0d8ae437ddf5b317f6eb9c8feb0bfddb1680c2385977ae25226",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs",
        "cli",
        "471b46afb9f045202c4f2574f6e15b2dbf1ae94fc08ab781f06d6f9d801700a6",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs",
        "request_cli",
        "471b46afb9f045202c4f2574f6e15b2dbf1ae94fc08ab781f06d6f9d801700a6",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_replay.rs",
        "cli",
        "357b30f825b07be764fb9f92151c1d68b6d0fdc3638f27fc36bbfc605d4e448c",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_wire.rs",
        "cli",
        "b44e5043bbfb5905b23babd99924d2eb135ce65919508fdca3531ed4151f06d1",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_contexts.rs",
        "cli",
        "5dcf7d91b5d7affe1ec8f4af762f96e62f09ddb4b8c17244ec9416b371d56e48",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_execution.rs",
        "cli",
        "81e758b2da85ed432cc16261159e142913c82fc9d32e167bdbd413dca794e8eb",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_live.rs",
        "cli",
        "59c530d357555bfa545902bb8f79b0bfe062527e6dafb1cbd85e6b0926e69ca2",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/capture_schedule.rs",
        "cli",
        "f504b814384d94826481bacf4478f0e3eccd0956bb7ad73078d4c38750fb27ef",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/coverage_request.rs",
        "cli",
        "24eb6f67169e94e5aaaa1303ec1dad1258e37841c83b454a5b9438ed930c7aee",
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
        "7c5ccbc4497eb66482b828fea8743e9153dd805150cafec9417ac64e4b32ec80",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/guarded_driver.rs",
        "pub(super) fn inspect",
        "cf3a37789c92333ad31391559fa7cefc0dd651a3c4b014bb423bf511f45c83d3",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/intent_replay.rs",
        "cli",
        "537426bfd70fcd287da8ce4f6cc14eae0295b9e19f2694edaf52e0db518c2dc5",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "GUARDED_DRIVER_USAGE",
        "c297e644d499d58b4feef45f23cd3bf1f9f5600ce1c0e7c46d28bf15885bbff1",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/main.rs",
        "replay_command",
        "c297e644d499d58b4feef45f23cd3bf1f9f5600ce1c0e7c46d28bf15885bbff1",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/offline_stage.rs",
        "cli",
        "f82d473d935a836f50b16f003a1e0f7d1f6a3c1c4322df5c152159535a056e38",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_checkout.rs",
        "verify_checkout_sources_with_pins",
        "b37f1583793733b580097111f32113658c0024e7168d2a819061de993d6c2bc5",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/operator_inputs.rs",
        "cli",
        "082c75887a8024d858233dd0490dfd77a442f11af4c4ba302646b381700b6ce0",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/saved_package.rs",
        "cli",
        "c95e04fdae6ac00971147038a24059f728b77eddc000fe8c2cde13f32d51d4c9",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_inputs.rs",
        "cli",
        "81c5c11fe11f0187865f5cd988431bdbb1d43fc22cc28000ec97a0b721be8eea",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/selector_stage.rs",
        "cli",
        "1ab42ac0c0a1837bd9600fd5600e7f5bc0dc34efcd3a0788438e2a197caaf899",
    ),
    (
        "crates/ssx-infra/src/bin/ssx-coverage-replay/transport.rs",
        "EngineReplay",
        "f632cf793a83a227e8a211d1698e1816e023288705b14598631b57eb6a1ac011",
    ),
    (
        "crates/ssx-infra/src/coverage_guarded_driver.rs",
        "status_report",
        "41513795ae3af57f467bb5464a27ec9b75725be44aca550587aa8fc6744f4447",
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

fn blank_non_newline(bytes: &mut [u8], start: usize, end: usize) {
    for byte in &mut bytes[start..end] {
        if !matches!(*byte, b'\n' | b'\r') {
            *byte = b' ';
        }
    }
}

fn raw_string_opener(bytes: &[u8], start: usize) -> Option<(usize, usize)> {
    let raw_start = match bytes.get(start..start + 2) {
        Some([b'b' | b'c', b'r']) => start + 1,
        _ if bytes.get(start) == Some(&b'r') => start,
        _ => return None,
    };
    let mut quote = raw_start + 1;
    while bytes.get(quote) == Some(&b'#') {
        quote += 1;
    }
    (bytes.get(quote) == Some(&b'"')).then_some((quote + 1, quote - raw_start - 1))
}

fn char_literal_end(bytes: &[u8], quote: usize) -> Option<usize> {
    let mut cursor = quote + 1;
    if bytes.get(cursor) == Some(&b'\\') {
        cursor += 1;
        match bytes.get(cursor) {
            Some(b'u') if bytes.get(cursor + 1) == Some(&b'{') => {
                cursor += 2;
                while cursor < bytes.len() && bytes[cursor] != b'}' {
                    cursor += 1;
                }
                if bytes.get(cursor) != Some(&b'}') {
                    return None;
                }
                cursor += 1;
            }
            Some(b'x') => cursor += 3,
            Some(_) => cursor += 1,
            None => return None,
        }
    } else {
        let first = *bytes.get(cursor)?;
        if first < 0x80 {
            cursor += 1;
        } else if first & 0xe0 == 0xc0 {
            cursor += 2;
        } else if first & 0xf0 == 0xe0 {
            cursor += 3;
        } else if first & 0xf8 == 0xf0 {
            cursor += 4;
        } else {
            return None;
        }
    }
    (bytes.get(cursor) == Some(&b'\'')).then_some(cursor + 1)
}

fn code_without_comments_or_strings(source: &str) -> String {
    let mut bytes = source.as_bytes().to_vec();
    let mut offset = 0;
    let mut line_comment = false;
    let mut block_depth = 0usize;
    let mut quoted_string = false;
    let mut escaped = false;
    let mut raw_string_hashes = None;
    while offset < bytes.len() {
        if line_comment {
            let start = offset;
            while offset < bytes.len() && bytes[offset] != b'\n' {
                offset += 1;
            }
            blank_non_newline(&mut bytes, start, offset);
            line_comment = false;
            continue;
        }
        if block_depth > 0 {
            if bytes.get(offset..offset + 2) == Some(b"/*") {
                block_depth += 1;
                blank_non_newline(&mut bytes, offset, offset + 2);
                offset += 2;
            } else if bytes.get(offset..offset + 2) == Some(b"*/") {
                block_depth -= 1;
                blank_non_newline(&mut bytes, offset, offset + 2);
                offset += 2;
            } else {
                blank_non_newline(&mut bytes, offset, offset + 1);
                offset += 1;
            }
            continue;
        }
        if quoted_string {
            let byte = bytes[offset];
            blank_non_newline(&mut bytes, offset, offset + 1);
            offset += 1;
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted_string = false;
            }
            continue;
        }
        if let Some(hashes) = raw_string_hashes {
            if bytes[offset] == b'"'
                && bytes
                    .get(offset + 1..offset + 1 + hashes)
                    .is_some_and(|suffix| suffix.iter().all(|byte| *byte == b'#'))
            {
                let end = offset + 1 + hashes;
                blank_non_newline(&mut bytes, offset, end);
                offset = end;
                raw_string_hashes = None;
            } else {
                blank_non_newline(&mut bytes, offset, offset + 1);
                offset += 1;
            }
            continue;
        }
        if bytes.get(offset..offset + 2) == Some(b"//") {
            line_comment = true;
            continue;
        }
        if bytes.get(offset..offset + 2) == Some(b"/*") {
            block_depth = 1;
            blank_non_newline(&mut bytes, offset, offset + 2);
            offset += 2;
            continue;
        }
        if let Some((end, hashes)) = raw_string_opener(&bytes, offset) {
            raw_string_hashes = Some(hashes);
            blank_non_newline(&mut bytes, offset, end);
            offset = end;
            continue;
        }
        let char_quote = if bytes[offset] == b'\'' {
            Some(offset)
        } else if bytes[offset] == b'b' && bytes.get(offset + 1) == Some(&b'\'') {
            Some(offset + 1)
        } else {
            None
        };
        if let Some(quote) = char_quote
            && let Some(end) = char_literal_end(&bytes, quote)
        {
            blank_non_newline(&mut bytes, offset, end);
            offset = end;
            continue;
        }
        let quote = if bytes[offset] == b'"' {
            Some(offset)
        } else if matches!(bytes[offset], b'b' | b'c') && bytes.get(offset + 1) == Some(&b'"') {
            Some(offset + 1)
        } else {
            None
        };
        if let Some(quote) = quote {
            quoted_string = true;
            blank_non_newline(&mut bytes, offset, quote + 1);
            offset = quote + 1;
            continue;
        }
        offset += 1;
    }
    String::from_utf8(bytes).expect("masking preserves UTF-8 outside tokens")
}

fn declaration_line(line: &str, keyword: &str, name: &str) -> bool {
    let mut line = line.trim_start();
    if line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') {
        return false;
    }
    for visibility in ["pub(super) ", "pub(crate) ", "pub "] {
        if let Some(rest) = line.strip_prefix(visibility) {
            line = rest;
            break;
        }
    }
    if keyword == "fn" {
        line = line.strip_prefix("async ").unwrap_or(line);
    }
    let Some(rest) = line.strip_prefix(keyword) else {
        return false;
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return false;
    }
    let rest = rest.trim_start();
    let identifier_end = rest
        .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .unwrap_or(rest.len());
    if &rest[..identifier_end] != name {
        return false;
    }
    match keyword {
        "fn" => matches!(rest[identifier_end..].chars().next(), Some('(' | '<')),
        "const" | "static" => rest[identifier_end..].starts_with(':'),
        "struct" | "enum" | "type" | "trait" => matches!(
            rest[identifier_end..].chars().next(),
            Some(' ' | '\t' | '{' | '<' | ';')
        ),
        _ => false,
    }
}

fn module_scoped_lines(source: &str) -> Vec<bool> {
    #[derive(Clone, Copy)]
    enum Group {
        Module,
        Other,
    }

    fn opens_inline_module(prefix: &str) -> bool {
        let mut tokens = prefix.split_whitespace().rev();
        let Some(_name) = tokens.next() else {
            return false;
        };
        tokens.next() == Some("mod")
    }

    let mut groups = Vec::<(u8, Group)>::new();
    let mut scoped = Vec::new();
    for line in source.lines() {
        scoped.push(
            groups
                .iter()
                .all(|(_, group)| matches!(group, Group::Module)),
        );
        for (offset, byte) in line.bytes().enumerate() {
            match byte {
                b'{' => {
                    let prefix = &line[..offset];
                    let group = if opens_inline_module(prefix) {
                        Group::Module
                    } else {
                        Group::Other
                    };
                    groups.push((b'}', group));
                }
                b'(' => groups.push((b')', Group::Other)),
                b'[' => groups.push((b']', Group::Other)),
                b'}' | b')' | b']' => {
                    if groups.last().is_some_and(|(close, _)| *close == byte) {
                        groups.pop();
                    }
                }
                _ => {}
            }
        }
    }
    scoped
}

fn selected_targets(o07_source: &str) -> Result<BTreeSet<String>, String> {
    let check = o07_source
        .split_once("fn check(")
        .ok_or("o07-check-function-missing")?
        .1
        .split_once("\nfn verify_replay_tests(")
        .ok_or("o07-check-function-unterminated")?
        .0;
    let args = check
        .split_once("let stdout = command(")
        .ok_or("o07-command-invocation-missing")?
        .1
        .split_once("&[")
        .ok_or("o07-command-argument-list-missing")?
        .1
        .split_once("]")
        .ok_or("o07-command-argument-list-unterminated")?
        .0;
    let arguments = args
        .lines()
        .filter_map(|line| {
            let value = line.trim().trim_end_matches(',').trim();
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
        })
        .collect::<Vec<_>>();
    let mut targets = BTreeSet::new();
    let mut index = 0;
    while index < arguments.len() {
        match arguments[index] {
            "--bin" | "--test" => {
                let target_kind = if arguments[index] == "--bin" {
                    "bin:"
                } else {
                    "integration:"
                };
                let target_name = arguments
                    .get(index + 1)
                    .ok_or("o07-command-target-name-missing")?;
                let target = format!("{target_kind}{target_name}");
                if !targets.insert(target) {
                    return Err("duplicate-o07-command-target".into());
                }
                index += 2;
            }
            "--lib" => {
                if !targets.insert("lib".to_owned()) {
                    return Err("duplicate-o07-command-target".into());
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    let expected = [
        "bin:ssx-coverage-replay",
        "integration:coverage_engine_replay",
        "integration:coverage_acquisition_schedule",
        "integration:coverage_operator_inputs",
        "integration:coverage_operator_checkout",
        "integration:o07_migration_ledger",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect::<BTreeSet<_>>();
    if targets != expected {
        return Err("o07-command-target-set-invalid".into());
    }
    Ok(targets)
}

fn source_matches_target(source_path: &str, target: &str) -> bool {
    match target {
        "lib" => {
            source_path.starts_with("crates/ssx-infra/src/")
                && !source_path.starts_with("crates/ssx-infra/src/bin/")
        }
        "bin:ssx-coverage-replay" => source_path
            .starts_with("crates/ssx-infra/src/bin/ssx-coverage-replay/")
            || (source_path == "crates/ssx-infra/src/coverage_guarded_driver.rs"
                && COVERAGE_REPLAY_MAIN.contains(
                    "#[path = \"../../coverage_guarded_driver.rs\"]\nmod coverage_guarded_driver;",
                )),
        target if target.starts_with("integration:") => {
            let target = &target[12..];
            source_path == format!("crates/ssx-infra/tests/{target}.rs")
                || source_path.starts_with(&format!("crates/ssx-infra/tests/{target}/"))
        }
        _ => false,
    }
}

fn source_test_platform(source: &str, name: &str) -> Result<&'static str, String> {
    let function_name = name
        .rsplit("::")
        .next()
        .ok_or("required-test-name-invalid")?;
    let clean_source = code_without_comments_or_strings(source);
    let lines = clean_source.lines().collect::<Vec<_>>();
    let module_scoped = module_scoped_lines(&clean_source);
    let raw_lines = source.lines().collect::<Vec<_>>();
    let matches = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            module_scoped[*index] && declaration_line(line, "fn", function_name)
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err("required-test-function-not-unique-in-source".into());
    }
    let mut index = matches[0];
    let mut is_test = false;
    let mut cfg = None;
    while index > 0 {
        index -= 1;
        let attribute = lines[index].trim();
        if attribute.is_empty() {
            continue;
        }
        if !attribute.starts_with("#[") {
            break;
        }
        is_test |= attribute == "#[test]" || attribute.starts_with("#[tokio::test");
        if attribute.starts_with("#[cfg(") {
            if cfg.is_some() {
                return Err("required-test-multiple-cfg-attributes".into());
            }
            cfg = raw_lines.get(index).copied();
        }
    }
    if !is_test {
        return Err("required-test-function-is-not-a-test".into());
    }
    match cfg {
        None => Ok("any"),
        Some(value) if value.contains("target_os = \"linux\"") => Ok("linux"),
        Some(value) if value.contains("not(unix)") => Ok("non-unix"),
        Some(value) if value.contains("unix") => Ok("unix"),
        Some(_) => Err("required-test-platform-unsupported".into()),
    }
}

fn configured_platform(attribute: &str) -> Result<&'static str, String> {
    let condition = attribute
        .strip_prefix("#[cfg(")
        .and_then(|value| value.strip_suffix(")]"))
        .ok_or("required-test-platform-unsupported")?;
    let condition = condition
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>();
    match condition.as_str() {
        "unix" | "all(unix)" => Ok("unix"),
        "not(unix)" => Ok("non-unix"),
        "target_os=\"linux\""
        | "all(unix,target_os=\"linux\")"
        | "all(target_os=\"linux\",unix)" => Ok("linux"),
        _ => Err("required-test-platform-unsupported".into()),
    }
}

fn gate_test_platform(o07_source: &str, name: &str) -> Result<&'static str, String> {
    let registration = format!("\"{name}\"");
    let lines = o07_source.lines().collect::<Vec<_>>();
    let matches = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.contains(&registration))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err("required-test-not-uniquely-registered-in-o07".into());
    }
    let index = matches[0];
    let container = lines[..index]
        .iter()
        .rposition(|line| {
            matches!(
                line.trim(),
                "const REQUIRED_TESTS: &[&str] = &[" | "const GUARDED_DRIVER_TESTS: &[&str] = &["
            )
        })
        .ok_or("required-test-registration-container-missing")?;
    let mut registration_cfg = None;
    for line in lines[container + 1..index].iter().rev() {
        let line = line.trim();
        if line.starts_with('"') {
            break;
        }
        if line.starts_with("#[cfg(") {
            if registration_cfg.is_some() {
                return Err("required-test-multiple-cfg-attributes".into());
            }
            registration_cfg = Some(line);
        }
    }
    if let Some(attribute) = registration_cfg {
        return configured_platform(attribute);
    }
    let declaration = lines[container].trim();
    if declaration.starts_with("const GUARDED_DRIVER_TESTS") {
        let mut const_cfg = None;
        for line in lines[..container].iter().rev() {
            let line = line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            if line.starts_with("#[cfg(") {
                if const_cfg.is_some() {
                    return Err("required-test-multiple-cfg-attributes".into());
                }
                const_cfg = Some(line);
                continue;
            }
            if line.starts_with("#[") {
                continue;
            }
            break;
        }
        if let Some(attribute) = const_cfg {
            return configured_platform(attribute);
        }
    }
    Ok("any")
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
    if !targets.contains(target) {
        return Err("required-test-target-not-selected".into());
    }
    if !source_matches_target(source_path, target) {
        return Err("required-test-source-target-mismatch".into());
    }
    if o07_source.matches(&format!("\"{name}\"")).count() != 1 {
        return Err("required-test-not-uniquely-registered-in-o07".into());
    }
    let prefix = match target {
        "bin:ssx-coverage-replay"
            if source_path == "crates/ssx-infra/src/coverage_guarded_driver.rs" =>
        {
            "crates/ssx-infra/src/"
        }
        "bin:ssx-coverage-replay" => "crates/ssx-infra/src/bin/ssx-coverage-replay/",
        target if target.starts_with("integration:") => "crates/ssx-infra/tests/",
        _ => return Err("required-test-target-not-selected".into()),
    };
    let source_path = checked_repo_source(native_root, source_path, prefix)?;
    let source =
        std::fs::read_to_string(source_path).map_err(|_| "required-test-source-missing")?;
    let source_platform = source_test_platform(&source, name)?;
    let gate_platform = gate_test_platform(o07_source, name)?;
    let source_supports_gate = match source_platform {
        "any" => true,
        "unix" => matches!(gate_platform, "unix" | "linux"),
        "linux" => gate_platform == "linux",
        "non-unix" => gate_platform == "non-unix",
        _ => false,
    };
    if test["platform"] != gate_platform || !source_supports_gate {
        return Err("required-test-platform-mismatch".into());
    }
    Ok(name)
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
    let actual_sha256 = format!("{:x}", Sha256::digest(source));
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
                )
            {
                return Err("legacy-symbol-exclusion-invalid".into());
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
                    if !help_line.starts_with(&expected_prefix) {
                        return Err("native-help-contract-command-mismatch".into());
                    }
                    let actual_arguments = help_line
                        .strip_prefix(&expected_prefix)
                        .ok_or("native-help-contract-command-mismatch")?
                        .trim();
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
        if entry["residual_gaps"].as_array().is_none_or(Vec::is_empty) {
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
        "required-test-function-not-unique-in-source"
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
        validate(
            &missing_source_anchor,
            &inventory,
            &help,
            O07_GATE,
            false
        )
        .unwrap_err(),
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
fn o07_migration_ledger_rejects_component_comment_symbols() {
    let scratch = Scratch::new();
    let source = "crates/ssx-infra/src/bin/ssx-coverage-replay/comment_only.rs";
    let path = scratch.0.join(source);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        "//! cli is only a comment, not a declaration.\n/*\n pub fn cli() {}\n /* nested comment */\n pub fn cli() {}\n*/\nconst TEXT: &str = r#\"pub fn cli() {}\"#;\npub struct OtherType;\n",
    )
    .unwrap();
    let surface = json!({"components":[{"path":source,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-component-anchor-not-reviewed"
    );
    assert_eq!(
        source_test_platform("/*\n#[test]\nfn phantom() {}\n/* nested */\n*/", "phantom")
            .unwrap_err(),
        "required-test-function-not-unique-in-source"
    );
    assert_eq!(
        source_test_platform(
            "const TEXT: &str = r##\"#[test]\nfn phantom() {}\"##;",
            "phantom"
        )
        .unwrap_err(),
        "required-test-function-not-unique-in-source"
    );
    assert_eq!(
        source_test_platform(
            "#[test]\n\n// separated by a comment\n#[cfg(unix)]\n\nfn sample() {}",
            "sample"
        )
        .unwrap(),
        "unix"
    );
    assert_eq!(
        source_test_platform(
            "mod nested {\n    #[test]\n    fn sample() {}\n}",
            "nested::sample"
        )
        .unwrap(),
        "any"
    );
    assert_eq!(
        source_test_platform(
            "macro_rules! generated {\n    () => {\n        #[test]\n        fn phantom() {}\n    };\n}\nimpl Example {\n    #[test]\n    fn phantom() {}\n}\nfn outer() {\n    #[test]\n    fn phantom() {}\n}",
            "phantom"
        )
        .unwrap_err(),
        "required-test-function-not-unique-in-source"
    );
    assert_eq!(
        source_test_platform(
            "#[test]\n#[cfg(all(unix, target_os = \"macos\"))]\nfn sample() {}",
            "sample"
        )
        .unwrap_err(),
        "required-test-platform-unsupported"
    );
    assert_eq!(
        source_test_platform(
            "#[test]\n#[cfg(unix)]\n#[cfg(target_os = \"linux\")]\nfn sample() {}",
            "sample"
        )
        .unwrap_err(),
        "required-test-multiple-cfg-attributes"
    );
    assert_eq!(
        gate_test_platform(
            "const REQUIRED_TESTS: &[&str] = &[\n#[cfg(unix)]\n#[cfg(target_os = \"linux\")]\n\"sample\",\n];",
            "sample"
        )
        .unwrap_err(),
        "required-test-multiple-cfg-attributes"
    );

    let known_path = "crates/ssx-infra/src/bin/ssx-coverage-replay/answer_pairs.rs";
    let deceptive = scratch.0.join(known_path);
    fs::create_dir_all(deceptive.parent().unwrap()).unwrap();
    fs::write(
        &deceptive,
        "macro_rules! fake { () => { fn cli() {} } }\nimpl Example { fn cli() {} }\nmod nested { fn cli() {} }\n",
    )
    .unwrap();
    let surface = json!({"components":[{"path":known_path,"symbol":"cli"}]});
    assert_eq!(
        validate_components(&surface, &scratch.0).unwrap_err(),
        "native-component-source-hash-mismatch"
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
