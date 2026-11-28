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
