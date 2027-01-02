"""Compare the shipped offline preview with the migration oracle in isolated CI."""

import hashlib
import json
import subprocess
import sys
from pathlib import Path

from scripts import coverage_native_host_dispatch as legacy


def digest(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def run(binary: Path, packet: Path, sha256: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(
        [str(binary), "preview-provider-schema", "--packet", str(packet), "--packet-sha256", sha256],
        env={},
        capture_output=True,
        timeout=10,
        check=False,
    )


def compare(binary: Path, packet: Path) -> dict[str, object]:
    raw = packet.read_bytes()
    schema = legacy._packet_output_schema(raw)
    expected = legacy._provider_output_schema(schema)
    result = run(binary, packet, digest(raw))
    assert result.returncode == 0, result.stderr.decode()
    assert json.loads(result.stdout) == {
        "schema": "slopsearx-o08-provider-schema-preview/1",
        "profile": "structured-outputs-frozen-grader/1",
        "packet_sha256": digest(raw),
        "output_schema_sha256": digest(legacy._canonical(schema)),
        "projected_schema_sha256": digest(legacy._canonical(expected)),
        "projected_schema": expected,
    }
    return {"packet_sha256": digest(raw), "projection_sha256": digest(legacy._canonical(expected))}


def fixture(root: Path, name: str, schema: dict[str, object]) -> Path:
    path = root / f"{name}.json"
    path.write_bytes(legacy._canonical({"output_schema": schema}))
    path.chmod(0o600)
    return path


def closed(properties: dict[str, object]) -> dict[str, object]:
    return {
        "type": "object",
        "properties": properties,
        "required": list(properties),
        "additionalProperties": False,
    }


def main(binary: Path, packets: Path, root: Path) -> None:
    frozen = {path.stem: compare(binary, path) for path in sorted(packets.glob("*.json"))}
    assert {"card", "source", "answer"} <= frozen.keys(), frozen
    bounded_map = {
        "type": "object",
        "propertyNames": {"enum": ["z", "a"]},
        "additionalProperties": {"items": {"const": "x"}, "type": "array", "uniqueItems": True},
    }
    reachable = closed({"map": bounded_map, "reference": {"$ref": "#/$defs/in~1use"}})
    reachable["$defs"] = {
        "in/use": {"enum": ["c", "d"]},
        "unused": {"type": "object", "patternProperties": {"^.*$": {"type": "string"}}},
    }
    projected = compare(binary, fixture(root, "bounded-and-pruned", reachable))
    nested = closed({"leaf": {"type": "string"}})
    for _ in range(10):
        nested = closed({"nested": nested})
    refused = {
        "optional": {**closed({"a": {"type": "string"}}), "required": []},
        "open": {**closed({"a": {"type": "string"}}), "additionalProperties": True},
        "external": closed({"a": {"$ref": "https://example.invalid/schema"}}),
        "missing-ref": closed({"a": {"$ref": "#/$defs/missing"}}),
        "oversized-enum": closed({"a": {"enum": list(range(1_001))}}),
        "oversized-map": closed({"a": {**bounded_map, "propertyNames": {"enum": list("abcdefg")}}}),
        "nested": nested,
        "invalid-keyword-type": closed({"a": {"type": "string", "maxLength": "100"}}),
    }
    for name, schema in refused.items():
        path = fixture(root, name, schema)
        raw = path.read_bytes()
        try:
            legacy._provider_output_schema(legacy._packet_output_schema(raw))
        except legacy.NativeHostError:
            pass
        else:
            raise AssertionError(f"migration oracle accepted {name}")
        result = run(binary, path, digest(raw))
        assert result.returncode != 0 and result.stderr and not result.stdout, (name, result)

    wrong_pin = run(binary, packets / "answer.json", "0" * 64)
    assert wrong_pin.returncode != 0 and b"digest mismatch" in wrong_pin.stderr and not wrong_pin.stdout
    proof = {"frozen": frozen, "bounded-and-pruned": projected, "refused": sorted(refused), "invalid_pin": True}
    (root / "provider-schema-parity.json").write_bytes(legacy._canonical(proof))
    print("O08_PROVIDER_SCHEMA_PARITY_COMPLETE")


if __name__ == "__main__":
    main(*(Path(argument) for argument in sys.argv[1:]))
