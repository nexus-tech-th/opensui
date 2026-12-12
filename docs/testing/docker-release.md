# Testing Docker releases

Run the smoke test on Linux with a local Docker daemon, Docker Compose with
`!reset` and `up --wait` support, `jq`, `curl`, and GNU coreutils.

```bash
scripts/ci/test-docker.sh
# To reuse a local build, pass its tag instead.
scripts/ci/test-docker.sh --image opensui:ci-smoke
```

The first two containers exercise the default loopback command and the bridge
command, persistent state, authentication, and shutdown with and without an init
process. The Compose phase overlays the checked-in service with a project-scoped
network, two new volumes and a Docker-assigned loopback port. It checks the
resolved configuration before startup, waits for the image health check, and
removes that project's resources on exit. The normal host-network deployment
and the fixed `opensui` container name stay outside the test.

Run the offline release tests with Python 3.11 or newer and `jq`.

```bash
python3 -m unittest discover -s scripts/release -p 'test_docker_release.py' -v
```

## Release rehearsal

Manually dispatch **Release** to build and test both architectures on native
Linux runners. Each runner loads the Docker archive from its own Buildx export
and checks its identity before and after the smoke test. The dry run verifies
both artifacts against the manifest digests from the build jobs, checks every
config and layer, then assembles the OCI index locally without logging in to GHCR.

On a release tag push, the publisher waits for the GitHub Release and both
native tests. It verifies the same inputs, rechecks the tag and main ancestry,
and copies the index to GHCR with digest preservation. Each tag must resolve to
the same index digest. Only stable releases update `latest`. The registry-backed
provenance attestation covers the index, which pins both tested child manifests.
