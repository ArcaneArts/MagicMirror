# Magic Mirror

Magic Mirror synchronizes two ordinary folders through a local coordinator. The optional MinIO backend keeps verified, versioned copies. A signed macOS app presents protected files in a read-only Finder location that downloads content on demand. Edit in the original working folder, not in the Finder location.

This v1 runs on numeric loopback. The local acceptance tests don't need AWS credentials, a Google account, or an iCloud login. Same-Mac MinIO testing simulates an independent storage provider; it does not protect against loss of the Mac.

## Run the local tests

Install Go 1.25 or later, a C toolchain for SQLite, PostgreSQL with `initdb` and `postgres` on `PATH`, Git, and Python 3.10 or later. Run these commands as a normal user from the checkout:

```sh
go test -race ./...
go vet ./...
python3 scripts/acceptance.py peer
```

The peer runner creates two separate writable directories and checks both sync directions. It starts its own PostgreSQL server and does not start MinIO. Look for `QA_EVT` pass lines and the `Artifacts:` path.

For the MinIO scenario, use the tested server source revision or supply a binary from that release:

```sh
tools=$(mktemp -d /tmp/mirror-tools.XXXXXXXX)
GOBIN="$tools" go install github.com/minio/minio@RELEASE.2025-09-07T16-13-09Z
python3 scripts/acceptance.py minio --minio-bin "$tools/minio"
```

The runner creates a new bucket with Object Lock, generates disposable credentials, and verifies that the requested object version cannot be deleted while the legal hold is active. It also checks interrupted upload, an unavailable provider, and restore from MinIO with the seeder stopped. A separate `mirrorqa` build simulates independent placement. The normal build rejects same-host placement for offload.

## Start two working folders

The following example runs a disposable peer-only setup in one terminal. Use free ports or change all matching port references. The last `wait` keeps the session running while you work in the folders from another terminal.

```sh
umask 077
lab=$(mktemp -d /tmp/mirror-local.XXXXXXXX)
mkdir "$lab/alpha" "$lab/beta" "$lab/socket"
go build -o "$lab/mirror" ./cmd/mirror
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
python3 scripts/finder_acceptance.py --app "$app" --minio-bin "$tools/minio"
```

1. In Finder, select **Magic Mirror** under **Locations** when the runner prints the test domain. Click **Enable** if Finder asks. If macOS asks whether the terminal may open files in the test domain, allow access to that disposable domain. Don't grant broader disk access or change OS security settings.
2. In list view, look for **Not Downloaded**. The runner checks dataless flags and zero allocated blocks before reading `multi.bin`. It then pins `folder` and waits for the child to download without reading it first.
3. Wait for the runner to say the seeder is stopped and ask for the menu action. Right-click `multi.bin` in that test domain and choose **Remove Download**, not **Move to Trash**. The runner checks that the placeholder remains, the catalog revision is unchanged, and a read returns the original bytes from MinIO.
4. Wait for the remaining busy-file and concurrent-update checks. The runner removes the domain it created and stops its processes. If interrupted, use the reported domain UUID with `"$app/Contents/MacOS/Magic Mirror" --qa remove <uuid>`. Remove only the disposable app copy and test directories you no longer need. Temporary logs may include fixture file names and local device tokens; don't share the whole artifact directory.

If registration reports `NSFileProviderErrorDomain -2001` with underlying `-2014`, launch the signed bundle from `~/Applications`, not its build directory or `/tmp`. If the domain is registered but won't enumerate, check the **Enable** banner in Finder. `fileproviderctl evaluate <fixture-path>` reports download state without reading the file.

The app can also connect an existing collection using a read-only device token. Its folder picker names the separate Finder view; it does not run the CLI agent, move the source folder, or replace it with placeholders. Selecting a domain shows its current **Kept Downloaded** (pinned) paths, any **Pending / Unprotected Revisions** held back from Finder, any **Conflicts**, and the last actionable error or failed offload reason. Use **Keep Downloaded** or **Unpin** for a path, with a blank path for the whole collection. The app's **Remove Download** works on a hydrated, unpinned file (including a clean older local revision whose exact bytes match a retained historical revision) and fails closed if it cannot verify a retained copy of the local bytes. Finder's own clean-file offload relies on the durable hold established before Magic Mirror serves the content. Pass `--non-interactive` to `scripts/finder_acceptance.py` to run the headless File Provider verification suite without manual Finder menu prompts.

## Scope and evidence

See [observed acceptance results](docs/V1-ACCEPTANCE.md) and the [implementation plan](docs/PLAN.md). This build handles regular files in one collection. It does not provide writable Finder callbacks, a background macOS installer, LAN pairing, live AWS or GCS validation, or automatic repair of a revision that could not be uploaded. A later successful upload can advance the Finder view; an unprotected revision does not replace the last protected file there. History is not purged automatically.

For Git, stop editors and Git operations before running both agents with `--quiesced-git`. The test covers a disposable standalone repository and checks both index and working-tree state. Activation is per file, not an atomic repository generation. Linked worktrees, submodules, and arbitrary live Git updates are not covered.
