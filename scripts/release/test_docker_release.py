"""Exercise the Docker release gates without a daemon, registry or credentials."""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import docker_release as release

COMMIT = "a" * 40
VERSION = "1.2.3"
OTHER = "sha256:" + "f" * 64


def put_blob(layout: Path, media: str, content: bytes) -> dict:
    digest = hashlib.sha256(content).hexdigest()
    (layout / "blobs" / "sha256" / digest).write_bytes(content)
    return {"digest": f"sha256:{digest}", "size": len(content), "mediaType": media}


def make_image(layout: Path, arch: str, *, config_arch: str | None = None) -> str:
    (layout / "blobs" / "sha256").mkdir(parents=True, exist_ok=True)
    layer = put_blob(layout, "application/vnd.oci.image.layer.v1.tar", b"test layer")
    config = {
        "architecture": config_arch or arch,
        "os": "linux",
        "config": {"Labels": {
            "org.opencontainers.image.version": VERSION,
            "org.opencontainers.image.revision": COMMIT,
        }},
        "rootfs": {"diff_ids": [layer["digest"]]},
    }
    manifest = {
        "schemaVersion": 2,
        "mediaType": release.MANIFEST,
        "config": put_blob(layout, release.CONFIG, json.dumps(config).encode()),
        "layers": [layer],
    }
    desc = put_blob(layout, release.MANIFEST, json.dumps(manifest).encode())
    desc["platform"] = {"os": "linux", "architecture": arch}
    desc["annotations"] = {"org.opencontainers.image.ref.name": "local-test"}
    index = {"schemaVersion": 2, "mediaType": release.INDEX, "manifests": [desc]}
    (layout / "index.json").write_text(json.dumps(index))
    return desc["digest"]


class DockerReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.layout = self.root / "release"
        self.amd64 = self.root / "docker-image-amd64"
        self.arm64 = self.root / "docker-image-arm64"
        self.digests = {
            "amd64": make_image(self.amd64, "amd64"),
            "arm64": make_image(self.arm64, "arm64"),
        }

    def assemble(self):
        return release.assemble(self.root, self.layout, self.digests, VERSION, COMMIT)

    def test_exact_platforms_and_manifest_bytes(self):
        digest = self.assemble()
        catalog = json.loads((self.layout / "index.json").read_text())
        ref, = catalog["manifests"]
        self.assertEqual(ref["digest"], digest)
        raw = release.blob(self.layout, ref).read_bytes()
        self.assertEqual("sha256:" + hashlib.sha256(raw).hexdigest(), digest)
        manifests = json.loads(raw)["manifests"]
        self.assertEqual([m["platform"] for m in manifests], [
            {"os": "linux", "architecture": "amd64"},
            {"os": "linux", "architecture": "arm64"},
        ])
        for desc, (arch, expected) in zip(manifests, self.digests.items(), strict=True):
            self.assertEqual(desc["digest"], expected)
            self.assertNotIn("annotations", desc)
            original = self.root / f"docker-image-{arch}"
            for file in (original / "blobs" / "sha256").iterdir():
                self.assertEqual(file.read_bytes(), (self.layout / "blobs" / "sha256" / file.name).read_bytes())

    def test_rejects_untested_digest(self):
        self.digests["arm64"] = OTHER
        with self.assertRaisesRegex(ValueError, "manifest digest"):
            self.assemble()

    def test_rejects_duplicate_platform_even_with_matching_digest(self):
        self.digests["arm64"] = make_image(self.arm64, "amd64")
        with self.assertRaisesRegex(ValueError, "linux/arm64 in the index"):
            self.assemble()

    def test_rejects_mislabeled_config(self):
        self.digests["arm64"] = make_image(self.arm64, "arm64", config_arch="amd64")
        with self.assertRaisesRegex(ValueError, "linux/arm64 config"):
            self.assemble()

    def test_rejects_extra_manifest(self):
        path = self.amd64 / "index.json"
        index = json.loads(path.read_text())
        index["manifests"] *= 2
        path.write_text(json.dumps(index))
        with self.assertRaisesRegex(ValueError, "exactly one"):
            self.assemble()

    def test_rejects_wrong_release_labels(self):
        for version, commit in [("1.2.4", COMMIT), (VERSION, "b" * 40)]:
            with self.assertRaisesRegex(ValueError, "wrong release"):
                release.verify_image(self.amd64, "amd64", self.digests["amd64"], version, commit)

    def test_rejects_tampered_layer_even_when_shared_with_first_image(self):
        layer = self.arm64 / "blobs" / "sha256" / hashlib.sha256(b"test layer").hexdigest()
        layer.write_bytes(b"fake layer")
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            self.assemble()

    @patch("docker_release.platform.machine", return_value="x86_64")
    @patch("docker_release.subprocess.check_output")
    def test_native_image_identity_with_both_docker_stores(self, inspect, _machine):
        digest = self.digests["amd64"]
        verified = release.verify_image(self.amd64, "amd64", digest, VERSION, COMMIT)
        loaded = {"Os": "linux", "Architecture": "amd64", "RootFS": {"Layers": verified.diff_ids}}
        args = (self.amd64, "amd64", digest, "local:test", VERSION, COMMIT)
        for image_id in (digest, verified.config_digest):
            loaded["Id"] = image_id
            inspect.return_value = json.dumps([loaded])
            release.verify_native(*args)
        for wrong in ({"Id": OTHER}, {"Architecture": "arm64"}, {"RootFS": {"Layers": [OTHER]}}):
            inspect.return_value = json.dumps([{**loaded, **wrong}])
            with self.assertRaises(ValueError):
                release.verify_native(*args)

    def publish(self, version=VERSION, **overrides):
        # A local stand-in records every copy and supplies raw manifest bytes.
        # No command can contact a registry, even when simulating a real tag.
        digest = self.assemble()
        skopeo = self.root / "skopeo"
        skopeo.write_text("""#!/usr/bin/env bash
set -euo pipefail
case $1 in
    inspect)
        [[ $2 == --raw ]]
        case $3 in
            *"@${FAIL_DIGEST:-none}") echo changed ;;
            *@sha256:*) cat "$BLOBS/${3##*:}" ;;
            *":${FAIL_TAG:-none}") echo changed ;;
            *) cat "$BLOBS/${INDEX_DIGEST#sha256:}" ;;
        esac ;;
    copy)
        [[ $2 == --all && $3 == --preserve-digests && $4 == --digestfile && $6 == oci:*:release ]]
        echo "$7" >> "$COPIES"
        echo "$INDEX_DIGEST" > "$5" ;;
    *) exit 1 ;;
esac
""")
        skopeo.chmod(0o755)
        copies = self.root / "copies"
        env = {
            "HOME": str(self.root), "PATH": f"{self.root}:{os.defpath}",
            "GITHUB_OUTPUT": str(self.root / "outputs"), "GITHUB_REPOSITORY": "Example/OpenSUI",
            "GITHUB_EVENT_NAME": "push", "GITHUB_REF": f"refs/tags/v{version}",
            "RELEASE_TAG": f"v{version}", "RELEASE_VERSION": version,
            "INDEX_DIGEST": digest, "AMD64_DIGEST": self.digests["amd64"], "ARM64_DIGEST": self.digests["arm64"],
            "BLOBS": str(self.layout / "blobs" / "sha256"), "COPIES": str(copies), **overrides,
        }
        result = subprocess.run(
            [Path(__file__).with_name("publish-docker.sh"), self.layout], env=env,
            capture_output=True, text=True, check=False,
        )
        return result, copies.read_text().splitlines() if copies.exists() else []

    def test_stable_tags_and_provenance_subject(self):
        result, copies = self.publish()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(copies, [f"docker://ghcr.io/example/opensui:{tag}" for tag in ("v1.2.3", "1.2.3", "latest")])
        self.assertEqual((self.root / "outputs").read_text(), "image=ghcr.io/example/opensui\n")

    def test_prerelease_never_retags_latest(self):
        result, copies = self.publish("1.2.3-rc.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(copies, [f"docker://ghcr.io/example/opensui:{tag}" for tag in ("v1.2.3-rc.1", "1.2.3-rc.1")])

    def test_dispatch_cannot_publish_even_on_a_version_tag(self):
        result, copies = self.publish(GITHUB_EVENT_NAME="workflow_dispatch")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(copies, [])

    def test_branch_cannot_publish(self):
        result, copies = self.publish(GITHUB_REF="refs/heads/main")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(copies, [])

    def test_bad_local_index_cannot_publish(self):
        result, copies = self.publish(ARM64_DIGEST=OTHER)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(copies, [])

    def test_remote_child_digest_mismatch_stops_before_aliases(self):
        result, copies = self.publish(FAIL_DIGEST=self.digests["arm64"])
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(copies), 1)
        self.assertFalse((self.root / "outputs").exists())

    def test_remote_alias_digest_mismatch_stops_before_latest(self):
        result, copies = self.publish(FAIL_TAG=VERSION)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(copies), 2)
        self.assertFalse((self.root / "outputs").exists())


if __name__ == "__main__":
    unittest.main()
