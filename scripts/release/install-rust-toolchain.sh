#!/usr/bin/env bash
# Install the repository-pinned Rust toolchain and, optionally, one compilation target.
set -euo pipefail

target=${1:-}
channel=$(sed -n -E 's/^channel *= *"([^"]+)".*/\1/p' rust-toolchain.toml)
[[ -n "$channel" ]] || { echo 'rust-toolchain.toml has no channel' >&2; exit 1; }
rustup toolchain install "$channel" --profile minimal --component rustfmt,clippy --no-self-update
if [[ -n "$target" ]]; then
    rustup target add --toolchain "$channel" "$target"
fi
rustup run "$channel" rustc --version
rustup run "$channel" cargo --version
