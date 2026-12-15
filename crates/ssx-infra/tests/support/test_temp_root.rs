use std::{ffi::OsString, fs, path::PathBuf};

const ERROR: &str =
    "SLOPSEARX_TEST_TEMP_ROOT must be non-empty, absolute, and an existing non-symlink directory";

pub(super) fn configured_scratch_root(value: Option<OsString>) -> Result<PathBuf, &'static str> {
    let raw = value.filter(|root| !root.is_empty()).ok_or(ERROR)?;
    let root = PathBuf::from(raw);
    if !root.is_absolute() {
        return Err(ERROR);
    }
    let info = fs::symlink_metadata(&root).map_err(|_| ERROR)?;
    if !info.is_dir() || info.file_type().is_symlink() {
        return Err(ERROR);
    }
    Ok(root)
}

#[test]
fn configured_root_requires_an_explicit_existing_non_symlink_directory() {
    assert_eq!(configured_scratch_root(None), Err(ERROR));
    assert_eq!(configured_scratch_root(Some(OsString::new())), Err(ERROR));
    assert_eq!(
        configured_scratch_root(Some(OsString::from("relative-root"))),
        Err(ERROR)
    );
    let current = std::env::current_dir().unwrap();
    assert_eq!(
        configured_scratch_root(Some(current.clone().into_os_string())),
        Ok(current.clone())
    );
    let missing = current.join(format!("missing-test-root-{}", std::process::id()));
    assert_eq!(
        configured_scratch_root(Some(missing.into_os_string())),
        Err(ERROR)
    );
}
