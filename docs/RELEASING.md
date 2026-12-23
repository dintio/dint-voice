# Releasing

How a Dint Voice desktop release is built and published, and how installed apps update.

## Overview

```
script/bump-version.sh X.Y.Z ─► commit ─► tag vX.Y.Z ─► push tag
        │
        ▼
.github/workflows/release.yml (tauri-action, 4 builds in parallel)
  macOS arm64 · macOS x64 · Windows x64 · Linux x64
        │  installers + updater bundles, each signed with the minisign key
        ▼
DRAFT GitHub release "Dint Voice vX.Y.Z" + latest.json
        │  maintainer checks the assets and clicks "Publish release"
        ▼
releases/latest/download/latest.json now points to vX.Y.Z
        │
        ▼
installed apps (tauri-plugin-updater) see the new version, download,
verify the minisign signature, install, restart
```

## Version numbers

The version lives in four places and must be equal. `script/bump-version.sh` updates all of them:

| File | Field |
|---|---|
| `Cargo.toml` | `[workspace.package] version` (all crates inherit it) |
| `apps/desktop/tauri.conf.json` | `version` (if present; otherwise Tauri uses the `dint-voice` crate version) |
| `apps/desktop/ui/package.json` | `version` |
| `package.json` | `version` |

The release workflow refuses to build when the tag (`vX.Y.Z`) does not match `Cargo.toml`.

A tag that contains `-` (for example `v0.3.0-beta.1`) becomes a GitHub **prerelease**. Prereleases are never returned by `releases/latest`, so installed apps do not update to them; testers install them manually.

## Making a release

```sh
script/bump-version.sh 0.2.0
git diff                       # check
git commit -am "Release v0.2.0"
git tag v0.2.0
git push origin HEAD
git push origin v0.2.0
```

1. Pushing the tag starts **Release** (`.github/workflows/release.yml`). You can also start it by hand (Actions → Release → Run workflow) for an existing tag, for example to rebuild after fixing a secret. An already published release is never overwritten.
2. Each matrix job builds with `pnpm tauri build`, signs the updater bundles and uploads its files to the draft release that the *Prepare* job created (text: `.github/release-notes.md`). `includeUpdaterJson` makes the action merge each platform into one `latest.json` asset.
3. *Verify release assets* fails when an installer or a platform in `latest.json` is missing. When every job is green, open the draft under **Releases**, check that it has the installers, the `.sig` files and `latest.json`, edit the notes, and click **Publish release**.

> **A draft is invisible to clients.** The updater endpoint is
> `https://github.com/dintio/dint-voice/releases/latest/download/latest.json`, and GitHub's
> `releases/latest` only points at the newest *published, non-prerelease* release. Until you publish,
> nobody updates. This is the release gate: nothing reaches users without a human click.

### Test build without a release

```sh
gh workflow run release.yml --ref <branch>
```

Without a tag the same four builds run, but the installers become workflow artifacts (kept 7 days) and no release is created. Use this to try packaging changes from a branch.

Artifacts per platform:

| Platform | Install | Used by the updater |
|---|---|---|
| macOS arm64 / x64 | `.dmg` | `.app.tar.gz` + `.sig` |
| Windows x64 | NSIS `-setup.exe`, `.msi` | the NSIS/MSI installer + `.sig` |
| Linux x64 | `.AppImage`, `.deb`, `.rpm` | `.AppImage` + `.sig` (`.deb`/`.rpm` installs update through the package manager, not in-app) |

Linux is built on Ubuntu 22.04 so the binaries also run on distributions with an older glibc.

The Windows and Linux builds set `GGML_NATIVE=OFF` with an AVX2 baseline. Without it the speech engine is compiled for the CPU of the GitHub runner and can crash with an illegal instruction on other computers.

## Auto-update and the signing key

Updates use `tauri-plugin-updater`. Every update bundle is signed with a **minisign** key pair; the app only installs an update whose signature matches the public key compiled into it (`plugins.updater.pubkey` in `apps/desktop/tauri.conf.json`). This is independent of Apple/Windows code signing.

| What | Where |
|---|---|
| Private key | `~/.tauri/dint-voice.key` on the maintainer's Mac (no password). Keep a copy in the password manager. **Never commit it.** |
| Public key | `~/.tauri/dint-voice.key.pub`, and its contents in `apps/desktop/tauri.conf.json` → `plugins.updater.pubkey` |
| CI secret `TAURI_SIGNING_PRIVATE_KEY` | The full contents of `~/.tauri/dint-voice.key` |
| CI secret `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Empty (the key has no password). The secret may also be left unset. |

Set the secrets with the GitHub CLI:

```sh
gh secret set TAURI_SIGNING_PRIVATE_KEY --repo dintio/dint-voice < ~/.tauri/dint-voice.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD --repo dintio/dint-voice --body ""
```

If the private key is lost, existing installs can no longer be updated automatically: users have to download the next version by hand once. Back it up.

### Rotating the key

Installed apps trust only the public key they were built with, so rotation takes two releases:

1. Generate a new pair: `pnpm tauri signer generate -w ~/.tauri/dint-voice-2.key` (empty password, or set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` accordingly).
2. Release **N** (signed with the **old** key, secrets unchanged) contains the **new** public key in `tauri.conf.json`. Old clients verify N with the old key and install it; from then on they trust the new key.
3. Update the secrets to the new private key (`gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/dint-voice-2.key`) and release **N+1** with it.
4. Keep the old key until most users are on N or later, then delete it.

If the old key **leaked**, skip step 2: switch to the new key immediately and tell users to download the new version manually (an attacker with the old key could otherwise sign a malicious update; the only real defense is a new pubkey shipped through a channel the attacker does not control).

## Code signing (optional)

The updater works without OS code signing, but users see warnings on first install.

**macOS.** Without the secrets below the `.app` is only ad-hoc signed: Gatekeeper cannot verify it and users must allow it in System Settings → Privacy & Security → *Open Anyway*. An ad-hoc signature also changes with every version, so macOS asks for the Microphone and Accessibility permissions again after an update. The workflow exports these only when set:

| Secret | Value |
|---|---|
| `APPLE_CERTIFICATE` | Base64 of the "Developer ID Application" certificate exported as `.p12` (`base64 -i cert.p12 \| pbcopy`) |
| `APPLE_CERTIFICATE_PASSWORD` | Password of the `.p12` |
| `APPLE_SIGNING_IDENTITY` | For example `Developer ID Application: Dint B.V. (TEAMID)` |
| `APPLE_ID` | Apple ID email used for notarization |
| `APPLE_PASSWORD` | App-specific password for that Apple ID (appleid.apple.com) |
| `APPLE_TEAM_ID` | 10-character team id |

Certificate + identity enable signing; adding `APPLE_ID`, `APPLE_PASSWORD` and `APPLE_TEAM_ID` also enables notarization. Requires a paid Apple Developer account.

**Windows.** Not configured yet: SmartScreen warns on unsigned installers ("Windows protected your PC" → More info → Run anyway). See the code-signing item in [PLAN.md](PLAN.md) §12.

## Testing an update locally

You need a build of an older version that points at a `latest.json` you control.

1. Build the "old" app with the real key so its signature check matches:
   ```sh
   export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/dint-voice.key)"
   export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""
   script/bump-version.sh 0.0.1          # do not commit
   pnpm tauri build
   ```
   Install the result (on macOS: copy `target/release/bundle/macos/Dint Voice.app` to `/Applications`).
2. Restore the real version (`script/bump-version.sh <current version>`) and start the old app. It finds the latest **published** release at the default endpoint and offers to update.
3. To test against an unpublished build instead, build the newer version the same way, put its updater bundle (`*.app.tar.gz` + `.sig`) and a hand-written `latest.json` on a local web server, and build the old version with the endpoint overridden:
   ```sh
   pnpm tauri build --config '{"plugins":{"updater":{"endpoints":["http://localhost:8000/latest.json"],"dangerousInsecureTransportProtocol":true}}}'
   ```
   `latest.json` format:
   ```json
   {
     "version": "0.2.0",
     "notes": "test",
     "pub_date": "2026-12-09T12:00:00Z",
     "platforms": {
       "darwin-aarch64": {
         "signature": "<contents of the .sig file>",
         "url": "http://localhost:8000/Dint.Voice.app.tar.gz"
       }
     }
   }
   ```
   Release builds reject plain `http://` endpoints unless `dangerousInsecureTransportProtocol` is set, as above. Only use that flag for local test builds; never ship it.

## GitHub settings checklist

- Secrets: `TAURI_SIGNING_PRIVATE_KEY` (required for auto-update; without it the installers are still built, but there is no `latest.json`), `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (empty), Apple secrets (optional).
- Settings → Actions → General → Workflow permissions: the release workflow declares `contents: write` itself; nothing to change unless the organisation forces read-only tokens for all workflows.
- Optional: a tag protection rule / ruleset for `v*` so only maintainers can trigger releases.
