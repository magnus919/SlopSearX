"""Exercise the promotion preflight without Docker or network access."""

import io
import json
import runpy
import tarfile
import tempfile
import unittest
from pathlib import Path

validator = runpy.run_path(str(Path(__file__).resolve().parents[1] / "rust-o04-verify-image-bundle.py"))
verify = validator["verify"]
digest = validator["digest"]
REVISION = "a" * 40
VERSION = "2.7.1"
REFERENCE = "ssx-worker:" + REVISION


def encode(value):
    return json.dumps(value, sort_keys=True).encode()


class ImageBundleControls(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name)

    def write_bundle(
        self,
        *,
        mode="native",
        reported=VERSION,
        tag=REFERENCE,
        label=VERSION,
        legacy=False,
        duplicate=False,
        alternate_index=False,
    ):
        archive_path = self.root / "image.tar.gz"
        config = encode(
            {
                "os": "linux",
                "architecture": "amd64",
                "config": {
                    "Labels": {
                        "org.opencontainers.image.version": label,
                        "org.opencontainers.image.revision": REVISION,
                    }
                },
            }
        )
        image = digest(config)
        config_name = image.removeprefix("sha256:") + ".json" if legacy else image.replace(":", "/")
        if not legacy:
            config_name = "blobs/" + config_name
        compatibility = encode([{"RepoTags": [tag], "Config": config_name, "Layers": ["layer.tar"]}])
        members = [(config_name, config), ("manifest.json", compatibility), ("layer.tar", b"synthetic layer")]
        if not legacy:
            selected = "sha256:" + "0" * 64 if alternate_index else image
            manifest = encode({"schemaVersion": 2, "config": {"digest": selected}})
            manifest_digest = digest(manifest)
            members += [
                ("blobs/" + manifest_digest.replace(":", "/"), manifest),
                ("index.json", encode({"schemaVersion": 2, "manifests": [{"digest": manifest_digest}]})),
            ]
        if duplicate:
            members.append(("manifest.json", b""))
        with tarfile.open(archive_path, "w:gz") as archive:
            for name, raw in members:
                info = tarfile.TarInfo(name)
                info.size = len(raw)
                archive.addfile(info, io.BytesIO(raw))

        source = encode({"source_sha": REVISION, "architecture": "amd64", "image_id": image})
        (self.root / "source.json").write_bytes(source)
        bundle = {
            "source_sha": REVISION,
            "reference": REFERENCE,
            "image_id": image,
            "platform": "linux/amd64",
            "version": VERSION,
            "archive_sha256": digest(archive_path.read_bytes()).removeprefix("sha256:"),
            "source_receipt_sha256": digest(source).removeprefix("sha256:"),
            "qualification": {
                "mode": mode,
                "version_output": "ssx-worker " + reported if mode == "native" else "",
            },
        }
        (self.root / "bundle.json").write_bytes(encode(bundle))
        return image

    def verify(self, mode="native"):
        return verify(self.root, "worker", "amd64", REVISION, VERSION, mode)

    def test_both_single_image_formats_require_exact_identity(self):
        for legacy in (True, False):
            with self.subTest(legacy=legacy):
                image = self.write_bundle(legacy=legacy)
                actual, _ = self.verify()
                self.assertEqual(actual, image)

    def test_fixture_receipts_cannot_qualify_native_binaries(self):
        image = self.write_bundle(mode="fixture")
        self.assertEqual(self.verify(mode="fixture")[0], image)
        with self.assertRaisesRegex(ValueError, "binary qualification differs"):
            self.verify()

    def test_binary_version_mismatch(self):
        self.write_bundle(reported="2.7.0")
        with self.assertRaisesRegex(ValueError, "binary qualification differs"):
            self.verify()

    def test_serialized_image_substitutions_with_fresh_digests(self):
        for change, reason in (
            ({"tag": "ssx-worker:incorrect"}, "qualified reference"),
            ({"label": "2.7.0"}, "release labels differ"),
            ({"duplicate": True}, "archive inventory"),
            ({"alternate_index": True}, "different image config"),
        ):
            with self.subTest(change=change):
                self.write_bundle(**change)
                with self.assertRaisesRegex(ValueError, reason):
                    self.verify()

    def test_changed_archive_and_receipt_hashes(self):
        for artifact, reason in (
            ("source.json", "source receipt identity differs"),
            ("image.tar.gz", "image archive digest differs"),
        ):
            with self.subTest(artifact=artifact):
                self.write_bundle()
                with (self.root / artifact).open("ab") as file:
                    file.write(b"\n")
                with self.assertRaisesRegex(ValueError, reason):
                    self.verify()


if __name__ == "__main__":
    unittest.main()
