# Working in xpo

Use `uvx xpd@latest`, `uvx xpo@latest` and `uvx xpv@latest` for published tools, including companion calls and MCP. To verify unreleased changes, use the checkout binary or staged wheel explicitly. Build the docs against the checkout with `npm ci --prefix website && npm run build --prefix website`.

Production docs follow PyPI publication. If promotion fails, dispatch Documentation at the exact published revision that contains the promotion guard, verify the public pages, then complete tagging. Do not retry publication or dispatch legacy workflows from older tags.

## Invariants

Prior Art: `duroxide`, bundled `rusqlite`, `maturin`, `clippy` and `hk` builtins; compose `xpd`/`xpv` over their published CLIs. Mark any Bespoke script per ADR 0008 in `dynd/fleet`.

1. **Bundled SQLite only, zero `llama-cpp-2`, zero unvendored C header dependencies.** `rusqlite` must keep `features = ["bundled"]` so Linux/musllinux wheels cross-compile cleanly with `maturin build --release --zig`.
2. **Keep `duroxide 0.2.1` SQLite schema parity intact.** `src/rusqlite_provider.rs` and its 13 SQL migrations must pass `tests/duroxide_provider_conformance.rs`.
3. **Keep `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` green** before every commit.
4. **Compose with `xpd` and `xpv` over CLI JSON.** Never duplicate `xpd`'s static linter or `xpv`'s headless Chromium visual probe inside `xpo`. After changing `src/quest.rs`, `src/audit.rs` or `src/sidecar.rs`, or after an `xpd` or `xpv` release, run the focused `scripts/contract`. It checks the commands, MCP arguments and sidecar that `xpo` emits against `uvx xpd@latest` and `uvx xpv@latest`. `cargo nextest run --test smoke` covers the `xpd check` JSON that `audit` parses. Before pushing, run the final `hk check --all --profile ci`. If `contract` fails without an `xpo` change, a companion release moved: adapt `xpo` or report the break to the owning tool. Never read an `xpd` or `xpv` checkout as input.
