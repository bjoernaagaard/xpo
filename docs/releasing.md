# Releasing xpo

xpo has no forge CI. A release runs from local checkouts: `vps` builds the Linux wheels and the sdist, and `mini` builds the macOS arm64 wheel. Production docs follow PyPI publication, and the tag comes last.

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

## Hosted release

Configure the pipeline with `ssh@git.cafe:dynd/xpo.git`, a read-only `GITCAFE_DEPLOY_KEY` for the initial pipeline upload and job checkouts, and GitCafe webhooks for PRs and main. Use hosted queues named `linux-amd64` and `macos-arm64` with the fleet tools on PATH. The Linux publisher also needs full Git history and tags, the Buildkite agent, cf and cafe. Restrict publish secrets to trusted main releases.

After CI passes, create a manual Buildkite build on main with the full verified commit SHA and `XPO_RELEASE=1`. This authorizes publication. Both builders run the release profile in parallel with separate sccache volumes. Only after both smoke tests pass does `hk check --all --profile publish --step publish` download the artifacts, publish to PyPI, verify the indexed version, promote and check docs, then create the GitCafe release. The publisher uses `UV_PUBLISH_TOKEN`, `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` and `CAFE_TOKEN` from Buildkite Secrets.

If publication succeeds and a later check fails, resume at step 4 or 5 from that SHA. Never retry the publish job after upload.
