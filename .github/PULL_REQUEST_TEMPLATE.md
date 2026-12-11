## Summary

<!-- Describe what this PR changes and why. Link related issues (e.g. Closes #123). -->

## Testing Evidence

<!-- List the exact commands you ran after your final edit and their observed results. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `pnpm --dir apps/web-ui test && pnpm --dir apps/web-ui typecheck` (if `apps/web-ui` changed)
- [ ] `node scripts/readme/render-readme-assets.mjs --validate` (if `README.md` or README assets changed)

## Invariants Checked

- [ ] **No secret leaks:** No raw secrets, tokens, or `daemon.token` values persisted to SQLite, transcripts, diffs, logs, memory, or error strings (`opensui-vault` / `RedactionRegistry` used where applicable).
- [ ] **Additive migrations only:** No already-applied SQL migration was modified in place (any schema change uses a new numbered migration).
- [ ] **Control-plane & worktree safety:** Policy/sandbox checks are enforced in Rust (not prompt-only), workspace crate layers remain acyclic, and worktree cleanup preserves uncommitted changes via checkpoints.
- [ ] **Formatting, Clippy & Tests:** All applicable checks above passed cleanly without skipped assertions.
