# Working in xpo

Use `uvx xpd@latest`, `uvx xpo@latest`, and `uvx xpv@latest` for published tools, including companion calls and MCP. To verify unreleased changes, use the checkout binary or staged wheel directly. Build the docs against the checkout with `npm ci --prefix website && npm run build --prefix website`.

Run `cargo xtask hooks install` once per checkout to activate the native `.githooks/` hooks. Run `cargo xtask check` for fast checks, `cargo xtask ci` for the full gate, and `cargo xtask run <check>` for a single check (`cargo xtask list` prints all check names). `git push` runs the full gate plus Python audit through `.githooks/pre-push`. Release with [docs/releasing.md](docs/releasing.md). Build Linux wheels and sdist on `vps`, build the macOS wheel on `mini`, publish to PyPI, promote production docs, and create the tag last. If docs promotion fails, rerun that step at the published revision. Never republish a version.

Hosted GitHub Actions run CI in [`.github/workflows/ci.yml`](.github/workflows/ci.yml) and docs builds, PR previews, weekly live checks, and manual production Cloudflare Worker deploys in [`.github/workflows/docs.yml`](.github/workflows/docs.yml). Use GitHub-hosted runners only (`ubuntu-latest`); never add `self-hosted` workflow jobs.

## Invariants

Prior Art includes `duroxide`, bundled `rusqlite`, `maturin`, Cargo workspace `xtask`, `rustfmt`, `clippy`, `cargo-nextest`, `cargo-deny`, `tombi`, and native Git hooks. Compose `xpd` and `xpv` over their published CLIs. Mark any bespoke script with a `Gap:` header line, then `Upstream: <url>`.

1. **Bundled SQLite only, zero `llama-cpp-2`, zero unvendored C header dependencies.** `rusqlite` must keep `features = ["bundled"]` so Linux and musllinux wheels cross-compile cleanly with `maturin build --release --zig`.
2. **Keep `duroxide 0.2.1` SQLite schema parity intact.** `src/rusqlite_provider.rs` and its 13 SQL migrations must pass `tests/duroxide_provider_conformance.rs`.
3. **Keep `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings` green** before every commit.
4. **Compose with `xpd` and `xpv` over CLI JSON.** Never duplicate `xpd`'s static linter or `xpv`'s headless Chromium visual probe inside `xpo`. After changing `src/quest.rs`, `src/audit.rs`, or `src/sidecar.rs`, or after an `xpd` or `xpv` release, run `cargo xtask run contract`. It checks the commands, MCP arguments, and sidecar that `xpo` emits against `uvx xpd@latest` and `uvx xpv@latest`. `cargo nextest run --test smoke` covers the `xpd check` JSON that `audit` parses. `git push` runs the final gate. If `contract` fails without an `xpo` change, a companion release moved, so adapt `xpo` or report the break to the owning tool. Never read an `xpd` or `xpv` checkout as input.
