//! Observe and independently replay one native O07 operation under an external reservation pin.
#[cfg(target_os = "linux")]
#[path = "../../coverage_evidence_contract.rs"]
mod coverage_evidence_contract;
#[cfg(target_os = "linux")]
mod custody;
#[cfg(any(target_os = "linux", test))]
mod evaluation;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod operation;
#[cfg(target_os = "linux")]
mod source;

#[cfg(target_os = "linux")]
use linux::{OBSERVATION_SCHEMA, OPERATION, Plan, Result, sha256_hex};

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    let result = linux::main();
    #[cfg(not(target_os = "linux"))]
    let result: std::result::Result<(), String> =
        Err("native coverage evidence requires Linux executable custody".into());
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
