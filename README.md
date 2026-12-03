# Magic Mirror

Magic Mirror synchronizes ordinary folders through a local coordinator written in **pure Rust** (`crates/mirror-core`, `crates/mirror-cli`), includes a **Tauri v2 + Vite + shadcn/ui** system tray desktop control surface (`apps/desktop`), supports an optional versioned S3/MinIO Object Lock backend, and provides a signed macOS **File Provider** extension (`macos/`) for read-only on-demand browsing in Finder. Edit files in the synced working folders, not in the Finder projection.

This v1 runs on numeric loopback. The local acceptance tests don't need AWS credentials, a Google account, or an iCloud login. Same-Mac MinIO testing simulates an independent storage provider; it does not protect against loss of the Mac.

## Run the local tests

Install Rust (1.85+ / Cargo), PostgreSQL with `initdb` and `postgres` on `PATH`, Git, Python 3.10+, and Node.js 22+ with `pnpm`. Run these commands as a normal user from the checkout:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/acceptance.py peer
```

The peer runner creates two separate writable directories and checks both sync directions, live unsaved-edit protection, offline/delete-vs-edit conflicts, build settle churn, Git lockfile deferral, and quiesced Git reconstruction. It starts its own PostgreSQL server and does not start MinIO. Look for `QA_EVT` pass lines and the `Artifacts:` path.

For the MinIO scenario, supply a MinIO binary built from `RELEASE.2025-09-07T16-13-09Z`:

```sh
python3 scripts/acceptance.py minio --minio-bin /path/to/minio
```

The runner creates a new bucket with Object Lock, generates disposable credentials, and runs the Rust integration test (`cargo test -p mirror-core --test s3_integration`) proving MinIO refuses deletion of a legal-held exact version. It also checks multi-source peer+MinIO reads, corrupt MinIO chunk fallback to peer, interrupted upload, corrupt sole-source fail-closed behavior, an unavailable provider, and restore from MinIO with the seeder stopped. A separate `--features mirrorqa` build simulates independent placement; the default build rejects same-host placement for offload.

## Run the system tray desktop app (Tauri + Vite + shadcn/ui)

The managed system tray app lives in `apps/desktop` and embeds `mirror-core`'s SQLite multi-repo coordinator, per-folder sync agents, and UDP LAN discovery beacon directly in Rust. It provides a menu bar tray icon (left-click to show/hide, right-click menu to toggle window, pause/resume sync, or quit) and management views for:

- **Overview:** Embedded Rust coordinator status, LAN advertise URL, active workers, live sync progress & protection bar, recent activity feed, and **Scan LAN** peer discovery.
- **Members:** Live coordinator memberships per repository with role badges and instant revoke/restore.
- **Groups:** **Share Local Folder as Repository** (starts syncing and copies an `mm1:...` invite key) and **Join Remote Repository via Key** (choose **On-Demand Finder Cloud Icons** or **Full Sync** destination folder).
- **Settings:** Embedded coordinator port, LAN sharing (`0.0.0.0`), quiet settle delay, quiesced-Git toggle, tray preferences, and optional **S3 / MinIO** + **Google Cloud Storage (GCS)** cloud offload backends.

See [`docs/QA-CHECKLIST.md`](docs/QA-CHECKLIST.md) for the complete two-computer LAN, Finder cloud icon, and cloud offload QA walkthrough.

```sh
cd apps/desktop
pnpm install
pnpm build
pnpm tauri dev
```

To build a unified signed macOS `Magic Mirror.app` bundle (embedding the Tauri tray app, `mirror-fp-helper`, `MirrorProvider.appex`, and `MirrorFinderSync.appex`) and install it into `~/Applications`:

```sh
./scripts/build_macos_app.sh --debug --install
```

On launch, the desktop app automatically registers both macOS extensions (`pluginkit` + LaunchServices), prepares the shared App Group container, and shows a compact **Finder Integration** setup banner with a 1-click **System Settings** button if macOS still requires toggling the extension on.

The desktop app persists its local configuration to `~/Library/Application Support/MagicMirror/desktop-state.json` (mode `0600`), enforces the offload safety floor (`>= 1` independent copy), and streams live snapshot, protection, pending-revision, and conflict telemetry when pointed at a running loopback coordinator with a device token.

## Start two working folders

The following example runs a disposable peer-only setup in one terminal. Use free ports or change all matching port references. The last `wait` keeps the session running while you work in the folders from another terminal.

```sh
umask 077
lab=$(mktemp -d /tmp/mirror-local.XXXXXXXX)
mkdir "$lab/alpha" "$lab/beta" "$lab/socket"
cargo build -p mirror-cli --bin mirror
cp target/debug/mirror "$lab/mirror"
initdb -D "$lab/pg" -A trust --no-instructions
pg_ctl -D "$lab/pg" -l "$lab/postgres.log" -o "-h '' -k $lab/socket -p 18199" -w start
export MIRROR_POSTGRES_DSN="host=$lab/socket port=18199 dbname=postgres sslmode=disable"
export MIRROR_PEER_SECRET=$(openssl rand -hex 32)
alpha_token=$(openssl rand -hex 32)
beta_token=$(openssl rand -hex 32)
printf '[{"id":"alpha","secret":"%s","peer":"http://127.0.0.1:18101","write":true},\n{"id":"beta","secret":"%s","peer":"http://127.0.0.1:18102","write":true}]\n' \
  "$alpha_token" "$beta_token" > "$lab/devices.json"
"$lab/mirror" coordinator --devices "$lab/devices.json" --listen 127.0.0.1:18100 > "$lab/coordinator.log" 2>&1 &
coordinator=$!
MIRROR_DEVICE_SECRET="$alpha_token" "$lab/mirror" agent --server http://127.0.0.1:18100 \
  --listen 127.0.0.1:18101 --root "$lab/alpha" --state "$lab/alpha-state" > "$lab/alpha.log" 2>&1 &
alpha=$!
MIRROR_DEVICE_SECRET="$beta_token" "$lab/mirror" agent --server http://127.0.0.1:18100 \
  --listen 127.0.0.1:18102 --root "$lab/beta" --state "$lab/beta-state" > "$lab/beta.log" 2>&1 &
beta=$!
trap 'kill "$alpha" "$beta" "$coordinator" 2>/dev/null; pg_ctl -D "$lab/pg" -m fast -w stop' EXIT
printf 'Edit files in %s/alpha or %s/beta\n' "$lab" "$lab"
wait
```

Create `hello.txt` in `alpha`, then wait for it to appear in `beta`. Edit `beta/hello.txt` and check `alpha`. The agent waits two seconds after the last observed write before it captures a change. Conflict copies use a `.conflict-<device>-<revision>` suffix. Keep agent state outside the working folders and on the same volume. Don't delete the state directories, PostgreSQL data, or MinIO data to make a sync problem go away.

## Test in Finder

Install Xcode and XcodeGen. Choose a local Apple Development signing identity, then set `TEAM` to the actual signing team ID and `SIGNING_IDENTITY` to the identity hash from `security find-identity -v -p codesigning`. Use the same team and App Group on both targets:

```sh
xcodegen generate --spec macos/project.yml
xcodebuild -project macos/MagicMirror.xcodeproj -scheme MagicMirror \
  -configuration Debug -derivedDataPath .build/macos \
  DEVELOPMENT_TEAM="$TEAM" CODE_SIGN_STYLE=Manual CODE_SIGN_IDENTITY="$SIGNING_IDENTITY" \
  MIRROR_APP_GROUP="$TEAM.art.arcane.magicmirror" build
mkdir -p "$HOME/Applications"
install_dir=$(mktemp -d "$HOME/Applications/MagicMirrorQA.XXXXXXXX")
app="$install_dir/Magic Mirror.app"
ditto '.build/macos/Build/Products/Debug/Magic Mirror.app' "$app"
codesign --verify --strict --deep "$app"
python3 scripts/finder_acceptance.py --app "$app" --minio-bin /path/to/minio
```

Pass `--non-interactive` to `scripts/finder_acceptance.py` to run the headless File Provider verification suite without manual Finder menu prompts.

1. In Finder, select **Magic Mirror** under **Locations** when the runner prints the test domain. Click **Enable** if Finder asks. If macOS asks whether the terminal may open files in the test domain, allow access to that disposable domain. Don't grant broader disk access or change OS security settings.
2. In list view, look for **Not Downloaded**. The runner checks dataless flags and zero allocated blocks before reading `multi.bin`. It then pins `folder` and waits for the child to download without reading it first.
3. Wait for the runner to say the seeder is stopped and ask for the menu action. Right-click `multi.bin` in that test domain and choose **Remove Download**, not **Move to Trash**. The runner checks that the placeholder remains, the catalog revision is unchanged, and a read returns the original bytes from MinIO.
4. Wait for the remaining busy-file, pre-commit older-revision, and concurrent-update checks. The runner removes the domain it created and stops its processes.

## Scope and evidence

See [observed acceptance results](docs/V1-ACCEPTANCE.md) and the [implementation plan](docs/PLAN.md). This build handles regular files in one collection. It does not provide writable Finder callbacks, a background macOS installer, LAN pairing, live AWS or GCS validation, or automatic repair of a revision that could not be uploaded. A later successful upload can advance the Finder view; an unprotected revision does not replace the last protected file there. History is not purged automatically.

For Git, stop editors and Git operations before running both agents with `--quiesced-git`. The test covers a disposable standalone repository and checks both index and working-tree state. Activation is per file, not an atomic repository generation. Linked worktrees, submodules, alternates, and arbitrary live Git updates are deferred and not synced.
