# xpo

Use the checkout binary for local edits. Compose xpd and xpv through their published CLI JSON.
A sibling checkout can hide a broken release. Test the handoff with `cargo xtask run contract`
after changes to quest, audit or sidecar output and after either companion publishes.

Run `cargo xtask hooks install` once in each fresh checkout so `.githooks/` activates.
Before committing, run `cargo fmt --all -- --check` and
`cargo clippy --workspace --all-targets --all-features -- -D warnings`.
Check wheel dependencies with `cargo deny --locked check bans`.
Existing databases depend on the Duroxide schema. Verify provider changes with
`cargo test --locked --test duroxide_provider_conformance`.

Follow [the release procedure](docs/releasing.md). Tag only after production docs match the PyPI commit.
If promotion fails, repeat only the docs step because PyPI versions cannot be replaced.
