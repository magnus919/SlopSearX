from __future__ import annotations

import asyncio
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

import httpx
import pytest

from scripts import coverage_answer_execution as answer_execution
from scripts import coverage_external_issuer, coverage_frozen_pool_collect
from scripts import coverage_operator_runner as operator_runner
from scripts import coverage_stage_orchestration as orchestration
from scripts import coverage_stage_runtime as runtime
from scripts.coverage_native_grader_handoff import NativeGraderHandoff
from tests.test_coverage_answer_execution import _answer_content, _response, _tasks
from tests.test_coverage_assessment_packets import _fixture as prepared_assessment_fixture
from tests.test_coverage_source_capture import _manifest, _source
from tests.test_coverage_stage_orchestration import plan_fixture


def test_operator_and_issuer_start_without_python_backend_imports():
    # A fresh interpreter detects even import-time dependencies loaded before a fixture runs.
    program = """
import importlib.abc
import sys

class DenyBackend(importlib.abc.MetaPathFinder):
    def find_spec(self, fullname, path=None, target=None):
        if fullname.partition(".")[0] in {"slopsearx", "engines"}:
            raise AssertionError(f"unexpected Python backend import: {fullname}")

sys.meta_path.insert(0, DenyBackend())
from scripts import coverage_operator_runner, coverage_external_issuer, coverage_frozen_pool_collect
"""
    root = Path(__file__).resolve().parents[1]
    subprocess.run([sys.executable, "-B", "-c", program], cwd=root, check=True)


def test_native_capture_handoff_binds_inventory_context_and_qualification_pins(monkeypatch):
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        plan = plan_fixture()
        sha = runtime._sha
        canonical = runtime.coverage_source_capture._canonical_json
        source = _source("D01", "source-a", 1, "https://docs.example/a")
        manifest = json.loads(
            _manifest(
                plan.protocol_bytes,
                [source],
                candidate_identity_bytes=plan.candidate_identity_bytes,
                cohorts_sha256=sha(plan.cohorts_bytes),
            )
        )
        manifest.update(stage_uuid=plan.stage_uuid, source_revision=plan.source_revision)
        manifest_bytes = canonical(manifest)
        schedule_document = {
            **{key: value for key, value in manifest.items() if key not in {"schema", "sources"}},
            "schema": "slopsearx-coverage-source-capture-schedule/1",
            "source_manifest_sha256": sha(manifest_bytes),
            "execution_authorized": False,
            "quality_credit": False,
            "provider_requests": 0,
        }
        request = canonical({"url": source["url"], "formats": ["markdown"], "onlyMainContent": True})
        operation = {
            "sequence": 1,
            "operation_id": "source-0001",
            "task_id": source["task_id"],
            "source_id": source["source_id"],
            "status": "pending",
            "request": {
                "method": "POST",
                "path": "/v2/scrape",
                "body_json": request.decode(),
                "body_sha256": sha(request),
            },
        }
        schedule_document["operations"] = [operation]
        schedule_bytes = canonical(schedule_document)
        schedule = runtime._read_native_capture_schedule(plan, manifest_bytes, schedule_bytes)
        with pytest.raises(runtime.RuntimeWiringError, match="native-capture-schedule-operation-binding"):
            runtime._read_native_capture_schedule(
                plan, manifest_bytes, canonical({**schedule_document, "operations": [{**operation, "sequence": 2}]})
            )
        with pytest.raises(runtime.RuntimeWiringError, match="native-capture-schedule-request-invalid"):
            runtime._read_native_capture_schedule(
                plan,
                manifest_bytes,
                canonical(
                    {
                        **schedule_document,
                        "operations": [{**operation, "request": {**operation["request"], "body_sha256": "0" * 64}}],
                    }
                ),
            )
        monkeypatch.setattr(
            runtime.coverage_source_capture,
            "_eligible_public_url",
            mock.Mock(side_effect=AssertionError("Python URL policy")),
        )
        directory = root / plan.stage_uuid
        directory.mkdir(mode=0o700)
        context = canonical({"context": "An offline fixture."})
        row = {
            **source,
            "attempted": True,
            "status": "captured",
            "context_artifact": "context-0001.json",
            "context_artifact_sha256": sha(context),
        }
        data = canonical(
            {
                "schema": "coverage-source-capture-inventory/1",
                "stage_uuid": plan.stage_uuid,
                "status": "complete",
                "owned_http_calls": 2,
                "quality_credit": False,
                "source_revision": plan.source_revision,
                "source_manifest_sha256": sha(manifest_bytes),
                "protocol_sha256": sha(plan.protocol_bytes),
                "cohorts_sha256": sha(plan.cohorts_bytes),
                "candidate_identity_sha256": sha(plan.candidate_identity_bytes),
                "sources": [row],
            }
        )
        for name, raw in (
            ("source-manifest.json", manifest_bytes),
            ("inventory.json", data),
            ("context-0001.json", context),
        ):
            path = directory / name
            path.write_bytes(raw)
            path.chmod(0o600)
        summary = {
            "stage_uuid": plan.stage_uuid,
            "status": "complete",
            "owned_http_calls": 2,
            "inventory_sha256": sha(data),
        }
        pins = runtime.coverage_resource_evidence.NativeCapturePins("1" * 64, "2" * 64, "3" * 64)
        evidence = runtime.read_native_capture_evidence(plan, manifest_bytes, root, canonical(summary), pins, schedule)
        assert evidence.native_capture_pins == pins
        assert evidence.result.captured_count == 1
        assert evidence.context_artifacts == {"context-0001.json": context}
        assert evidence.receipt_sha256 == sha(data)
        with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-capture-inventory-pin-mismatch"):
            runtime.read_native_capture_evidence(
                plan, manifest_bytes, root, canonical({**summary, "inventory_sha256": "0" * 64}), pins, schedule
            )

        runner = object.__new__(operator_runner.OperatorStageRunner)
        runner.config = {
            "candidate_base_url": "https://capture.example",
            "native_capture": {"executable": str(root / "pinned-elf"), "executable_sha256": "4" * 64},
        }
        runner.private_paths = {"candidate_operator_token": str(root / "operator-token")}
        runner.directories = {"capture_receipts": root, "lease_root": root / "leases", "stage_inventory": root}
        runner.candidate_identity = json.loads(plan.candidate_identity_bytes)
        runner._frozen_stage_clock_bytes = b"pinned-clock"
        permit, qualification, transport = b"pinned-permit", b"pinned-qualification", b"native-transport-source"
        runner._request = mock.AsyncMock(side_effect=[(qualification, sha(qualification)), (permit, sha(permit))])
        issued_pins = runtime.coverage_resource_evidence.NativeCapturePins("1" * 64, sha(transport), sha(qualification))

        async def capture_child(deadline, authority, arguments, *, output_limit=4096):
            assert deadline == plan.stage_deadline_monotonic and authority.pins == issued_pins
            if arguments[0] == "prepare-source-capture":
                assert output_limit > 4096 and len(arguments) == 5
                assert Path(arguments[1]).read_bytes() == manifest_bytes
                assert arguments[2] == sha(manifest_bytes)
                assert Path(arguments[3]).read_bytes() == plan.protocol_bytes
                assert arguments[4] == sha(plan.protocol_bytes)
                return 0, schedule_bytes
            assert output_limit == 4096 and arguments[0] == "capture-sources"
            assert arguments[-2:] == ("--token-file", str(root / "operator-token"))
            staged = Path(arguments[1]).parent
            assert staged.parent == root
            assert Path(arguments[1]).read_bytes() == manifest_bytes
            assert Path(arguments[3]).read_bytes() == plan.protocol_bytes
            assert Path(arguments[5]).read_bytes() == plan.candidate_identity_bytes
            descriptor = Path(arguments[6]).read_bytes()
            assert sha(descriptor) == arguments[7]
            assert json.loads(descriptor)["qualification_sha256"] == sha(qualification)
            assert (staged / "clock.json").read_bytes() == runner._frozen_stage_clock_bytes
            assert (staged / "permit.json").read_bytes() == permit
            assert (staged / "qualification.json").read_bytes() == qualification
            return 0, canonical(summary)

        executors = runtime.build_stage_executors(plan, _bindings(root, capture_authority=runner._capture_authority))
        with (
            mock.patch.object(runtime.sys, "platform", "linux"),
            mock.patch.object(coverage_external_issuer, "native_capture_source_sha256", return_value="1" * 64),
            mock.patch.object(operator_runner.subprocess, "check_output", return_value=transport),
            mock.patch.object(runtime, "_native_capture_child", side_effect=capture_child) as child,
        ):
            adopted = asyncio.run(executors.capture(plan, {"capture_manifest_bytes": manifest_bytes}))
        assert [call.args[2][0] for call in child.await_args_list] == ["prepare-source-capture", "capture-sources"]
        assert adopted.native_capture_pins == issued_pins
        assert adopted.native_capture_schedule == schedule
        first_request, second_request = runner._request.await_args_list
        assert first_request.args[0] == "protected-source-capture"
        assert first_request.args[2]["capture_module_sha256"] == issued_pins.producer_sha256
        assert second_request.args[0] == "source-capture"
        assert not list(root.glob("native-capture-*"))

        (directory / "context-0001.json").write_bytes(b"changed context")
        with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-capture-context-binding"):
            runtime.read_native_capture_evidence(plan, manifest_bytes, root, canonical(summary), pins, schedule)


@pytest.mark.asyncio
@pytest.mark.parametrize("native", [False, True])
async def test_operator_answer_authority_consumes_bound_file_leases(tmp_path, monkeypatch, native):
    plan = plan_fixture()
    tasks = _tasks()
    runner = object.__new__(operator_runner.OperatorStageRunner)
    runner.config = {"answer_endpoint": "https://answer.invalid/v1"}
    runner.started_utc = datetime.now(timezone.utc) - timedelta(seconds=1)
    runner.deadline_utc = runner.started_utc + timedelta(hours=8)
    runner.directories = {}
    for name in ("lease_root", "answer_archive", "answer_results"):
        directory = tmp_path / name
        directory.mkdir(mode=0o700)
        runner.directories[name] = directory
    key = tmp_path / "answer-key"
    key.write_bytes(b"fixture-exclusive-answer-key")
    key.chmod(0o600)
    runner.private_paths = {"answer_api_key": str(key)}

    sha = runtime._sha

    async def issue_permit(scope, request_id, bindings, *, artifacts):
        assert (scope, request_id) == ("answer-execution", "permit")
        assert sha(artifacts["answer-request-manifest"]) == bindings["operation_manifest_sha256"]
        expected_manifest, _ = answer_execution._request_manifest(requests)
        if artifacts["answer-request-manifest"] != expected_manifest:
            raise operator_runner.local_authority.LocalAuthorityError(
                "phase-artifact-answer-manifest-recomputation-mismatch"
            )
        raw = orchestration._canonical(
            {
                "schema": "coverage-operator-authority-receipt/1",
                "scope": scope,
                "decision": "allow",
                "bindings": bindings,
                "evidence": {
                    "max_calls": answer_execution.MAX_CALLS,
                    "request_bytes_maximum": answer_execution.MAX_REQUEST_BYTES,
                    "response_bytes_maximum": answer_execution.MAX_RESPONSE_BYTES,
                },
            }
        )
        return raw, sha(raw)

    runner._request = issue_permit
    requests = answer_execution._make_requests(tasks)
    dispatches = []

    async def dispatch(request):
        expected = requests[len(dispatches)]
        assert request.url == httpx.URL("https://answer.invalid/v1/chat/completions")
        assert request.content == expected.body
        dispatches.append(expected.operation_id)
        if expected.kind == "readiness":
            return _response('{"ready":true}')
        return _response(_answer_content(expected.task))

    def offline_transport(*, retries, trust_env):
        assert (retries, trust_env) == (0, False)
        return httpx.MockTransport(dispatch)

    if native:
        runner.config["native_frozen_collection"] = {
            "executable": "/fixture/ssx-coverage-replay",
            "executable_sha256": "e" * 64,
        }

        async def native_child(pinned, command, lease_root, deadline, timeout, inputs, label):
            current = requests[len(dispatches)]
            assert pinned.executable_sha256 == "e" * 64
            assert command == "dispatch-registered-answer"
            assert label == "native-answer-wire" and timeout == 30_000
            assert deadline <= plan.stage_deadline_monotonic
            assert lease_root == runner.directories["lease_root"]
            assert inputs["operation_id"] == current.operation_id
            assert inputs["endpoint"] == runner.config["answer_endpoint"]
            assert inputs["host_header"] is None
            assert sha(inputs["permit_json"].encode()) == inputs["permit_sha256"]
            assert sha(inputs["manifest_json"].encode()) == answer_execution._request_manifest(requests)[1]
            lease_name = sha(
                operator_runner.local_authority._canonical(["answer-execution", plan.stage_uuid, current.operation_id])
            )
            lease = (lease_root / f"{lease_name}.lease.json").read_bytes()
            assert sha(lease) == inputs["lease_sha256"]
            assert json.loads(lease)["request_sha256"] == sha(current.body)
            response = await dispatch(
                httpx.Request("POST", inputs["dial_url"], content=inputs["request_json"].encode())
            )
            response.extensions["native_timeout_seconds"] = 29.5
            return response

        def unexpected_transport(**_kwargs):
            pytest.fail("registered native answers must use the pinned Rust child")

        async def native_offline(pinned_plan, executor, *, raw, command, label, trailing_args=()):
            assert pinned_plan is plan and executor.executable_sha256 == "e" * 64
            if command == "prepare-answer-requests":
                assert label == "native-answer-requests"
                assert trailing_args == ()
                compilations.append(command)
                doc = json.loads(raw)
                assert [entry["task"]["task_id"] for entry in doc["tasks"]] == [task.task_id for task in tasks]
                if binary := os.environ.get("SLOPSEARX_TEST_ANSWER_REPLAY_BINARY"):
                    input_path = tmp_path / "request-compiler-input.json"
                    input_path.write_bytes(raw)
                    input_path.chmod(0o600)
                    compiled = json.loads(subprocess.check_output([binary, command, str(input_path), sha(raw)]))
                else:
                    compiled = {
                        "schema": "slopsearx-coverage-answer-request-schedule/1",
                        "input_sha256": sha(raw),
                        "provider_requests": 0,
                        "operations": [
                            {
                                "operation_id": row.operation_id,
                                "request_json": row.body.decode(),
                                "request_sha256": sha(row.body),
                            }
                            for row in requests
                        ],
                    }
                if drift:
                    row = compiled["operations"][-1]
                    row["request_json"] += " "
                    row["request_sha256"] = sha(row["request_json"].encode())
                return sha(raw), orchestration._canonical(compiled)
            assert (command, label) == ("replay-registered-answer", "native-answer-replay")
            assert trailing_args == (str(runner.directories["answer_archive"]),)
            doc = json.loads(raw)
            current = requests[len(replays)]
            assert doc["operation_id"] == current.operation_id
            slot = Path(trailing_args[0]) / plan.stage_uuid / current.operation_id
            archive = (slot / "receipt.json").read_bytes()
            assert sha(archive) == doc["archive_receipt_sha256"]
            body = (slot / "response.bin").read_bytes()
            replays.append(current.operation_id)
            if binary := os.environ.get("SLOPSEARX_TEST_ANSWER_REPLAY_BINARY"):
                input_path = tmp_path / "replay-input.json"
                input_path.write_bytes(raw)
                input_path.chmod(0o600)
                return sha(raw), subprocess.check_output([binary, command, str(input_path), sha(raw), trailing_args[0]])
            observation = {
                "status": "readiness-complete",
                "usage_status": "reported",
                "provider_usage": {"prompt_tokens": "12"},
                "answer_json": None,
                "structural_receipt_sha256": None,
                "words": None,
            }
            if current.kind != "readiness":
                answer = answer_execution._canonical(json.loads(_answer_content(current.task)))
                observation.update(
                    status="answer-structurally-valid",
                    answer_json=answer.decode(),
                    structural_receipt_sha256=sha(answer),
                    words=3 * len(current.task.critical_checks),
                )
            doc.pop("assignment")
            return sha(raw), orchestration._canonical(
                {
                    **doc,
                    "schema": "slopsearx-coverage-answer-replay/1",
                    "input_sha256": sha(raw),
                    "response_sha256": sha(body),
                    "response_bytes": len(body),
                    "provider_requests": 0,
                    "observations": observation,
                }
            )

        def unexpected_parser(*_args, **_kwargs):
            pytest.fail("registered native answers must reuse the pinned archive replay")

        compilations = []
        replays = []
        monkeypatch.setattr(runtime.sys, "platform", "linux")
        monkeypatch.setattr(runtime, "_open_framed_native_wire", native_child)
        monkeypatch.setattr(runtime, "_run_native_private_input", native_offline)
        monkeypatch.setattr(answer_execution, "_observe_legacy_answer", unexpected_parser)
        monkeypatch.setattr(answer_execution.consumer, "validate_answer", unexpected_parser)
        monkeypatch.setattr(answer_execution.consumer, "restore_answer_citations", unexpected_parser)
        monkeypatch.setattr(answer_execution.httpx, "AsyncHTTPTransport", unexpected_transport)
    else:
        monkeypatch.setattr(answer_execution.httpx, "AsyncHTTPTransport", offline_transport)
    change_after_approval = False

    async def answer_authority(registered_plan, registered_tasks):
        issued = await runner._answer_authority(registered_plan, registered_tasks)
        if change_after_approval:
            schedule = issued["native_answer"]
            last = schedule.requests[-1]
            issued["native_answer"] = replace(
                schedule, requests=(*schedule.requests[:-1], replace(last, body=last.body + b" "))
            )
        return issued

    stage = runtime.build_stage_executors(plan, _bindings(tmp_path, answer_authority=answer_authority))
    if native:
        drift = True
        with pytest.raises(
            operator_runner.local_authority.LocalAuthorityError,
            match="phase-artifact-answer-manifest-recomputation-mismatch",
        ):
            await stage.answerer(plan, tasks)
        assert not dispatches and not list(runner.directories["lease_root"].iterdir())
        drift = False
        change_after_approval = True
        with pytest.raises(runtime.RuntimeWiringError, match="answer-operation-manifest-authority-mismatch"):
            await stage.answerer(plan, tasks)
        assert not dispatches and not list(runner.directories["lease_root"].iterdir())
        compilations.clear()
    drift = False
    change_after_approval = False
    with mock.patch.object(answer_execution, "_make_requests", wraps=answer_execution._make_requests) as reference:
        evidence = await stage.answerer(plan, tasks)
        if native:
            reference.assert_not_called()
    assert evidence.result.status == "complete-structurally-valid-not-semantically-graded"
    assert dispatches == [request.operation_id for request in requests]
    terminal = json.loads(evidence.terminal_inventory_bytes)
    if native:
        assert compilations == ["prepare-answer-requests"]
        resource = runtime.coverage_resource_evidence
        controls = terminal["execution_control_attestation"]
        assert controls["native_transport_sha256"] == evidence.native_transport_sha256 == "e" * 64
        assert controls["transport_retry_policy"] == "configured-zero-owned-reqwest-transport"
        assert all(row["timeout_seconds_applied"] == 29.5 for row in controls["operations"])
        bindings = {
            "stage_uuid": plan.stage_uuid,
            "source_revision": plan.source_revision,
            "protocol_sha256": sha(plan.protocol_bytes),
            "cohorts_sha256": sha(plan.cohorts_bytes),
            "answer_result": evidence.result,
            "answer_tasks": tasks,
            "answer_archive_root": evidence.archive_root,
            "answer_result_root": evidence.result_root,
            "expected_terminal_sha256": sha(evidence.terminal_inventory_bytes),
            "expected_manifest_sha256": terminal["answer_manifest_sha256"],
        }

        def verify_stage(result):
            return orchestration._validate_answer_evidence(
                replace(evidence, result=result),
                tasks,
                expected_inputs=evidence.answer_inputs,
                stage_uuid=plan.stage_uuid,
                source_revision=plan.source_revision,
            )

        def observe_resources(result):
            return resource._answer_observations(
                **{**bindings, "answer_result": result}, native_transport_sha256=evidence.native_transport_sha256
            )

        # Exercise the native coordinator receipt schema through the resource consumer.
        # Pins here are independent fixture inputs, as they must be in an operator run.
        pins = resource.NativeAnswerPins("a" * 64, "b" * 64, evidence.native_transport_sha256)
        native_terminal = json.loads(evidence.terminal_inventory_bytes)
        native_controls = native_terminal["execution_control_attestation"]
        native_controls.update(
            schema="coverage-native-answer-execution-controls/1",
            producer_module_sha256=pins.producer_sha256,
            execution_controls_module_sha256=pins.controls_sha256,
        )
        native_bytes = answer_execution._canonical(native_terminal)
        terminal_path = evidence.result_root / f"{plan.stage_uuid}.answer-terminal-inventory.json"
        native_result = replace(evidence.result, terminal_receipt_sha256=sha(native_bytes))
        try:
            terminal_path.write_bytes(native_bytes)
            native_bindings = {
                **bindings,
                "answer_result": native_result,
                "expected_terminal_sha256": sha(native_bytes),
            }
            observed_native = resource._answer_observations(**native_bindings, native_answer_pins=pins)
            assert observed_native["answerer_retries"] == 0
            for wrong in (
                replace(
                    pins, producer_sha256=resource.execution_controls.module_source_sha256(answer_execution.__file__)
                ),
                replace(
                    pins,
                    controls_sha256=resource.execution_controls.module_source_sha256(
                        resource.execution_controls.__file__
                    ),
                ),
                replace(pins, executable_sha256="f" * 64),
            ):
                with pytest.raises(resource.ResourceEvidenceError, match="answer-control-attestation-binding"):
                    resource._answer_observations(**native_bindings, native_answer_pins=wrong)
            with pytest.raises(resource.ResourceEvidenceError, match="answer-control-attestation-binding"):
                resource._answer_observations(
                    **native_bindings, native_transport_sha256=evidence.native_transport_sha256
                )
            with pytest.raises(resource.ResourceEvidenceError, match="native-answer-pins-invalid"):
                resource._answer_observations(
                    **native_bindings,
                    native_answer_pins=pins,
                    native_transport_sha256=evidence.native_transport_sha256,
                )
        finally:
            terminal_path.write_bytes(evidence.terminal_inventory_bytes)

        with mock.patch.object(answer_execution, "_make_requests", side_effect=unexpected_parser):
            observed = observe_resources(evidence.result)
            assert observed["answerer_retries"] == 0
            assert observed["answerer_request_bytes_total"] == sum(len(row.body) for row in requests)
            assert replays == dispatches
            assert len(verify_stage(evidence.result)) == 64

            approved = evidence.result.native_request_evidence
            assert approved is not None and approved.manifest_sha256 == terminal["answer_manifest_sha256"]
            changed = replace(
                approved,
                operations=(
                    *approved.operations[:-1],
                    replace(approved.operations[-1], body=approved.operations[-1].body + b" "),
                ),
            )
            reassigned = replace(
                approved,
                operations=(
                    *approved.operations[:-1],
                    replace(approved.operations[-1], answer_input=approved.operations[-2].answer_input),
                ),
            )
            for proof in (None, changed, reassigned):
                invalid = replace(evidence.result, native_request_evidence=proof)
                with pytest.raises(orchestration.OrchestrationError, match="answerer-operation-manifest-mismatch"):
                    verify_stage(invalid)
                with pytest.raises(resource.ResourceEvidenceError, match="answer-request-manifest-mismatch"):
                    observe_resources(invalid)

            stale_request = replace(evidence.result.native_responses[0], request_sha256="0" * 64)
            invalid = replace(evidence.result, native_responses=(stale_request, *evidence.result.native_responses[1:]))
            with pytest.raises(orchestration.OrchestrationError, match="answerer-native-response-inventory"):
                verify_stage(invalid)
            with pytest.raises(resource.ResourceEvidenceError, match="answer-native-response-inventory"):
                observe_resources(invalid)
        stale = replace(evidence.result.native_responses[0], response_sha256="0" * 64)
        with pytest.raises(resource.ResourceEvidenceError, match="answer-native-response-binding"):
            resource._answer_observations(
                **{
                    **bindings,
                    "answer_result": replace(
                        evidence.result, native_responses=(stale, *evidence.result.native_responses[1:])
                    ),
                },
                native_transport_sha256=evidence.native_transport_sha256,
            )
        with pytest.raises(resource.ResourceEvidenceError, match="answer-control-attestation-binding"):
            resource._answer_observations(**bindings, native_transport_sha256="f" * 64)
    claims = {}
    for lease in runner.directories["lease_root"].glob("*.lease.json"):
        raw = lease.read_bytes()
        row = json.loads(raw)
        claims[row["operation_id"]] = (row, sha(raw))
    assert len(claims) == answer_execution.MAX_CALLS
    for request, receipt_pin in zip(requests, terminal["operation_lease_receipt_sha256"], strict=True):
        claim, claim_pin = claims[request.operation_id]
        assert receipt_pin == claim_pin
        assert claim["stage_uuid"] == plan.stage_uuid
        assert claim["permit_sha256"] == terminal["permit_sha256"]
        assert claim["request_sha256"] == sha(request.body)

    with pytest.raises(answer_execution.AnswerExecutionError, match="answer-stage-slot-already-consumed"):
        await stage.answerer(plan, tasks)
    assert len(dispatches) == answer_execution.MAX_CALLS


def test_native_terminal_publication_passes_pins_and_removes_private_clock(tmp_path):
    async def publish(fd, executable, arguments, deadline, label):
        assert fd == 17
        assert executable == Path("/fixture/ssx-coverage-replay")
        assert deadline == 42.5
        assert label == "native-frozen-publication"
        assert arguments[:4] == (
            "publish-frozen-collection-receipts",
            str(tmp_path),
            "1" * 64,
            "2" * 64,
        )
        clock_path = Path(arguments[4])
        assert clock_path.parent.parent == tmp_path
        assert clock_path.read_bytes() == b"registered clock"
        return 1, b""

    with mock.patch.object(runtime, "_run_pinned_native_child", side_effect=publish):
        with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-frozen-publication-failed"):
            asyncio.run(
                runtime._publish_native_terminal(
                    tmp_path,
                    "1" * 64,
                    "2" * 64,
                    b"registered clock",
                    fd=17,
                    executable=Path("/fixture/ssx-coverage-replay"),
                    deadline_monotonic=42.5,
                )
            )
    assert list(tmp_path.iterdir()) == []


def test_native_frozen_collection_rejects_a_different_registered_mode(tmp_path):
    from tests.test_coverage_operator_runner import OperatorRunnerConfigTests, canonical, digest

    config_path, _, directories = OperatorRunnerConfigTests()._registered_config(tmp_path)
    config = json.loads(config_path.read_bytes())
    config["native_frozen_collection"] = {
        "executable": str(tmp_path / "ssx-coverage-replay"),
        "executable_sha256": "0" * 64,
    }
    raw_config = canonical(config)
    config_path.write_bytes(raw_config)

    with (
        mock.patch.object(operator_runner, "_verify_checkout_sources"),
        mock.patch.object(operator_runner, "_require_source_bootstrap"),
        pytest.raises(operator_runner.OperatorRunnerError, match="config-native-frozen-collection-mode-mismatch"),
    ):
        operator_runner.OperatorStageRunner.preflight_from_file(config_path, digest(raw_config))

    assert not any(Path(path).exists() for path in directories.values())


def test_native_frozen_collection_binds_descriptor_and_terminal_producer(tmp_path):
    plan = plan_fixture()
    base = tmp_path / plan.stage_uuid
    base.mkdir(mode=0o700)
    native = runtime.NativeFrozenCollector(tmp_path / "collector", "7" * 64, tmp_path / "leases")
    canonical = coverage_frozen_pool_collect._canonical
    sha = runtime._sha
    authority = {
        "stage_inventory_directory": base,
        "stage_clock": object(),
        "permit_receipt_bytes": b"external permission receipt",
        "expected_permit_receipt_sha256": sha(b"external permission receipt"),
        "candidate_identity_sha256": sha(plan.candidate_identity_bytes),
        "candidate_endpoint_sha256": plan.candidate_endpoint_sha256,
    }
    clock = {"clock_origin_sha256": "8" * 64}

    async def child(fd, executable, args, deadline, label):
        command, input_dir, descriptor_pin, collection, lease_root = args
        assert (fd, executable, deadline, label) == (
            17,
            native.executable,
            plan.stage_deadline_monotonic,
            "native-frozen-collection",
        )
        assert command == "collect-frozen-pools"
        assert Path(lease_root) == native.lease_root
        assert Path(collection) == base / "collection"
        root = Path(input_dir)
        descriptor_raw = (root / "descriptor.json").read_bytes()
        assert sha(descriptor_raw) == descriptor_pin
        assert json.loads(descriptor_raw) == {
            "schema": "coverage-native-frozen-acquisition-admission/1",
            "stage_manifest_sha256": sha(plan.acquisition_manifest_bytes),
            "acquisition_plan_sha256": sha(plan.acquisition_plan_bytes),
            "stage_clock_sha256": sha(canonical(clock)),
            "permit_sha256": authority["expected_permit_receipt_sha256"],
            "candidate_identity_sha256": authority["candidate_identity_sha256"],
            "candidate_endpoint_sha256": authority["candidate_endpoint_sha256"],
            "producer_executable_sha256": native.executable_sha256,
        }
        assert (root / "permit.json").read_bytes() == authority["permit_receipt_bytes"]
        assert (root / "clock.json").read_bytes() == canonical(clock)
        controls = canonical({"producer_executable_sha256": native.executable_sha256})
        receipt = canonical(
            {
                "schema": "coverage-frozen-pool-collection-receipt/1",
                "stage_uuid": plan.stage_uuid,
                "status": "complete",
                "pool_manifest_sha256": sha(plan.acquisition_manifest_bytes),
                "pool_snapshot_index_sha256": "1" * 64,
                "availability_sha256": "2" * 64,
                "transport_control_sha256": sha(controls),
            }
        )
        for name, payload in (
            ("collector-receipt.json", receipt),
            ("frozen-pool-evidence.json", canonical({"collector_receipt_sha256": sha(receipt)})),
            ("transport-control.json", controls),
        ):
            orchestration._write_new(Path(collection) / name, payload)
        return 0, b""

    with (
        mock.patch.object(runtime.sys, "platform", "linux"),
        mock.patch.object(coverage_frozen_pool_collect, "_validate_clock", return_value=clock),
        mock.patch.object(runtime, "_pinned_native_executable") as executable,
        mock.patch.object(runtime, "_run_pinned_native_child", side_effect=child) as launched,
    ):
        executable.return_value.__enter__.return_value = 17
        result = asyncio.run(runtime._collect_native_frozen_pool(plan, authority, native))

    launched.assert_awaited_once()
    executable.assert_called_once_with(
        native.executable,
        native.executable_sha256,
        plan.stage_deadline_monotonic,
        "native-frozen-collection",
        maximum_bytes=256 * 1024 * 1024,
    )
    assert result.stage_manifest_sha256 == sha(plan.acquisition_manifest_bytes)
    assert result.pool_index_sha256 == "1" * 64
    assert result.status == "complete"
    assert list(base.iterdir()) == [base / "collection"]


@pytest.mark.skipif(sys.platform != "linux", reason="uses Linux procfs executable descriptors")
def test_native_selector_child_retains_large_projection_and_rejects_changed_receipt(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    plan = plan_fixture()
    executable = tmp_path / "selector-fixture"
    shutil.copyfile("/bin/sh", executable)
    executable.chmod(0o700)
    (tmp_path / "prepare-collected-selector-inputs").write_text(
        'test "$2" = "' + runtime._sha(plan.acquisition_manifest_bytes) + '" || exit 1\n'
        'test "${#3}" -eq 64 && test "${#4}" -eq 64 || exit 1\n'
        '/bin/cat "$1/fixture.json"\n'
    )
    native = runtime.NativeFrozenCollector(
        tmp_path / "selector-fixture", runtime._sha(executable.read_bytes()), tmp_path
    )
    root = tmp_path / "collection"
    root.mkdir(mode=0o700)
    payload = json.dumps({"projection": "a" * 8_192}).encode()
    (root / "fixture.json").write_bytes(payload)
    receipt = json.dumps({"admission_sha256": "a" * 64}).encode()
    evidence = orchestration.frozen_pool.FrozenPoolEvidence(
        root,
        b"evidence",
        runtime._sha(b"evidence"),
        receipt,
        runtime._sha(receipt),
        b"",
        "",
    )
    assert asyncio.run(runtime._prepare_native_selector_inputs(plan, native, evidence)) == payload
    with pytest.raises(runtime.RuntimeWiringError, match="collector-receipt-pin-mismatch"):
        asyncio.run(
            runtime._prepare_native_selector_inputs(plan, native, replace(evidence, collector_receipt_bytes=b"changed"))
        )


@pytest.mark.asyncio
@pytest.mark.parametrize("complete", [True, False])
async def test_native_selector_wire_uses_private_input_and_preserves_partial_frames(tmp_path, monkeypatch, complete):
    plan = plan_fixture()
    operation = "research-01-base-w0"
    native = runtime.NativeFrozenCollector(tmp_path / "pinned", "2" * 64, tmp_path)
    permit = b'{"fixture":"permit"}'
    pin = runtime._sha(permit)
    transport = runtime._PinnedSelectorTransport(plan, native, operation, permit, pin, tmp_path)
    launch = asyncio.create_subprocess_exec
    child = r"""
import json
import sys

request = json.load(sys.stdin)
assert request["key"] == "synthetic-header-key"
assert request["request_json"] == '{"model":"fixture"}'
assert request["accept_encoding"] == "gzip, deflate"
assert request["permit_json"] == '{"fixture":"permit"}'
assert 0 < request["milliseconds"] <= 1000
sys.stdout.buffer.write(b'{"status":200,"content_encoding":[]}\n')
sys.stdout.buffer.write(b"\x00\x00\x00\x04part")
if sys.argv[1] == "True":
    sys.stdout.buffer.write(b"\x00\x00\x00\x00")
sys.stdout.buffer.flush()
"""

    async def spawn(program, command, root, **options):
        assert (program, command, root) == (str(native.executable), "dispatch-registered-selector", str(tmp_path))
        assert options.pop("executable") == "/proc/self/fd/17"
        assert options.pop("pass_fds") == (17,)
        assert options["env"] == {"LANG": "C.UTF-8"}
        return await launch(sys.executable, "-c", child, str(complete), **options)

    monkeypatch.setattr(runtime, "_pinned_native_executable", lambda *_args, **_kwargs: runtime.nullcontext(17))
    monkeypatch.setattr(asyncio, "create_subprocess_exec", spawn)
    assert transport.provider_dispatch_count == 0
    request = httpx.Request(
        "POST",
        "https://api.typesafe.ai/v1/systemone",
        headers={"authorization": "Bearer synthetic-header-key", "accept-encoding": "gzip, deflate"},
        content=b'{"model":"fixture"}',
        extensions={"selector_deadline_monotonic": time.monotonic() + 1},
    )
    response = await transport.handle_async_request(request)
    try:
        stream = response.aiter_raw()
        assert await anext(stream) == b"part"
        if complete:
            with pytest.raises(StopAsyncIteration):
                await anext(stream)
        else:
            with pytest.raises(runtime.RuntimeWiringError, match="native-selector-stream-incomplete"):
                await anext(stream)
    finally:
        await response.aclose()
    assert transport.provider_dispatch_count == 1


@pytest.mark.asyncio
async def test_native_selector_compiler_binds_every_receipt_to_the_pinned_stage(tmp_path):
    plan = plan_fixture()
    operations = ("neutral-w0-first40", "research-01-rotate-candidate", "navigation-01-w0")
    prepared = SimpleNamespace(
        stage_uuid=plan.stage_uuid, source_revision=plan.source_revision, operation_ids=operations
    )
    admission = "a" * 64
    index = "b" * 64
    request = b'{"model":"offline-fixture"}'
    operation_input = b'{"query":"offline"}\n'
    evidence_bytes = b"retained terminal evidence"
    receipt_bytes = runtime._canonical({"admission_sha256": admission})
    evidence = orchestration.frozen_pool.FrozenPoolEvidence(
        tmp_path,
        evidence_bytes,
        runtime._sha(evidence_bytes),
        receipt_bytes,
        runtime._sha(receipt_bytes),
        b"{}",
        runtime._sha(b"{}"),
    )
    native = runtime.NativeFrozenCollector(tmp_path / "pinned-compiler", "c" * 64, tmp_path / "leases")
    common = (
        "compile-collected-selector-request",
        str(tmp_path),
        runtime._sha(plan.acquisition_manifest_bytes),
        admission,
        evidence.expected_evidence_sha256,
    )

    def receipt(operation_id, arm):
        return {
            "collected_response_replay": True,
            "schema": "slopsearx-coverage-research-request/1"
            if arm == "coverage"
            else "slopsearx-coverage-w0-request/1",
            "selector_operation_id": operation_id,
            "stage_uuid": plan.stage_uuid,
            "source_revision": plan.source_revision,
            "stage_manifest_sha256": common[2],
            "admission_sha256": admission,
            "frozen_pool_evidence_sha256": evidence.expected_evidence_sha256,
            "collector_receipt_sha256": evidence.expected_collector_receipt_sha256,
            "snapshot_index_sha256": index,
            "provider_requests": 0,
            "fresh_execution_authorized": False,
            "quality_credit": False,
            "operation_input_json": operation_input.decode(),
            "operation_input_sha256": runtime._sha(operation_input),
            "request_json": request.decode(),
            "request_bytes": len(request),
            "request_sha256": runtime._sha(request),
        }

    with (
        mock.patch.object(runtime, "_pinned_native_executable") as owner,
        mock.patch.object(runtime, "_run_pinned_native_child") as child,
    ):
        owner.return_value.__enter__.return_value = 17
        child.side_effect = [
            (0, runtime._canonical(receipt(operation, arm)))
            for operation, arm in zip(operations, ("w0", "coverage", "w0"), strict=True)
        ]
        compiled = await runtime._compile_native_selector_requests(plan, native, evidence, index, prepared)
        assert compiled == {operation: (operation_input, request) for operation in operations}
        owner.assert_called_once()
        expected_commands = (
            ("neutral-w0-first40", "w0", "base"),
            (plan.research_cases[0]["task_id"], "coverage", "rotate"),
            (plan.navigation_targets[0]["target_id"], "w0", "base"),
        )
        for call, expected in zip(child.await_args_list, expected_commands, strict=True):
            assert call.args == (
                17,
                native.executable,
                (*common, *expected),
                plan.stage_deadline_monotonic,
                "native-selector-request",
            )
        child.reset_mock()
        child.side_effect = [(0, runtime._canonical({**receipt(operations[0], "w0"), "admission_sha256": "0" * 64}))]
        with pytest.raises(runtime.RuntimeWiringError, match="native-selector-request-binding-invalid"):
            await runtime._compile_native_selector_requests(plan, native, evidence, index, prepared)
        child.assert_awaited_once()
        for field, label in (("operation_input_json", "input-invalid"), ("request_json", "body-invalid")):
            child.reset_mock()
            child.side_effect = [(0, runtime._canonical({**receipt(operations[0], "w0"), field: "{}"}))]
            with pytest.raises(runtime.RuntimeWiringError, match=f"native-selector-request-{label}"):
                await runtime._compile_native_selector_requests(plan, native, evidence, index, prepared)
            child.assert_awaited_once()


@unittest.skipUnless(sys.platform == "linux", "uses Linux procfs executable descriptors")
def test_native_capture_child_bounds_output_and_checks_executed_binary(tmp_path: Path):
    # The hosted Python installation may be group-writable. Exercise the
    # production permission checks with an operator-owned, private ELF file.
    executable = tmp_path / "capture-fixture"
    shutil.copyfile("/bin/sh", executable)
    executable.chmod(0o700)
    authority = runtime.NativeCaptureAuthority(
        executable=executable,
        executable_sha256=runtime._sha(executable.read_bytes()),
        candidate_base_url="https://candidate.invalid",
        token_file=Path("/unused-token"),
        lease_root=Path("/unused-leases"),
        receipt_root=Path("/unused-receipts"),
        scratch_root=Path("/unused-scratch"),
        permit=b"",
        permit_sha256="0" * 64,
        qualification=b"",
        clock=b"",
        pins=runtime.coverage_resource_evidence.NativeCapturePins("1" * 64, "2" * 64, "3" * 64),
    )
    arguments = ("-c", "printf '%s\\n' \"$0\"")
    assert asyncio.run(runtime._native_capture_child(time.monotonic() + 5, authority, arguments)) == (
        0,
        str(executable).encode() + b"\n",
    )
    with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-capture-summary-too-large"):
        asyncio.run(runtime._native_capture_child(time.monotonic() + 5, authority, ("-c", "printf '%04097d' 0")))
    with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-capture-executable-pin-mismatch"):
        asyncio.run(
            runtime._native_capture_child(
                time.monotonic() + 5, replace(authority, executable_sha256="0" * 64), arguments
            )
        )

    executable.chmod(0o720)
    with unittest.TestCase().assertRaisesRegex(runtime.RuntimeWiringError, "native-capture-executable-unsafe"):
        asyncio.run(runtime._native_capture_child(time.monotonic() + 5, authority, arguments))


def _bindings(root: Path, *, acquisition_authority=None, capture_authority=None, answer_authority=None):
    async def verify_acquisition(_plan, _evidence):
        return True

    async def prepare_after_acquisition(_plan, _acquisition, _capture):
        raise AssertionError("unused in this test")

    async def verify_late_preflight(_plan, _evidence):
        return True

    async def selector_permit_resolver(**_kwargs):
        return {}

    async def selector_admission_verifier(**_kwargs):
        raise AssertionError("unused in this test")

    def selector_evidence_builder(*_args, **_kwargs):
        raise AssertionError("unused in this test")

    return runtime.RuntimeBindings(
        acquisition_authority=acquisition_authority or (lambda _plan: {}),
        verify_acquisition=verify_acquisition,
        capture_authority=capture_authority or (lambda _plan, _inputs: {}),
        prepare_after_acquisition=prepare_after_acquisition,
        verify_late_preflight=verify_late_preflight,
        selector_permit_resolver=selector_permit_resolver,
        selector_admission_verifier=selector_admission_verifier,
        selector_evidence_builder=selector_evidence_builder,
        answer_authority=answer_authority or (lambda _plan, _tasks: {}),
        selector_api_key="synthetic-test-key",
        selector_lease_root=root / "selector-leases",
        selector_archive_root=root / "selector-archives",
        selector_result_root=root / "selector-results",
        native_handoff=NativeGraderHandoff(root / "grader-handoff", require_native_host_transcripts=True),
    )


class StageRuntimeWiringTests(unittest.IsolatedAsyncioTestCase):
    async def test_failed_native_frozen_collector_preserves_partial_evidence_without_python_fallback(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            plan = plan_fixture(pool_input_mode="frozen-pool/1")
            stage = root / plan.stage_uuid
            stage.mkdir(mode=0o700)
            native = runtime.NativeFrozenCollector(root / "collector", "7" * 64, root / "leases")
            binding = replace(
                _bindings(root),
                frozen_pool_collection_authority=lambda _plan: {
                    "stage_inventory_directory": stage,
                    "stage_clock": object(),
                    "permit_receipt_bytes": b"external permit receipt",
                    "expected_permit_receipt_sha256": runtime._sha(b"external permit receipt"),
                    "candidate_identity_sha256": runtime._sha(plan.candidate_identity_bytes),
                    "candidate_endpoint_sha256": plan.candidate_endpoint_sha256,
                    "permit_verifier": object(),
                    "one_shot_lease": object(),
                    "native_collector": native,
                },
                prepare_after_frozen_pool=mock.AsyncMock(),
            )
            executors = runtime.build_stage_executors(plan, binding)
            partial = stage / "collection" / "admission.json"

            async def failed_child(_fd, _executable, args, _deadline, _label):
                assert Path(args[3]) == partial.parent
                orchestration._write_new(partial, b"admission receipt retained")
                return 1, b""

            assert executors.collect_frozen_pool is not None
            with (
                mock.patch.object(runtime.sys, "platform", "linux"),
                mock.patch.object(coverage_frozen_pool_collect, "_validate_clock", return_value={}),
                mock.patch.object(runtime, "_pinned_native_executable"),
                mock.patch.object(runtime, "_run_pinned_native_child", side_effect=failed_child) as launched,
                mock.patch.object(coverage_frozen_pool_collect, "collect_frozen_pool_stage") as python_collector,
            ):
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "native-frozen-collection-failed"):
                    await executors.collect_frozen_pool(plan)

            launched.assert_awaited_once()
            python_collector.assert_not_called()
            assert partial.read_bytes() == b"admission receipt retained"
            assert list(stage.iterdir()) == [partial.parent]

    async def test_production_runtime_rejects_metadata_only_handoff(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            bindings = _bindings(root)
            legacy_handoff = NativeGraderHandoff(root / "legacy-handoff", require_native_host_transcripts=False)
            with self.assertRaisesRegex(runtime.RuntimeWiringError, "runtime-binding-member-invalid"):
                runtime.build_stage_executors(plan_fixture(), replace(bindings, native_handoff=legacy_handoff))

    async def test_capture_optional_ca_bundle_is_forwarded_without_widening_authority(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            root = Path(temporary)
            token_path = root / "candidate-token"
            token_path.write_bytes(b"synthetic-token\n")
            token_path.chmod(0o600)
            for configured_ca in (False, True):
                if configured_ca:
                    from tests.test_coverage_source_capture import _local_ca_files

                    ca_bytes, _cert_path, _key_path = _local_ca_files(root, "runner-ca")
                else:
                    ca_bytes = None
                ca_path = root / "capture-ca.pem"
                private_paths = {"candidate_operator_token": str(token_path)}
                ca_sha = None
                if configured_ca:
                    ca_path.write_bytes(ca_bytes)
                    ca_path.chmod(0o600)
                    private_paths["capture_ca_bundle"] = str(ca_path)
                    ca_sha = hashlib.sha256(ca_bytes).hexdigest()
                handoff = object.__new__(operator_runner.OperatorStageRunner)
                handoff.config = {"candidate_base_url": "https://candidate.invalid"}
                handoff.private_paths = private_paths
                handoff.directories = {
                    "capture_receipts": root / "capture-receipts",
                    "lease_root": root / "leases",
                }
                handoff.candidate_identity = {"runtime": {"revision": "c" * 40}}
                handoff._request = mock.AsyncMock(return_value=(b"synthetic-receipt", "3" * 64))
                candidate_identity_bytes = plan.candidate_identity_bytes
                capture_manifest = json.dumps(
                    {
                        "stage_uuid": plan.stage_uuid,
                        "protocol_sha256": hashlib.sha256(plan.protocol_bytes).hexdigest(),
                        "source_revision": plan.source_revision,
                        "cohorts_sha256": hashlib.sha256(plan.cohorts_bytes).hexdigest(),
                        "candidate_identity_sha256": hashlib.sha256(candidate_identity_bytes).hexdigest(),
                        "candidate_endpoint_sha256": operator_runner.capture._candidate_endpoints(
                            "https://candidate.invalid"
                        )[2],
                        "sources": [],
                    },
                    separators=(",", ":"),
                    sort_keys=True,
                ).encode()
                authority = await operator_runner.OperatorStageRunner._capture_authority(
                    handoff,
                    plan,
                    {"capture_manifest_bytes": capture_manifest},
                )
                executors = runtime.build_stage_executors(
                    plan,
                    _bindings(root, capture_authority=lambda _plan, _inputs: authority),
                )
                captured = {}

                async def stop_before_capture(**kwargs):
                    captured.update(kwargs)
                    raise RuntimeError("capture boundary reached")

                with mock.patch.object(
                    runtime.coverage_source_capture, "capture_sources_once", side_effect=stop_before_capture
                ) as capture:
                    with self.assertRaisesRegex(RuntimeError, "capture boundary reached"):
                        await executors.capture(plan, {"capture_manifest_bytes": capture_manifest})
                capture.assert_awaited_once()
                self.assertEqual(captured["ca_bundle_pem_bytes"], ca_bytes)
                self.assertEqual(captured["expected_ca_bundle_sha256"], ca_sha if configured_ca else None)
                self.assertEqual(authority["ca_bundle_pem_bytes"], ca_bytes)
                self.assertEqual(authority["expected_ca_bundle_sha256"], ca_sha if configured_ca else None)

    async def test_operator_receipt_authority_callbacks_may_wait_asynchronously(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            calls = []

            async def acquisition_authority(_plan):
                calls.append("acquisition")
                return {"one_shot_lease": object()}

            async def capture_authority(_plan, _inputs):
                calls.append("capture")
                return {"transport": object()}

            async def answer_authority(_plan, _tasks):
                calls.append("answer")
                return {"resolver": object()}

            executors = runtime.build_stage_executors(
                plan,
                _bindings(
                    Path(temporary),
                    acquisition_authority=acquisition_authority,
                    capture_authority=capture_authority,
                    answer_authority=answer_authority,
                ),
            )
            with (
                mock.patch.object(runtime.coverage_live_acquire, "acquire_live_coverage_stage") as acquire,
                mock.patch.object(runtime.coverage_source_capture, "capture_sources_once") as capture,
                mock.patch.object(answer_execution, "execute_answer_stage") as answer,
            ):
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "acquisition-authority-shape-invalid"):
                    await executors.acquire(plan)
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "capture-authority-shape-invalid"):
                    await executors.capture(plan, {})
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "answer-authority-shape-invalid"):
                    await executors.answerer(plan, _tasks())
            self.assertEqual(calls, ["acquisition", "capture", "answer"])
            acquire.assert_not_called()
            capture.assert_not_called()
            answer.assert_not_called()

    async def test_factory_wires_ordered_executors_without_minting_authority(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture(selector_map_registered=True)
            executors = runtime.build_stage_executors(plan, _bindings(Path(temporary)))

            self.assertIsInstance(executors, orchestration.StageExecutors)
            self.assertEqual(executors.acquire.__name__, "acquire")
            self.assertEqual(executors.capture.__name__, "capture")
            self.assertEqual(executors.answerer.__name__, "answerer")
            self.assertEqual(executors.grade_references.__name__, "grade_references")
            self.assertEqual(executors.grade_answers.__name__, "grade_answers")
            self.assertIsNotNone(executors.verify_selector_admission)

    async def test_incomplete_acquisition_authority_fails_before_transport(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            executors = runtime.build_stage_executors(
                plan,
                _bindings(Path(temporary), acquisition_authority=lambda _plan: {"one_shot_lease": object()}),
            )
            with mock.patch.object(runtime.coverage_live_acquire, "acquire_live_coverage_stage") as acquire:
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "acquisition-authority-shape-invalid"):
                    await executors.acquire(plan)
                acquire.assert_not_called()

    async def test_runtime_rejects_injected_transport_and_resolver_overrides(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            root = Path(temporary)
            acq_fields = {
                "permit_receipt_bytes": b"",
                "expected_permit_receipt_sha256": "0" * 64,
                "permit_verifier": object(),
                "one_shot_lease": object(),
                "receipt_directory": root / "acquisition",
                "test_transport": object(),
            }
            capture_fields = {
                "candidate_base_url": "https://candidate.invalid",
                "operator_token": None,
                "permit_receipt_bytes": b"",
                "expected_permit_receipt_sha256": "0" * 64,
                "permit_verifier": object(),
                "one_shot_lease": object(),
                "receipt_root": root / "capture",
                "transport": object(),
            }
            tasks = _tasks()
            answer_fields = {
                "endpoint": "https://model.invalid/v1/chat/completions",
                "api_key": "synthetic-only",
                "permit_bytes": b"",
                "expected_permit_sha256": "0" * 64,
                "permit_verifier": object(),
                "one_shot_lease": object(),
                "lease_root": root / "answer-lease",
                "archive_root": root / "answer-archive",
                "result_root": root / "answer-result",
                "stage_started_utc": "2026-01-01T00:00:00Z",
                "stage_deadline_utc": "2026-01-01T01:00:00Z",
                "answer_manifest_sha256": "0" * 64,
                "resolver": object(),
            }
            bindings = _bindings(
                root,
                acquisition_authority=lambda _plan: acq_fields,
                capture_authority=lambda _plan, _inputs: capture_fields,
                answer_authority=lambda _plan, _tasks: answer_fields,
            )
            executors = runtime.build_stage_executors(plan, bindings)
            with (
                mock.patch.object(runtime.coverage_live_acquire, "acquire_live_coverage_stage") as acquire,
                mock.patch.object(runtime.coverage_source_capture, "capture_sources_once") as capture,
                mock.patch.object(answer_execution, "execute_answer_stage") as answer,
            ):
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "acquisition-authority-shape-invalid"):
                    await executors.acquire(plan)
                acquire.assert_not_called()

                with self.assertRaisesRegex(runtime.RuntimeWiringError, "capture-authority-shape-invalid"):
                    await executors.capture(plan, {})
                capture.assert_not_called()

                with self.assertRaisesRegex(runtime.RuntimeWiringError, "answer-authority-shape-invalid"):
                    await executors.answerer(plan, tasks)
                answer.assert_not_called()

    async def test_reference_grader_handoff_uses_packet_stage_identity(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            prepared_packets, _captures = prepared_assessment_fixture()
            plan = replace(plan, packet_stage_uuid=prepared_packets.packet_stage_uuid)
            bindings = _bindings(Path(temporary))
            expected = (object(),)
            with mock.patch.object(bindings.native_handoff, "collect", return_value=expected) as collect:
                executors = runtime.build_stage_executors(plan, bindings)
                result = await executors.grade_references(prepared_packets)

            self.assertIs(result, expected)
            self.assertEqual(collect.call_args.kwargs["stage_uuid"], plan.packet_stage_uuid)
            self.assertEqual(collect.call_args.kwargs["phase"], "references")
            self.assertIs(collect.call_args.kwargs["prepared_packets"], prepared_packets)

    async def test_answer_manifest_must_match_external_authority_before_dispatch(self):
        with tempfile.TemporaryDirectory() as temporary:
            plan = plan_fixture()
            tasks = _tasks()
            authority = {
                "endpoint": "https://model.invalid/v1/chat/completions",
                "api_key": "synthetic-only",
                "permit_bytes": b"unused",
                "expected_permit_sha256": "0" * 64,
                "permit_verifier": object(),
                "one_shot_lease": object(),
                "lease_root": Path(temporary) / "lease",
                "archive_root": Path(temporary) / "archive",
                "result_root": Path(temporary) / "result",
                "stage_started_utc": "2026-01-01T00:00:00Z",
                "stage_deadline_utc": "2026-01-01T01:00:00Z",
                "answer_manifest_sha256": "0" * 64,
            }
            executors = runtime.build_stage_executors(
                plan, _bindings(Path(temporary), answer_authority=lambda _plan, _tasks: authority)
            )
            with mock.patch.object(answer_execution, "execute_answer_stage") as dispatch:
                with self.assertRaisesRegex(runtime.RuntimeWiringError, "answer-operation-manifest-authority-mismatch"):
                    await executors.answerer(plan, tasks)
                dispatch.assert_not_called()


_NATIVE_ANSWER_EXTERNAL_SOURCES = (
    "crates/ssx-infra/src/coverage_collection.rs",
    "crates/ssx-infra/src/coverage_collection/frozen_clock.rs",
    "crates/ssx-infra/src/coverage_guarded_driver.rs",
    "docs/experiments/evidence/EXP-100/answerer-prompt.txt",
    "docs/experiments/evidence/coverage-first-study/draft-v2/selector-readiness-inputs.json",
    "docs/experiments/evidence/coverage-first-study/saved-development-method-materials/protocol.json",
)


def _native_answer_source_map(root):
    """Independently inventory the flat replay source directory and its local inputs."""
    repository = root.parents[4]
    files = sorted(root.iterdir())
    if not files or any(p.is_symlink() or not p.is_file() or p.suffix not in {".rs", ".json"} for p in files):
        raise ValueError("native-answer-source-scope-invalid")
    paths = {p.name: p for p in files}
    for name in _NATIVE_ANSWER_EXTERNAL_SOURCES:
        path = repository / name
        if name in paths or path.is_symlink() or not path.is_file():
            raise ValueError("native-answer-external-source-invalid")
        paths[name] = path
    return {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in paths.items()}


def test_native_answer_source_inventory_covers_replay_directory():
    import re

    root = Path(__file__).resolve().parents[1] / "crates/ssx-infra/src/bin/ssx-coverage-replay"
    source_map = _native_answer_source_map(root)
    declaration = re.search(
        r"let mut source = replay_sources!\((.*?)\);", (root / "answer_coordinator.rs").read_text(), re.S
    )
    assert declaration is not None
    names = re.findall(r'"([^"]+)"', declaration.group(1))
    assert len(names) == len(set(names))
    assert set(names) == {path.name for path in root.iterdir()}
    assert set(source_map) == set(names) | set(_NATIVE_ANSWER_EXTERNAL_SOURCES)
    assert "coverage_response.rs" in source_map
    changed = dict(source_map)
    changed["coverage_response.rs"] = hashlib.sha256((root / "coverage_response.rs").read_bytes() + b"\n").hexdigest()

    def encode(value):
        return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()

    assert hashlib.sha256(encode(changed)).digest() != hashlib.sha256(encode(source_map)).digest()


def native_answer_consumer_probe(path):
    """Consume real native terminal evidence using independent Python pins."""
    import base64

    from scripts import coverage_answer_execution as answer
    from scripts import coverage_consumer_inputs as consumer
    from scripts import coverage_resource_evidence as resources

    def sha(raw):
        return hashlib.sha256(raw).hexdigest()

    fixture = json.loads(Path(path).read_bytes())
    material = fixture["material"]
    tasks = []
    for task in material["tasks"]:
        arms = tuple(
            consumer.AnswerInput(
                arm["arm"],
                base64.b64decode(arm["body_base64"]),
                arm["body_sha256"],
                tuple(arm["delivered_source_ids"]),
                tuple(arm["delivered_evidence_ids"]),
            )
            for arm in task["answers"]
        )
        tasks.append(
            answer.AnswerTask(
                task["task_id"],
                task["kind"],
                task["query"],
                task["purpose"],
                tuple(task["critical_checks"]),
                arms,
                base64.b64decode(task["catalog_base64"]),
                task["catalog_sha256"],
            )
        )
    requests = []
    for index, operation in enumerate(fixture["operations"]):
        if index < 2:
            requests.append(
                answer._Request(
                    operation["operation_id"],
                    "readiness",
                    f"neutral-{index + 1}",
                    None,
                    operation["request_json"].encode(),
                    None,
                    None,
                )
            )
        else:
            task = tasks[(index - 2) // 2]
            arm = task.answers[(index - 2) % 2]
            requests.append(
                answer._Request(
                    operation["operation_id"],
                    "answer",
                    task.task_id,
                    arm.arm,
                    operation["request_json"].encode(),
                    arm,
                    task,
                )
            )
    requests = tuple(requests)
    _, manifest_pin = answer._request_manifest(requests, endpoint_security_mode="trusted-private-http")
    replays = []
    for replay in fixture["replays"]:
        observation = replay["observations"]
        content = observation["answer_json"]
        replays.append(
            answer.NativeAnswerReplay(
                replay["operation_id"],
                replay["request_sha256"],
                replay["archive_sha256"],
                replay["response_sha256"],
                replay["response_bytes"],
                observation["status"],
                observation["usage_status"],
                tuple((key, int(value)) for key, value in observation["provider_usage"].items()),
                content.encode() if content is not None else None,
                observation["structural_receipt_sha256"],
                observation["words"],
            )
        )
    terminal_path = Path(fixture["terminal_path"])
    terminal_bytes = terminal_path.read_bytes()
    terminal = json.loads(terminal_bytes)
    result = answer.AnswerStageResult(
        terminal["status"],
        terminal["stage_uuid"],
        terminal["owned_http_calls"],
        tuple(terminal["operations"]),
        sha(terminal_bytes),
        terminal["usage_status"],
        False,
        tuple(replays),
        answer.NativeAnswerRequestEvidence(manifest_pin, requests),
    )
    root = Path(__file__).resolve().parents[1] / "crates/ssx-infra/src/bin/ssx-coverage-replay"
    source_map = _native_answer_source_map(root)
    producer = sha(json.dumps(source_map, sort_keys=True, separators=(",", ":")).encode())
    controls = source_map["answer_wire.rs"]
    executable = hashlib.sha256()
    with Path(fixture["executable"]).open("rb") as stream:
        for chunk in iter(lambda: stream.read(65536), b""):
            executable.update(chunk)
    pins = resources.NativeAnswerPins(producer, controls, executable.hexdigest())
    bindings = dict(
        stage_uuid=terminal["stage_uuid"],
        source_revision=terminal["source_revision"],
        protocol_sha256=terminal["protocol_sha256"],
        cohorts_sha256=terminal["cohorts_sha256"],
        answer_result=result,
        answer_tasks=tuple(tasks),
        answer_archive_root=Path(fixture["archive_root"]),
        answer_result_root=terminal_path.parent,
        expected_terminal_sha256=sha(terminal_bytes),
        expected_manifest_sha256=manifest_pin,
    )
    from scripts import coverage_stage_orchestration as orchestration

    restored = {task.task_id: {} for task in tasks}
    for request, replay in zip(requests, replays, strict=True):
        if request.kind == "answer":
            restored[request.task_id][request.arm] = json.loads(replay.answer_bytes)
    evidence = orchestration.AnswerEvidence(
        result,
        {task.task_id: {arm.arm: arm.body for arm in task.answers} for task in tasks},
        restored,
        terminal_bytes,
        Path(fixture["archive_root"]),
        terminal_path.parent,
        pins.executable_sha256,
        pins,
    )

    def validate(value):
        return orchestration._validate_answer_evidence(
            value,
            tasks,
            expected_inputs=evidence.answer_inputs,
            stage_uuid=terminal["stage_uuid"],
            source_revision=terminal["source_revision"],
        )

    assert validate(evidence)
    forwarded = orchestration._answer_resource_pins(evidence)
    assert forwarded == {"native_answer_pins": pins, "expected_native_answer_transport_sha256": None}
    for bad in (
        replace(pins, producer_sha256="0" * 64),
        replace(pins, controls_sha256="0" * 64),
        replace(pins, executable_sha256="0" * 64),
    ):
        try:
            validate(replace(evidence, native_answer_pins=bad))
        except orchestration.OrchestrationError:
            pass
        else:
            raise AssertionError("orchestration accepted substituted native pin")
    observed = resources._answer_observations(**bindings, native_answer_pins=forwarded["native_answer_pins"])
    assert observed["answerer_calls"] == 18
    assert observed["answerer_retries"] == 0
    assert all(replay.usage_status == "reported" for replay in replays)
    for invalid in (
        replace(pins, producer_sha256=sha(Path(answer.__file__).read_bytes())),
        replace(pins, controls_sha256=sha(Path(resources.execution_controls.__file__).read_bytes())),
        replace(pins, executable_sha256="0" * 64),
    ):
        try:
            resources._answer_observations(**bindings, native_answer_pins=invalid)
        except resources.ResourceEvidenceError as exc:
            assert str(exc) == "answer-control-attestation-binding"
        else:
            raise AssertionError("substituted native pin accepted")
    for field, value, error in (
        ("schema", "coverage-answer-stage-result/unknown", "answer-terminal-stage-binding"),
        ("execution_control_attestation", None, "answer-native-transport-attestation-missing"),
    ):
        changed = dict(terminal)
        changed[field] = value
        raw = answer._canonical(changed)
        try:
            terminal_path.write_bytes(raw)
            altered = {
                **bindings,
                "answer_result": replace(result, terminal_receipt_sha256=sha(raw)),
                "expected_terminal_sha256": sha(raw),
            }
            try:
                resources._answer_observations(**altered, native_answer_pins=pins)
            except resources.ResourceEvidenceError as exc:
                assert str(exc) == error
            else:
                raise AssertionError("invalid native terminal accepted")
        finally:
            terminal_path.write_bytes(terminal_bytes)
    try:
        resources._answer_observations(**bindings, native_transport_sha256=pins.executable_sha256)
    except resources.ResourceEvidenceError as exc:
        assert str(exc) == "answer-control-attestation-binding"
    else:
        raise AssertionError("native producer accepted as Python producer")


if __name__ == "__main__":
    unittest.main()
