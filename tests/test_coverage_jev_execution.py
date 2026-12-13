"""Synthetic, no-provider tests for the guarded Jev execution seam."""

from __future__ import annotations

import asyncio
import hashlib
import json
import stat
import tempfile
import time
from dataclasses import asdict, replace
from pathlib import Path
from types import SimpleNamespace

import httpx
import pytest

from scripts import coverage_jev_execution as execution
from scripts import coverage_study_core as core
from scripts import intent_ranking_coverage as coverage
from scripts import intent_ranking_receipts as receipts
from tests.test_coverage_study_core import make_fixture


def sha(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def canonical(value: object) -> bytes:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode() + b"\n"


def prepared_stage() -> core.PreparedStage:
    args, *_ = make_fixture()
    return core.preflight_stage(**args)


def candidate_input() -> bytes:
    return canonical(
        {
            "schema": "coverage-jev-operation-input/1",
            "query": "synthetic query",
            "purpose": "synthetic purpose",
            "facets": [
                {"id": "facet-a", "description": "synthetic facet"},
                {"id": "facet-b", "description": "another synthetic facet"},
            ],
            "candidates": [
                {"id": "c0", "title": "One", "url": "https://example.test/1", "snippet": "first"},
                {"id": "c1", "title": "Two", "url": "https://example.test/2", "snippet": "second"},
            ],
            "incumbent_order": ["c0", "c1"],
        }
    )


def compile_small() -> coverage.CompiledRequest:
    _body, compiled = execution.build_selector_request(
        operation_id="synthetic-candidate", operation_input_bytes=candidate_input()
    )
    assert compiled is not None
    return compiled


def valid_response(compiled: coverage.CompiledRequest, *, input_tokens: int = 10, output_tokens: int = 5) -> bytes:
    answers = {}
    legend = {str(index): value for index, value in enumerate(coverage.LEVELS)}
    for question_id in compiled.question_ids:
        if question_id.startswith("score:"):
            probabilities = {str(index): float(index == 0) for index in range(10)}
            answers[question_id] = {
                "type": "score",
                "score": 0,
                "legend": legend,
                "probabilities": probabilities,
                "confidence": 0.5,
            }
        else:
            options = compiled.profile_options[question_id]
            probabilities = {option: float(option == "none") for option in options}
            answers[question_id] = {
                "type": "choice",
                "choice": "none",
                "probabilities": probabilities,
                "confidence": 0.5,
            }
    return json.dumps(
        {
            "model": coverage.MODEL,
            "answers": answers,
            "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
        },
        separators=(",", ":"),
    ).encode()


class PrivateRoots:
    def __init__(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="coverage-jev-test-")
        self.root = Path(self.temp.name)
        self.lease = self.make("lease")
        self.archive = self.make("archive")
        self.result = self.make("result")

    def make(self, name: str) -> Path:
        path = self.root / name
        path.mkdir(mode=0o700)
        path.chmod(0o700)
        return path

    def close(self) -> None:
        self.temp.cleanup()


class PartialStream(httpx.AsyncByteStream):
    async def __aiter__(self):
        yield b'{"partial":'
        raise httpx.ReadError("synthetic interrupted response")

    async def aclose(self) -> None:
        return None


class ChunkedStream(httpx.AsyncByteStream):
    def __init__(self, chunks: tuple[bytes, ...], error: Exception | None = None) -> None:
        self.chunks = chunks
        self.error = error

    async def __aiter__(self):
        for chunk in self.chunks:
            yield chunk
        if self.error is not None:
            raise self.error

    async def aclose(self) -> None:
        return None


async def execute_chunked_error(chunks: tuple[bytes, ...], *, error: Exception | None = None):
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    stream = ChunkedStream(chunks, error)
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        operation_id,
        httpx.MockTransport(lambda request: httpx.Response(502, stream=stream, request=request)),
    )
    result = await execution.execute_selector_call(**kwargs)
    archived = (roots.archive / prepared.stage_uuid / operation_id / "response.bin").read_bytes()
    receipt = json.loads((roots.archive / prepared.stage_uuid / operation_id / "receipt.json").read_bytes())
    all_private = b"".join(path.read_bytes() for path in roots.root.rglob("*") if path.is_file())
    roots.close()
    return result, archived, receipt, all_private


def permit_for(
    prepared: core.PreparedStage,
    operation_id: str,
    operation_input: bytes,
    request: bytes,
    *,
    parser_mode: str = "coverage",
) -> tuple[bytes, str]:
    body = canonical(
        {
            "schema": execution.PERMIT_SCHEMA,
            "status": "verified-admitted",
            "stage_uuid": prepared.stage_uuid,
            "operation_id": operation_id,
            "parser_mode": parser_mode,
            "source_revision": prepared.source_revision,
            "protocol_sha256": prepared.pins["protocol"],
            "source_closure_sha256": prepared.pins["qualified_source_closure"],
            "operation_input_sha256": sha(operation_input),
            "request_body_sha256": sha(request),
        }
    )
    return body, sha(body)


def invoke_kwargs(prepared, ledger, roots, compiled, operation_id, response, transport):
    operation_input = candidate_input()
    request, _compiled = execution.build_selector_request(
        operation_id=operation_id, operation_input_bytes=operation_input
    )
    permit, permit_sha = permit_for(prepared, operation_id, operation_input, request)
    return {
        "prepared": prepared,
        "ledger": ledger,
        "operation_id": operation_id,
        "operation_input_bytes": operation_input,
        "permit_bytes": permit,
        "expected_permit_sha256": permit_sha,
        "api_key": "Synthetic-Key-Do-Not-Persist-9283",
        "lease_root": roots.lease,
        "archive_root": roots.archive,
        "result_root": roots.result,
        "transport": transport,
    }


def v1_request(query, pool) -> bytes:
    from slopsearx.rerank import INSTRUCTIONS, LEVELS, MODEL, RerankCandidate
    from slopsearx.service import _rerank_text, _rerank_url

    candidates = tuple(
        RerankCandidate(
            id=f"c{index}",
            title=_rerank_text(result.title, 256),
            url=_rerank_url(result.url),
            snippet=_rerank_text(result.content, 1200),
        )
        for index, result in enumerate(pool[:40])
    )
    body = {
        "model": MODEL,
        "state": {"query": query, "candidates": [asdict(candidate) for candidate in candidates]},
        "questions": {
            candidate.id: {
                "type": "score",
                "instructions": INSTRUCTIONS.format(id=candidate.id),
                "criteria": LEVELS,
            }
            for candidate in candidates
        },
    }
    return json.dumps(body, ensure_ascii=False).encode()


def w0_input(query, pool) -> bytes:
    from slopsearx.service import _rerank_text, _rerank_url

    return canonical(
        {
            "schema": "coverage-jev-operation-input/1",
            "query": query,
            "candidates": [
                {
                    "id": f"c{index}",
                    "title": _rerank_text(result.title, 256),
                    "url": _rerank_url(result.url),
                    "snippet": _rerank_text(result.content, 1200),
                }
                for index, result in enumerate(pool[:40])
            ],
        }
    )


def invoke_w0_kwargs(prepared, ledger, roots, operation_id, transport):
    from tests.test_coverage_legacy_control import _pool, _service

    query = "synthetic offline W0 test"
    pool = _pool(4)
    operation_input = w0_input(query, pool)
    request, _compiled = execution.build_selector_request(
        operation_id=operation_id,
        operation_input_bytes=operation_input,
        legacy_control={
            "service": _service(),
            "query": query,
            "canonical_pool": pool,
            "frozen_v1_source_bytes": (
                Path(__file__).resolve().parents[1]
                / "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt"
            ).read_bytes(),
            "current_service_source_bytes": (Path(__file__).resolve().parents[1] / "slopsearx/service.py").read_bytes(),
        },
    )
    permit, permit_sha = permit_for(prepared, operation_id, operation_input, request, parser_mode="original-v1")
    return {
        "prepared": prepared,
        "ledger": ledger,
        "operation_id": operation_id,
        "operation_input_bytes": operation_input,
        "permit_bytes": permit,
        "expected_permit_sha256": permit_sha,
        "api_key": "Synthetic-Key-Do-Not-Persist-9283",
        "lease_root": roots.lease,
        "archive_root": roots.archive,
        "result_root": roots.result,
        "transport": transport,
        "legacy_control": {
            "service": _service(),
            "query": query,
            "canonical_pool": pool,
            "frozen_v1_source_bytes": (
                Path(__file__).resolve().parents[1]
                / "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt"
            ).read_bytes(),
            "current_service_source_bytes": (Path(__file__).resolve().parents[1] / "slopsearx/service.py").read_bytes(),
        },
    }


@pytest.mark.asyncio
@pytest.mark.parametrize("matches", (True, False))
async def test_native_selector_request_is_dispatched_only_when_it_matches_reference(matches):
    from tests.test_coverage_legacy_control import _response

    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    response_body = _response({f"c{i}": 4 for i in range(4)})
    sent = []

    def send(request):
        sent.append(request.content)
        return httpx.Response(200, content=response_body, request=request)

    try:
        kwargs = invoke_w0_kwargs(prepared, ledger, roots, operation_id, httpx.MockTransport(send))
        request, _ = execution.build_selector_request(
            operation_id=operation_id,
            operation_input_bytes=kwargs["operation_input_bytes"],
            legacy_control=kwargs["legacy_control"],
        )
        kwargs["native_request_body"] = request if matches else request + b" "
        if matches:
            result = await execution.execute_selector_call(**kwargs)
            assert result.terminal_reason is None
            assert sent == [request]
        else:
            with pytest.raises(execution.JevExecutionError, match="native-selector-request-reference-mismatch"):
                await execution.execute_selector_call(**kwargs)
            assert sent == []
            assert list(roots.lease.iterdir()) == []
    finally:
        roots.close()


@pytest.mark.asyncio
async def test_success_archives_before_parse_and_failure_closes_full_inventory() -> None:
    from tests.test_coverage_legacy_control import _pool, _response, _service

    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    compiled = compile_small()
    seen = []
    legacy_query = "synthetic offline control"
    legacy_pool = _pool(4)
    legacy_body = v1_request(legacy_query, legacy_pool)
    response_body = _response({"c0": 7, "c1": 8, "c2": 6, "c3": 9})
    legacy_input = w0_input(legacy_query, legacy_pool)
    permit, permit_sha = permit_for(
        prepared, prepared.operation_ids[0], legacy_input, legacy_body, parser_mode="original-v1"
    )

    async def okay(request: httpx.Request) -> httpx.Response:
        seen.append(request)
        assert str(request.url) == execution.JEV_SYSTEMONE_URL
        assert request.method == "POST"
        assert request.headers["authorization"] == "Bearer Synthetic-Key-Do-Not-Persist-9283"
        assert request.content == legacy_body
        assert request.extensions.get("timeout", {}).get("connect") == execution.SELECTOR_PHASE_SECONDS
        return httpx.Response(200, content=response_body, request=request)

    result = await execution.execute_selector_call(
        prepared=prepared,
        ledger=ledger,
        operation_id=prepared.operation_ids[0],
        operation_input_bytes=legacy_input,
        permit_bytes=permit,
        expected_permit_sha256=permit_sha,
        api_key="Synthetic-Key-Do-Not-Persist-9283",
        lease_root=roots.lease,
        archive_root=roots.archive,
        result_root=roots.result,
        transport=httpx.MockTransport(okay),
        legacy_control={
            "service": _service(),
            "query": legacy_query,
            "canonical_pool": legacy_pool,
            "frozen_v1_source_bytes": (
                Path(__file__).resolve().parents[1]
                / "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt"
            ).read_bytes(),
            "current_service_source_bytes": (Path(__file__).resolve().parents[1] / "slopsearx/service.py").read_bytes(),
        },
    )
    assert result.status == "complete-original-v1"
    assert result.ranking is None
    assert result.native_status == "applied"
    assert result.native_ordered_ids == ("c3", "c1", "c0", "c2")
    assert result.native_strict_json_compatible is True
    assert result.native_strict_json_reason == "strict_current_parser_accepts"
    assert len(seen) == 1
    assert stat.S_IMODE(roots.archive.stat().st_mode) == 0o700
    claim_path = roots.lease / f"{prepared.stage_uuid}.{prepared.operation_ids[0]}.claim.json"
    assert stat.S_IMODE(claim_path.stat().st_mode) == 0o600
    files = b"".join(path.read_bytes() for path in roots.root.rglob("*") if path.is_file())
    assert b"Synthetic-Key-Do-Not-Persist-9283" not in files
    candidate_replay_roots = PrivateRoots()
    candidate_operation = prepared.operation_ids[1]
    candidate_inputs = candidate_input()
    candidate_request, _compiled = execution.build_selector_request(
        operation_id=candidate_operation, operation_input_bytes=candidate_inputs
    )
    candidate_permit, candidate_permit_sha = permit_for(
        prepared, candidate_operation, candidate_inputs, candidate_request
    )
    replay_bindings = {
        "stage_uuid": prepared.stage_uuid,
        "operation_id": candidate_operation,
        "request_body_sha256": sha(candidate_request),
        "source_revision": prepared.source_revision,
    }
    replay_receipt = receipts.archive_response(
        candidate_replay_roots.archive,
        bindings=replay_bindings,
        complete=True,
        status="complete",
        http_status=200,
        response_body=valid_response(compiled),
    )
    replayed = execution.replay_candidate_response(
        archive_root=candidate_replay_roots.archive,
        prepared=prepared,
        operation_input_bytes=candidate_inputs,
        permit_bytes=candidate_permit,
        expected_permit_sha256=candidate_permit_sha,
        operation_id=candidate_operation,
        bindings=replay_bindings,
        receipt_sha256=replay_receipt["receipt_sha256"],
        compiled_request=compiled,
    )
    assert replayed.status == "selected"
    assert replayed.reason == "no_eligible_facet_leads_score_ranked"
    assert replayed.audit["unreserved_facets"]
    candidate_replay_roots.close()

    async def fail(request: httpx.Request) -> httpx.Response:
        return httpx.Response(200, stream=PartialStream(), request=request)

    second = prepared.operation_ids[1]
    second_result = await execution.execute_selector_call(
        **invoke_kwargs(prepared, ledger, roots, compiled, second, b"", httpx.MockTransport(fail))
    )
    assert second_result.status == "transport-error"
    assert second_result.archive_receipt_sha256 is not None
    partial_path = roots.archive / prepared.stage_uuid / second / "response.bin"
    assert partial_path.read_bytes() == b'{"partial":'
    with pytest.raises(receipts.ReceiptError, match="response-incomplete"):
        receipts.replay_response(
            roots.archive,
            expected_bindings={
                "stage_uuid": prepared.stage_uuid,
                "operation_id": second,
                "request_body_sha256": sha(compiled.body),
                "source_revision": prepared.source_revision,
            },
            expected_receipt_sha256=second_result.archive_receipt_sha256,
        )
    terminal = execution.close_stage(prepared=prepared, ledger=ledger, result_root=roots.result)
    assert terminal["status"] == "terminal-failure"
    doc = json.loads((roots.result / f"{prepared.stage_uuid}.terminal-inventory.json").read_bytes())
    assert len(doc["operations"]) == len(prepared.operation_ids)
    assert doc["operations"][0]["state"] == "complete-success"
    assert doc["operations"][1]["state"] == "transport-or-http-failure"
    assert all(row["state"] == "not-invoked-after-terminal-stop" for row in doc["operations"][2:])
    roots.close()


@pytest.mark.asyncio
async def test_external_permit_mismatch_precedes_claim_and_dispatch() -> None:
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        operation_id,
        httpx.MockTransport(lambda request: httpx.Response(200, content=b"{}", request=request)),
    )
    kwargs["expected_permit_sha256"] = "0" * 64
    with pytest.raises(execution.JevExecutionError, match="external-permit-pin-mismatch"):
        await execution.execute_selector_call(**kwargs)
    assert list(roots.lease.iterdir()) == []
    assert list(roots.archive.iterdir()) == []
    roots.close()


@pytest.mark.asyncio
@pytest.mark.parametrize("native_outcome", [None, "applied", "selected", "fallback", "wrong-request", "wrong-archive"])
async def test_registered_map_accepts_matching_actual_request(native_outcome, monkeypatch) -> None:
    import builtins

    from scripts.coverage_selector_admission import VerifiedSelectorAdmission

    schema = "coverage-selector-input-map/2-registered" if native_outcome else "coverage-selector-input-map/2-draft"
    prepared = replace(prepared_stage(), selector_input_map_required=True, selector_input_map_schema=schema)
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    candidate = native_outcome in {"selected", "fallback"}
    operation_id = prepared.operation_ids[1 if candidate else 0]
    if candidate:
        first = prepared.operation_ids[0]
        ledger.begin(first)
        ledger.complete(first, input_tokens=1, output_tokens=1)
    calls = []
    body = b'{"usage":{"input_tokens":123,"output_tokens":12}}' if native_outcome == "fallback" else b"{}"
    transport = httpx.MockTransport(
        lambda request: calls.append(request) or httpx.Response(200, content=body, request=request)
    )
    kwargs = (
        invoke_kwargs(prepared, ledger, roots, compile_small(), operation_id, b"{}", transport)
        if candidate
        else invoke_w0_kwargs(prepared, ledger, roots, operation_id, transport)
    )
    request_body, _ = execution.build_selector_request(
        operation_id=operation_id,
        operation_input_bytes=kwargs["operation_input_bytes"],
        legacy_control=kwargs.get("legacy_control"),
    )
    rows = [
        {
            "operation_id": item,
            "parser_mode": "coverage" if "candidate" in item else "original-v1",
            "operation_input_sha256": "0" * 64,
            "request_body_sha256": "1" * 64,
        }
        for item in prepared.operation_ids
    ]
    selected = next(row for row in rows if row["operation_id"] == operation_id)
    selected["operation_input_sha256"] = sha(kwargs["operation_input_bytes"])
    selected["request_body_sha256"] = sha(request_body)
    map_bytes = canonical(
        {
            "schema": schema,
            "status": "complete-awaiting-external-admission" if native_outcome else "draft-unadmitted",
            "stage_uuid": prepared.stage_uuid,
            "source_revision": prepared.source_revision,
            "original_registration_sha256": prepared.registration_sha256,
            "coverage_source_sha256": prepared.pins["coverage_source"],
            "production_rerank_source_sha256": prepared.pins["production_rerank_source"],
            "execution_source_sha256": "a" * 64,
            "legacy_control_source_sha256": "b" * 64,
            "current_service_source_sha256": "c" * 64,
            "acquisition_snapshot_index_sha256": "d" * 64,
            "acquisition_manifest_sha256": "e" * 64,
            "task_input_manifest_sha256": "f" * 64,
            "neutral_fixture_sha256": "1" * 64,
            "builder_source_sha256": "2" * 64,
            "operations": rows,
        }
    )
    kwargs["selector_input_map_bytes"] = map_bytes
    kwargs["expected_selector_input_map_sha256"] = sha(map_bytes)
    admission = None
    if native_outcome:
        admission = VerifiedSelectorAdmission(
            "a" * 64,
            prepared.stage_uuid,
            prepared.source_revision,
            prepared.pins["protocol"],
            prepared.registration_sha256,
            prepared.pins["qualified_source_closure"],
            sha(map_bytes),
        )

        async def replay(received_operation, archive, receipt_pin):
            assert received_operation == operation_id
            receipt = archive / prepared.stage_uuid / operation_id / "receipt.json"
            assert receipt.is_file() and sha(receipt.read_bytes()) == receipt_pin
            return {
                "status": native_outcome if candidate else "applied",
                "reason": "invalid_response" if native_outcome == "fallback" else "facet_leads_reserved",
                "audit": {"usage": {"input_tokens": 123, "output_tokens": 12}},
                "operation_input_sha256": sha(kwargs["operation_input_bytes"]),
                "request_sha256": sha(request_body) if native_outcome != "wrong-request" else "b" * 64,
                "response_sha256": sha(body),
                "response_bytes": len(body),
                "archive_receipt_sha256": receipt_pin if native_outcome != "wrong-archive" else "0" * 64,
                "ordered_ids": ["c1", "c0"] if candidate else ["c3", "c2", "c1", "c0"],
                "current_strict_json_compatible": True,
                "current_strict_json_reason": "strict_current_parser_accepts",
                "usage": {"input_tokens": "123", "output_tokens": "12"},
            }

        def unexpected_legacy(*args, **kwargs):
            raise AssertionError("native execution must not invoke the Python request or V1 response parser")

        monkeypatch.setattr(execution, "build_selector_request", unexpected_legacy)
        monkeypatch.setattr(execution, "replay_original_v1_response", unexpected_legacy)
        monkeypatch.setattr(coverage, "parse_response", unexpected_legacy)
        kwargs.update(native_request_body=request_body, native_response_replay=replay, legacy_control=None)
    execution._bind_selector_input_map(prepared, map_bytes, sha(map_bytes), admission=admission)
    original_import = builtins.__import__

    def deny_backend(name, globals=None, locals=None, fromlist=(), level=0):
        if name.startswith(("slopsearx", "engines")) or (
            name == "scripts" and fromlist and set(fromlist) & {"intent_ranking_coverage", "coverage_legacy_control"}
        ):
            pytest.fail(f"native selector imported a backend-dependent module: {name}")
        return original_import(name, globals, locals, fromlist, level)

    with monkeypatch.context() as imports:
        if native_outcome is not None:
            imports.setattr(builtins, "__import__", deny_backend)
        result = await execution.execute_registered_selector_call(**kwargs)
    assert result.operation_id == operation_id
    assert len(calls) == 1
    assert calls[0].content == request_body
    if native_outcome == "applied":
        assert result.status == "complete-original-v1"
        assert result.native_ordered_ids == ("c3", "c2", "c1", "c0")
        result_document = json.loads((roots.result / f"{prepared.stage_uuid}.{operation_id}.result.json").read_bytes())
        assert result_document["execution_provenance"]["ranking_strategy"] == "presence"
        assert (result.input_tokens_observed, result.output_tokens_observed) == (123, 12)
    elif native_outcome == "selected":
        assert result.status == "selected"
        assert result.ranking.ordered_ids == ("c1", "c0")
        assert result.ranking.audit["usage"] == {"input_tokens": 123, "output_tokens": 12}
    elif native_outcome == "fallback":
        assert result.terminal_reason == "invalid-complete-response"
        assert (result.input_tokens_observed, result.output_tokens_observed) == (123, 12)
        assert result.native_usage is None
    elif native_outcome in {"wrong-request", "wrong-archive"}:
        assert result.terminal_reason == "native-selector-response-replay-failed"
        assert result.native_usage is None
    if native_outcome in {"applied", "selected"}:
        assert result.native_usage == execution.NativeSelectorUsage(
            sha(kwargs["operation_input_bytes"]), sha(request_body), sha(body), result.archive_receipt_sha256, (123, 12)
        )
    assert (roots.lease / f"{prepared.stage_uuid}.{operation_id}.claim.json").exists()
    roots.close()


@pytest.mark.asyncio
async def test_registered_input_map_mismatch_precedes_claim_and_dispatch() -> None:
    prepared = replace(prepared_stage(), selector_input_map_required=True)
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    calls = []
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        operation_id,
        httpx.MockTransport(
            lambda request: calls.append(request) or httpx.Response(200, content=b"{}", request=request)
        ),
    )
    request_body, _ = execution.build_selector_request(
        operation_id=operation_id,
        operation_input_bytes=kwargs["operation_input_bytes"],
        legacy_control=kwargs["legacy_control"],
    )
    rows = [
        {
            "operation_id": item,
            "parser_mode": "coverage" if "candidate" in item else "original-v1",
            "operation_input_sha256": "0" * 64,
            "request_body_sha256": "1" * 64,
        }
        for item in prepared.operation_ids
    ]
    selected = next(row for row in rows if row["operation_id"] == operation_id)
    selected["operation_input_sha256"] = sha(kwargs["operation_input_bytes"])
    selected["request_body_sha256"] = "f" * 64  # Deliberately differs from actual compiled request.
    map_bytes = canonical(
        {
            "schema": "coverage-selector-input-map/2-draft",
            "status": "draft-unadmitted",
            "stage_uuid": prepared.stage_uuid,
            "source_revision": prepared.source_revision,
            "original_registration_sha256": prepared.registration_sha256,
            "coverage_source_sha256": prepared.pins["coverage_source"],
            "production_rerank_source_sha256": prepared.pins["production_rerank_source"],
            "execution_source_sha256": "a" * 64,
            "legacy_control_source_sha256": "b" * 64,
            "current_service_source_sha256": "c" * 64,
            "acquisition_snapshot_index_sha256": "d" * 64,
            "acquisition_manifest_sha256": "e" * 64,
            "task_input_manifest_sha256": "f" * 64,
            "neutral_fixture_sha256": "1" * 64,
            "builder_source_sha256": "2" * 64,
            "operations": rows,
        }
    )
    kwargs["selector_input_map_bytes"] = map_bytes
    kwargs["expected_selector_input_map_sha256"] = sha(map_bytes)
    execution._bind_selector_input_map(prepared, map_bytes, sha(map_bytes))
    with pytest.raises(execution.JevExecutionError, match="selector-input-map-required-or-unexpected"):
        await execution.execute_selector_call(
            **{
                key: value
                for key, value in kwargs.items()
                if key not in {"selector_input_map_bytes", "expected_selector_input_map_sha256"}
            }
        )
    assert calls == []
    assert list(roots.lease.iterdir()) == []
    with pytest.raises(execution.JevExecutionError, match="selector-input-map-operation-mismatch"):
        await execution.execute_registered_selector_call(**kwargs)
    assert calls == []
    assert list(roots.lease.iterdir()) == []
    assert list(roots.archive.iterdir()) == []
    roots.close()


@pytest.mark.asyncio
async def test_reconstructed_v2_prepared_object_cannot_bypass_map_guard() -> None:
    pinned = replace(prepared_stage(), selector_input_map_required=True)
    reconstructed = replace(pinned)
    assert reconstructed is not pinned
    ledger = core.StudyRun(reconstructed)
    roots = PrivateRoots()
    calls = []
    kwargs = invoke_w0_kwargs(
        pinned,
        ledger,
        roots,
        reconstructed.operation_ids[0],
        httpx.MockTransport(
            lambda request: calls.append(request) or httpx.Response(200, content=b"{}", request=request)
        ),
    )
    kwargs["prepared"] = reconstructed
    with pytest.raises(execution.JevExecutionError, match="selector-input-map-required-or-unexpected"):
        await execution.execute_selector_call(**kwargs)
    assert calls == []
    assert list(roots.lease.iterdir()) == []
    assert list(roots.archive.iterdir()) == []
    roots.close()


@pytest.mark.asyncio
async def test_frozen_v1_generator_drift_refuses_before_claim_or_dispatch(monkeypatch) -> None:
    from slopsearx import rerank

    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    calls = []
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        prepared.operation_ids[0],
        httpx.MockTransport(
            lambda request: calls.append(request) or httpx.Response(200, content=b"{}", request=request)
        ),
    )
    monkeypatch.setattr(rerank, "LEVELS", tuple(rerank.LEVELS) + ("drift",))
    with pytest.raises(execution.JevExecutionError, match="frozen-v1-compiler-unavailable"):
        await execution.execute_selector_call(**kwargs)
    assert calls == []
    assert list(roots.lease.iterdir()) == []
    roots.close()


@pytest.mark.asyncio
async def test_actual_frozen_v1_generator_body_mismatch_refuses_before_dispatch(monkeypatch) -> None:
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    calls = []
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        prepared.operation_ids[0],
        httpx.MockTransport(
            lambda request: calls.append(request) or httpx.Response(200, content=b"{}", request=request)
        ),
    )

    async def drift(**_kwargs):
        return b"deliberately-drifted-frozen-generator-body"

    monkeypatch.setattr(execution, "_capture_frozen_v1_generated_request", drift)
    with pytest.raises(execution.JevExecutionError, match="original-v1-generator-body-mismatch"):
        await execution.execute_selector_call(**kwargs)
    assert calls == []
    assert list(roots.lease.iterdir()) == []
    roots.close()


@pytest.mark.asyncio
async def test_original_v1_native_fallback_retains_full_order_and_diagnostics() -> None:
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        operation_id,
        httpx.MockTransport(
            lambda request: httpx.Response(
                200,
                content=json.dumps(
                    {
                        "model": "jev-1.13.0",
                        "answers": {"c0": {"type": "score", "score": 1}},
                        "usage": {"input_tokens": 123, "output_tokens": 12},
                    },
                    separators=(",", ":"),
                ).encode(),
                request=request,
            )
        ),
    )
    result = await execution.execute_selector_call(**kwargs)
    assert result.status == "complete-invalid-response"
    assert result.native_status == "fallback"
    assert result.native_ordered_ids == ("c0", "c1", "c2", "c3")
    assert result.native_strict_json_compatible is False
    assert result.native_strict_json_reason == "candidate_id_set_mismatch"
    receipt_doc = json.loads((roots.result / f"{prepared.stage_uuid}.{operation_id}.result.json").read_bytes())
    assert receipt_doc["ordered_ids"] == ["c0", "c1", "c2", "c3"]
    assert receipt_doc["native_status"] == "fallback"
    assert receipt_doc["native_strict_json_reason"] == "candidate_id_set_mismatch"
    terminal = execution.close_stage(prepared=prepared, ledger=ledger, result_root=roots.result)
    assert terminal["status"] == "terminal-failure"
    roots.close()


@pytest.mark.asyncio
async def test_reflected_explicit_api_key_is_never_archived() -> None:
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    operation_id = prepared.operation_ids[0]
    key = "Synthetic-Key-Do-Not-Persist-9283"
    kwargs = invoke_w0_kwargs(
        prepared,
        ledger,
        roots,
        operation_id,
        httpx.MockTransport(
            lambda request: httpx.Response(
                502,
                content=f"upstream error reflected {key}".encode(),
                request=request,
            )
        ),
    )
    result = await execution.execute_selector_call(**kwargs)
    assert result.status == "credential-reflection-suppressed"
    assert result.terminal_reason == "credential-reflection-suppressed"
    assert result.response_bytes == 0
    assert result.archive_receipt_sha256 is not None
    archived = (roots.archive / prepared.stage_uuid / operation_id / "response.bin").read_bytes()
    receipt = json.loads((roots.archive / prepared.stage_uuid / operation_id / "receipt.json").read_bytes())
    assert archived == b""
    assert receipt["complete"] is False
    assert receipt["status"] == "credential-reflection-suppressed"
    all_private = b"".join(path.read_bytes() for path in roots.root.rglob("*") if path.is_file())
    assert key.encode() not in all_private
    terminal = execution.close_stage(prepared=prepared, ledger=ledger, result_root=roots.result)
    assert terminal["status"] == "terminal-failure"
    inventory = json.loads((roots.result / f"{prepared.stage_uuid}.terminal-inventory.json").read_bytes())
    assert inventory["operations"][0]["state"] == "partial-or-interrupted"
    roots.close()


@pytest.mark.asyncio
async def test_benign_credential_prefix_at_chunk_boundary_is_preserved() -> None:
    key = b"Synthetic-Key-Do-Not-Persist-9283"
    prefix = key[:9]
    chunks = (b"benign diagnostic: " + prefix, b"X was not a credential")
    body = b"".join(chunks)
    result, archived, receipt, all_private = await execute_chunked_error(chunks)

    assert result.status == "http-failure"
    assert receipt["status"] == "http-failure"
    assert archived == body
    assert key not in all_private


@pytest.mark.asyncio
async def test_full_credential_split_across_chunks_is_suppressed() -> None:
    key = b"Synthetic-Key-Do-Not-Persist-9283"
    result, archived, receipt, all_private = await execute_chunked_error(
        (b"reflected= " + key[:11], key[11:] + b" end")
    )

    assert result.status == "credential-reflection-suppressed"
    assert result.response_bytes == 0
    assert receipt["status"] == "credential-reflection-suppressed"
    assert archived == b""
    assert key[:9] not in all_private


@pytest.mark.asyncio
async def test_truncated_cap_suffix_matching_credential_prefix_is_suppressed() -> None:
    key = b"Synthetic-Key-Do-Not-Persist-9283"
    prefix = key[:9]
    first = b"x" * (execution.MAX_RESPONSE_BYTES - len(prefix))
    result, archived, receipt, all_private = await execute_chunked_error((first, prefix + b"tail"))

    assert result.status == "credential-reflection-suppressed"
    assert result.response_bytes == 0
    assert receipt["status"] == "credential-reflection-suppressed"
    assert archived == b""
    assert prefix not in all_private


@pytest.mark.asyncio
async def test_interrupted_partial_credential_prefix_is_suppressed() -> None:
    key = b"Synthetic-Key-Do-Not-Persist-9283"
    result, archived, receipt, all_private = await execute_chunked_error(
        (b"upstream error: " + key[:9],), error=httpx.ReadError("synthetic interruption")
    )

    assert result.status == "credential-reflection-suppressed"
    assert receipt["status"] == "credential-reflection-suppressed"
    assert archived == b""
    assert key[:9] not in all_private


@pytest.mark.asyncio
async def test_reused_operation_claim_blocks_second_transport_attempt() -> None:
    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    calls = 0

    async def transport(request: httpx.Request) -> httpx.Response:
        nonlocal calls
        calls += 1
        from tests.test_coverage_legacy_control import _response

        return httpx.Response(200, content=_response({f"c{i}": 4 for i in range(4)}), request=request)

    kwargs = invoke_w0_kwargs(prepared, ledger, roots, prepared.operation_ids[0], httpx.MockTransport(transport))
    first = await execution.execute_selector_call(**kwargs)
    assert first.archive_receipt_sha256
    with pytest.raises(execution.JevExecutionError, match="one-shot-artifact-already-exists"):
        await execution.execute_selector_call(**kwargs)
    assert calls == 1
    roots.close()


@pytest.mark.asyncio
async def test_phase_deadline_archives_partial_and_stops_without_retry(monkeypatch) -> None:
    from tests.test_coverage_legacy_control import _response

    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    monkeypatch.setattr(execution, "SELECTOR_PHASE_SECONDS", 0.02)
    # Keep request preparation outside the simulated elapsed interval. Hosted
    # runners with coverage can spend the entire short test deadline compiling
    # the frozen control before transport is reached.
    elapsed = [0.0]
    monkeypatch.setattr(execution, "time", SimpleNamespace(monotonic=lambda: elapsed[0]))
    calls = 0

    async def slow(request: httpx.Request) -> httpx.Response:
        nonlocal calls
        calls += 1
        elapsed[0] = 0.03
        await asyncio.sleep(0.1)
        return httpx.Response(200, content=_response({f"c{i}": 4 for i in range(4)}), request=request)

    result = await execution.execute_selector_call(
        **invoke_w0_kwargs(prepared, ledger, roots, prepared.operation_ids[0], httpx.MockTransport(slow))
    )
    assert result.terminal_reason == "selector-phase-deadline-exceeded"
    assert calls == 1
    assert result.archive_receipt_sha256
    terminal = execution.close_stage(prepared=prepared, ledger=ledger, result_root=roots.result)
    assert terminal["status"] == "terminal-failure"
    roots.close()


@pytest.mark.asyncio
async def test_result_receipt_fsync_deadline_writes_terminal_correction(monkeypatch) -> None:
    from tests.test_coverage_legacy_control import _response

    prepared = prepared_stage()
    ledger = core.StudyRun(prepared)
    roots = PrivateRoots()
    monkeypatch.setattr(execution, "SELECTOR_PHASE_SECONDS", 0.02)
    original_write = execution._write_exclusive

    def delayed_result_write(root: Path, name: str, body: bytes) -> str:
        digest = original_write(root, name, body)
        if name.endswith(".result.json"):
            time.sleep(0.04)
        return digest

    monkeypatch.setattr(execution, "_write_exclusive", delayed_result_write)
    result = await execution.execute_selector_call(
        **invoke_w0_kwargs(
            prepared,
            ledger,
            roots,
            prepared.operation_ids[0],
            httpx.MockTransport(
                lambda request: httpx.Response(
                    200,
                    content=_response({f"c{i}": 4 for i in range(4)}),
                    request=request,
                )
            ),
        )
    )
    assert result.status == "phase-deadline-exceeded"
    assert result.terminal_reason == "selector-phase-deadline-exceeded"
    provisional = json.loads(
        (roots.result / f"{prepared.stage_uuid}.{prepared.operation_ids[0]}.result.json").read_bytes()
    )
    assert provisional["provisional"] is True
    assert provisional["authority"] == "provisional-only-terminal-inventory-controls-acceptance"
    correction = json.loads(
        (roots.result / f"{prepared.stage_uuid}.{prepared.operation_ids[0]}.correction.json").read_bytes()
    )
    assert correction["result_receipt_sha256"] == result.result_receipt_sha256
    assert correction["status"] == "phase-deadline-exceeded"
    assert correction["acceptance_authority"] == "terminal-inventory-only"
    terminal = execution.close_stage(prepared=prepared, ledger=ledger, result_root=roots.result)
    assert terminal["status"] == "terminal-failure"
    inventory = json.loads((roots.result / f"{prepared.stage_uuid}.terminal-inventory.json").read_bytes())
    assert inventory["operations"][0]["state"] == "partial-or-interrupted"
    roots.close()


@pytest.mark.asyncio
async def test_exact_original_v1_replay_path_uses_frozen_helper() -> None:
    from scripts.coverage_legacy_control import FROZEN_V1_SOURCE_SHA256
    from tests.test_coverage_legacy_control import _expected_request_sha, _pool, _response, _service

    root = Path(__file__).resolve().parents[1]
    frozen = (root / "docs/experiments/evidence/coverage-first-study/w0-rerank-v1.py.txt").read_bytes()
    assert sha(frozen) == FROZEN_V1_SOURCE_SHA256
    query = "synthetic offline W0 replay"
    pool = _pool(4)
    expected_request = _expected_request_sha(query, pool)
    prepared = prepared_stage()
    operation_id = prepared.operation_ids[0]
    operation_input = w0_input(query, pool)
    legacy_control = {
        "service": _service(),
        "query": query,
        "canonical_pool": pool,
        "frozen_v1_source_bytes": frozen,
        "current_service_source_bytes": (root / "slopsearx/service.py").read_bytes(),
    }
    built_request, _compiled = execution.build_selector_request(
        operation_id=operation_id,
        operation_input_bytes=operation_input,
        legacy_control=legacy_control,
    )
    assert sha(built_request) == expected_request
    permit, permit_sha = permit_for(prepared, operation_id, operation_input, built_request, parser_mode="original-v1")
    response = _response({f"c{i}": 4 for i in range(4)})
    bindings = {
        "stage_uuid": prepared.stage_uuid,
        "operation_id": operation_id,
        "request_body_sha256": expected_request,
        "source_revision": prepared.source_revision,
    }
    with tempfile.TemporaryDirectory(prefix="coverage-v1-replay-") as temp:
        archive_root = Path(temp)
        archive_root.chmod(0o700)
        archived = receipts.archive_response(
            archive_root,
            bindings=bindings,
            complete=True,
            status="complete",
            http_status=200,
            response_body=response,
        )
        result, status, receipt = await execution.replay_original_v1_response(
            archive_root=archive_root,
            prepared=prepared,
            operation_input_bytes=operation_input,
            permit_bytes=permit,
            expected_permit_sha256=permit_sha,
            operation_id=operation_id,
            bindings=bindings,
            receipt_sha256=archived["receipt_sha256"],
            service=_service(),
            query=query,
            canonical_pool=pool,
            frozen_v1_source_bytes=frozen,
            current_service_source_bytes=(root / "slopsearx/service.py").read_bytes(),
            expected_v1_request_sha256=expected_request,
        )
    assert status == "applied"
    assert len(result) == len(pool)
    assert receipt.usage_state == "known"
