#!/usr/bin/env python3
"""Verify native Buildx exports and assemble the exact two tested OCI manifests."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

INDEX = "application/vnd.oci.image.index.v1+json"
MANIFEST = "application/vnd.oci.image.manifest.v1+json"
CONFIG = "application/vnd.oci.image.config.v1+json"
MACHINES = {"amd64": "x86_64", "arm64": "aarch64"}


@dataclass(frozen=True)
class VerifiedImage:
    descriptor: dict
    config_digest: str
    diff_ids: list[str]
    files: list[Path]


def require(ok: bool, message: str) -> None:
    if not ok:
        raise ValueError(message)


def blob(layout: Path, descriptor: dict) -> Path:
    digest = descriptor["digest"]
    require(bool(re.fullmatch(r"sha256:[0-9a-f]{64}", digest)), "invalid OCI digest")
    path = layout / "blobs" / "sha256" / digest[7:]
    require(path.is_file() and not path.is_symlink(), f"missing regular blob {digest}")
    require(path.stat().st_size == descriptor["size"], f"size mismatch for {digest}")
    with path.open("rb") as stream:
        actual = hashlib.file_digest(stream, "sha256").hexdigest()
    require(actual == digest[7:], f"digest mismatch for {digest}")
    return path


def verify_image(layout: Path, arch: str, expected: str, version: str, commit: str) -> VerifiedImage:
    """Follow the manifest digest from the native job down to every config and layer."""
    index = json.loads((layout / "index.json").read_bytes())
    require(index["schemaVersion"] == 2 and index["mediaType"] == INDEX, "invalid image index")
    require(len(index["manifests"]) == 1, f"expected exactly one linux/{arch} manifest")
    desc = index["manifests"][0]
    require(desc["digest"] == expected, f"unexpected linux/{arch} manifest digest")
    require(desc["mediaType"] == MANIFEST, "expected an OCI image manifest")
    target = {"os": "linux", "architecture": arch}
    allowed = [target]
    if arch == "arm64":
        allowed.append({**target, "variant": "v8"})
    require(desc["platform"] in allowed, f"expected linux/{arch} in the index")

    manifest_path = blob(layout, desc)
    manifest = json.loads(manifest_path.read_bytes())
    require(manifest["schemaVersion"] == 2 and manifest["mediaType"] == MANIFEST, "invalid manifest")
    require(manifest["config"]["mediaType"] == CONFIG, "expected an OCI image config")
    config_path = blob(layout, manifest["config"])
    config = json.loads(config_path.read_bytes())
    require((config["os"], config["architecture"]) == ("linux", arch), f"expected linux/{arch} config")
    labels = config["config"]["Labels"]
    require(labels["org.opencontainers.image.version"] == version, "wrong release version")
    require(labels["org.opencontainers.image.revision"] == commit, "wrong release commit")
    layers = manifest["layers"]
    diff_ids = config["rootfs"]["diff_ids"]
    require(bool(layers) and len(layers) == len(diff_ids), "invalid layer count")
    files = [manifest_path, config_path, *(blob(layout, layer) for layer in layers)]
    # Drop the local test tag and other Buildx export annotations.
    child = {key: desc[key] for key in ("mediaType", "digest", "size", "platform")}
    return VerifiedImage(child, manifest["config"]["digest"], diff_ids, files)


def verify_native(layout: Path, arch: str, digest: str, image: str, version: str, commit: str) -> None:
    require(platform.machine() == MACHINES[arch], f"expected a native {arch} runner")
    verified = verify_image(layout, arch, digest, version, commit)
    loaded = json.loads(subprocess.check_output(["docker", "image", "inspect", image]))[0]
    # Classic Docker reports the config ID. The containerd store can report the manifest ID.
    require(loaded["Id"] in (digest, verified.config_digest), "Docker loaded a different image")
    require((loaded["Os"], loaded["Architecture"]) == ("linux", arch), "wrong Docker platform")
    require(loaded["RootFS"]["Layers"] == verified.diff_ids, "wrong Docker layers")


def assemble(images: Path, output: Path, digests: dict[str, str], version: str, commit: str) -> str:
    """Make a named OCI index without converting, rebuilding or retagging any child."""
    blobs = output / "blobs" / "sha256"
    blobs.mkdir(parents=True)
    children = []
    for arch in MACHINES:
        verified = verify_image(images / f"docker-image-{arch}", arch, digests[arch], version, commit)
        children.append(verified.descriptor)
        for path in verified.files:
            if not (blobs / path.name).exists():
                shutil.copyfile(path, blobs / path.name)

    index = {"schemaVersion": 2, "mediaType": INDEX, "manifests": children}
    payload = json.dumps(index, separators=(",", ":"), sort_keys=True).encode()
    digest = hashlib.sha256(payload).hexdigest()
    (blobs / digest).write_bytes(payload)
    # The OCI layout's index.json is a catalog. Only the nested index is published and attested.
    ref = {
        "mediaType": INDEX,
        "size": len(payload),
        "digest": f"sha256:{digest}",
        "annotations": {"org.opencontainers.image.ref.name": "release"},
    }
    (output / "index.json").write_text(json.dumps({**index, "manifests": [ref]}))
    (output / "oci-layout").write_text('{"imageLayoutVersion":"1.0.0"}')
    return ref["digest"]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    native = commands.add_parser("native")
    native.add_argument("layout", type=Path)
    native.add_argument("arch", choices=MACHINES)
    native.add_argument("digest")
    native.add_argument("image")
    merge = commands.add_parser("assemble")
    merge.add_argument("images", type=Path)
    merge.add_argument("output", type=Path)
    args = parser.parse_args()
    version, commit = os.environ["RELEASE_VERSION"], os.environ["RELEASE_COMMIT"]
    if args.command == "native":
        verify_native(args.layout, args.arch, args.digest, args.image, version, commit)
    else:
        digests = {arch: os.environ[f"{arch.upper()}_DIGEST"] for arch in MACHINES}
        print(assemble(args.images, args.output, digests, version, commit))


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"docker-release: {error}")
