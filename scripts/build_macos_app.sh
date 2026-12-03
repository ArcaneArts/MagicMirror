#!/usr/bin/env bash
set -euo pipefail

# Build a unified single-app macOS bundle (Magic Mirror.app) containing:
#   - Tauri desktop tray app (Contents/MacOS/magic-mirror-desktop)
#   - Swift File Provider CLI helper (Contents/MacOS/mirror-fp-helper)
#   - Embedded File Provider extension (Contents/PlugIns/MirrorProvider.appex)
#   - Embedded Finder Sync extension (Contents/PlugIns/MirrorFinderSync.appex)
#
# Usage:
#   ./scripts/build_macos_app.sh [--debug] [--install] [--team TEAM_ID] [--identity SIGNING_HASH]

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BUILD_CONFIG="Release"
TAURI_DEBUG_FLAG=""
INSTALL_APP=0
TEAM="${TEAM:-}"
SIGNING_IDENTITY="${SIGNING_IDENTITY:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --debug)
      BUILD_CONFIG="Debug"
      TAURI_DEBUG_FLAG="--debug"
      shift
      ;;
    --install)
      INSTALL_APP=1
      shift
      ;;
    --team)
      TEAM="$2"
      shift 2
      ;;
    --identity)
      SIGNING_IDENTITY="$2"
      shift 2
      ;;
    -h|--help)
      sed -n '3,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
  esac
done

# Auto-detect local Apple Development signing identity and Team ID if not specified.
if [[ -z "$SIGNING_IDENTITY" || -z "$TEAM" ]]; then
  IDENTITY_LINE="$(security find-identity -v -p codesigning | grep -E 'Apple Development:|Developer ID Application:' | head -n 1 || true)"
  if [[ -z "$IDENTITY_LINE" ]]; then
    echo "No Apple Development or Developer ID signing identity found." >&2
    echo "Run 'security find-identity -v -p codesigning' and pass --team and --identity." >&2
    exit 1
  fi
  if [[ -z "$SIGNING_IDENTITY" ]]; then
    SIGNING_IDENTITY="$(echo "$IDENTITY_LINE" | awk '{print $2}')"
  fi
  if [[ -z "$TEAM" ]]; then
    CERT_SUBJECT="$(security find-certificate -c "$(echo "$IDENTITY_LINE" | sed -E 's/.*"([^"]+)".*/\1/')" -p | openssl x509 -noout -subject 2>/dev/null || true)"
    TEAM="$(echo "$CERT_SUBJECT" | sed -nE 's/.*OU=([A-Z0-9]{10}).*/\1/p' | head -n 1)"
  fi
fi

if [[ -z "$TEAM" || -z "$SIGNING_IDENTITY" ]]; then
  echo "Could not resolve TEAM ($TEAM) or SIGNING_IDENTITY ($SIGNING_IDENTITY)." >&2
  exit 1
fi

MIRROR_APP_GROUP="${TEAM}.art.arcane.magicmirror"
echo "==> Signing identity: $SIGNING_IDENTITY (Team: $TEAM, App Group: $MIRROR_APP_GROUP, Config: $BUILD_CONFIG)"

# 1. Build Xcode Swift extensions + File Provider CLI helper.
echo "==> Generating Xcode project and building Swift extensions + mirror-fp-helper..."
xcodegen generate --spec "$ROOT_DIR/macos/project.yml"
xcodebuild -project "$ROOT_DIR/macos/MagicMirror.xcodeproj" \
  -scheme MagicMirrorExtensions \
  -configuration "$BUILD_CONFIG" \
  -derivedDataPath "$ROOT_DIR/.build/macos" \
  DEVELOPMENT_TEAM="$TEAM" \
  CODE_SIGN_STYLE=Manual \
  CODE_SIGN_IDENTITY="$SIGNING_IDENTITY" \
  MIRROR_APP_GROUP="$MIRROR_APP_GROUP" \
  build

PRODUCTS_DIR="$ROOT_DIR/.build/macos/Build/Products/$BUILD_CONFIG"
PROVIDER_APPEX="$PRODUCTS_DIR/MirrorProvider.appex"
FINDERSYNC_APPEX="$PRODUCTS_DIR/MirrorFinderSync.appex"
FP_HELPER="$PRODUCTS_DIR/mirror-fp-helper"

for artifact in "$PROVIDER_APPEX" "$FINDERSYNC_APPEX" "$FP_HELPER"; do
  if [[ ! -e "$artifact" ]]; then
    echo "Expected Swift build artifact missing: $artifact" >&2
    exit 1
  fi
done

# 2. Build the Tauri desktop app bundle.
echo "==> Building Tauri desktop app ($BUILD_CONFIG)..."
(
  cd "$ROOT_DIR/apps/desktop"
  pnpm build
  if [[ -n "$TAURI_DEBUG_FLAG" ]]; then
    pnpm tauri build --bundles app --debug
  else
    pnpm tauri build --bundles app
  fi
)

TAURI_PROFILE="release"
if [[ "$BUILD_CONFIG" == "Debug" ]]; then
  TAURI_PROFILE="debug"
fi
TAURI_APP="$ROOT_DIR/target/$TAURI_PROFILE/bundle/macos/Magic Mirror.app"
if [[ ! -d "$TAURI_APP" ]]; then
  TAURI_APP="$ROOT_DIR/apps/desktop/src-tauri/target/$TAURI_PROFILE/bundle/macos/Magic Mirror.app"
fi
if [[ ! -d "$TAURI_APP" ]]; then
  echo "Could not locate built Tauri Magic Mirror.app" >&2
  exit 1
fi

# 3. Assemble unified single-app bundle.
UNIFIED_DIR="$ROOT_DIR/.build/macos/unified"
UNIFIED_APP="$UNIFIED_DIR/Magic Mirror.app"
rm -rf "$UNIFIED_APP"
mkdir -p "$UNIFIED_DIR"
ditto "$TAURI_APP" "$UNIFIED_APP"

mkdir -p "$UNIFIED_APP/Contents/PlugIns"
ditto "$PROVIDER_APPEX" "$UNIFIED_APP/Contents/PlugIns/MirrorProvider.appex"
ditto "$FINDERSYNC_APPEX" "$UNIFIED_APP/Contents/PlugIns/MirrorFinderSync.appex"
cp "$FP_HELPER" "$UNIFIED_APP/Contents/MacOS/mirror-fp-helper"
chmod 755 "$UNIFIED_APP/Contents/MacOS/mirror-fp-helper"

# 4. Patch Info.plist with matching CFBundleVersion, MirrorGroup, and local networking.
PLIST="$UNIFIED_APP/Contents/Info.plist"
EXT_BUILD_VER="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$PROVIDER_APPEX/Contents/Info.plist" 2>/dev/null || echo '1')"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $EXT_BUILD_VER" "$PLIST" 2>/dev/null \
  || /usr/libexec/PlistBuddy -c "Add :CFBundleVersion string $EXT_BUILD_VER" "$PLIST"
/usr/libexec/PlistBuddy -c "Delete :MirrorGroup" "$PLIST" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :MirrorGroup string $MIRROR_APP_GROUP" "$PLIST"
/usr/libexec/PlistBuddy -c "Delete :NSAppTransportSecurity" "$PLIST" 2>/dev/null || true
/usr/libexec/PlistBuddy -c "Add :NSAppTransportSecurity dict" "$PLIST"
/usr/libexec/PlistBuddy -c "Add :NSAppTransportSecurity:NSAllowsLocalNetworking bool true" "$PLIST"

# 5. Sign inside-out with matching Team ID, Hardened Runtime, and resolved App Group entitlements.
TMP_ENT="$(mktemp -d)"
trap 'rm -rf "$TMP_ENT"' EXIT

sed "s|\$(MIRROR_APP_GROUP)|$MIRROR_APP_GROUP|g" \
  "$ROOT_DIR/macos/Provider/MirrorProvider.entitlements" > "$TMP_ENT/provider.entitlements"
sed "s|\$(MIRROR_APP_GROUP)|$MIRROR_APP_GROUP|g" \
  "$ROOT_DIR/macos/FinderSync/MirrorFinderSync.entitlements" > "$TMP_ENT/findersync.entitlements"
sed "s|\$(MIRROR_APP_GROUP)|$MIRROR_APP_GROUP|g" \
  "$ROOT_DIR/macos/Helper/MirrorFPHelper.entitlements" > "$TMP_ENT/host.entitlements"

echo "==> Signing unified Magic Mirror.app..."
codesign --force --options runtime --timestamp=none \
  --entitlements "$TMP_ENT/provider.entitlements" \
  --sign "$SIGNING_IDENTITY" \
  "$UNIFIED_APP/Contents/PlugIns/MirrorProvider.appex"

codesign --force --options runtime --timestamp=none \
  --entitlements "$TMP_ENT/findersync.entitlements" \
  --sign "$SIGNING_IDENTITY" \
  "$UNIFIED_APP/Contents/PlugIns/MirrorFinderSync.appex"

codesign --force --options runtime --timestamp=none \
  --entitlements "$TMP_ENT/host.entitlements" \
  --sign "$SIGNING_IDENTITY" \
  "$UNIFIED_APP/Contents/MacOS/mirror-fp-helper"

codesign --force --options runtime --timestamp=none \
  --entitlements "$TMP_ENT/host.entitlements" \
  --sign "$SIGNING_IDENTITY" \
  "$UNIFIED_APP"

echo "==> Verifying signature..."
codesign --verify --strict --deep --verbose=1 "$UNIFIED_APP"

echo "==> Unified app ready: $UNIFIED_APP"

if [[ "$INSTALL_APP" -eq 1 ]]; then
  DEST_DIR="$HOME/Applications"
  DEST_APP="$DEST_DIR/Magic Mirror.app"
  STAGING_APP="$DEST_DIR/.Magic Mirror.app.staging"
  mkdir -p "$DEST_DIR"
  rm -rf "$STAGING_APP"
  ditto "$UNIFIED_APP" "$STAGING_APP"
  rm -rf "$DEST_APP"
  mv "$STAGING_APP" "$DEST_APP"
  mkdir -p "$HOME/Library/Group Containers/$MIRROR_APP_GROUP"

  LSREG="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
  if [[ -x "$LSREG" ]]; then
    "$LSREG" -f -R -trusted "$DEST_APP" || true
  fi
  pluginkit -a "$DEST_APP/Contents/PlugIns/MirrorFinderSync.appex" || true
  pluginkit -a "$DEST_APP/Contents/PlugIns/MirrorProvider.appex" || true
  pluginkit -e use -i art.arcane.magicmirror.findersync || true
  pluginkit -e use -i art.arcane.magicmirror.provider || true

  echo "==> Installed to: $DEST_APP"
  pluginkit -m -v -i art.arcane.magicmirror.findersync || true
  pluginkit -m -v -i art.arcane.magicmirror.provider || true
fi
