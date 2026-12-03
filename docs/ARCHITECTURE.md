# Magic Mirror architecture

This document maps how the Rust core, Tauri desktop app, and macOS extensions fit together and where to hook in new features.

## System overview

```mermaid
flowchart LR
  Finder["macOS Finder"]
  FS["MirrorFinderSync.appex"]
  FP["MirrorProvider.appex"]
  Helper["mirror-fp-helper"]
  Tauri["Magic Mirror.app (Tauri + Rust)"]
  Core["mirror-core (Coordinator + Agents)"]
  Peers["Remote LAN/HTTPS Peers"]
  Cloud["S3 / MinIO / GCS"]

  Finder -->|"Right-click submenu"| FS
  FS -->|"tray-bridge.json + HTTP /tray/action"| Tauri
  Finder -->|"Cloud icons & hydration"| FP
  Tauri -->|"Domain register/remove"| Helper
  Tauri -->|"Embedded workers"| Core
  FP -->|"GET /v1/repos/{id}/projection & files"| Core
  Core <-->|"Chunks + commits + UDP LAN beacon"| Peers
  Core <-->|"RetainedStore (Object Lock / Hold)"| Cloud
```

## Unified macOS app bundle

`scripts/build_macos_app.sh` assembles a single signed `Magic Mirror.app` (`CFBundleIdentifier = art.arcane.magicmirror`):

```text
Magic Mirror.app/
  Contents/
    Info.plist                          # CFBundleIdentifier, CFBundleVersion, MirrorGroup, NSAllowsLocalNetworking
    MacOS/
      magic-mirror-desktop              # Tauri v2 + Rust coordinator, agents, and tray UI
      mirror-fp-helper                  # Headless Swift CLI using HostShared/DomainOperations.swift
    PlugIns/
      MirrorProvider.appex              # art.arcane.magicmirror.provider (sandboxed)
      MirrorFinderSync.appex            # art.arcane.magicmirror.findersync (sandboxed)
```

- The main binary and `mirror-fp-helper` run with Hardened Runtime and the team-scoped App Group entitlement (`<TEAM>.art.arcane.magicmirror`).
- Both `.appex` plugins run in the macOS App Sandbox with the same App Group.
- `magic-mirror-desktop` writes `tray-bridge.json` (containing the ephemeral loopback IPC URL, random bearer token, and current mirror states) into `~/Library/Group Containers/<TEAM>.art.arcane.magicmirror/tray-bridge.json`. `MirrorFinderSync.appex` reads it to render folder badges and dispatch right-click commands back to the tray app.
- On startup, `apps/desktop/src-tauri/src/macos_setup.rs` ensures the bundle is in `~/Applications` (or `/Applications`), runs `lsregister` and `pluginkit`, removes stale build-directory plugin registrations, and checks `pluginkit -m -A -v` to drive the UI's setup banner.

## Coordinator REST API (`crates/mirror-core`)

Every endpoint below is wrapped by `mirror_core::api::CoordinatorClient` and `RepoClient`. Legacy `/v1/*` routes map to the `default` repository for backward compatibility.

| Method & path | Auth | Purpose |
| --- | --- | --- |
| `GET /v1/health` | Public | Liveness, protocol version, uptime, repo count, cloud status |
| `POST /v1/join` | Invite code | Redeem an `mm1:` invite key and enroll a new device |
| `GET /v1/repos` | Device | List repositories accessible to the authenticated device |
| `POST /v1/repos` | Write / Admin | Create or ensure a repository |
| `GET /v1/repos/{id}` | Device | Fetch repository config |
| `PATCH /v1/repos/{id}` | Write / Admin | Update repository name or `minIndependentCopies` (`>= 1`) |
| `GET /v1/repos/{id}/snapshot` | Device | Full latest catalog snapshot |
| `GET /v1/repos/{id}/projection` | Device | Protected-only snapshot exposed to Finder File Provider |
| `GET /v1/repos/{id}/history` | Device | Revision history (optional `?path=...` filter) |
| `POST /v1/repos/{id}/restore` | Write / Admin | Create a new revision restoring a historical revision's manifest |
| `POST /v1/repos/{id}/conflicts/resolve` | Write / Admin | Resolve a `.conflict-*` copy (`keep-main` or `keep-conflict`) |
| `GET /v1/repos/{id}/events` | Device | Real-time SSE push stream for commits, restores, and resolutions |
| `GET /v1/repos/{id}/chunk-sources/{rev}` | Device | Online peer URLs and short-lived HMAC `X-Mirror-Grant` tokens |
| `POST /v1/repos/{id}/commit` | Write / Admin | Idempotent proposal commit with conflict copy preservation |
| `POST /v1/repos/{id}/chunks/{digest}` | Write / Admin | Stage a verified chunk directly (used by writable File Provider) |
| `GET /v1/repos/{id}/objects/{rev}/{digest}` | Device | Fetch a verified chunk from live peers, staging store, or cloud |
| `GET /v1/repos/{id}/files/{rev}` | Device | Stream a full verified file for Finder hydration |
| `GET /v1/repos/{id}/protection/{rev}` | Device | Verify durability before allowing eviction |
| `GET /v1/repos/{id}/protection-match` | Device | Verify durability by `(path, digest, size)` |
| `POST /v1/repos/{id}/announce` | Device | Announce locally held revisions for peer routing |
| `POST /v1/repos/{id}/unannounce` | Device | Withdraw peer availability (called on Disconnect) |
| `GET /v1/repos/{id}/availability` | Device | List peer and cloud holders for every current revision |
| `GET /v1/repos/{id}/activity` | Device | Live stats (`activePeers`, `bytesServed`) and recent event feed |
| `GET /v1/repos/{id}/invites` | Write / Admin | List active non-expired invite codes |
| `POST /v1/repos/{id}/invites` | Write / Admin | Create a new `mm1:` invite key |
| `DELETE /v1/repos/{id}/invites/{code}` | Write / Admin | Revoke an invite code |
| `GET /v1/repos/{id}/members` | Device | List enrolled members and last-seen timestamps |
| `PATCH /v1/repos/{id}/members/{dev}` | Write / Admin | Change role, peer URL, or revoke/restore access |
| `DELETE /v1/repos/{id}/members/{dev}` | Write / Admin | Remove a member device |

## Desktop IPC commands (`apps/desktop/src-tauri/src/commands.rs`)

All frontend calls go through `apps/desktop/src/lib/tauri.ts`:

- **Dashboard & settings:** `get_dashboard`, `set_paused`, `save_settings`, `discover_lan_peers`, `pick_folder`, `run_chunk_gc`
- **Mirrors:** `share_folder`, `join_repository`, `upsert_group`, `remove_group`, `disconnect_mirror`, `connect_mirror`, `destroy_mirror_materialize`, `destroy_mirror_delete`, `get_repo_availability`, `get_repo_history`, `restore_file_revision`, `resolve_conflict`
- **Invites & members:** `create_repo_invite`, `list_repo_invites`, `revoke_repo_invite`, `list_live_members`, `update_live_member`, `upsert_membership`, `remove_membership`
- **macOS extensions:** `get_extension_health`, `setup_macos_extensions`, `open_extension_settings`

## How to extend Magic Mirror

### Adding a new coordinator endpoint

1. Define request/response structs in `crates/mirror-core/src/model.rs` with `#[serde(rename_all = "camelCase")]`.
2. Add the route and handler in `crates/mirror-core/src/coordinator/handlers.rs` (and any shared business logic in `coordinator/mod.rs`).
3. Add the typed method to `CoordinatorClient` or `RepoClient` in `crates/mirror-core/src/api.rs`.
4. Add an integration test in `crates/mirror-core/src/tests.rs`.
5. If exposed in the tray app, add a thin handler in `apps/desktop/src-tauri/src/commands.rs`, register it in `src-tauri/src/lib.rs`, and add the TypeScript wrapper in `apps/desktop/src/lib/tauri.ts` + `types.ts`.

### Adding a new cloud retention backend

1. Create a module in `crates/mirror-core/src/` implementing `crate::store::RetainedStore` (`put`, `read`, `verify`). Ensure every write enforces immutability/retention and every read verifies SHA-256 against the requested `Digest`.
2. Wire configuration flags into `crates/mirror-cli/src/main.rs` and `apps/desktop/src-tauri/src/state.rs` + `worker.rs` (`MultiRetainedStore` accepts any number of named backends).
3. Add a failure-injection test in `crates/mirror-core/src/tests.rs`.

### Adding a new Finder right-click action

1. Add the menu item and action selector in `macos/FinderSync/FinderSync.swift` sending the action name to `/tray/action`.
2. Handle the action in `apps/desktop/src-tauri/src/ipc.rs` and emit a `finder-action` event if the tray window should open or display feedback.
3. Handle the emitted `FinderActionPayload` in `apps/desktop/src/App.tsx`.
