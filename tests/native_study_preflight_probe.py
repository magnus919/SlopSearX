"""Differential, offline probe for the native preflight CLI. Run with --binary PATH.

The Python implementation produces the seals and expected decisions independently.
Use --write-fixture PATH to refresh the deterministic Rust integration fixture.
"""

import argparse
import base64
import copy
import dataclasses
import json
import os
import runpy
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
fixture = runpy.run_path(str(ROOT / "tests/test_coverage_study_core.py"))
core = fixture["core"]
canonical = fixture["canonical"]
digest = fixture["digest"]
make_fixture = fixture["make_fixture"]
reseal = fixture["reseal_fixture"]


def b64(raw):
    return base64.b64encode(raw).decode("ascii")


def envelope(args):
    out = {}
    for key, value in args.items():
        if key == "materials":
            out["materials_base64"] = {name: b64(raw) for name, raw in value.items()}
        elif key.endswith("_bytes"):
            out[key.removesuffix("_bytes") + "_base64"] = b64(value) if value is not None else None
        else:
            out[key] = value
    return out


def reseal_registration(args, **updates):
    doc = json.loads(args["registration_bytes"])
    doc.update(updates)
    raw = canonical(doc)
    args.update(registration_bytes=raw, expected_registration_sha256=digest(raw))


def cases():
    args, materials, _, _ = make_fixture()
    yield "development", args
    skips = ("production-arity-lt-2", None, "production-sensitive-query", "production-too-long", None)
    args, *_ = make_fixture(navigation_skips=skips)
    yield "skips", args
    for schema, status in (
        ("coverage-selector-input-map/2-draft", None),
        ("coverage-selector-input-map/2-registered", "registered"),
        ("unsupported/99", None),
        ("coverage-selector-input-map/2-registered", "draft"),
    ):
        args, materials, _, _ = make_fixture()
        materials["protocol"] = canonical({"selector_input_map_schema": schema, "selector_input_map_status": status})
        reseal(args, materials)
        yield "protocol-" + schema + "-" + str(status), args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["task_input_manifest"])
    doc["research_tasks"][0]["compiled_request_sha256"] = "0" * 64
    materials["task_input_manifest"] = canonical(doc)
    reseal(args, materials)
    yield "resealed-request", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["task_input_manifest"])
    doc["navigation_tasks"][0]["w0_order"] = ["other-1", "other-1"]
    materials["task_input_manifest"] = canonical(doc)
    reseal(args, materials)
    yield "resealed-navigation", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["capture_plan"])
    doc["health_calls"] = True
    materials["capture_plan"] = canonical(doc)
    args["capture_plan_bytes"] = materials["capture_plan"]
    reseal(args, materials)
    yield "resealed-health", args
    args, materials, _, _ = make_fixture()
    doc = json.loads(materials["acquisition_plan"])
    doc["tasks"][0]["engine_calls"]["wikipedia"] = 3
    materials["acquisition_plan"] = canonical(doc)
    args["acquisition_plan_bytes"] = materials["acquisition_plan"]
    reseal(args, materials)
    yield "resealed-acquisition", args
    args, materials, _, _ = make_fixture()
    materials["task_input_manifest"] += b"\n"
    reseal(args, materials)
    yield "noncanonical-manifest", args
    args, materials, _, _ = make_fixture()
    materials["coverage_source"] += b"changed"
    yield "unsealed-source", args
    args, *_ = make_fixture()
    reseal_registration(args, operation_ids=[])
    yield "operation-inventory", args
    args, *_ = make_fixture()
    args["forbidden_stage_uuids"] = (args["expected_stage_uuid"],)
    yield "reused-stage", args
    # Version 2 uses an independently supplied source pin map and companion.
    args, materials, _, _ = make_fixture(stage_kind="confirmation")
    companion = b"independent companion"
    source_pins = {"example": "b" * 64}
    closure = json.loads(materials["qualified_source_closure"])
    closure.update(schema="coverage-study-qualified-source-closure/2", source_pins=source_pins)
    closure["material_pins"]["band_companion"] = digest(companion)
    materials["qualified_source_closure"] = canonical(closure)
    reseal(args, materials, stage_kind="confirmation")
    reseal_registration(args, band_companion_sha256=digest(companion))
    receipt = canonical(
        {
            "schema": core.DEVELOPMENT_RECEIPT_SCHEMA,
            "stage_uuid": fixture["DEV_STAGE"],
            "stage_kind": "development",
            "status": "passed",
            "protocol_sha256": digest(materials["protocol"]),
            "source_revision": fixture["SOURCE_REVISION"],
            "source_closure_sha256": digest(materials["qualified_source_closure"]),
            "result_sha256": "e" * 64,
        }
    )
    args.update(
        band_companion_bytes=companion,
        expected_band_companion_sha256=digest(companion),
        expected_source_pins=source_pins,
        development_receipt_bytes=receipt,
        expected_development_receipt_sha256=digest(receipt),
        expected_development_stage_uuid=fixture["DEV_STAGE"],
    )
    yield "confirmation-v2", args
    bad = copy.deepcopy(args)
    receipt_doc = json.loads(receipt)
    receipt_doc["status"] = "failed"
    bad["development_receipt_bytes"] = canonical(receipt_doc)
    bad["expected_development_receipt_sha256"] = digest(bad["development_receipt_bytes"])
    yield "resealed-failed-development", bad
    bad = copy.deepcopy(args)
    bad["expected_source_pins"] = {"example": "c" * 64}
    yield "source-code-pin-drift", bad


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--write-fixture", type=Path)
    opts = parser.parse_args()
    if opts.write_fixture:
        args, *_ = make_fixture()
        opts.write_fixture.write_bytes(canonical(envelope(args)) + b"\n")
    if opts.binary:
        root = os.environ["SLOPSEARX_TEST_TEMP_ROOT"]
        for name, args in cases():
            try:
                expected = dataclasses.asdict(core.preflight_stage(**args))
                expected = json.loads(json.dumps(expected))
            except core.StudyError:
                expected = None
            raw = canonical(envelope(args))
            with tempfile.NamedTemporaryFile(dir=root) as handle:
                handle.write(raw)
                handle.flush()
                result = subprocess.run(
                    [str(opts.binary), "preflight-study", handle.name, digest(raw)], capture_output=True, check=False
                )
            if expected is None:
                assert result.returncode != 0, (name, result.stdout)
            else:
                assert result.returncode == 0, (name, result.stderr)
                assert json.loads(result.stdout) == expected, name
            print(name, "accepted" if expected else "refused", flush=True)


if __name__ == "__main__":
    main()
