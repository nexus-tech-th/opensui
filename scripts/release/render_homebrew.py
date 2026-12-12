#!/usr/bin/env python3
"""Deterministically render Homebrew Formula and Cask files from SHA256SUMS.txt."""

from __future__ import annotations

import argparse
import os
import pathlib
import re
import sys
import tempfile

try:
    import validate_release_assets as release_assets
except ImportError:  # pragma: no cover - package import fallback
    from scripts.release import validate_release_assets as release_assets

DEFAULT_REPO = "nexus-tech-th/opensui"
REPO_RE = re.compile(r"[A-Za-z0-9._-]+/[A-Za-z0-9._-]+")
HEX64_RE = re.compile(r"[0-9a-f]{64}")
ZERO_SHA256 = "0" * 64

FORMULA_TARGETS = (
    ("macos", "arm", "aarch64-apple-darwin"),
    ("macos", "intel", "x86_64-apple-darwin"),
    ("linux", "arm", "aarch64-unknown-linux-gnu"),
    ("linux", "intel", "x86_64-unknown-linux-gnu"),
)

CASK_ARM_TARGET = "aarch64-apple-darwin"
CASK_INTEL_TARGET = "x86_64-apple-darwin"


class HomebrewRenderError(ValueError):
    """Raised when release inputs fail fail-closed Homebrew rendering checks."""


def validate_version(version: str) -> str:
    if not isinstance(version, str) or not release_assets.SEMVER_RE.fullmatch(version):
        raise HomebrewRenderError(
            f"invalid bare semver version: {version!r} (expected X.Y.Z without leading 'v')"
        )
    return version


def validate_repo(repo: str) -> str:
    if not isinstance(repo, str) or not REPO_RE.fullmatch(repo):
        raise HomebrewRenderError(f"invalid GitHub repository slug: {repo!r} (expected owner/repo)")
    owner, name = repo.split("/", 1)
    if owner in {".", ".."} or name in {".", ".."}:
        raise HomebrewRenderError(f"invalid GitHub repository slug: {repo!r}")
    return repo


def formula_asset_name(version: str, target: str) -> str:
    return f"opensui-v{version}-{target}.tar.gz"


def cask_asset_name(version: str, target: str) -> str:
    return f"opensui-desktop-v{version}-{target}.dmg"


def load_checksums(checksums_path: pathlib.Path) -> dict[str, str]:
    if not checksums_path.is_file():
        raise HomebrewRenderError(f"checksum manifest does not exist: {checksums_path}")

    entries, errors = release_assets.read_manifest(checksums_path)
    if errors:
        raise HomebrewRenderError("; ".join(errors))
    if not entries:
        raise HomebrewRenderError(f"{checksums_path.name} is empty")

    for name, digest in entries.items():
        if not HEX64_RE.fullmatch(digest):
            raise HomebrewRenderError(f"invalid SHA-256 digest for {name}: {digest!r}")
        if digest == ZERO_SHA256:
            raise HomebrewRenderError(f"zero-filled placeholder SHA-256 is forbidden for {name}")

    return entries


def require_checksum(entries: dict[str, str], asset_name: str) -> str:
    digest = entries.get(asset_name)
    if digest is None:
        raise HomebrewRenderError(f"missing required checksum entry for {asset_name}")
    if not HEX64_RE.fullmatch(digest):
        raise HomebrewRenderError(f"invalid SHA-256 digest for {asset_name}: {digest!r}")
    if digest == ZERO_SHA256:
        raise HomebrewRenderError(f"zero-filled placeholder SHA-256 is forbidden for {asset_name}")
    return digest


def resolve_cask_mode(
    entries: dict[str, str],
    version: str,
    include_cask: bool | None,
) -> bool:
    if include_cask is False:
        return False

    arm_asset = cask_asset_name(version, CASK_ARM_TARGET)
    intel_asset = cask_asset_name(version, CASK_INTEL_TARGET)
    has_arm = arm_asset in entries
    has_intel = intel_asset in entries

    if include_cask is True:
        missing = [name for name, present in ((arm_asset, has_arm), (intel_asset, has_intel)) if not present]
        if missing:
            raise HomebrewRenderError(
                f"--include-cask requires macOS desktop DMGs in SHA256SUMS.txt; missing: {', '.join(missing)}"
            )
        return True

    if has_arm and has_intel:
        return True
    if has_arm != has_intel:
        missing = intel_asset if has_arm else arm_asset
        raise HomebrewRenderError(
            f"incomplete macOS desktop DMGs in SHA256SUMS.txt; missing {missing}"
        )
    return False


def render_formula(
    version: str,
    repo: str,
    target_checksums: dict[str, str],
    *,
    comment_lines: tuple[str, ...] = (),
) -> str:
    header_comment = "".join(f"  # {line}\n" for line in comment_lines)
    if header_comment:
        header_comment = "\n" + header_comment

    lines = [
        "class Opensui < Formula",
        '  desc "Open, secure control plane for persistent autonomous software organizations"',
        f'  homepage "https://github.com/{repo}"',
        f'  version "{version}"',
        '  license "MIT"',
    ]
    if header_comment:
        lines.append(header_comment.rstrip("\n"))

    lines.extend(
        [
            "",
            "  on_macos do",
            "    on_arm do",
            f'      url "https://github.com/{repo}/releases/download/v#{{version}}/{formula_asset_name("#{version}", "aarch64-apple-darwin")}"',
            f'      sha256 "{target_checksums["aarch64-apple-darwin"]}"',
            "    end",
            "",
            "    on_intel do",
            f'      url "https://github.com/{repo}/releases/download/v#{{version}}/{formula_asset_name("#{version}", "x86_64-apple-darwin")}"',
            f'      sha256 "{target_checksums["x86_64-apple-darwin"]}"',
            "    end",
            "  end",
            "",
            "  on_linux do",
            "    on_arm do",
            f'      url "https://github.com/{repo}/releases/download/v#{{version}}/{formula_asset_name("#{version}", "aarch64-unknown-linux-gnu")}"',
            f'      sha256 "{target_checksums["aarch64-unknown-linux-gnu"]}"',
            "    end",
            "",
            "    on_intel do",
            f'      url "https://github.com/{repo}/releases/download/v#{{version}}/{formula_asset_name("#{version}", "x86_64-unknown-linux-gnu")}"',
            f'      sha256 "{target_checksums["x86_64-unknown-linux-gnu"]}"',
            "    end",
            "  end",
            "",
            '  depends_on "git"',
            "",
            "  def install",
            '    bin.install "opensui"',
            "  end",
            "",
            "  service do",
            '    run [opt_bin/"opensui", "serve", "--bind", "127.0.0.1:4310"]',
            "    keep_alive true",
            '    log_path var/"log/opensui.log"',
            '    error_log_path var/"log/opensui.log"',
            "  end",
            "",
            "  test do",
            '    assert_match version.to_s, shell_output("#{bin}/opensui --version")',
            "  end",
            "end",
            "",
        ]
    )
    return "\n".join(lines)


def render_cask(
    version: str,
    repo: str,
    arm_sha256: str,
    intel_sha256: str,
    *,
    comment_lines: tuple[str, ...] = (),
) -> str:
    tap_owner = repo.split("/", 1)[0]
    lines = ['cask "opensui" do']
    for line in comment_lines:
        lines.append(f"  # {line}")
    if comment_lines:
        lines.append("")

    lines.extend(
        [
            '  arch arm: "aarch64", intel: "x86_64"',
            "",
            f'  version "{version}"',
            f'  sha256 arm:   "{arm_sha256}",',
            f'         intel: "{intel_sha256}"',
            "",
            f'  url "https://github.com/{repo}/releases/download/v#{{version}}/opensui-desktop-v#{{version}}-#{{arch}}-apple-darwin.dmg"',
            '  name "OpenSUI"',
            '  desc "Open, secure control plane for persistent autonomous software organizations"',
            f'  homepage "https://github.com/{repo}"',
            "",
            '  app "OpenSUI.app"',
            "",
            "  zap trash: [",
            '    "~/Library/Application Support/dev.opensui.desktop",',
            '    "~/Library/Caches/dev.opensui.desktop",',
            '    "~/Library/HTTPStorages/dev.opensui.desktop",',
            '    "~/Library/Preferences/dev.opensui.desktop.plist",',
            '    "~/Library/Saved Application State/dev.opensui.desktop.savedState",',
            '    "~/Library/WebKit/dev.opensui.desktop",',
            "  ]",
            "",
            "  caveats <<~EOS",
            "    OpenSUI Desktop is an unsigned alpha release. macOS Gatekeeper may require",
            "    right-clicking OpenSUI.app and choosing Open on first launch after verifying",
            "    the release SHA-256 checksum against SHA256SUMS.txt.",
            "",
            "    OpenSUI Desktop bundles the opensui sidecar and automatically attaches to a",
            "    running daemon on http://127.0.0.1:4310 or starts the bundled sidecar on",
            "    demand. For an optional separately managed persistent CLI daemon:",
            f"      brew install {tap_owner}/tap/opensui",
            "      brew services start opensui",
            "  EOS",
            "end",
            "",
        ]
    )
    return "\n".join(lines)


def render_homebrew_tap(
    *,
    version: str,
    checksums_path: pathlib.Path,
    out_dir: pathlib.Path,
    repo: str = DEFAULT_REPO,
    include_cask: bool | None = None,
) -> list[pathlib.Path]:
    validated_version = validate_version(version)
    validated_repo = validate_repo(repo)
    entries = load_checksums(checksums_path)

    formula_checksums: dict[str, str] = {}
    for _, _, target in FORMULA_TARGETS:
        asset = formula_asset_name(validated_version, target)
        formula_checksums[target] = require_checksum(entries, asset)

    render_desktop_cask = resolve_cask_mode(entries, validated_version, include_cask)
    cask_arm_sha256 = ""
    cask_intel_sha256 = ""
    if render_desktop_cask:
        cask_arm_sha256 = require_checksum(entries, cask_asset_name(validated_version, CASK_ARM_TARGET))
        cask_intel_sha256 = require_checksum(entries, cask_asset_name(validated_version, CASK_INTEL_TARGET))

    if out_dir.exists() and not out_dir.is_dir():
        raise HomebrewRenderError(f"output path exists and is not a directory: {out_dir}")

    formula_dir = out_dir / "Formula"
    formula_path = formula_dir / "opensui.rb"
    cask_dir = out_dir / "Casks"
    cask_path = cask_dir / "opensui.rb"

    # Preflight destination paths before creating or modifying any files so a bad
    # target structure cannot leave a partially updated output directory.
    if formula_dir.exists() and not formula_dir.is_dir():
        raise HomebrewRenderError(f"Formula path exists and is not a directory: {formula_dir}")
    if formula_path.exists() and formula_path.is_dir():
        raise HomebrewRenderError(f"Formula target is a directory: {formula_path}")
    if render_desktop_cask:
        if cask_dir.exists() and not cask_dir.is_dir():
            raise HomebrewRenderError(f"Casks path exists and is not a directory: {cask_dir}")
        if cask_path.exists() and cask_path.is_dir():
            raise HomebrewRenderError(f"Cask target is a directory: {cask_path}")
    else:
        if cask_path.exists() and cask_path.is_dir():
            raise HomebrewRenderError(f"stale Cask target is a directory: {cask_path}")

    formula_text = render_formula(validated_version, validated_repo, formula_checksums)
    cask_text = (
        render_cask(validated_version, validated_repo, cask_arm_sha256, cask_intel_sha256)
        if render_desktop_cask
        else None
    )

    def write_staged(target_path: pathlib.Path, content: str) -> pathlib.Path:
        target_path.parent.mkdir(parents=True, exist_ok=True)
        fd, tmp_name = tempfile.mkstemp(
            prefix=f".{target_path.name}.",
            suffix=".tmp",
            dir=target_path.parent,
        )
        tmp_path = pathlib.Path(tmp_name)
        try:
            with os.fdopen(fd, "w", encoding="utf-8", newline="\n") as handle:
                handle.write(content)
        except Exception:
            tmp_path.unlink(missing_ok=True)
            raise
        return tmp_path

    staged: list[tuple[pathlib.Path, pathlib.Path]] = []
    try:
        staged.append((write_staged(formula_path, formula_text), formula_path))
        if cask_text is not None:
            staged.append((write_staged(cask_path, cask_text), cask_path))
        for tmp_path, dest_path in staged:
            os.replace(tmp_path, dest_path)
    except Exception:
        for tmp_path, _ in staged:
            tmp_path.unlink(missing_ok=True)
        raise

    if cask_text is None and cask_path.exists():
        cask_path.unlink()

    return [dest_path for _, dest_path in staged]


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="Bare release semver version (e.g. 0.2.1)")
    parser.add_argument("--checksums", required=True, type=pathlib.Path, help="Path to SHA256SUMS.txt")
    parser.add_argument("--out-dir", required=True, type=pathlib.Path, help="Output Homebrew tap directory")
    parser.add_argument("--repo", default=DEFAULT_REPO, help=f"GitHub repository slug (default: {DEFAULT_REPO})")
    parser.add_argument(
        "--include-cask",
        action=argparse.BooleanOptionalAction,
        default=None,
        help="Force generating (or skipping with --no-include-cask) Casks/opensui.rb; defaults to auto when DMGs are present",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        written = render_homebrew_tap(
            version=args.version,
            checksums_path=args.checksums,
            out_dir=args.out_dir,
            repo=args.repo,
            include_cask=args.include_cask,
        )
    except (HomebrewRenderError, OSError) as error:
        print(f"render-homebrew: error: {error}", file=sys.stderr)
        return 1

    for path in written:
        print(f"render-homebrew: wrote {path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
