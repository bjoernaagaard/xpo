# Working in xpo

## Invariants

1. **Bundled SQLite only, zero `llama-cpp-2`, zero unvendored C header dependencies.** `rusqlite` must keep `features = ["bundled"]` so Linux/musllinux wheels cross-compile cleanly with `maturin build --release --zig`.
2. **Keep `duroxide 0.2.1` SQLite schema parity intact.** `src/rusqlite_provider.rs` and its 13 SQL migrations must pass `tests/duroxide_provider_conformance.rs`.
3. **Keep `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` green** before every commit.
4. **Compose with `xpd` and `xpv` over CLI JSON.** Never duplicate `xpd`'s static linter or `xpv`'s headless Chromium visual probe inside `xpo`.
