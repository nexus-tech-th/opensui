default:
    @just --list

setup:
    cargo fetch
    pnpm --dir apps/web-ui install
    pnpm --dir apps/desktop install
    cargo run -p opensui-cli -- init

build-ui:
    pnpm --dir apps/web-ui install
    pnpm --dir apps/web-ui build

build-release: build-ui
    cargo build --release --locked --bin opensui --features embed-web-ui

install-local: build-release
    mkdir -p "$HOME/.local/bin"
    cp target/release/opensui "$HOME/.local/bin/opensui"
    chmod 0755 "$HOME/.local/bin/opensui"
    echo "Installed release binary with embedded Web UI to $HOME/.local/bin/opensui"

serve:
    cargo run -p opensui-cli -- serve --bind 127.0.0.1:4310

dev-desktop:
    pnpm --dir apps/desktop install
    pnpm --dir apps/desktop dev

doctor:
    cargo run -p opensui-cli -- doctor

test:
    cargo test --workspace

test-all:
    cargo test --workspace
    cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
    pnpm --dir apps/web-ui test

clippy:
    cargo clippy --workspace --all-targets -- -D warnings

fmt:
    cargo fmt --all
    cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml

check:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo test --workspace
