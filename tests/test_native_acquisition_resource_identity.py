"""The resource reader requires a separate pin for native acquisition evidence."""

from __future__ import annotations

import json

import pytest

from scripts import coverage_frozen_pool_inputs as frozen
from scripts import coverage_resource_evidence as resource
from tests.test_coverage_frozen_pool_collect import _canonical, _collect, _manifest, _sha


@pytest.mark.asyncio
async def test_native_acquisition_controls_require_the_operator_producer_pin(tmp_path):
    manifest, plan = _manifest()
    result, _, pacer = await _collect(tmp_path)
    root = result.collection_directory
    control_path = root / "transport-control.json"
    controls = json.loads(control_path.read_bytes())
    original_controls = dict(controls)
    producer = "7" * 64
    controls.pop("producer_module_sha256")
    controls.pop("operation_runner_module_sha256")
    controls.update(
        producer_executable_sha256=producer,
        pacer_identity="owned-tokio-sleep",
        transport_identity="owned-rust-reqwest",
        transport_retry_policy="configured-zero-owned-rust-reqwest",
    )

    def verify_corpus(control):
        control_bytes = _canonical(control)
        control_path.write_bytes(control_bytes)
        receipt = json.loads((root / "collector-receipt.json").read_bytes())
        receipt["transport_control_sha256"] = _sha(control_bytes)
        receipt_bytes = _canonical(receipt)
        (root / "collector-receipt.json").write_bytes(receipt_bytes)
        evidence = json.loads((root / "frozen-pool-evidence.json").read_bytes())
        evidence["collector_receipt_sha256"] = _sha(receipt_bytes)
        evidence_bytes = _canonical(evidence)
        (root / "frozen-pool-evidence.json").write_bytes(evidence_bytes)
        return frozen.verify_frozen_pool_evidence(
            frozen.FrozenPoolEvidence(
                root,
                evidence_bytes,
                _sha(evidence_bytes),
                receipt_bytes,
                _sha(receipt_bytes),
                (root / "engine-availability.json").read_bytes(),
                result.availability_sha256,
            ),
            expected_stage_uuid=manifest["stage_uuid"],
            expected_stage_kind=manifest["stage"],
            expected_source_revision=manifest["source_revision"],
            expected_source_closure_sha256=manifest["source_closure_sha256"],
            expected_protocol_sha256=manifest["protocol_sha256"],
            expected_cohorts_sha256=manifest["cohorts_sha256"],
            expected_candidate_identity_sha256="5" * 64,
            expected_candidate_endpoint_sha256="6" * 64,
            expected_acquisition_plan_sha256=_sha(plan),
            expected_task_ids=tuple(row["task_id"] for row in manifest["research_cases"]),
            expected_navigation_ids=tuple(row["target_id"] for row in manifest["navigation_targets"]),
            stage_started_monotonic=0.0,
            stage_deadline_monotonic=28_800.0,
            now_monotonic=pacer.monotonic(),
        )

    def observations(verified, expected_pin):
        return resource.collect_acquisition_observations(
            snapshots_directory=root,
            receipt_directory=root,
            expected_receipt_inventory_sha256=resource.receipt_inventory_sha256(root),
            acquisition_manifest_bytes=_canonical(manifest),
            acquisition_plan_bytes=plan,
            expected_index_sha256=result.pool_index_sha256,
            expected_manifest_sha256=result.stage_manifest_sha256,
            stage_uuid=manifest["stage_uuid"],
            source_revision=manifest["source_revision"],
            protocol_sha256=manifest["protocol_sha256"],
            cohorts_sha256=manifest["cohorts_sha256"],
            source_closure_sha256=manifest["source_closure_sha256"],
            acquisition_plan_sha256=_sha(plan),
            configured_timeout_seconds=30,
            expected_execution_profile="coverage-acquisition-profile/2",
            configured_query_pacing_seconds=7,
            configured_arxiv_pacing_seconds=3,
            deadline_monotonic=28_800.0,
            verified_pool_source=verified,
            expected_native_acquisition_sha256=expected_pin,
        )

    verified = verify_corpus(controls)
    with pytest.raises(resource.ResourceEvidenceError, match="acquisition-control-attestation-binding"):
        observations(verified, None)
    with pytest.raises(resource.ResourceEvidenceError, match="acquisition-control-attestation-binding"):
        observations(verified, "8" * 64)
    matching = observations(verified, producer)
    assert matching["acquisition_retries"] == 0
    assert matching["acquisition_physical_http_calls"] == len(controls["physical_dispatch_offsets_us"])

    verified_legacy = verify_corpus(original_controls)
    with pytest.raises(resource.ResourceEvidenceError, match="acquisition-control-attestation-binding"):
        observations(verified_legacy, producer)
    assert observations(verified_legacy, None)["acquisition_retries"] is None
