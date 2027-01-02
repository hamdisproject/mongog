# Developing MongoG

How to run, test, package and release MongoG. For the contribution workflow, see
[CONTRIBUTING.md](../CONTRIBUTING.md).

## Develop

```bash
npm install
node scripts/extract-mongo-types.mjs   # driver type manifest (auto via prestart)
npm run build:runtime                  # query runtime bundle (auto via prestart)
npm start                              # dev app (Forge + Vite HMR)

MONGOG_SMOKE=1 MONGOG_SPIKE_MONGO=1 npm start   # headless end-to-end smoke
npm run spike:monaco-types                      # S6: completions latency check
npm run spike:safestorage                       # S10: safeStorage async check
```

Prereqs: Node ≥ 22.13 (Electron 43 tooling), macOS/
Windows/Linux. If `electron-forge start` fails with `Could not check npm
version "undefined"` (known Forge env quirk), run once:
`touch ~/.skip-forge-system-check` (Forge's own escape hatch).

The Tauri + Rust version of the app is described in [`docs/tauri.md`](tauri.md).

## Test

```bash
npm test            # all unit areas; repairs better-sqlite3 for the current Node ABI
npm run test:integ  # all integration areas; first run downloads real mongod binaries
npm run test:e2e    # all packaged Electron E2E areas
npm run test:all    # unit → integration → Electron package → complete E2E (expensive)
npm run typecheck
```

Each layer also has independently runnable area commands:

```bash
npm run test:unit:main       # also runtime, renderer, analysis, shared, release
npm run test:integ:engine    # also collections, data, admin
npm run test:e2e:app         # also connections, query, collections, workflows, updates
```

Integration processes are created once by Vitest global setup, while each
suite owns a unique database and only cleans up its own clients/databases. E2E
uses one replica set per Playwright worker and a unique database plus temporary
Electron user-data directory per test. Relaunches inside a test intentionally
reuse that test's directory; teardown always closes Electron before dropping
the database and removing temporary files. E2E commands require an existing
package in `out/`, or an explicit `MONGOG_E2E_EXECUTABLE`.

## Package

Releases are built with Tauri: `npm run tauri build` makes the installer of this
system (see [`docs/tauri.md`](tauri.md)). The commands below still package
the Electron version.

```bash
npm run package     # → out/MongoG-<platform>-<arch>/ (asar + fuses + unpacked runtime)
npm run make        # host installers: macOS DMG/ZIP and Linux RPM
npm run make:windows:nsis # unsigned Windows x64 NSIS release (Windows; website delivery)
npm run verify:package -- --platform darwin --arch arm64
npm run smoke:packaged -- --platform darwin --arch arm64
npm run build:icons        # builds compact macOS ICNS and multi-resolution Windows ICO
npm run verify:icons       # validates optical bounds, image tiers, and icon containers
npm run package:mac:legacy # compatibility alias for the default compact macOS package
```

The default macOS package uses `assets/mongog-icon.icns` on macOS 12 and later.
Its 1024 px master keeps the visible icon inside a centered 840 px optical
envelope, matching the compact footprint of standard macOS application icons.
The Icon Composer `.icon` sources remain in `assets/` as design archives but are
not shipped or used by Finder and Dock.

Windows packages use `assets/windows/mongog-icon.ico`, which contains native
16–256 px DPI representations with the same tile proportions as macOS. Sizes up
to 32 px use a bolder glyph so they stay sharp. The installer, uninstaller, executable, and application
window share the same multi-resolution ICO.

Packaged-app self-check:
`MONGOG_SMOKE=1 out/MongoG-darwin-arm64/MongoG.app/Contents/MacOS/MongoG`.
For its DB path, start mongod externally and also set
`MONGOG_SMOKE_MONGO_URI`; packaged builds never launch
`mongodb-memory-server`.

## GitHub Actions releases

Kısa yayın kontrol listesi: [docs/RELEASE.md](RELEASE.md)

GitHub Actions creates releases only for a version tag matching `package.json`,
for example `v1.0.0`, or from a manual workflow run that selects an existing
tag. Branch and pull-request pushes do not start this workflow. The separate
`quality.yml` workflow gates pull requests and `main` pushes with typecheck,
lint, area-based unit and integration matrices, the Rust backend's own checks,
and six parallel E2E jobs that run the interface against that backend.
`packages.yml` builds unsigned packages of every platform when the packaging
changes, and the package for the [Microsoft Store](microsoft-store.md). The tag-based release workflow builds each package once with Tauri,
starts it, and shares it with the final release job through artifacts.

macOS release artifacts are signed with Apple Developer ID, notarized by Apple,
and stapled before upload. Windows publishes an explicitly `UNSIGNED` x64 NSIS
installer; Windows may show a SmartScreen or Unknown Publisher warning. Windows
updates use HTTPS and SHA-512 verification but do not have Authenticode publisher
verification. Linux publishes only the x64 RPM.

Create a protected GitHub environment named `release` and add the Apple secrets
documented in [docs/RELEASE.md](RELEASE.md); the macOS jobs stop without
them.

Release sequence:

```bash
npm version 1.0.0 --no-git-tag-version
git add package.json package-lock.json
git commit -m "release: v1.0.0"
git tag v1.0.0
git push origin main v1.0.0
```

The final job assembles the six official packages, verifies the complete set,
writes `SHA256SUMS.txt`, and generates `latest-mac.yml`, `latest.yml`, and
`latest-linux.yml` from the packages' actual SHA-512 hashes. It then creates a
draft GitHub Release and uploads all packages and metadata. A manual run from
the **Actions → Release → Run workflow** screen can rebuild an existing draft
tag; published release assets are never replaced automatically.

The app reads its updates from
`MONGOG_UPDATE_FEED_URL` (default `https://mongog.com/update`). macOS and
RPM-based Linux read `/update/latest-mac.yml` or `/update/latest-linux.yml` and
prompt before downloading. Windows reads `/update/latest.yml` only to detect a
new version, then directs the user to `https://mongog.com/releases`; it never
downloads or installs the package in-app. Each installation keeps a random UUID
v4 in its local `userData` database and sends it only as `X-MongoG-Device-Id`
with update-feed requests, allowing the server to count pseudonymous installations
without using hardware identifiers. Users can turn it off in Settings, or in the
Windows installer, which leaves `no-installation-id` in the data folder for the
next start. The UUID survives normal app updates and is
recreated only when local app data is removed or invalid, or when the setting is
turned off and on again. `/api/latest-version`
remains reserved for the website UI. A
release is publishable only after the six official artifacts and all three
generated manifests from `Assemble draft release` are deployed together: two macOS
DMGs, two macOS ZIPs, one explicitly unsigned Windows NSIS EXE and one Linux RPM.

## Layout

```
src/main        Electron main: window, IPC registry, supervisor, vault, smoke
src/preload     contextBridge typed facade (CJS, sandboxed)
src/renderer    React IDE shell, Welcome/Connections, Explorer, hybrid collection/query and admin workspaces
src/query-runtime  engine, cursor/stream registry, collection/admin operations
src/features/script-analysis  TS-AST parse/instrument/context (pure, tested)
src/shared      domain types, zod IPC schemas, errors, redaction, EJSON
scripts/        type extraction, spike checks
tests/          area-based unit + integration + isolated packaged Electron E2E
docs/adr        13 architecture decision records
docs/spikes     phase 0 verification report
```

## AI contributor docs (P0)

`CLAUDE.md` (shim → `AGENTS.md`) · `docs/architecture.md` ·
`docs/ipc-howto.md` · `docs/security-model.md` + `SECURITY.md` ·
`docs/runtime-lifecycle.md` · `docs/debugging.md` · `docs/testing.md` ·
`docs/packaging.md` · `docs/storage.md` · `docs/data-transfer.md` ·
`scripts/README.md` — read the relevant file
before changing its area. Workflow: `CONTRIBUTING.md`.

## Security notes (Phase 0 defaults)

contextIsolation+sandbox+no nodeIntegration · allowlisted zod-validated IPC ·
renderer assets served only from the bounded `mongog://bundle` protocol ·
no remote content · secrets only via safeStorage async API · redacted URIs
everywhere · production fuses configured (RunAsNode off — utilityProcess
unaffected, ASAR integrity on; NodeCliInspect kept ON for test builds only).
