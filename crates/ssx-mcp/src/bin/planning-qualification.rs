//! Explicit W03 qualification process; production never selects fake engines.
#[path = "planning_qualification/dossier.rs"]
mod dossier;
#[path = "../../tests/w03_support/mod.rs"]
mod support;
use ssx_mcp::Result;
#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode, url] = args.as_slice() else {
        return Err(
            "usage: planning-qualification (stdio|stdio-with-evidence|stdio-with-staged|stdio-with-dossier|stdio-with-dossier-admission) PRIVATE_VALKEY_URL".into(),
        );
    };
    if !matches!(
        mode.as_str(),
        "stdio"
            | "stdio-with-evidence"
            | "stdio-with-staged"
            | "stdio-with-dossier"
            | "stdio-with-dossier-admission"
    ) {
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

    let admission = mode == "stdio-with-dossier-admission";
    let dossier = admission || mode == "stdio-with-dossier";
    let (registry, fixture) = if mode == "stdio-with-staged" {
        support::setup_with_staged(url, true).await
    } else if dossier {
        dossier::setup(url, admission).await?
    } else {
        support::setup(url).await
    };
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
    } else if mode == "stdio-with-staged" {
        use ssx_application::staged::Limits;
        use ssx_infra::{
            staged_runner::{NoEvents, StagedRunner, StaticStagedAuthority},
            staged_service::Service,
            valkey::snapshot::SystemSnapshotClock,
        };
        use ssx_mcp::staged_tools::StagedTools;
        use std::{sync::Arc, time::Duration};

        let limits = Limits {
            granted: true,
            ..Limits::default()
        };
        let authority = Arc::new(StaticStagedAuthority {
            policy: fixture.policy.clone(),
            limits: limits.clone(),
        });
        let clock = Arc::new(SystemSnapshotClock);
        let snapshots = fixture.surface.state().snapshots.clone();
        let events = Arc::new(NoEvents);
        let runner = StagedRunner::new(
            fixture.store.clone(),
            fixture.service.clone(),
            snapshots.clone(),
            authority.clone(),
            clock.clone(),
            events.clone(),
        );
        let service = Service {
            store: fixture.store.clone(),
            policy: fixture.policy.clone(),
            limits,
            authority,
            clock,
            snapshots,
            sources: None,
            events,
        };
        registry.with_staged(StagedTools::new(
            service,
            runner,
            Duration::from_millis(20),
            fixture.surface.state().max_results,
            Some(support::tenant()),
        )?)
    } else {
        registry
    };
    registry.start_staged_worker().await;
    registry.start_dossier_worker().await;
    let bound = registry.clone();
    let result = ssx_mcp::opaque::stdio_with_factory(
        move |wire| bound.bind_connection(wire, None),
        registry.runtime_catalogs(),
    )
    .await;
    registry.close().await;
    if dossier && result.is_ok() {
        dossier::verify_dispatch(&fixture, admission).await?;
    }
    fixture.service.shutdown().await;
    result
}
