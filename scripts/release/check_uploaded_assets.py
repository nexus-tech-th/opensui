#!/usr/bin/env python3
"""Compare the exact local release upload list with `gh release view --json assets` output."""

from __future__ import annotations

import json
import pathlib
import sys


def fail(message: str) -> int:
    print(f"check-uploaded-assets: error: {message}", file=sys.stderr)
    return 1


def main() -> int:
    if len(sys.argv) != 3:
        print(f"usage: {sys.argv[0]} <expected-asset-list> <gh-release-view-json>", file=sys.stderr)
        return 2

    expected_path = pathlib.Path(sys.argv[1])
    json_path = pathlib.Path(sys.argv[2])
    expected = [line.strip() for line in expected_path.read_text(encoding="utf-8").splitlines() if line.strip()]
    if not expected:
        return fail("expected asset list is empty")
    if len(expected) != len(set(expected)):
        return fail("expected asset list contains duplicate names")

    try:
        payload = json.loads(json_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return fail(f"could not parse gh release view JSON: {error}")
    assets = payload.get("assets")
    if not isinstance(assets, list):
        return fail("gh release view JSON does not contain an assets array")
    actual = []
    for asset in assets:
        if not isinstance(asset, dict) or not isinstance(asset.get("name"), str):
            return fail("gh release view JSON contains an asset without a string name")
        actual.append(asset["name"])

    if len(actual) != len(set(actual)):
        return fail("uploaded release contains duplicate asset names")
    if sorted(actual) == sorted(expected):
        print(f"check-uploaded-assets: uploaded asset list exactly matches {len(expected)} expected files")
        return 0

    missing = sorted(set(expected) - set(actual))
    extra = sorted(set(actual) - set(expected))
    details = []
    if missing:
        details.append(f"missing {missing!r}")
    if extra:
        details.append(f"unexpected {extra!r}")
    if not details:
        details.append("asset names differ")
    return fail("uploaded asset list is not exact: " + "; ".join(details))


if __name__ == "__main__":
    raise SystemExit(main())
