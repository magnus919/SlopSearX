"""Concrete stage-executor wiring for the guarded coverage-study pipeline.

This module owns no admission, permit, endpoint, credential, or model authority.
The caller supplies those explicit values through narrowly scoped callbacks;
the existing acquisition, capture, selector, answer, closure, and finalizer
implementations remain the execution and validation boundaries.
"""

from __future__ import annotations

import asyncio
import hashlib
import inspect
import json
import os
import re
import signal
import stat
import sys
import tempfile
import time
from contextlib import contextmanager, nullcontext
from dataclasses import dataclass
from functools import partial
from pathlib import Path
from typing import Any, Awaitable, Callable, Mapping, Sequence

import httpx

from scripts import coverage_answer_execution as answer_execution
from scripts import (
    coverage_assessment_packets,
    coverage_live_acquire,
    coverage_native_grader_handoff,
    coverage_resource_evidence,
    coverage_source_capture,
)
from scripts import coverage_consumer_inputs as consumer
from scripts import coverage_jev_execution as selector_execution
from scripts import coverage_stage_orchestration as orchestration


class RuntimeWiringError(RuntimeError):
    """Explicit stage inputs or a typed execution result failed validation."""


async def _await(value: Any) -> Any:
    return await value if inspect.isawaitable(value) else value


def _sha(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def _canonical(value: object) -> bytes:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"), allow_nan=False).encode("utf-8")


def _authority(value: object, required: set[str], optional: set[str], label: str) -> dict[str, Any]:
    if type(value) is not dict or not required <= set(value) or not set(value) <= required | optional:
        raise RuntimeWiringError(f"{label}-authority-shape-invalid")
    return value


def _read_private(path: Path, *, maximum_bytes: int) -> bytes:
    descriptor = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    try:
        metadata = os.fstat(descriptor)
        if (
            not stat.S_ISREG(metadata.st_mode)
            or stat.S_IMODE(metadata.st_mode) & 0o077
            or metadata.st_size > maximum_bytes
        ):
            raise RuntimeWiringError("private-stage-artifact-invalid")
        with os.fdopen(descriptor, "rb", closefd=False) as stream:
            raw = stream.read(maximum_bytes + 1)
        if len(raw) > maximum_bytes:
            raise RuntimeWiringError("private-stage-artifact-cap")
        return raw
    finally:
        os.close(descriptor)


def _capture_context_artifacts(result: coverage_source_capture.SourceCaptureResult) -> dict[str, bytes]:
    contexts = {}
    for row in result.private_inventory:
        name = row.get("context_artifact")
        if name is None:
            continue
        if type(name) is not str or Path(name).name != name:
            raise RuntimeWiringError("capture-context-artifact-name-invalid")
        raw = _read_private(result.receipt_directory / name, maximum_bytes=1_000_000)
        contexts[name] = raw
    return contexts


def read_native_capture_evidence(
    plan: orchestration.StagePlan,
    source_manifest_bytes: bytes,
    receipt_root: Path,
    summary_bytes: bytes,
    pins: coverage_resource_evidence.NativeCapturePins,
    schedule: coverage_resource_evidence.NativeCaptureSchedule,
) -> orchestration.CaptureEvidence:
    """Read the private artifacts named by one already-qualified native process."""
    if type(summary_bytes) is not bytes or len(summary_bytes) > 4_096:
        raise RuntimeWiringError("native-capture-summary-invalid")
    read_json = coverage_resource_evidence._strict_json
    summary = read_json(summary_bytes, "native-capture-summary")
    if (
        type(summary) is not dict
        or set(summary) != {"stage_uuid", "status", "inventory_sha256", "owned_http_calls"}
        or summary["stage_uuid"] != plan.stage_uuid
        or type(summary["status"]) is not str
        or summary["status"] not in {"complete", "complete-with-source-failures", "terminal-incomplete"}
        or type(summary["owned_http_calls"]) is not int
        or not 0 <= summary["owned_http_calls"] <= coverage_source_capture.MAX_OWNED_CALLS
    ):
        raise RuntimeWiringError("native-capture-summary-invalid")
    directory = orchestration._private_root(receipt_root / plan.stage_uuid)
    inventory_bytes = _read_private(directory / "inventory.json", maximum_bytes=4_000_000)
    if _sha(inventory_bytes) != summary["inventory_sha256"]:
        raise RuntimeWiringError("native-capture-inventory-pin-mismatch")
    manifest = _read_private(directory / "source-manifest.json", maximum_bytes=2_000_000)
    if manifest != source_manifest_bytes:
        raise RuntimeWiringError("native-capture-manifest-binding")
    protocol_pin = _sha(plan.protocol_bytes)
    registered = read_json(manifest, "native-capture-manifest")["sources"]
    operations = schedule.bind(_sha(manifest), len(registered))
    inventory = read_json(inventory_bytes, "native-capture-inventory")
    expected = {
        "schema": "coverage-source-capture-inventory/1",
        "stage_uuid": plan.stage_uuid,
        "source_revision": plan.source_revision,
        "source_manifest_sha256": _sha(manifest),
        "protocol_sha256": protocol_pin,
        "cohorts_sha256": _sha(plan.cohorts_bytes),
        "candidate_identity_sha256": _sha(plan.candidate_identity_bytes),
        "owned_http_calls": summary["owned_http_calls"],
        "status": summary["status"],
    }
    if (
        type(inventory) is not dict
        or any(inventory.get(key) != value for key, value in expected.items())
        or inventory.get("quality_credit") is not False
    ):
        raise RuntimeWiringError("native-capture-inventory-binding")
    rows = inventory.get("sources")
    if type(rows) is not list or len(rows) != len(registered):
        raise RuntimeWiringError("native-capture-source-inventory-invalid")
    captured = failures = unattempted = 0
    for source, row, operation in zip(registered, rows, operations, strict=True):
        if (
            type(row) is not dict
            or type(row.get("attempted")) is not bool
            or type(row.get("status")) is not str
            or any(row.get(key) != value for key, value in source.items())
        ):
            raise RuntimeWiringError("native-capture-source-binding")
        operation.validate_row(row)
        captured += row["status"] == "captured"
        failures += row["status"] in {"source_response_failure", "terminal_capture_failure"}
        unattempted += not row["attempted"]
    result = coverage_source_capture.SourceCaptureResult(
        status=summary["status"],
        stage_uuid=plan.stage_uuid,
        source_count=len(rows),
        captured_count=captured,
        failed_count=failures,
        unattempted_count=unattempted,
        owned_http_calls=summary["owned_http_calls"],
        receipt_directory=directory,
        private_inventory=tuple(rows),
    )
    contexts = _capture_context_artifacts(result)
    context_rows = 0
    for row in rows:
        name = row.get("context_artifact")
        if (row["status"] == "captured") != (name is not None) or (
            name is not None and _sha(contexts[name]) != row.get("context_artifact_sha256")
        ):
            raise RuntimeWiringError("native-capture-context-binding")
        context_rows += name is not None
    if len(contexts) != context_rows:
        raise RuntimeWiringError("native-capture-context-binding")
    return orchestration.CaptureEvidence(result, inventory_bytes, contexts, summary["inventory_sha256"], pins, schedule)


@dataclass(frozen=True)
class NativeCaptureAuthority:
    executable: Path
    executable_sha256: str
    candidate_base_url: str
    token_file: Path
    lease_root: Path
    receipt_root: Path
    scratch_root: Path
    permit: bytes
    permit_sha256: str
    qualification: bytes
    clock: bytes
    pins: coverage_resource_evidence.NativeCapturePins


def _read_native_capture_schedule(
    plan: orchestration.StagePlan, manifest: bytes, raw: bytes
) -> coverage_resource_evidence.NativeCaptureSchedule:
    read_json = coverage_resource_evidence._strict_json
    document = read_json(raw, "native-capture-schedule")
    manifest_sha = _sha(manifest)
    expected = {
        "schema": "slopsearx-coverage-source-capture-schedule/1",
        "source_manifest_sha256": manifest_sha,
        "protocol_sha256": _sha(plan.protocol_bytes),
        "cohorts_sha256": _sha(plan.cohorts_bytes),
        "candidate_identity_sha256": _sha(plan.candidate_identity_bytes),
        "candidate_endpoint_sha256": plan.candidate_endpoint_sha256,
        "source_revision": plan.source_revision,
        "stage_uuid": plan.stage_uuid,
        "stage": plan.stage_kind,
    }
    if (
        type(document) is not dict
        or any(document.get(key) != value for key, value in expected.items())
        or document.get("execution_authorized") is not False
        or document.get("quality_credit") is not False
        or type(document.get("provider_requests")) is not int
        or document["provider_requests"] != 0
    ):
        raise RuntimeWiringError("native-capture-schedule-binding-invalid")
    registered = read_json(manifest, "native-capture-manifest")["sources"]
    rows = document.get("operations")
    if type(rows) is not list or len(rows) != len(registered):
        raise RuntimeWiringError("native-capture-schedule-operations-invalid")
    operations = []
    for sequence, (row, source) in enumerate(zip(rows, registered, strict=True), start=1):
        if (
            type(row) is not dict
            or type(row.get("sequence")) is not int
            or row["sequence"] != sequence
            or row.get("operation_id") != f"source-{sequence:04d}"
            or any(row.get(key) != source[key] for key in ("task_id", "source_id"))
        ):
            raise RuntimeWiringError("native-capture-schedule-operation-binding")
        status, request = row.get("status"), row.get("request")
        request_pin = None
        if status == "pending":
            if (
                type(request) is not dict
                or request.get("method") != "POST"
                or request.get("path") != "/v2/scrape"
                or type(request.get("body_json")) is not str
                or _sha(request["body_json"].encode("utf-8")) != request.get("body_sha256")
            ):
                raise RuntimeWiringError("native-capture-schedule-request-invalid")
            request_pin = request["body_sha256"]
        elif request is not None or status not in ("duplicate_url_not_attempted", "unsupported_url_not_attempted"):
            raise RuntimeWiringError("native-capture-schedule-status-invalid")
        operations.append(coverage_resource_evidence.NativeCaptureOperation(status, request_pin))
    return coverage_resource_evidence.NativeCaptureSchedule(manifest_sha, tuple(operations))


async def _run_native_capture(
    plan: orchestration.StagePlan, manifest: bytes, authority: NativeCaptureAuthority
) -> orchestration.CaptureEvidence:
    if sys.platform != "linux":
        raise RuntimeWiringError("native-capture-linux-required")
    if (
        _sha(authority.permit) != authority.permit_sha256
        or _sha(authority.qualification) != authority.pins.qualification_sha256
    ):
        raise RuntimeWiringError("native-capture-authority-pin-mismatch")
    scratch = orchestration._private_root(authority.scratch_root)
    with tempfile.TemporaryDirectory(dir=scratch, prefix="native-capture-") as location:
        directory = Path(location)
        descriptor = _canonical(
            {
                "schema": "slopsearx-source-capture-admission/1",
                "manifest_sha256": _sha(manifest),
                "protocol_sha256": _sha(plan.protocol_bytes),
                "permit_sha256": authority.permit_sha256,
                "qualification_sha256": authority.pins.qualification_sha256,
                "clock_sha256": _sha(authority.clock),
            }
        )
        for name, raw in (
            ("manifest.json", manifest),
            ("protocol.json", plan.protocol_bytes),
            ("identity.json", plan.candidate_identity_bytes),
            ("admission.json", descriptor),
            ("permit.json", authority.permit),
            ("qualification.json", authority.qualification),
            ("clock.json", authority.clock),
        ):
            orchestration._write_new(directory / name, raw)
        arguments = (
            "capture-sources",
            str(directory / "manifest.json"),
            _sha(manifest),
            str(directory / "protocol.json"),
            _sha(plan.protocol_bytes),
            str(directory / "identity.json"),
            str(directory / "admission.json"),
            _sha(descriptor),
            authority.candidate_base_url,
            str(authority.lease_root),
            str(authority.receipt_root),
            "--token-file",
            str(authority.token_file),
        )
        schedule_exit, schedule_bytes = await _native_capture_child(
            plan.stage_deadline_monotonic,
            authority,
            ("prepare-source-capture", *arguments[1:5]),
            output_limit=8 * 1024 * 1024,
        )
        if schedule_exit != 0:
            raise RuntimeWiringError("native-capture-schedule-failed")
        schedule = _read_native_capture_schedule(plan, manifest, schedule_bytes)
        exit_code, summary = await _native_capture_child(plan.stage_deadline_monotonic, authority, arguments)
    evidence = read_native_capture_evidence(plan, manifest, authority.receipt_root, summary, authority.pins, schedule)
    expected_exit = 1 if evidence.result.status == "terminal-incomplete" else 0
    if exit_code != expected_exit:
        raise RuntimeWiringError("native-capture-result-exit-mismatch")
    return evidence


@dataclass(frozen=True)
class NativeTerminalPublisher:
    executable: Path
    executable_sha256: str


@dataclass(frozen=True)
class NativeFrozenCollector:
    executable: Path
    executable_sha256: str
    lease_root: Path


@contextmanager
def _pinned_native_executable(
    executable: Path,
    executable_sha256: str,
    deadline_monotonic: float,
    label: str,
    *,
    maximum_bytes: int = 128 * 1024 * 1024,
):
    # Retain the verified descriptor through exec even if the path is replaced.
    try:
        fd = os.open(executable, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError as exc:
        raise RuntimeWiringError(f"{label}-executable-unavailable") from exc
    try:
        info = os.fstat(fd)
        if (
            not stat.S_ISREG(info.st_mode)
            or info.st_uid not in {0, os.geteuid()}
            or info.st_mode & (stat.S_ISUID | stat.S_ISGID | 0o022)
            or not info.st_mode & 0o111
            or not 0 < info.st_size <= maximum_bytes
        ):
            raise RuntimeWiringError(f"{label}-executable-unsafe")
        digest = hashlib.sha256()
        remaining = info.st_size
        while remaining:
            chunk = os.read(fd, min(remaining, 1024 * 1024))
            if not chunk or time.monotonic() >= deadline_monotonic:
                raise RuntimeWiringError(f"{label}-executable-read-failed")
            if remaining == info.st_size and not chunk.startswith(b"\x7fELF"):
                raise RuntimeWiringError(f"{label}-executable-not-elf")
            digest.update(chunk)
            remaining -= len(chunk)
        if os.read(fd, 1) or digest.hexdigest() != executable_sha256:
            raise RuntimeWiringError(f"{label}-executable-pin-mismatch")
        yield fd
    finally:
        os.close(fd)


async def _run_pinned_native_child(
    fd: int,
    executable: Path,
    arguments: tuple[str, ...],
    deadline_monotonic: float,
    label: str,
    *,
    output_limit: int = 4_096,
) -> tuple[int, bytes]:
    try:
        async with asyncio.timeout(max(0.0, deadline_monotonic - time.monotonic())):
            process = await asyncio.create_subprocess_exec(
                str(executable),
                *arguments,
                executable=f"/proc/self/fd/{fd}",
                pass_fds=(fd,),
                stdin=asyncio.subprocess.DEVNULL,
                stderr=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE,
                env={"LANG": "C.UTF-8"},
                start_new_session=True,
            )
            try:
                assert process.stdout is not None
                try:
                    await process.stdout.readexactly(output_limit + 1)
                except asyncio.IncompleteReadError as exc:
                    return await process.wait(), exc.partial
                raise RuntimeWiringError(f"{label}-summary-too-large")
            finally:
                if process.returncode is None:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    await process.communicate()
    except TimeoutError as exc:
        raise RuntimeWiringError(f"{label}-deadline-exceeded") from exc


class _FramedNativeResponse(httpx.AsyncByteStream):
    def __init__(self, process: asyncio.subprocess.Process, label: str) -> None:
        self.process = process
        self.label = label

    async def __aiter__(self):
        stream = self.process.stdout
        assert stream is not None
        try:
            while True:
                size = int.from_bytes(await stream.readexactly(4), "big")
                if size == 0:
                    if await stream.read(1) or await self.process.wait() != 0:
                        raise RuntimeWiringError(f"{self.label}-frame-invalid")
                    return
                if size > 65_536:
                    raise RuntimeWiringError(f"{self.label}-frame-too-large")
                yield await stream.readexactly(size)
        except asyncio.IncompleteReadError as exc:
            raise RuntimeWiringError(f"{self.label}-stream-incomplete") from exc

    async def aclose(self) -> None:
        if self.process.returncode is None:
            try:
                os.killpg(self.process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        await self.process.communicate()


class _PinnedSelectorTransport(selector_execution.NativeSelectorTransport):
    def __init__(
        self,
        plan: orchestration.StagePlan,
        native: NativeFrozenCollector,
        operation_id: str,
        permit: bytes,
        permit_pin: str,
        lease_root: Path,
    ) -> None:
        self.plan = plan
        self.native = native
        self.permit = permit
        self.permit_pin = permit_pin
        self.lease_root = lease_root
        self.marker = lease_root / f"{plan.stage_uuid}.{operation_id}.native-dispatch"
        self.response_observed = False

    @property
    def provider_dispatch_count(self) -> int:
        if self.response_observed:
            return 1
        try:
            return int(_read_private(self.marker, maximum_bytes=64) == self.permit_pin.encode("ascii"))
        except (OSError, RuntimeWiringError):
            return 0

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        if request.method != "POST" or str(request.url) != selector_execution.JEV_SYSTEMONE_URL:
            raise RuntimeWiringError("native-selector-endpoint-invalid")
        authorization = request.headers.get("authorization", "")
        if not authorization.startswith("Bearer "):
            raise RuntimeWiringError("native-selector-authorization-invalid")
        deadline = min(self.plan.stage_deadline_monotonic, request.extensions["selector_deadline_monotonic"])
        response = await _open_framed_native_wire(
            self.native,
            "dispatch-registered-selector",
            self.lease_root,
            deadline,
            1_000,
            {
                "permit_json": self.permit.decode("utf-8"),
                "permit_sha256": self.permit_pin,
                "request_json": request.content.decode("utf-8"),
                "key": authorization[len("Bearer ") :],
                "accept_encoding": request.headers.get("accept-encoding", "identity"),
            },
            "native-selector-wire",
        )
        self.response_observed = True
        return response


async def _open_framed_native_wire(
    native: NativeFrozenCollector,
    command: str,
    lease_root: Path,
    deadline: float,
    timeout_milliseconds: int,
    inputs: dict[str, object],
    label: str,
) -> httpx.Response:
    with _pinned_native_executable(
        native.executable, native.executable_sha256, deadline, label, maximum_bytes=256 * 1024 * 1024
    ) as fd:
        process = await asyncio.create_subprocess_exec(
            str(native.executable),
            command,
            str(lease_root),
            executable=f"/proc/self/fd/{fd}",
            pass_fds=(fd,),
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.DEVNULL,
            env={"LANG": "C.UTF-8"},
            start_new_session=True,
        )
    body = _FramedNativeResponse(process, label.removesuffix("-wire"))
    try:
        assert process.stdin is not None and process.stdout is not None
        milliseconds = min(timeout_milliseconds, int((deadline - time.monotonic()) * 1_000))
        if milliseconds <= 0:
            raise TimeoutError(f"{label}-deadline")
        process.stdin.write(_canonical({**inputs, "milliseconds": milliseconds}))
        await process.stdin.drain()
        process.stdin.close()
        line = await process.stdout.readline()
        if not line.endswith(b"\n") or len(line) > 4_096:
            raise RuntimeWiringError(f"{label}-response-header-invalid")
        metadata = orchestration._strict_json(line, label)
        expected_fields = {"status", "content_encoding"}
        if command == "dispatch-registered-answer":
            expected_fields.add("timeout_milliseconds")
        if (
            type(metadata) is not dict
            or set(metadata) != expected_fields
            or type(metadata["status"]) is not int
            or not 100 <= metadata["status"] <= 599
            or type(metadata["content_encoding"]) is not list
            or any(type(value) is not str for value in metadata["content_encoding"])
        ):
            raise RuntimeWiringError(f"{label}-response-header-invalid")
        extensions = {}
        if command == "dispatch-registered-answer":
            applied = metadata["timeout_milliseconds"]
            if type(applied) is not int or not 0 < applied <= milliseconds:
                raise RuntimeWiringError(f"{label}-response-timeout-invalid")
            extensions["native_timeout_seconds"] = applied / 1_000
        return httpx.Response(
            metadata["status"],
            headers=[("content-encoding", value) for value in metadata["content_encoding"]],
            stream=body,
            extensions=extensions,
        )
    except BaseException:
        await body.aclose()
        raise


class _PinnedAnswerTransport(answer_execution.NativeAnswerTransport):
    def __init__(
        self,
        plan: orchestration.StagePlan,
        native: NativeFrozenCollector,
        endpoint: str,
        manifest: bytes,
        permit: bytes,
        permit_pin: str,
    ) -> None:
        self.plan = plan
        self.native = native
        self.endpoint = endpoint
        self.manifest = manifest
        self.permit = permit
        self.permit_pin = permit_pin

    @property
    def executable_sha256(self) -> str:
        return self.native.executable_sha256

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        dispatch = request.extensions.get("native_answer_dispatch")
        authorization = request.headers.get("authorization", "")
        if (
            request.method != "POST"
            or not authorization.startswith("Bearer ")
            or (type(dispatch) is not answer_execution.NativeAnswerDispatch)
        ):
            raise RuntimeWiringError("native-answer-wire-request-invalid")
        return await _open_framed_native_wire(
            self.native,
            "dispatch-registered-answer",
            self.native.lease_root,
            min(self.plan.stage_deadline_monotonic, dispatch.deadline_monotonic),
            int(answer_execution.REQUEST_TIMEOUT_SECONDS * 1_000),
            {
                "endpoint": self.endpoint,
                "dial_url": str(request.url),
                "host_header": dispatch.host_header,
                "manifest_json": self.manifest.decode("utf-8"),
                "permit_json": self.permit.decode("utf-8"),
                "permit_sha256": self.permit_pin,
                "operation_id": dispatch.operation_id,
                "lease_sha256": dispatch.lease_sha256,
                "request_json": request.content.decode("utf-8"),
                "key": authorization[len("Bearer ") :],
                "accept_encoding": request.headers.get("accept-encoding", "identity"),
            },
            "native-answer-wire",
        )


async def _native_capture_child(
    deadline_monotonic: float,
    authority: NativeCaptureAuthority,
    arguments: tuple[str, ...],
    *,
    output_limit: int = 4_096,
) -> tuple[int, bytes]:
    label = "native-capture"
    with _pinned_native_executable(authority.executable, authority.executable_sha256, deadline_monotonic, label) as fd:
        return await _run_pinned_native_child(
            fd, authority.executable, arguments, deadline_monotonic, label, output_limit=output_limit
        )


async def _publish_native_terminal(
    root: Path,
    manifest_sha256: str,
    admission_sha256: str,
    clock: bytes,
    *,
    fd: int,
    executable: Path,
    deadline_monotonic: float,
) -> None:
    with tempfile.TemporaryDirectory(dir=root, prefix=".receipt-clock-") as location:
        clock_path = Path(location) / "clock.json"
        orchestration._write_new(clock_path, clock)
        arguments = (
            "publish-frozen-collection-receipts",
            str(root),
            manifest_sha256,
            admission_sha256,
            str(clock_path),
        )
        exit_code, output = await _run_pinned_native_child(
            fd, executable, arguments, deadline_monotonic, "native-frozen-publication"
        )
    if exit_code != 0 or output:
        raise RuntimeWiringError("native-frozen-publication-failed")


async def _collect_native_frozen_pool(plan: orchestration.StagePlan, authority, native: NativeFrozenCollector):
    from scripts import coverage_frozen_pool_collect as collector
    from scripts import coverage_frozen_pool_inputs as frozen

    label = "native-frozen-collection"
    if sys.platform != "linux" or type(native) is not NativeFrozenCollector:
        raise RuntimeWiringError(f"{label}-authority-invalid")
    base = orchestration._private_root(authority["stage_inventory_directory"])
    if base.name != plan.stage_uuid:
        raise RuntimeWiringError(f"{label}-stage-path-invalid")
    clock = collector._canonical(collector._validate_clock(authority["stage_clock"], test_mode=False, test_pacer=None))
    with _pinned_native_executable(
        native.executable,
        native.executable_sha256,
        plan.stage_deadline_monotonic,
        label,
        maximum_bytes=256 * 1024 * 1024,
    ) as fd:
        root = collector._make_inventory_root(base, plan.stage_uuid)
        with tempfile.TemporaryDirectory(dir=base, prefix=".native-collection-input-") as location:
            input_root = Path(location)
            descriptor = {
                "schema": "coverage-native-frozen-acquisition-admission/1",
                "stage_manifest_sha256": _sha(plan.acquisition_manifest_bytes),
                "acquisition_plan_sha256": _sha(plan.acquisition_plan_bytes),
                "stage_clock_sha256": _sha(clock),
                "permit_sha256": authority["expected_permit_receipt_sha256"],
                "candidate_identity_sha256": authority["candidate_identity_sha256"],
                "candidate_endpoint_sha256": authority["candidate_endpoint_sha256"],
                "producer_executable_sha256": native.executable_sha256,
            }
            for name, payload in (
                ("acquisition-manifest.json", plan.acquisition_manifest_bytes),
                ("acquisition-plan.json", plan.acquisition_plan_bytes),
                ("clock.json", clock),
                ("permit.json", authority["permit_receipt_bytes"]),
            ):
                orchestration._write_new(input_root / name, payload)
            descriptor_pin = orchestration._write_new(input_root / "descriptor.json", collector._canonical(descriptor))
            args = ("collect-frozen-pools", str(input_root), descriptor_pin, str(root), str(native.lease_root))
            exit_code, output = await _run_pinned_native_child(
                fd, native.executable, args, plan.stage_deadline_monotonic, label
            )
    if exit_code != 0 or output:
        raise RuntimeWiringError(f"{label}-failed")

    receipt = frozen._read_private_regular(root, "collector-receipt.json", "collector-receipt")
    evidence = frozen._read_private_regular(root, "frozen-pool-evidence.json", "frozen-pool-evidence")
    document = orchestration._strict_json(receipt, "native-frozen-collection-receipt")
    if (
        type(document) is not dict
        or document.get("stage_uuid") != plan.stage_uuid
        or document.get("schema") != "coverage-frozen-pool-collection-receipt/1"
        or document.get("pool_manifest_sha256") != descriptor["stage_manifest_sha256"]
        or any(
            type(document.get(key)) is not str or not orchestration._SHA256.fullmatch(document[key])
            for key in ("pool_snapshot_index_sha256", "availability_sha256", "transport_control_sha256")
        )
        or document.get("status") not in {"complete", "inconclusive"}
    ):
        raise RuntimeWiringError(f"{label}-receipt-invalid")
    controls = frozen._read_private_regular(root, "transport-control.json", "transport-control")
    control = orchestration._strict_json(controls, "native-frozen-collection-controls")
    if (
        _sha(controls) != document["transport_control_sha256"]
        or type(control) is not dict
        or control.get("producer_executable_sha256") != native.executable_sha256
    ):
        raise RuntimeWiringError(f"{label}-producer-mismatch")
    return collector.FrozenCollectionResult(
        stage_uuid=plan.stage_uuid,
        collection_directory=root,
        stage_manifest_sha256=descriptor["stage_manifest_sha256"],
        pool_manifest_sha256=document["pool_manifest_sha256"],
        pool_index_sha256=document["pool_snapshot_index_sha256"],
        availability_sha256=document["availability_sha256"],
        evidence_sha256=_sha(evidence),
        collector_receipt_sha256=_sha(receipt),
        status=document["status"],
    )


def _native_selector_collection_args(
    plan: orchestration.StagePlan,
    evidence: orchestration.frozen_pool.FrozenPoolEvidence,
    label: str,
) -> tuple[str, str, str, str]:
    if _sha(evidence.collector_receipt_bytes) != evidence.expected_collector_receipt_sha256:
        raise RuntimeWiringError(f"{label}-collector-receipt-pin-mismatch")
    if _sha(evidence.evidence_bytes) != evidence.expected_evidence_sha256:
        raise RuntimeWiringError(f"{label}-evidence-pin-mismatch")
    receipt = orchestration._strict_json(evidence.collector_receipt_bytes, label)
    if type(receipt) is not dict:
        raise RuntimeWiringError(f"{label}-admission-pin-invalid")
    admission_pin = receipt.get("admission_sha256")
    if type(admission_pin) is not str or not orchestration._SHA256.fullmatch(admission_pin):
        raise RuntimeWiringError(f"{label}-admission-pin-invalid")
    return (
        str(evidence.snapshots_directory),
        _sha(plan.acquisition_manifest_bytes),
        admission_pin,
        evidence.expected_evidence_sha256,
    )


async def _prepare_native_selector_inputs(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    evidence: orchestration.frozen_pool.FrozenPoolEvidence,
) -> bytes:
    label = "native-selector-inputs"
    arguments = ("prepare-collected-selector-inputs", *_native_selector_collection_args(plan, evidence, label))
    with _pinned_native_executable(
        native.executable,
        native.executable_sha256,
        plan.stage_deadline_monotonic,
        label,
        maximum_bytes=256 * 1024 * 1024,
    ) as fd:
        exit_code, output = await _run_pinned_native_child(
            fd,
            native.executable,
            arguments,
            plan.stage_deadline_monotonic,
            label,
            output_limit=orchestration.frozen_pool.MAX_NATIVE_SELECTOR_BYTES,
        )
    if exit_code != 0 or not output:
        raise RuntimeWiringError(f"{label}-failed")
    return output


async def _run_native_private_input(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    *,
    raw: bytes,
    command: str,
    label: str,
    trailing_args: tuple[str, ...] = (),
) -> tuple[str, bytes]:
    """Run a pinned offline compiler on an invocation-private input."""
    pin = _sha(raw)
    lease_root = orchestration._private_root(native.lease_root)
    with tempfile.TemporaryDirectory(dir=lease_root, prefix=f".{command}-") as location:
        input_path = Path(location) / "input.json"
        orchestration._write_new(input_path, raw)
        with _pinned_native_executable(
            native.executable,
            native.executable_sha256,
            plan.stage_deadline_monotonic,
            label,
            maximum_bytes=256 * 1024 * 1024,
        ) as fd:
            exit_code, output = await _run_pinned_native_child(
                fd,
                native.executable,
                (command, str(input_path), pin, *trailing_args),
                plan.stage_deadline_monotonic,
                label,
                output_limit=48 * 1024 * 1024,
            )
    if exit_code != 0 or not output:
        raise RuntimeWiringError(f"{label}-failed")
    return pin, output


@dataclass(frozen=True)
class NativeAnswerSchedule:
    """Keep the operator's approved request bytes with their pinned executable."""

    collector: NativeFrozenCollector
    requests: tuple[answer_execution._Request, ...]


async def compile_native_answer_requests(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    tasks: tuple[answer_execution.AnswerTask, ...],
) -> tuple[answer_execution._Request, ...]:
    label = "native-answer-requests"
    expected: list[
        tuple[str, str, str, str | None, consumer.AnswerInput | None, answer_execution.AnswerTask | None]
    ] = [
        ("readiness-1", "readiness", "neutral-1", None, None, None),
        ("readiness-2", "readiness", "neutral-2", None, None, None),
    ]
    inputs = []
    for task in tasks:
        arms = {answer.arm: answer for answer in task.answers}
        if len(task.answers) != 2 or arms.keys() != {"w0", "candidate"}:
            raise RuntimeWiringError(f"{label}-arms")
        if _sha(task.catalog_bytes) != task.catalog_sha256:
            raise RuntimeWiringError(f"{label}-catalog-pin")
        inputs.append(
            {
                "task": {
                    "task_id": task.task_id,
                    "kind": task.kind,
                    "query": task.query,
                    "purpose": task.purpose,
                    "critical_checks": list(task.critical_checks),
                },
                "answers": [
                    {"arm": arm, "body_json": arms[arm].body.decode("utf-8"), "body_sha256": arms[arm].body_sha256}
                    for arm in ("w0", "candidate")
                ],
            }
        )
        for arm in ("w0", "candidate"):
            expected.append((f"answer-{task.task_id}-{arm}", "answer", task.task_id, arm, arms[arm], task))
    pin, output = await _run_native_private_input(
        plan,
        native,
        raw=_canonical({"prompt": answer_execution._prompt_bytes().decode("utf-8"), "tasks": inputs}),
        command="prepare-answer-requests",
        label=label,
    )
    document = orchestration._strict_json(output, label)
    if (
        type(document) is not dict
        or document.get("schema") != "slopsearx-coverage-answer-request-schedule/1"
        or document.get("input_sha256") != pin
        or type(document.get("provider_requests")) is not int
        or document["provider_requests"] != 0
        or type(document.get("operations")) is not list
        or len(document["operations"]) != len(expected)
        or len(expected) != answer_execution.MAX_CALLS
    ):
        raise RuntimeWiringError(f"{label}-binding")
    requests = []
    for row, (operation_id, kind, task_id, arm, answer, task) in zip(document["operations"], expected, strict=True):
        if type(row) is not dict or row.get("operation_id") != operation_id or type(row.get("request_json")) is not str:
            raise RuntimeWiringError(f"{label}-operation")
        body = row["request_json"].encode("utf-8")
        if not 0 < len(body) <= answer_execution.MAX_REQUEST_BYTES or _sha(body) != row.get("request_sha256"):
            raise RuntimeWiringError(f"{label}-request-digest")
        requests.append(answer_execution._Request(operation_id, kind, task_id, arm, body, answer, task))
    return tuple(requests)


async def _replay_native_answer(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    request: answer_execution._Request,
    archive_root: Path,
    archive_pin: str,
) -> answer_execution.NativeAnswerReplay:
    label = "native-answer-replay"
    assignment = None
    if request.answer_input is not None and request.task is not None:
        assignment = {
            "critical_check_ids": [check["id"] for check in request.task.critical_checks],
            "delivered_source_ids": request.answer_input.delivered_source_ids,
            "delivered_evidence_ids": request.answer_input.delivered_evidence_ids,
            "catalog_json": request.task.catalog_bytes.decode("utf-8"),
            "catalog_sha256": request.task.catalog_sha256,
        }
    bindings = {
        "stage_uuid": plan.stage_uuid,
        "source_revision": plan.source_revision,
        "operation_id": request.operation_id,
        "request_sha256": _sha(request.body),
        "archive_receipt_sha256": archive_pin,
    }
    pin, output = await _run_native_private_input(
        plan,
        native,
        raw=_canonical({**bindings, "assignment": assignment}),
        command="replay-registered-answer",
        label=label,
        trailing_args=(str(archive_root),),
    )
    receipt = orchestration._strict_json(output, label)
    expected = {
        **bindings,
        "schema": "slopsearx-coverage-answer-replay/1",
        "input_sha256": pin,
        "provider_requests": 0,
    }
    if type(receipt) is not dict or any(
        type(receipt.get(key)) is not type(value) or receipt[key] != value for key, value in expected.items()
    ):
        raise RuntimeWiringError(f"{label}-binding-invalid")
    response_digest = receipt.get("response_sha256")
    response_bytes = receipt.get("response_bytes")
    observation = receipt.get("observations")
    if (
        type(response_digest) is not str
        or not re.fullmatch("[0-9a-f]{64}", response_digest)
        or type(response_bytes) is not int
        or not 0 <= response_bytes <= answer_execution.MAX_RESPONSE_BYTES
        or type(observation) is not dict
    ):
        raise RuntimeWiringError(f"{label}-response-invalid")
    status = observation.get("status")
    usage_status = observation.get("usage_status")
    usage = observation.get("provider_usage")
    if (
        status
        not in {"invalid-answer-output", "readiness-complete" if assignment is None else "answer-structurally-valid"}
        or usage_status not in {"reported", "unavailable", "invalid"}
        or type(usage) is not dict
        or bool(usage) != (usage_status == "reported")
        or any(
            name not in {"prompt_tokens", "completion_tokens", "total_tokens"}
            or type(count) is not str
            or not re.fullmatch(r"0|[1-9][0-9]{0,4299}", count)
            for name, count in usage.items()
        )
    ):
        raise RuntimeWiringError(f"{label}-observation-invalid")
    answer = observation.get("answer_json")
    structural_pin = observation.get("structural_receipt_sha256")
    words = observation.get("words")
    if status == "answer-structurally-valid":
        if (
            type(answer) is not str
            or type(structural_pin) is not str
            or not re.fullmatch("[0-9a-f]{64}", structural_pin)
            or type(words) is not int
            or not 0 <= words <= 800
        ):
            raise RuntimeWiringError(f"{label}-answer-invalid")
    elif answer is not None or structural_pin is not None or words is not None:
        raise RuntimeWiringError(f"{label}-unexpected-answer")
    return answer_execution.NativeAnswerReplay(
        request.operation_id,
        archive_pin,
        response_digest,
        response_bytes,
        status,
        usage_status,
        tuple((name, int(count)) for name, count in usage.items()),
        answer.encode("utf-8") if answer is not None else None,
        structural_pin,
        words,
    )


async def project_native_capture_contexts(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    inventory: bytes,
    inventory_pin: str,
    artifacts: Mapping[str, bytes],
) -> dict[str, dict[str, dict]]:
    """Join capture contexts in Rust using the independently verified capture pin."""
    label = "native-capture-contexts"
    try:
        raw = consumer._canonical(
            {
                "stage_uuid": plan.stage_uuid,
                "inventory_json": inventory.decode("utf-8"),
                "inventory_sha256": inventory_pin,
                "context_artifacts": {name: value.decode("utf-8") for name, value in artifacts.items()},
            }
        )
    except UnicodeDecodeError as exc:
        raise RuntimeWiringError(f"{label}-invalid-utf8") from exc
    pin, output = await _run_native_private_input(
        plan, native, raw=raw, command="project-capture-contexts", label=label
    )
    document = orchestration._strict_json(output, label)
    if (
        type(document) is not dict
        or document.get("schema") != "slopsearx-coverage-capture-contexts/1"
        or document.get("input_sha256") != pin
        or document.get("inventory_sha256") != inventory_pin
        or document.get("stage_uuid") != plan.stage_uuid
        or type(document.get("provider_requests")) is not int
        or document["provider_requests"] != 0
        or type(document.get("tasks")) is not dict
    ):
        raise RuntimeWiringError(f"{label}-receipt-invalid")
    return document["tasks"]


async def compile_native_answer_pairs(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    requests: Sequence[Mapping[str, object]],
) -> dict[str, consumer.PairedInputs]:
    label = "native-answer-pairs"
    pin, output = await _run_native_private_input(
        plan, native, raw=consumer._canonical(list(requests)), command="prepare-answer-pairs", label=label
    )
    document = orchestration._strict_json(output, label)
    if (
        type(document) is not dict
        or document.get("schema") != "slopsearx-coverage-answer-pairs/1"
        or document.get("input_sha256") != pin
        or type(document.get("provider_requests")) is not int
        or document["provider_requests"] != 0
        or type(document.get("pairs")) is not list
        or len(document["pairs"]) != len(requests)
    ):
        raise RuntimeWiringError(f"{label}-binding-invalid")
    pairs = {}
    for request, row in zip(requests, document["pairs"], strict=True):
        task_id = request["task_id"]
        if (
            type(row) is not dict
            or row.get("task_id") != task_id
            or row.get("capture_inventory_sha256") != request["expected_capture_inventory_sha256"]
            or type(row.get("catalog")) is not dict
            or type(row.get("answers")) is not list
            or len(row["answers"]) != 2
        ):
            raise RuntimeWiringError(f"{label}-task-binding")
        catalog = consumer._canonical(row["catalog"])
        if _sha(catalog) != row.get("catalog_sha256"):
            raise RuntimeWiringError(f"{label}-catalog-digest")
        answers = []
        for arm, answer in zip(("w0", "candidate"), row["answers"], strict=True):
            if type(answer) is not dict or answer.get("arm") != arm or type(answer.get("body")) is not dict:
                raise RuntimeWiringError(f"{label}-arm-binding")
            raw_body = consumer._canonical(answer["body"])
            source_ids = answer.get("delivered_source_ids")
            evidence_ids = answer.get("delivered_evidence_ids")
            if (
                not 0 < len(raw_body) <= consumer.MAX_INPUT_BYTES
                or _sha(raw_body) != answer.get("body_sha256")
                or type(source_ids) is not list
                or type(evidence_ids) is not list
                or any(type(value) is not str for value in source_ids + evidence_ids)
            ):
                raise RuntimeWiringError(f"{label}-arm-evidence")
            answers.append(
                consumer.AnswerInput(
                    arm,
                    raw_body,
                    answer["body_sha256"],
                    tuple(source_ids),
                    tuple(evidence_ids),
                )
            )
        pairs[task_id] = consumer.PairedInputs(
            (answers[0], answers[1]),
            catalog,
            row["catalog_sha256"],
            row["capture_inventory_sha256"],
        )
    return pairs


def _selector_compiler_operation(plan: orchestration.StagePlan, operation_id: str) -> tuple[str, str, str]:
    if operation_id == "neutral-candidate-80":
        return operation_id, "coverage", "base"
    if operation_id == "neutral-w0-first40":
        return operation_id, "w0", "base"
    research = re.fullmatch(r"research-(0[1-8])-(base|repeat|rotate)-(candidate|w0)", operation_id)
    if research is not None:
        ordinal, variant, arm = research.groups()
        return plan.research_cases[int(ordinal) - 1]["task_id"], "coverage" if arm == "candidate" else "w0", variant
    navigation = re.fullmatch(r"navigation-(0[1-5])-w0", operation_id)
    if navigation is not None:
        return plan.navigation_targets[int(navigation[1]) - 1]["target_id"], "w0", "base"
    raise RuntimeWiringError("native-selector-request-operation-invalid")


async def _compile_native_selector_requests(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    evidence: orchestration.frozen_pool.FrozenPoolEvidence,
    snapshot_index_sha256: str,
    prepared: orchestration.core.PreparedStage,
) -> dict[str, tuple[bytes, bytes]]:
    from scripts import coverage_jev_execution

    label = "native-selector-request"
    root, manifest_pin, admission_pin, evidence_pin = _native_selector_collection_args(plan, evidence, label)
    expected = {
        "stage_uuid": prepared.stage_uuid,
        "source_revision": prepared.source_revision,
        "stage_manifest_sha256": manifest_pin,
        "admission_sha256": admission_pin,
        "frozen_pool_evidence_sha256": evidence_pin,
        "collector_receipt_sha256": evidence.expected_collector_receipt_sha256,
        "snapshot_index_sha256": snapshot_index_sha256,
        "provider_requests": 0,
        "fresh_execution_authorized": False,
        "quality_credit": False,
    }
    compiled = {}
    with _pinned_native_executable(
        native.executable,
        native.executable_sha256,
        plan.stage_deadline_monotonic,
        label,
        maximum_bytes=256 * 1024 * 1024,
    ) as fd:
        for operation_id in prepared.operation_ids:
            acquisition, arm, variant = _selector_compiler_operation(plan, operation_id)
            args = (
                "compile-collected-selector-request",
                root,
                manifest_pin,
                admission_pin,
                evidence_pin,
                acquisition,
                arm,
                variant,
            )
            exit_code, output = await _run_pinned_native_child(
                fd,
                native.executable,
                args,
                plan.stage_deadline_monotonic,
                label,
                output_limit=orchestration.frozen_pool.MAX_NATIVE_SELECTOR_BYTES,
            )
            if exit_code != 0 or not output:
                raise RuntimeWiringError(f"{label}-failed")
            receipt = orchestration._strict_json(output, label)
            if (
                type(receipt) is not dict
                or receipt.get("selector_operation_id") != operation_id
                or receipt.get("collected_response_replay") is not True
                or receipt.get("schema")
                != ("slopsearx-coverage-research-request/1" if arm == "coverage" else "slopsearx-coverage-w0-request/1")
                or any(
                    type(receipt.get(key)) is not type(value) or receipt[key] != value
                    for key, value in expected.items()
                )
            ):
                raise RuntimeWiringError(f"{label}-binding-invalid")
            input_json = receipt.get("operation_input_json")
            text = receipt.get("request_json")
            if type(input_json) is not str or type(text) is not str:
                raise RuntimeWiringError(f"{label}-body-invalid")
            try:
                operation_input = input_json.encode("utf-8")
                body = text.encode("utf-8")
            except UnicodeEncodeError as exc:
                raise RuntimeWiringError(f"{label}-body-invalid") from exc
            if (
                not operation_input
                or len(operation_input) > coverage_jev_execution.MAX_OPERATION_INPUT_BYTES
                or receipt.get("operation_input_sha256") != _sha(operation_input)
            ):
                raise RuntimeWiringError(f"{label}-input-invalid")
            if (
                not body
                or len(body) > coverage_jev_execution.MAX_REQUEST_BYTES
                or type(receipt.get("request_bytes")) is not int
                or receipt["request_bytes"] != len(body)
                or receipt.get("request_sha256") != _sha(body)
            ):
                raise RuntimeWiringError(f"{label}-body-invalid")
            compiled[operation_id] = (operation_input, body)
    return compiled


async def _replay_native_selector_response(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    evidence: orchestration.frozen_pool.FrozenPoolEvidence,
    snapshot_index_sha256: str,
    operation_id: str,
    archive: Path,
    receipt_pin: str,
) -> Mapping[str, object]:
    label = "native-selector-response"
    root, manifest_pin, admission_pin, evidence_pin = _native_selector_collection_args(plan, evidence, label)
    acquisition, arm, variant = _selector_compiler_operation(plan, operation_id)
    arguments = (
        "replay-collected-selector-response",
        root,
        manifest_pin,
        admission_pin,
        evidence_pin,
        acquisition,
        arm,
        variant,
        str(archive),
        receipt_pin,
    )
    with _pinned_native_executable(
        native.executable,
        native.executable_sha256,
        plan.stage_deadline_monotonic,
        label,
        maximum_bytes=256 * 1024 * 1024,
    ) as fd:
        exit_code, output = await _run_pinned_native_child(
            fd,
            native.executable,
            arguments,
            plan.stage_deadline_monotonic,
            label,
            output_limit=orchestration.frozen_pool.MAX_NATIVE_SELECTOR_BYTES,
        )
    if exit_code != 0 or not output:
        raise RuntimeWiringError(f"{label}-failed")
    receipt = orchestration._strict_json(output, label)
    expected = {
        "schema": (
            "slopsearx-coverage-candidate-response-replay/1"
            if arm == "coverage"
            else "slopsearx-coverage-w0-response-replay/1"
        ),
        "stage_uuid": plan.stage_uuid,
        "source_revision": plan.source_revision,
        "operation_id": operation_id,
        "variant": variant,
        "archive_receipt_sha256": receipt_pin,
        "stage_manifest_sha256": manifest_pin,
        "admission_sha256": admission_pin,
        "frozen_pool_evidence_sha256": evidence_pin,
        "collector_receipt_sha256": evidence.expected_collector_receipt_sha256,
        "snapshot_index_sha256": snapshot_index_sha256,
        "provider_requests": 0,
        "fresh_execution_authorized": False,
        "quality_credit": False,
    }
    if type(receipt) is not dict or any(
        type(receipt.get(key)) is not type(value) or receipt[key] != value for key, value in expected.items()
    ):
        raise RuntimeWiringError(f"{label}-binding-invalid")
    return receipt


def verified_native_selector_evidence(
    verified: orchestration.frozen_pool.VerifiedFrozenPoolEvidence,
) -> orchestration.frozen_pool.FrozenPoolEvidence:
    """Reopen the collection documents using the independent verifier's pins."""
    frozen = orchestration.frozen_pool
    root = verified.snapshots_directory
    return frozen.FrozenPoolEvidence(
        snapshots_directory=root,
        evidence_bytes=frozen._read_private_regular(root, "frozen-pool-evidence.json", "pool-evidence"),
        expected_evidence_sha256=verified.evidence_sha256,
        collector_receipt_bytes=frozen._read_private_regular(root, "collector-receipt.json", "collector-receipt"),
        expected_collector_receipt_sha256=verified.collector_receipt_sha256,
        availability_bytes=frozen._read_private_regular(root, "engine-availability.json", "availability"),
        expected_availability_sha256=verified.availability_sha256,
    )


def compile_verified_native_selector_requests(
    plan: orchestration.StagePlan,
    native: NativeFrozenCollector,
    verified: orchestration.frozen_pool.VerifiedFrozenPoolEvidence,
    prepared: orchestration.core.PreparedStage,
) -> dict[str, tuple[bytes, bytes]]:
    """Compile the issuer's verified collection for its independent selector map."""
    evidence = verified_native_selector_evidence(verified)
    return asyncio.run(
        _compile_native_selector_requests(plan, native, evidence, verified.snapshot_index_sha256, prepared)
    )


def _assessment_checkpoint_root(handoff: coverage_native_grader_handoff.NativeGraderHandoff) -> Path:
    """Create or validate the private checkpoint root beneath grader handoff storage."""
    root = Path(handoff.root) / "assessment-checkpoints"
    try:
        root.mkdir(mode=0o700)
    except FileExistsError:
        pass
    except OSError as exc:
        raise RuntimeWiringError("assessment-checkpoint-root-unavailable") from exc
    try:
        info = root.lstat()
    except OSError as exc:
        raise RuntimeWiringError("assessment-checkpoint-root-unavailable") from exc
    if (
        stat.S_ISLNK(info.st_mode)
        or not stat.S_ISDIR(info.st_mode)
        or stat.S_IMODE(info.st_mode) != 0o700
        or info.st_uid != getattr(os, "geteuid", lambda: info.st_uid)()
    ):
        raise RuntimeWiringError("assessment-checkpoint-root-unsafe")
    return root


@dataclass(frozen=True)
class RuntimeBindings:
    """Explicit non-secret authority providers and stage-specific executors.

    Callbacks must read already qualified, externally issued artifacts. This
    factory does not mint permits, leases, selector admissions, or health proof.
    The production factory never accepts injected transports or resolvers.
    """

    acquisition_authority: Callable[[orchestration.StagePlan], Mapping[str, object] | Awaitable[Mapping[str, object]]]
    verify_acquisition: Callable[[orchestration.StagePlan, orchestration.AcquisitionEvidence], Awaitable[bool]]
    capture_authority: Callable[
        [orchestration.StagePlan, Mapping[str, object]],
        Mapping[str, object] | NativeCaptureAuthority | Awaitable[Mapping[str, object] | NativeCaptureAuthority],
    ]
    prepare_after_acquisition: Callable[
        [orchestration.StagePlan, orchestration.AcquisitionEvidence, Mapping[str, object]],
        Awaitable[orchestration.LatePreparationEvidence],
    ]
    verify_late_preflight: Callable[[orchestration.StagePlan, orchestration.LatePreparationEvidence], Awaitable[bool]]
    selector_permit_resolver: Callable[..., Awaitable[Mapping[str, tuple[bytes, str]]]]
    selector_admission_verifier: Callable[..., Awaitable[Any]]
    selector_evidence_builder: Callable[..., orchestration.SelectorEvidence]
    answer_authority: Callable[
        [orchestration.StagePlan, tuple[answer_execution.AnswerTask, ...]],
        Mapping[str, object] | Awaitable[Mapping[str, object]],
    ]
    selector_api_key: str
    selector_lease_root: str | os.PathLike[str]
    selector_archive_root: str | os.PathLike[str]
    selector_result_root: str | os.PathLike[str]
    native_handoff: coverage_native_grader_handoff.NativeGraderHandoff
    frozen_pool_collection_authority: (
        Callable[[orchestration.StagePlan], Mapping[str, object] | Awaitable[Mapping[str, object]]] | None
    ) = None
    prepare_after_frozen_pool: (
        Callable[
            [orchestration.StagePlan, orchestration.FrozenPoolStageEvidence, Mapping[str, object]],
            Awaitable[orchestration.LatePreparationEvidence],
        ]
        | None
    ) = None
    import_saved_corpus: Callable[..., Awaitable[orchestration.SavedCorpusStageEvidence]] | None = None
    prepare_after_saved_corpus: Callable[..., Awaitable[orchestration.LatePreparationEvidence]] | None = None


def build_stage_executors(plan: orchestration.StagePlan, bindings: RuntimeBindings) -> orchestration.StageExecutors:
    """Wire existing guarded modules into the coordinator's ordered phase graph."""
    if type(plan) is not orchestration.StagePlan or type(bindings) is not RuntimeBindings:
        raise RuntimeWiringError("stage-plan-and-runtime-bindings-required")
    if (
        not callable(bindings.acquisition_authority)
        or not callable(bindings.verify_acquisition)
        or not callable(bindings.capture_authority)
        or not callable(bindings.prepare_after_acquisition)
        or not callable(bindings.verify_late_preflight)
        or not callable(bindings.selector_permit_resolver)
        or not callable(bindings.selector_admission_verifier)
        or not callable(bindings.selector_evidence_builder)
        or not callable(bindings.answer_authority)
        or type(bindings.selector_api_key) is not str
        or not bindings.selector_api_key
        or type(bindings.native_handoff) is not coverage_native_grader_handoff.NativeGraderHandoff
        or not bindings.native_handoff.require_native_host_transcripts
    ):
        raise RuntimeWiringError("runtime-binding-member-invalid")
    if plan.pool_input_mode == "frozen-pool/1" and (
        not callable(bindings.frozen_pool_collection_authority) or not callable(bindings.prepare_after_frozen_pool)
    ):
        raise RuntimeWiringError("frozen-pool-runtime-binding-required")

    async def acquire(plan: orchestration.StagePlan) -> orchestration.AcquisitionEvidence:
        authority = _authority(
            await _await(bindings.acquisition_authority(plan)),
            {
                "permit_receipt_bytes",
                "expected_permit_receipt_sha256",
                "permit_verifier",
                "one_shot_lease",
                "receipt_directory",
            },
            set(),
            "acquisition",
        )
        manifest = json.loads(plan.acquisition_manifest_bytes)
        result = await coverage_live_acquire.acquire_live_coverage_stage(
            stage_manifest=manifest,
            acquisition_plan_bytes=plan.acquisition_plan_bytes,
            permit_receipt_bytes=authority["permit_receipt_bytes"],
            expected_permit_receipt_sha256=authority["expected_permit_receipt_sha256"],
            permit_verifier=authority["permit_verifier"],
            one_shot_lease=authority["one_shot_lease"],
            receipt_directory=authority["receipt_directory"],
        )
        evidence = orchestration.AcquisitionEvidence(
            result=result.stage,
            snapshots_directory=result.receipt_directory,
            snapshot_index_sha256=result.pool_snapshot_index_sha256,
            acquisition_manifest_sha256=result.stage_manifest_sha256,
            receipt_sha256=result.permit_receipt_sha256,
            source_bound_receipt_status="externally-verified",
        )
        orchestration._validate_acquisition(plan, evidence)
        return evidence

    async def collect_frozen_pool(plan: orchestration.StagePlan) -> orchestration.FrozenPoolCollectionEvidence:
        if plan.pool_input_mode != "frozen-pool/1" or not callable(bindings.frozen_pool_collection_authority):
            raise RuntimeWiringError("frozen-pool-mode-not-registered")
        from scripts import coverage_frozen_pool_collect, coverage_frozen_pool_inputs

        authority = _authority(
            await _await(bindings.frozen_pool_collection_authority(plan)),
            {
                "stage_clock",
                "candidate_identity_sha256",
                "candidate_endpoint_sha256",
                "permit_receipt_bytes",
                "expected_permit_receipt_sha256",
                "permit_verifier",
                "one_shot_lease",
                "stage_inventory_directory",
            },
            {"native_terminal_publisher", "native_collector"},
            "frozen-pool-collection",
        )
        publisher = authority.get("native_terminal_publisher")
        native = authority.get("native_collector")
        if native is not None:
            if publisher is not None:
                raise RuntimeWiringError("frozen-collection-producer-conflict")
            result = await _collect_native_frozen_pool(plan, authority, native)
        else:
            executable_owner = nullcontext()
            if publisher is not None:
                if sys.platform != "linux" or type(publisher) is not NativeTerminalPublisher:
                    raise RuntimeWiringError("native-frozen-publication-authority-invalid")
                executable_owner = _pinned_native_executable(
                    publisher.executable,
                    publisher.executable_sha256,
                    plan.stage_deadline_monotonic,
                    "native-frozen-publication",
                )
            with executable_owner as fd:

                async def publish_terminal(root, manifest_pin, admission_pin, clock):
                    await _publish_native_terminal(
                        root,
                        manifest_pin,
                        admission_pin,
                        clock,
                        fd=fd,
                        executable=publisher.executable,
                        deadline_monotonic=plan.stage_deadline_monotonic,
                    )

                result = await coverage_frozen_pool_collect.collect_frozen_pool_stage(
                    stage_manifest_bytes=plan.acquisition_manifest_bytes,
                    acquisition_plan_bytes=plan.acquisition_plan_bytes,
                    stage_clock=authority["stage_clock"],
                    candidate_identity_sha256=authority["candidate_identity_sha256"],
                    candidate_endpoint_sha256=authority["candidate_endpoint_sha256"],
                    permit_receipt_bytes=authority["permit_receipt_bytes"],
                    expected_permit_receipt_sha256=authority["expected_permit_receipt_sha256"],
                    permit_verifier=authority["permit_verifier"],
                    one_shot_lease=authority["one_shot_lease"],
                    stage_inventory_directory=authority["stage_inventory_directory"],
                    publish_terminal=publish_terminal if publisher is not None else None,
                )
        if type(result) is not coverage_frozen_pool_collect.FrozenCollectionResult:
            raise RuntimeWiringError("frozen-pool-collector-result-invalid")
        root = Path(result.collection_directory)
        evidence_bytes = coverage_frozen_pool_inputs._read_private_regular(
            root, "frozen-pool-evidence.json", "frozen-pool-evidence"
        )
        availability_bytes = coverage_frozen_pool_inputs._read_private_regular(
            root, "engine-availability.json", "engine-availability"
        )
        receipt_bytes = coverage_frozen_pool_inputs._read_private_regular(
            root, "collector-receipt.json", "collector-receipt"
        )
        evidence = coverage_frozen_pool_inputs.FrozenPoolEvidence(
            root,
            evidence_bytes,
            result.evidence_sha256,
            receipt_bytes,
            result.collector_receipt_sha256,
            availability_bytes,
            result.availability_sha256,
        )
        registration = coverage_frozen_pool_inputs.FrozenPoolRegistrationContext(
            stage_uuid=plan.stage_uuid,
            stage_kind=plan.stage_kind,
            source_revision=plan.source_revision,
            source_closure_sha256=plan.source_closure_sha256,
            protocol_sha256=_sha(plan.protocol_bytes),
            cohorts_sha256=_sha(plan.cohorts_bytes),
            candidate_identity_sha256=_sha(plan.candidate_identity_bytes),
            candidate_endpoint_sha256=plan.candidate_endpoint_sha256,
            acquisition_plan_sha256=_sha(plan.acquisition_plan_bytes),
            task_ids=tuple(row["task_id"] for row in plan.research_cases),
            navigation_ids=tuple(row["target_id"] for row in plan.navigation_targets),
            evidence_sha256=result.evidence_sha256,
            collector_receipt_sha256=result.collector_receipt_sha256,
            availability_sha256=result.availability_sha256,
        )
        inventory_sha = coverage_resource_evidence.receipt_inventory_sha256(root)

        return orchestration.FrozenPoolCollectionEvidence(
            evidence=evidence,
            registration=registration,
            receipt_directory=root,
            receipt_inventory_sha256=inventory_sha,
            collector_status=result.status,
            native_producer_sha256=native.executable_sha256 if native is not None else None,
            native_selector_bytes=(
                await _prepare_native_selector_inputs(plan, native, evidence)
                if native is not None and result.status == "complete"
                else None
            ),
            native_request_compiler=(
                partial(_compile_native_selector_requests, plan, native, evidence, result.pool_index_sha256)
                if native is not None and result.status == "complete"
                else None
            ),
            native_selector_transport_factory=(
                partial(_PinnedSelectorTransport, plan, native)
                if native is not None and result.status == "complete"
                else None
            ),
            native_response_replay=(
                partial(_replay_native_selector_response, plan, native, evidence, result.pool_index_sha256)
                if native is not None and result.status == "complete"
                else None
            ),
            native_capture_context_projector=(
                partial(project_native_capture_contexts, plan, native)
                if native is not None and result.status == "complete"
                else None
            ),
            native_answer_pair_compiler=(
                partial(compile_native_answer_pairs, plan, native)
                if native is not None and result.status == "complete"
                else None
            ),
        )

    async def verify_frozen_pool(
        plan: orchestration.StagePlan, collection: orchestration.FrozenPoolCollectionEvidence
    ) -> bool:
        return (
            type(collection) is orchestration.FrozenPoolCollectionEvidence
            and collection.collector_status == "complete"
            and collection.registration.stage_uuid == plan.stage_uuid
            and collection.registration.stage_kind == plan.stage_kind
            and collection.registration.source_revision == plan.source_revision
            and collection.registration.source_closure_sha256 == plan.source_closure_sha256
            and collection.registration.protocol_sha256 == _sha(plan.protocol_bytes)
            and collection.registration.cohorts_sha256 == _sha(plan.cohorts_bytes)
            and collection.registration.candidate_identity_sha256 == _sha(plan.candidate_identity_bytes)
            and collection.registration.candidate_endpoint_sha256 == plan.candidate_endpoint_sha256
            and collection.registration.acquisition_plan_sha256 == _sha(plan.acquisition_plan_bytes)
        )

    async def capture(
        plan: orchestration.StagePlan, pipeline_inputs: Mapping[str, object]
    ) -> orchestration.CaptureEvidence:
        supplied = await _await(bindings.capture_authority(plan, pipeline_inputs))
        if type(supplied) is NativeCaptureAuthority:
            return await _run_native_capture(plan, pipeline_inputs["capture_manifest_bytes"], supplied)
        authority = _authority(
            supplied,
            {
                "candidate_base_url",
                "operator_token",
                "permit_receipt_bytes",
                "expected_permit_receipt_sha256",
                "permit_verifier",
                "one_shot_lease",
                "receipt_root",
            },
            {
                "qualification_receipt_bytes",
                "expected_qualification_receipt_sha256",
                "qualification_verifier",
                "ca_bundle_pem_bytes",
                "expected_ca_bundle_sha256",
            },
            "capture",
        )
        result = await coverage_source_capture.capture_sources_once(
            protocol_bytes=plan.protocol_bytes,
            source_manifest_bytes=pipeline_inputs["capture_manifest_bytes"],
            candidate_identity_bytes=plan.candidate_identity_bytes,
            candidate_base_url=authority["candidate_base_url"],
            operator_token=authority["operator_token"],
            permit_receipt_bytes=authority["permit_receipt_bytes"],
            expected_permit_receipt_sha256=authority["expected_permit_receipt_sha256"],
            permit_verifier=authority["permit_verifier"],
            one_shot_lease=authority["one_shot_lease"],
            receipt_root=Path(authority["receipt_root"]),
            transport=None,
            stage_started_monotonic=plan.stage_started_monotonic,
            stage_deadline_monotonic=plan.stage_deadline_monotonic,
            qualification_receipt_bytes=authority.get("qualification_receipt_bytes"),
            expected_qualification_receipt_sha256=authority.get("expected_qualification_receipt_sha256"),
            qualification_verifier=authority.get("qualification_verifier"),
            ca_bundle_pem_bytes=authority.get("ca_bundle_pem_bytes"),
            expected_ca_bundle_sha256=authority.get("expected_ca_bundle_sha256"),
        )
        inventory_path = result.receipt_directory / "inventory.json"
        inventory_bytes = _read_private(inventory_path, maximum_bytes=4_000_000)
        return orchestration.CaptureEvidence(
            result=result,
            inventory_bytes=inventory_bytes,
            context_artifacts=_capture_context_artifacts(result),
            receipt_sha256=_sha(inventory_bytes),
        )

    async def answerer(
        plan: orchestration.StagePlan, tasks: tuple[answer_execution.AnswerTask, ...]
    ) -> orchestration.AnswerEvidence:
        authority = _authority(
            await _await(bindings.answer_authority(plan, tuple(tasks))),
            {
                "endpoint",
                "api_key",
                "permit_bytes",
                "expected_permit_sha256",
                "permit_verifier",
                "one_shot_lease",
                "lease_root",
                "archive_root",
                "result_root",
                "stage_started_utc",
                "stage_deadline_utc",
                "answer_manifest_sha256",
            },
            {"allow_trusted_private_http", "native_answer"},
            "answer",
        )
        endpoint_mode = answer_execution._chat_url(
            authority["endpoint"],
            allow_trusted_private_http=authority.get("allow_trusted_private_http", False),
        )[1]
        schedule = authority.get("native_answer")
        native = None
        native_requests = None
        transport = None
        if schedule is not None:
            if (
                sys.platform != "linux"
                or type(schedule) is not NativeAnswerSchedule
                or type(schedule.collector) is not NativeFrozenCollector
                or schedule.collector.lease_root != Path(authority["lease_root"])
                or tuple(row.task for row in schedule.requests[2::2]) != tasks
                or tuple(row.task for row in schedule.requests[3::2]) != tasks
            ):
                raise RuntimeWiringError("native-answer-wire-authority-invalid")
            native = schedule.collector
            native_requests = schedule.requests
        requests = native_requests if native_requests is not None else answer_execution._make_requests(tasks)
        manifest, manifest_sha = answer_execution._request_manifest(requests, endpoint_security_mode=endpoint_mode)
        if manifest_sha != authority["answer_manifest_sha256"]:
            raise RuntimeWiringError("answer-operation-manifest-authority-mismatch")
        if native is not None:
            transport = _PinnedAnswerTransport(
                plan,
                native,
                authority["endpoint"],
                manifest,
                authority["permit_bytes"],
                authority["expected_permit_sha256"],
            )
        result = await answer_execution.execute_answer_stage(
            stage_uuid=plan.stage_uuid,
            source_revision=plan.source_revision,
            protocol_sha256=_sha(plan.protocol_bytes),
            cohorts_sha256=_sha(plan.cohorts_bytes),
            answer_manifest_sha256=manifest_sha,
            stage_started_utc=authority["stage_started_utc"],
            stage_deadline_utc=authority["stage_deadline_utc"],
            tasks=tasks,
            endpoint=authority["endpoint"],
            allow_trusted_private_http=authority.get("allow_trusted_private_http", False),
            api_key=authority["api_key"],
            permit_bytes=authority["permit_bytes"],
            expected_permit_sha256=authority["expected_permit_sha256"],
            permit_verifier=authority["permit_verifier"],
            one_shot_lease=authority["one_shot_lease"],
            lease_root=authority["lease_root"],
            archive_root=authority["archive_root"],
            result_root=authority["result_root"],
            transport=transport,
            native_requests=native_requests,
            native_replay=partial(_replay_native_answer, plan, native) if transport is not None else None,
        )
        archive_root = Path(authority["archive_root"])
        result_root = Path(authority["result_root"])
        terminal_path = result_root / f"{plan.stage_uuid}.answer-terminal-inventory.json"
        terminal_bytes = _read_private(terminal_path, maximum_bytes=4_000_000)
        restored: dict[str, dict[str, object]] = {task.task_id: {} for task in tasks}
        input_bodies: dict[str, dict[str, bytes]] = {task.task_id: {} for task in tasks}
        for task in tasks:
            for answer in task.answers:
                operation_id = f"answer-{task.task_id}-{answer.arm}"
                path = result_root / f"{plan.stage_uuid}.{operation_id}.answer.json"
                restored[task.task_id][answer.arm] = answer_execution._strict_json(
                    _read_private(path, maximum_bytes=2_000_000)
                )
                input_bodies[task.task_id][answer.arm] = answer.body
        return orchestration.AnswerEvidence(
            result=result,
            answer_inputs=input_bodies,
            restored_answers=restored,
            terminal_inventory_bytes=terminal_bytes,
            archive_root=archive_root,
            result_root=result_root,
            native_transport_sha256=transport.executable_sha256 if transport is not None else None,
        )

    reference_checkpoint = None

    async def grade_references(prepared_packets):
        nonlocal reference_checkpoint
        if (
            type(prepared_packets) is not coverage_assessment_packets.PreparedAssessmentPackets
            or prepared_packets.packet_stage_uuid != plan.packet_stage_uuid
        ):
            raise RuntimeWiringError("reference-assessment-stage-binding-invalid")
        if reference_checkpoint is not None:
            raise RuntimeWiringError("assessment-checkpoint-already-created-no-resume")
        from scripts import coverage_assessment_checkpoint

        try:
            reference_checkpoint = coverage_assessment_checkpoint.persist_prepared_assessment(
                _assessment_checkpoint_root(bindings.native_handoff), prepared_packets
            )
        except coverage_assessment_checkpoint.AssessmentCheckpointError as exc:
            raise RuntimeWiringError("prepared-assessment-checkpoint-failed") from exc
        return await bindings.native_handoff.collect(
            stage_uuid=plan.packet_stage_uuid,
            phase="references",
            prepared_packets=prepared_packets,
            deadline_monotonic=plan.stage_deadline_monotonic,
        )

    async def persist_reference_closure(prepared_packets, submissions, closure):
        if reference_checkpoint is None:
            raise RuntimeWiringError("prepared-assessment-checkpoint-required")
        if (
            type(prepared_packets) is not coverage_assessment_packets.PreparedAssessmentPackets
            or prepared_packets.packet_stage_uuid != plan.packet_stage_uuid
        ):
            raise RuntimeWiringError("reference-assessment-stage-binding-invalid")
        from scripts import coverage_assessment_checkpoint

        try:
            return coverage_assessment_checkpoint.persist_validated_preassessment_closure(
                reference_checkpoint, prepared_packets, submissions, closure
            )
        except coverage_assessment_checkpoint.AssessmentCheckpointError as exc:
            raise RuntimeWiringError("validated-assessment-closure-checkpoint-failed") from exc

    async def grade_answers(prepared_packets):
        return await bindings.native_handoff.collect(
            stage_uuid=plan.packet_stage_uuid,
            phase="answers",
            prepared_packets=prepared_packets,
            deadline_monotonic=plan.stage_deadline_monotonic,
        )

    selector = orchestration.registered_selector_executor_factory(
        permit_resolver=bindings.selector_permit_resolver,
        api_key=bindings.selector_api_key,
        lease_root=bindings.selector_lease_root,
        archive_root=bindings.selector_archive_root,
        result_root=bindings.selector_result_root,
        evidence_builder=bindings.selector_evidence_builder,
    )
    return orchestration.StageExecutors(
        acquire=acquire,
        verify_acquisition=bindings.verify_acquisition,
        capture=capture,
        prepare_after_acquisition=bindings.prepare_after_acquisition,
        verify_late_preflight=bindings.verify_late_preflight,
        grade_references=grade_references,
        persist_reference_closure=persist_reference_closure,
        selectors=selector,
        answerer=answerer,
        grade_answers=grade_answers,
        verify_selector_admission=bindings.selector_admission_verifier,
        collect_frozen_pool=collect_frozen_pool if plan.pool_input_mode == "frozen-pool/1" else None,
        verify_frozen_pool=verify_frozen_pool if plan.pool_input_mode == "frozen-pool/1" else None,
        import_saved_corpus=bindings.import_saved_corpus if plan.pool_input_mode == "saved-corpus/1" else None,
        prepare_after_saved_corpus=bindings.prepare_after_saved_corpus
        if plan.pool_input_mode == "saved-corpus/1"
        else None,
        prepare_after_frozen_pool=(
            bindings.prepare_after_frozen_pool if plan.pool_input_mode == "frozen-pool/1" else None
        ),
    )
