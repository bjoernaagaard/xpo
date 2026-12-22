# Releasing xpo

xpo is released to PyPI, and its docs are served at https://xpo.dynd.ai. `vps` builds the Linux wheels and the sdist, and `mini` builds the macOS arm64 wheel. Production docs follow PyPI publication, and the tag comes last.

The PyPI token and the Cloudflare token are stored encrypted in `fnox` on every fleet machine, so no step needs a token from anywhere else.

Set `V` to the new version (for example `V=0.8.2`) in every shell you use below.

## 1. Cut the release commit

1. Set `version = "$V"` in `Cargo.toml` (`pyproject.toml` reads it through `dynamic = ["version"]` via maturin), then run `cargo check` to update `Cargo.lock`.
2. Commit `chore(release): xpo $V` on a branch and merge it through a pull request. `main` requires the `lint`, `clippy`, `deny`, `test` and `contract` jobs from `.github/workflows/ci.yml`, so GitHub rejects a direct push. The `.githooks/pre-push` hook runs the full gate locally.
3. Before you build, check that the public docs still serve the previous release: `npm ci --prefix website && node website/scripts/check-version.mjs --live` (also checked weekly by `.github/workflows/docs.yml`).
4. Make sure the tag is free. `git ls-remote --tags origin "v$V"` must print nothing.

## 2. Build and smoke-test

Use the same green main commit on both hosts. Check the SHA against the merged release commit before running `cargo xtask release`. Linux builds clear Cargo linker flags inside the Zig build so native builds retain mold.

```sh
git -C ~/src/xpo switch main && git -C ~/src/xpo pull --ff-only
cd ~/src/xpo && cargo xtask release
```

- `cargo xtask release` runs `cargo deny check`, builds `dist/`, and runs the wheel smoke test.
- On `vps`, `dist` builds write the x86_64 and aarch64 wheels for manylinux 2014 and musllinux 1.2, plus `xpo-$V.tar.gz`, to `dist/`.
- On `mini`, `dist` builds write the macOS arm64 wheel (`MACOSX_DEPLOYMENT_TARGET=11.0`). The macOS build and its smoke test can run only on macOS, so they cannot run from a Linux pre-push hook.
- The `smoke` stage installs the wheel for the current host into a throwaway venv. It checks `xpo commands`, `xpo catalog`, and MCP `server/discover` plus `tools/list`.

Confirm that both hosts built the same commit (`git rev-parse HEAD`). Then, on `vps`, copy the macOS wheel into `dist/`:

```sh
scp "mini:src/xpo/dist/xpo-$V-*macosx*.whl" dist/
ls dist   # 5 wheels and xpo-$V.tar.gz, all with version $V
```

## 3. Publish to PyPI

From `vps`:

```sh
fnox -P pypi --no-defaults exec -- uv publish dist/*
```

Never publish the same version twice. If anything after this step fails, repair it at this revision. Do not bump the version or rebuild.

## 4. Promote production docs

Wait until `uvx --refresh --python '>=3.13' xpo@latest --version` reports `$V`. GitHub Actions builds the site to check it but never deploys it. Deploy from the checkout of the release commit:

```sh
npm ci --prefix website && npm run build --prefix website
(cd website && fnox exec -- cf deploy ./out --force --tag "v$V" --message "xpo $V $(git rev-parse HEAD)")
(cd website && node scripts/check-version.mjs --live --release)
```

If the deploy or the check fails, rerun this step at the same revision until the public pages serve `$V`.

## 5. Tag and publish the GitHub release

```sh
prev=$(git describe --tags --abbrev=0 HEAD^)
git log --no-merges --format='- %s (%h)' "$prev..HEAD" |
  gh release create "v$V" --target "$(git rev-parse HEAD)" --title "v$V" --notes-file -
```

PyPI hosts the wheels and the sdist. The GitHub release has the notes and the tag only.
