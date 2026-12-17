# Releasing xpo

For local releases, `vps` builds the Linux wheels and the sdist, and `mini` builds the macOS arm64 wheel. Production docs follow PyPI publication, and the tag comes last.

Set `V` to the new version (for example `V=0.8.2`) in every shell you use below.

## 1. Cut the release commit

1. Set `version = "$V"` in `Cargo.toml` and `pyproject.toml`, then run `cargo check` to update `Cargo.lock`. The `version_parity` hk step fails if the two files disagree.
2. Commit `chore(release): xpo $V` and push to main. The pre-push hook runs the full gate.
3. Before you build, check that the public docs still serve the previous release: `npm ci --prefix website && node website/scripts/check-version.mjs --live`. This check used to run on a weekly schedule.
4. Make sure the tag is free. `git ls-remote --tags origin "v$V"` must print nothing.

## 2. Build and smoke-test

Use the same green main commit on both hosts. Check the SHA against the verified push before running hk. The release profile skips nextest and keeps sccache enabled. Linux builds clear Cargo linker flags inside the Zig build so native builds retain mold.

```sh
git -C ~/src/xpo switch main && git -C ~/src/xpo pull --ff-only
cd ~/src/xpo && hk check --all --profile release
```

- On `vps`, `release_dist` writes the x86_64 and aarch64 wheels for manylinux 2014 and musllinux 1.2, plus `xpo-$V.tar.gz`, to `dist/`.
- On `mini`, it writes the macOS arm64 wheel (`MACOSX_DEPLOYMENT_TARGET=11.0`). The macOS build and its smoke test can run only on macOS, so they can't run from a Linux pre-push hook.
- `release_smoke` installs the wheel for the current host into a throwaway venv. It checks `xpo commands`, `xpo catalog`, and MCP `server/discover` plus `tools/list`.
- `cargo_deny` runs under the `release` profile.

Confirm that both hosts built the same commit (`git rev-parse HEAD`). Then, on `vps`, copy the macOS wheel into `dist/`:

```sh
scp "mini:src/xpo/dist/xpo-$V-*macosx*.whl" dist/
ls dist   # 5 wheels and xpo-$V.tar.gz, all with version $V
```

## 3. Publish to PyPI

From `vps`, using the PyPI token from Bitwarden (never echo it):

```sh
UV_PUBLISH_TOKEN=... uv publish dist/*
```

Never publish the same version twice. If anything after this step fails, repair it at this revision. Do not bump the version or rebuild.

## 4. Promote production docs

Wait until `uvx --python '>=3.13' xpo@latest --version` reports `$V`. Then, with Cloudflare credentials loaded:

```sh
npm ci --prefix website && npm run build --prefix website
cd website
cf deploy ./out --force --tag "v$V" --message "xpo $V $(git rev-parse HEAD)"
node scripts/check-version.mjs --live --release
```

If the deploy or the check fails, rerun this step at the same revision until the public pages serve `$V`.

## 5. Tag and publish the GitCafe release

```sh
prev=$(git describe --tags --abbrev=0 HEAD^)
git log --no-merges --format='- %s (%h)' "$prev..HEAD" |
  cafe release create "v$V" --target "$(git rev-parse HEAD)" --title "v$V" --notes-file -
```

PyPI hosts the wheels and the sdist. The GitCafe release has the notes and the tag only.

## Hosted release builds

GitCafe mirrors main to [GitHub](https://github.com/bjoernaagaard/xpo). Wait for CI to pass there, then dispatch the Release workflow on main. Confirm the run SHA matches the verified commit before using its artifacts.

The Ubuntu and macOS arm64 jobs build and smoke-test in parallel. Download both artifacts into the same empty `dist/` directory and verify five wheels and one source archive for the expected version. Continue from step 3 at that SHA. The workflow has read-only repository access and never publishes.
