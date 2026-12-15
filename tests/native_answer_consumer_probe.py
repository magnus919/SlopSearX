"""Offline probe called by the native coordinator's loopback test when enabled."""

import base64
import hashlib
import json
import sys
from dataclasses import replace
from pathlib import Path

from scripts import coverage_answer_execution as answer
from scripts import coverage_consumer_inputs as consumer
from scripts import coverage_resource_evidence as resources


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def main(path):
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
    sources = (
        "answer_coordinator.rs",
        "answer_stage.rs",
        "answer_authority.rs",
        "answer_pairs.rs",
        "answer_replay.rs",
        "answer_wire.rs",
        "response_archive.rs",
        "selector_wire.rs",
        "owned_wire.rs",
        "saved_package.rs",
        "frozen_request_ledger.rs",
    )
    source_map = {name: sha((root / name).read_bytes()) for name in sources}
    producer = sha(json.dumps(source_map, sort_keys=True, separators=(",", ":")).encode())
    controls = sha((root / "answer_wire.rs").read_bytes())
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
    observed = resources._answer_observations(**bindings, native_answer_pins=pins)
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
    main(sys.argv[1])
