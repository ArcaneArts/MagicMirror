# Contributor and agent guide

Read this file before changing code in Magic Mirror. It defines where code belongs, which abstractions you must reuse, and how to verify changes.

## Core safety invariants

Never relax these guarantees:

1. **Offload durability floor.** `min_independent_copies` is always clamped to `>= 1`. Never evict or report a file as protected unless at least that many independent verified copies exist outside the requesting host.
2. **Fail-closed verification.** Every chunk read from local disk, a peer, or cloud storage is verified against its expected length and SHA-256 digest before use.
3. **Disconnect before delete.** Destroying a mirror with local deletion must mark the mirror disconnected and stop its sync worker before touching local files so delete tombstones never propagate to peers.
4. **TOCTOU-safe eviction.** macOS File Provider eviction must re-check `lstat`/`fstat` metadata and content digest via `DomainOperations` before calling `NSFileProviderManager.evictItem`.
5. **Private secret permissions.** Persisted state files, invite configs, and `tray-bridge.json` are written atomically (temp file + rename) with mode `0600`.
6. **No focus stealing.** Automated builds, helpers, and background startup tasks must never steal macOS window focus from the user.

## Rust standards (`crates/` and `apps/desktop/src-tauri/`)

### Use typed APIs and traits

- **Coordinator HTTP calls.** Always use `mirror_core::api::CoordinatorClient` and `client.repo(repo_id)` (`RepoClient`). Do not construct raw `/v1/repos/...` URLs outside `crates/mirror-core/src/api.rs` and `crates/mirror-core/src/coordinator/handlers.rs`.
- **HTTP client pooling.** Use `mirror_core::http_util::Client::new(...)`, which shares a pooled `reqwest::Client` across the process. Do not call `reqwest::Client::new()` inside polling loops or request handlers.
- **Storage backends.** Implement `mirror_core::store::ChunkStore` for local chunk caches and `mirror_core::store::RetainedStore` for remote retention backends. Combine multiple cloud stores with `MultiRetainedStore` (which puts and verifies concurrently).
- **Structured errors.** Use `mirror_core::http_util::ApiError` for HTTP client errors so callers can branch on status codes (`is_not_found()`, `is_unauthorized()`, `is_conflict()`) instead of string matching.

### Module boundaries

Keep files focused by responsibility:

- `crates/mirror-core/src/coordinator/`
  - `mod.rs`: `Coordinator` domain methods and constructors
  - `types.rs`: `Receipt`, `Ledger`, `RepoState`, `ClusterState`, `Telemetry`
  - `persistence.rs`: SQLite and PostgreSQL storage transactions
  - `merge.rs`: Deterministic conflict resolution, tree validation, device validation
  - `handlers.rs`: Axum route wiring and HTTP handlers
- `apps/desktop/src-tauri/src/`
  - `lib.rs`: Tauri app bootstrap, state wiring, window lifecycle
  - `commands.rs`: All `#[tauri::command]` handlers
  - `ipc.rs`: Loopback Finder Sync action server (`/tray/action`)
  - `tray.rs`: Menu bar tray icon and menu events
  - `state.rs`: Persisted `StateStore`, `tray-bridge.json`, and live status polling
  - `worker.rs`: Embedded coordinator/agent lifecycle and File Provider host invocation
  - `macos_setup.rs`: macOS extension discovery, `pluginkit` registration, health checks, and System Settings launcher

Keep `apps/desktop/src-tauri` compiling on non-macOS hosts by guarding macOS-only code behind `#[cfg(target_os = "macos")]` with clean no-op fallbacks.

## Frontend UI standards (`apps/desktop/src/`)

### Reuse shared components first

All panels and modals MUST build from the shared component catalog instead of writing custom wrappers inline. See [docs/UI-STANDARDS.md](docs/UI-STANDARDS.md) for full prop signatures and examples.

- **Primitives (`src/components/ui/`):** `Button`, `Input`, `Select`, `Badge`, `Card`, `Label`, `Switch`, `Tabs`, `Progress`, `Separator`.
- **Reusable compositions (`src/components/common/`):** Import from `@/components/common`:
  - `SectionCard` for every titled card block with optional icon and header actions
  - `ModalDialog` for every modal overlay (handles Escape key, backdrop, header, close button, and footer)
  - `NoticeBanner` for all inline success, error, warning, and info banners
  - `FormField` for labeled inputs and selects
  - `FolderPickerInput` for folder path fields with native browse button and basename callback
  - `SettingToggleRow` for label + `Switch` rows
  - `StatTile` for overview KPI tiles
  - `ListRow` for bordered item rows (peers, devices, members, activity)
  - `EmptyState` for empty lists
  - `CopyActionButton` for clipboard actions with automatic 2-second checkmark feedback

**Rule for future agents:** Never write raw `<select className="...">`, custom modal overlay `div`s, hand-styled notice boxes, or duplicate folder picker buttons inside feature panels. If a new visual pattern appears in two places, extract it into `src/components/common/`, export it from `src/components/common/index.ts`, and document it in [docs/UI-STANDARDS.md](docs/UI-STANDARDS.md).

### TypeScript and UX conventions

- Put all Tauri `invoke(...)` wrappers (with browser-preview mocks when `!isTauri`) in `src/lib/tauri.ts`. Never call `invoke()` directly inside React components.
- Put all IPC data types in `src/lib/types.ts` and shared formatting helpers (`formatBytes`, `pathBasename`, `sanitizeDeviceId`) in `src/lib/format.ts`.
- Avoid `any` and `as` casts. Narrow select values and external input explicitly.
- Keep UI text brief and direct. Do not add explanatory filler or internal implementation terms ("Pure Rust core", "system tray control surface", "embedded daemon") to user-facing labels.

## macOS Swift standards (`macos/`)

- `macos/Shared/` is compiled into `MirrorProvider.appex` (`APPLICATION_EXTENSION_API_ONLY: YES`). Only put extension-safe code there (`Catalog.swift`, models, HTTP client).
- `macos/HostShared/` holds host-only File Provider management (`DomainOperations.swift`). Both `MagicMirror` and `MirrorFPHelper` include it so CLI and SwiftUI hosts share identical registration, pinning, and TOCTOU-safe eviction logic.
- Both embedded extensions (`art.arcane.magicmirror.provider` and `art.arcane.magicmirror.findersync`) must keep the host bundle ID prefix (`art.arcane.magicmirror`), matching `CFBundleVersion`, and matching `MirrorGroup` (`<TEAM>.art.arcane.magicmirror`).
- Always edit `macos/project.yml` and regenerate `MagicMirror.xcodeproj` via `xcodegen generate --spec macos/project.yml` rather than hand-editing `.pbxproj`.

## Verification before committing

Run the checks that cover your changes before committing:

```sh
# Rust core, CLI, multi-node chaos simulator, and Tauri backend
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# Desktop frontend unit tests and production build
(cd apps/desktop && pnpm test && pnpm build)

# Unified signed macOS bundle (when touching macos/, scripts/, or tauri.conf.json)
./scripts/build_macos_app.sh --debug --install

# End-to-end peer sync acceptance (when touching mirror-core sync/coordinator logic)
python3 scripts/acceptance.py peer
```
