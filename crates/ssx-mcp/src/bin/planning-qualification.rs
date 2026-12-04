//! Explicit W03 qualification process; production never selects fake engines.
#[path = "../../tests/w03_support/mod.rs"]
mod support;
use ssx_mcp::Result;
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, url] = args.as_slice() else {
        return Err(
            "usage: planning-qualification (stdio|stdio-with-evidence) PRIVATE_VALKEY_URL".into(),
        );
    };
    if mode != "stdio" && mode != "stdio-with-evidence" {
        return Err("qualification requires stdio".into());
    }
    // Accept only this test suite's exclusive private directory, including a
    // platform-specific temp root. Never derive authority from a URL prefix.
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let socket = std::path::Path::new(
        url.strip_prefix("unix://")
            .ok_or("private Unix socket required")?,
    );
    let parent = socket.parent().ok_or("private socket parent required")?;
    let metadata = std::fs::symlink_metadata(parent)?;
    let name = parent
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("private fixture directory name")?;
    let id = name
        .strip_prefix("ssx-t06-")
        .ok_or("private fixture directory prefix")?;
    if !metadata.is_dir()
        || metadata.file_type().is_symlink()
        || metadata.permissions().mode() & 0o777 != 0o700
        || metadata.uid() != std::fs::metadata(std::env::current_exe()?)?.uid()
        || id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_hexdigit())
        || socket.file_name().and_then(|s| s.to_str()) != Some("s.sock")
    {
        return Err("qualification requires an owned exclusive private fixture socket".into());
    }

    let (registry, fixture) = support::setup(url).await;
    let registry = if mode == "stdio-with-evidence" {
        use ssx_mcp::evidence::{
            authority::{EvidenceAuthoritySnapshot, EvidenceOwner},
            factory::EvidenceFactory,
        };

        let search = fixture.policy.clone();
        let auth_configured = search
            .catalog
            .engines()
            .iter()
            .map(|engine| (engine.name.clone(), false))
            .collect();
        let owner = EvidenceOwner::new(
            EvidenceAuthoritySnapshot {
                search,
                auth_configured,
                saved_limits: Default::default(),
                staged_limits: Default::default(),
                valkey_connected: false,
            },
            fixture.store.clone(),
        )?;
        owner
            .establish_readiness()
            .await
            .map_err(|error| format!("private evidence Valkey readiness failed: {error:?}"))?;
        let evidence = EvidenceFactory::new(
            fixture.surface.state().clone(),
            fixture.store.clone(),
            owner.authority(),
            std::sync::Arc::new(ssx_infra::search::SystemSearchClock),
            std::sync::Arc::new(ssx_application::NoopSink),
        )?;
        ssx_mcp::research_planning::PlanningRegistry::new(
            support::planning(&fixture),
            evidence.surface().clone(),
        )
    } else {
        registry
    };
    let bound = registry.clone();
    let result = ssx_mcp::opaque::stdio_with_factory(
        move |wire| bound.bind_connection(wire, None),
        registry.runtime_catalogs(),
    )
    .await;
    registry.close().await;
    fixture.service.shutdown().await;
    result
}
