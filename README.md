# Magic Mirror

Magic Mirror syncs ordinary folders between your Macs over LAN or HTTPS and exposes remote folders in Finder as on-demand cloud files. You keep full local folders on machines that seed data, and mount cloud placeholders on machines where you want quick access without copying every gigabyte up front.

Everything runs on your own hardware. No cloud account is required for peer-to-peer sync. When you want off-machine durability even while your other Macs are asleep, you can attach an S3/MinIO bucket with Object Lock, a Google Cloud Storage bucket, or both at once.

## What it does

- **Menu bar app (`apps/desktop`).** Runs the embedded Rust coordinator, per-folder sync workers, and UDP LAN discovery from a compact system tray window.
- **Finder right-click menu (`macos/FinderSync`).** Right-click any folder in Finder to create a seed mirror, join an existing mirror with an `mm1:` invite key, disconnect or reconnect networking without losing local change indexing, or destroy a mirror (either materialize all files locally and keep them, or disconnect first and delete locally).
- **On-demand cloud files (`macos/Provider`).** Mounts joined mirrors in Finder with native cloud download icons (`SF_DATALESS`, zero allocated blocks until opened) and lets you pin folders (`Keep Downloaded`) or evict verified copies (`Remove Download`).
- **Durability safety floor.** Magic Mirror refuses to offload or evict a file unless at least `min_independent_copies` (always `>= 1`) verified copies exist on other hosts or an external cloud store.
- **Safe local editing.** Agents watch folders via OS file events (FSEvents on macOS), react to remote changes over SSE push streams, respect `.mirrorignore` rules, wait for a quiet settle window (default 2 seconds) before capturing changes, preserve concurrent edits as `.conflict-<device>-<revision>` copies instead of overwriting, and defer active Git repositories until `.git/*.lock` files clear.
- **Direct peer transfers & pinned TLS.** Peers download chunks directly from online peers using short-lived HMAC grants (`X-Mirror-Grant`) with automatic fallback to the coordinator or cloud. Optional self-signed TLS pins the server's SHA-256 certificate fingerprint inside `mm1:` invite keys.

## Quickstart on macOS

Install Rust (1.85+), Node.js (22+) with `pnpm`, Xcode, and `xcodegen`.

Build and install the unified signed `Magic Mirror.app` (Tauri tray app + `mirror-fp-helper` + `MirrorProvider.appex` + `MirrorFinderSync.appex`) into `~/Applications`:

```sh
./scripts/build_macos_app.sh --debug --install
```

The script auto-detects your local Apple Development signing certificate and Team ID, signs the bundle inside-out with Hardened Runtime and matching App Group entitlements, verifies the signature with `codesign --verify --strict --deep`, copies the app to `~/Applications/Magic Mirror.app`, and registers both extensions via `pluginkit`.

On startup, Magic Mirror checks extension registration automatically. If macOS requires manual approval under **System Settings -> Login Items & Extensions**, the tray window displays a compact **Finder Integration** banner with a direct button to open that pane and clears itself as soon as both extensions report enabled.

For fast UI iteration without repackaging the full app bundle:

```sh
cd apps/desktop
pnpm install
pnpm tauri dev
```

## Run tests and verification

Install PostgreSQL (`initdb` and `postgres` on `PATH`) and Python 3.10+ for the end-to-end acceptance suite:

```sh
cargo test --workspace
cargo test -p mirror-core --test cluster_sim
cargo clippy --workspace --all-targets -- -D warnings
(cd apps/desktop && pnpm test && pnpm build)
python3 scripts/acceptance.py peer
```

To spin up an interactive local 3-node sandbox (`alpha/`, `beta/`, `gamma/` plus live `mm1:` invite keys) on one machine:

```sh
python3 scripts/sandbox.py
```

To run the S3/MinIO Object Lock acceptance suite, supply a MinIO binary built from `RELEASE.2025-09-07T16-13-09Z`:

```sh
python3 scripts/acceptance.py minio --minio-bin /path/to/minio
```

To run the headless macOS File Provider acceptance suite against an installed bundle:

```sh
python3 scripts/finder_acceptance.py --app "$HOME/Applications/Magic Mirror.app" --minio-bin /path/to/minio --non-interactive
```

## CLI usage

The `mirror` CLI (`crates/mirror-cli`) can run standalone coordinators, headless seeders, and management queries:

```sh
cargo run -p mirror-cli -- health --server http://127.0.0.1:8100
cargo run -p mirror-cli -- discover
cargo run -p mirror-cli -- repo list --server http://127.0.0.1:8100
cargo run -p mirror-cli -- invite --server http://127.0.0.1:8100 --repo default --role read
cargo run -p mirror-cli -- invites list --server http://127.0.0.1:8100 --repo default
cargo run -p mirror-cli -- members --server http://127.0.0.1:8100 --repo default
```

## Repository structure

| Path | Responsibility |
| --- | --- |
| `crates/mirror-core` | Sync engine, multi-repo coordinator, typed `CoordinatorClient`, SQLite/Postgres persistence, chunk stores, S3/GCS backends, LAN discovery |
| `crates/mirror-cli` | Command-line coordinator, headless sync agent, invite/repo/member admin commands |
| `apps/desktop/src-tauri` | Tauri v2 desktop runtime, embedded worker manager, Finder IPC bridge, macOS extension auto-setup |
| `apps/desktop/src` | React + TypeScript + Tailwind + shadcn/ui tray interface and shared UI component library |
| `macos/` | Swift File Provider extension, Finder Sync extension, shared `HostShared` domain operations, and `mirror-fp-helper` CLI |
| `scripts/` | Unified macOS bundle build script and Python peer/MinIO/Finder acceptance runners |

## Documentation

- [AGENTS.md](AGENTS.md) covers coding standards, module boundaries, required component reuse, and pre-commit checks for human contributors and AI agents.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) documents the coordinator REST API, Tauri IPC commands, macOS extension bridges, and how to extend each layer.
- [docs/UI-STANDARDS.md](docs/UI-STANDARDS.md) lists every reusable UI component, its props, and layout conventions.
- [docs/QA-CHECKLIST.md](docs/QA-CHECKLIST.md) gives step-by-step manual QA flows across two Macs, Finder cloud icons, and cloud offload backends.
- [docs/V1-ACCEPTANCE.md](docs/V1-ACCEPTANCE.md) and [docs/PLAN.md](docs/PLAN.md) record baseline design notes and acceptance runs.
