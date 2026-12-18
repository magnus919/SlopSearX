"""Authenticate a component bundle before allowing Docker to load its archive."""

import hashlib
import json
import re
import sys
import tarfile
from pathlib import Path

MAX_METADATA_BYTES = 1024 * 1024
MAX_ARCHIVE_MEMBERS = 4096
SHA256 = re.compile(r"sha256:[0-9a-f]{64}")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique_keys(items):
    result = dict(items)
    require(len(result) == len(items), "duplicate JSON key")
    return result


def decode(raw):
    return json.loads(raw, object_pairs_hook=unique_keys)


def digest(raw):
    return "sha256:" + hashlib.sha256(raw).hexdigest()


def receipt(path):
    with path.open("rb") as file:
        raw = file.read(MAX_METADATA_BYTES + 1)
    require(len(raw) <= MAX_METADATA_BYTES, "bundle receipt is too large")
    return decode(raw), digest(raw)


def archive_identity(path, reference, image, arch, revision, version):
    with tarfile.open(path, "r:gz") as archive:
        members = {}
        for member in archive:
            name = member.name
            require(
                len(members) < MAX_ARCHIVE_MEMBERS
                and name not in members
                and not name.startswith("/")
                and ".." not in name.split("/"),
                "ambiguous, unsafe, or oversized image archive inventory",
            )
            members[name] = member

        def metadata(name, expected=None):
            member = members[name]
            require(
                member.isfile() and 0 < member.size <= MAX_METADATA_BYTES,
                "invalid image archive metadata member",
            )
            with archive.extractfile(member) as file:
                raw = file.read(MAX_METADATA_BYTES + 1)
            if expected is not None:
                require(digest(raw) == expected, "image archive metadata digest differs")
            return decode(raw)

        images = metadata("manifest.json")
        require(
            isinstance(images, list) and len(images) == 1 and images[0]["RepoTags"] == [reference],
            "image archive must carry exactly the qualified reference",
        )
        config_name = images[0]["Config"]
        image_hex = image.removeprefix("sha256:")
        require(
            config_name in (image_hex + ".json", "blobs/sha256/" + image_hex),
            "image archive selects an unexpected image config",
        )
        config = metadata(config_name, image)
        labels = config["config"]["Labels"]
        require(
            config["os"] == "linux"
            and config["architecture"] == arch
            and labels["org.opencontainers.image.revision"] == revision
            and labels["org.opencontainers.image.version"] == version,
            "image archive config platform or release labels differ",
        )
        # Current Docker saves can contain both compatibility and OCI metadata.
        # Both selectors must lead to the same single image config.
        if "index.json" in members:
            index = metadata("index.json")
            manifests = index["manifests"]
            require(index["schemaVersion"] == 2 and len(manifests) == 1, "image archive OCI index is ambiguous")
            selected = manifests[0]["digest"]
            require(SHA256.fullmatch(selected), "invalid OCI manifest digest")
            manifest = metadata("blobs/sha256/" + selected.removeprefix("sha256:"), selected)
            require(
                manifest["schemaVersion"] == 2 and manifest["config"]["digest"] == image,
                "image archive OCI index selects a different image config",
            )


def verify(directory, service, arch, revision, version, mode):
    require(mode in ("native", "fixture"), "invalid image qualification mode")
    name = "ssx-" + service
    reference = name + ":" + revision
    bundle, _ = receipt(directory / "bundle.json")
    source, source_digest = receipt(directory / "source.json")
    image = bundle["image_id"]
    require(
        SHA256.fullmatch(image)
        and bundle["source_sha"] == revision
        and source["source_sha"] == revision
        and bundle["reference"] == reference
        and source["image_id"] == image
        and bundle["platform"] == "linux/" + arch
        and source["architecture"] == arch
        and "sha256:" + bundle["source_receipt_sha256"] == source_digest,
        "bundle or source receipt identity differs",
    )
    output = name + " " + version if mode == "native" else ""
    require(
        bundle["version"] == version and bundle["qualification"] == {"mode": mode, "version_output": output},
        "bundle release version or binary qualification differs",
    )
    archive = directory / "image.tar.gz"
    with archive.open("rb") as file:
        archive_hash = "sha256:" + hashlib.file_digest(file, "sha256").hexdigest()
    require("sha256:" + bundle["archive_sha256"] == archive_hash, "image archive digest differs")
    archive_identity(archive, reference, image, arch, revision, version)
    return image, archive_hash


if __name__ == "__main__":
    try:
        directory, *args = sys.argv[1:]
        print(*verify(Path(directory), *args))
    except (KeyError, OSError, TypeError, ValueError, tarfile.TarError) as error:
        sys.exit(f"Qualified image bundle rejected: {error}")
