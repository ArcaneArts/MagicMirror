# Magic Mirror Comprehensive QA Checklist

Use this playbook to QA every feature across single-Mac, two-Mac LAN, cloud offload (MinIO/S3 & GCS), Finder File Provider, and the Tauri system tray desktop app.

## 1. Automated Core & Integration Baseline

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
(cd apps/desktop && pnpm build)
python3 scripts/acceptance.py peer
python3 scripts/acceptance.py minio --minio-bin /path/to/minio
```

## 2. Two-Computer Resilio-Style LAN Sync & Finder Cloud Icons (No Cloud Required)

### Prerequisites on both Macs
1. Build and install the unified signed `Magic Mirror.app` (Tauri tray app + embedded `MirrorProvider.appex`, `MirrorFinderSync.appex`, and `mirror-fp-helper`) into `~/Applications/Magic Mirror.app`:
   ```sh
   ./scripts/build_macos_app.sh --debug --install
   ```
   *(Pass `--team` and `--identity` if you have multiple signing certificates; otherwise the script auto-detects your local Apple Development identity. On startup, Magic Mirror automatically registers both extensions and surfaces a guided **Finder Integration** banner if macOS requires toggling them on in **System Settings → Login Items & Extensions**.)*
2. Launch `~/Applications/Magic Mirror.app` (or `cd apps/desktop && pnpm tauri dev` during UI iteration — dev mode automatically detects and syncs the extension host into `~/Applications`).

### Walkthrough
- [ ] **Computer A — Share a folder:**
  1. Click the Magic Mirror tray icon -> open **Groups**.
  2. Under **Share Local Folder as Repository**, click **Browse**, choose a test folder with sample files, name it, and click **Share Folder & Copy Invite Key**.
  3. Confirm the card shows `Worker live` and the **Overview** tab shows `Embedded Rust live` with your LAN URL (`http://<LAN-IP>:8100`).
- [ ] **Computer B — Discover & Join (On-Demand Finder Cloud Icons):**
  1. Open **Overview** -> click **Scan LAN** -> verify Computer A appears under **Nearby LAN Peers**.
  2. Open **Groups** -> under **Join Remote Repository via Key**, paste the `mm1:...` key from Computer A.
  3. Select **On-Demand (Finder Cloud Icons)** and click **Join Repository**.
  4. Open **Finder -> Locations -> Magic Mirror** (click **Enable** if macOS prompts).
  5. Verify files appear immediately with the native Finder cloud icon at `0` allocated blocks (`Not Downloaded`).
  6. Click the Finder cloud icon (or open a file) -> verify bytes stream directly from Computer A over LAN and match SHA-256.
  7. Right-click the file -> **Remove Download** -> verify it returns to a cloud placeholder while Computer A's original remains untouched.
- [ ] **Computer B — Join in Full Sync Mode (Bidirectional):**
  1. On Computer A, click **Write Key** on the repo card to copy a read-write `mm1:...` key.
  2. On Computer B, join using **Full Sync (Local Folder)** and pick an empty destination folder.
  3. Edit a file on Computer B -> verify it settles after 2s and arrives on Computer A.
  4. Edit the same file on both machines while one is paused -> resume -> verify a `.conflict-*` copy preserves both versions.
- [ ] **Membership Management & Revocation:**
  1. On Computer A -> open **Members** -> select the repository -> verify Computer B appears with its `hostId` and role.
  2. Click the revoke button next to Computer B -> verify Computer B can no longer read or commit new changes.
  3. Click restore -> verify access resumes.

## 3. Cloud Offload Backends (S3 / MinIO & Google Cloud Storage)

- [ ] **S3 / MinIO:** Configure `S3 Endpoint`, `S3 Bucket` (Object Lock enabled), credentials, and `Count S3 endpoint as external` in **Settings** (or via CLI `--s3 --bucket --s3-external`). Stop Computer A -> confirm Computer B can still hydrate evicted files from S3/MinIO.
- [ ] **Google Cloud Storage (GCS):** Configure `GCS Bucket` and `GCS OAuth Bearer Token` (or CLI `--gcs-bucket` with `MIRROR_GCS_TOKEN`). Confirm objects are written with `ifGenerationMatch=0` and `temporaryHold: true`, verified before offload, and readable with Computer A offline.
- [ ] **Multi-Backend Fan-Out:** Configure BOTH S3 and GCS simultaneously -> verify writes replicate to both and reads fail over seamlessly if one backend is degraded.

## 4. Finder Right-Click `Magic Mirror >` Menu, Disconnect/Connect & Destroy

The desktop app registers `art.arcane.magicmirror.findersync` and `art.arcane.magicmirror.provider` automatically on startup (or via **Settings → Finder Integration → Re-register**). If macOS holds the extension disabled until user approval, click **System Settings** in the tray banner to toggle **Magic Mirror Finder** on under **Login Items & Extensions**; the banner clears automatically once enabled.

- [ ] **Right-click any folder -> `Magic Mirror > Create Seed Mirror`**: Creates a seed mirror defaulted to the folder's basename, starts syncing, and copies the `mm1:` invite key.
- [ ] **Right-click any empty folder -> `Magic Mirror > Create Mirror…`**: Opens the tray UI modal pre-filled with the folder path and folder basename + key input. Pasting an `mm1:` key and saving mounts the on-demand cloud placeholders with native Finder cloud download icons.
- [ ] **Right-click a mirrored folder -> `Magic Mirror > Disconnect`**: Stops all peer/coordinator networking (`503` on peer chunks) while continuing local change indexing; badge updates to disconnected.
- [ ] **Right-click a disconnected mirror -> `Magic Mirror > Connect`**: Reconnects and immediately syncs locally indexed changes.
- [ ] **Right-click a mirrored folder -> `Magic Mirror > Destroy…`**: Opens the tray confirmation dialog with:
  1. **Materialize & Remove Connection** — downloads all available files from peers/cloud, removes the mirror connection, and keeps local files intact without affecting peers.
  2. **Disconnect & Delete** — disconnects first so peers are unaffected, then deletes the local folder.
- [ ] **Writable File Provider (Experimental)**: Register a domain with a write-enabled device token and `Writable Finder domain` toggled on -> create, edit, and delete a file inside Finder -> verify chunks upload via `/v1/repos/{id}/chunks/{digest}` and commit cleanly to the coordinator.

## 5. Git Repositories & Build Churn

- [ ] Run rapid writes (`build-churn`) in a synced folder -> verify intermediate half-written bytes are not committed until the 2-second quiet window passes.
- [ ] Create `.git/index.lock` inside a standalone repo -> verify the repo is held pending while sibling files continue syncing; remove the lock with `--quiesced-git` (or **Quiesced Git mode** in Settings) -> verify the repo syncs cleanly and passes `git fsck --full`.
