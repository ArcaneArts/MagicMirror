use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FINDER_SYNC_ID: &str = "art.arcane.magicmirror.findersync";
pub const FILE_PROVIDER_ID: &str = "art.arcane.magicmirror.provider";

#[cfg(target_os = "macos")]
const LSREGISTER_PATH: &str =
    "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionHealth {
    pub supported: bool,
    pub app_installed: bool,
    pub app_path: String,
    pub unified_bundle: bool,
    pub finder_sync_registered: bool,
    pub finder_sync_enabled: bool,
    pub file_provider_registered: bool,
    pub file_provider_enabled: bool,
    pub app_group_dir: String,
    pub needs_user_approval: bool,
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginEntry {
    pub flag: char,
    pub bundle_id: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginStatus {
    pub registered: bool,
    pub enabled: bool,
    pub disabled: bool,
    pub in_applications: bool,
    pub path: String,
}

pub fn parse_pluginkit_output(
    stdout: &str,
    bundle_id: &str,
    home_dir: Option<&Path>,
) -> PluginStatus {
    let entries: Vec<PluginEntry> = stdout
        .lines()
        .filter_map(|line| parse_pluginkit_line(line, bundle_id))
        .collect();
    if entries.is_empty() {
        return PluginStatus::default();
    }

    // Prefer an entry located in /Applications or ~/Applications over build directories.
    let chosen = entries
        .iter()
        .find(|e| is_in_applications_str(&e.path, home_dir) && e.flag == '+')
        .or_else(|| {
            entries
                .iter()
                .find(|e| is_in_applications_str(&e.path, home_dir))
        })
        .or_else(|| entries.iter().find(|e| e.flag == '+'))
        .unwrap_or(&entries[0]);

    let in_apps = is_in_applications_str(&chosen.path, home_dir);
    PluginStatus {
        registered: true,
        enabled: chosen.flag == '+',
        disabled: chosen.flag == '-',
        in_applications: in_apps,
        path: chosen.path.clone(),
    }
}

fn parse_pluginkit_line(line: &str, bundle_id: &str) -> Option<PluginEntry> {
    if line.is_empty() {
        return None;
    }
    let mut chars = line.chars();
    let flag = chars.next()?;
    if !matches!(flag, '+' | '-' | ' ' | '!' | '=') {
        return None;
    }
    let rest = line[flag.len_utf8()..].trim_start();
    let id_token = rest.split_whitespace().next()?;
    let id_only = id_token.split('(').next().unwrap_or(id_token);
    if id_only != bundle_id {
        return None;
    }
    let path = rest
        .find('/')
        .map(|idx| rest[idx..].trim().to_string())
        .unwrap_or_default();
    Some(PluginEntry {
        flag,
        bundle_id: id_only.to_string(),
        path,
    })
}

pub fn is_in_applications_str(path: &str, home_dir: Option<&Path>) -> bool {
    if path.starts_with("/Applications/") {
        return true;
    }
    if let Some(home) = home_dir {
        let user_apps = format!("{}/Applications/", home.to_string_lossy().trim_end_matches('/'));
        if path.starts_with(&user_apps) {
            return true;
        }
    }
    false
}

pub fn has_embedded_extensions(app: &Path) -> bool {
    app.join("Contents/PlugIns/MirrorProvider.appex").is_dir()
        && app.join("Contents/PlugIns/MirrorFinderSync.appex").is_dir()
}

pub fn is_unified_bundle(app: &Path) -> bool {
    has_embedded_extensions(app) && app.join("Contents/MacOS/mirror-fp-helper").is_file()
}

pub fn current_app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos_dir = exe.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension().and_then(|e| e.to_str()) == Some("app") {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

pub fn find_installed_extension_app() -> Option<PathBuf> {
    let home = dirs::home_dir();
    if let Some(cur) = current_app_bundle() {
        if has_embedded_extensions(&cur)
            && is_in_applications_str(&cur.to_string_lossy(), home.as_deref())
        {
            return Some(cur);
        }
    }
    let candidates = [
        home.as_ref().map(|h| h.join("Applications/Magic Mirror.app")),
        Some(PathBuf::from("/Applications/Magic Mirror.app")),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|p| has_embedded_extensions(p))
}

#[cfg(target_os = "macos")]
fn find_installable_source_app() -> Option<PathBuf> {
    if let Some(cur) = current_app_bundle() {
        if has_embedded_extensions(&cur) {
            return Some(cur);
        }
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            roots.push(parent.to_path_buf());
        }
    }

    let rel_candidates = [
        ".build/macos/unified/Magic Mirror.app",
        "apps/desktop/src-tauri/target/release/bundle/macos/Magic Mirror.app",
        "apps/desktop/src-tauri/target/debug/bundle/macos/Magic Mirror.app",
        ".build/macos/Build/Products/Release/Magic Mirror.app",
        ".build/macos/Build/Products/Debug/Magic Mirror.app",
    ];

    for root in roots {
        let mut cursor = Some(root.as_path());
        for _ in 0..8 {
            let Some(dir) = cursor else { break };
            for rel in &rel_candidates {
                let candidate = dir.join(rel);
                if has_embedded_extensions(&candidate) {
                    return Some(candidate);
                }
            }
            cursor = dir.parent();
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn bundle_mtime(app: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(app.join("Contents/PlugIns/MirrorFinderSync.appex/Contents/Info.plist"))
        .or_else(|_| std::fs::metadata(app.join("Contents/Info.plist")))
        .and_then(|m| m.modified())
        .ok()
}

#[cfg(target_os = "macos")]
fn is_validly_signed(app: &Path) -> bool {
    std::process::Command::new("codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(app)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
pub fn ensure_installed_in_applications() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    if let Some(cur) = current_app_bundle() {
        if has_embedded_extensions(&cur)
            && is_in_applications_str(&cur.to_string_lossy(), Some(&home))
        {
            return Some(cur);
        }
    }

    let existing = find_installed_extension_app();
    let source = find_installable_source_app();

    let Some(src) = source else {
        return existing;
    };

    let target = home.join("Applications/Magic Mirror.app");
    let should_install = match &existing {
        None => true,
        Some(installed) => {
            if installed == &src {
                false
            } else if installed.starts_with("/Applications/") {
                // Never shadow a system-installed /Applications bundle automatically.
                false
            } else if is_unified_bundle(installed) && !is_unified_bundle(&src) {
                // Never overwrite a unified single-app bundle with a Swift-only build.
                false
            } else if !is_unified_bundle(installed) && is_unified_bundle(&src) {
                true
            } else {
                match (bundle_mtime(&src), bundle_mtime(installed)) {
                    (Some(s), Some(i)) => s > i,
                    _ => false,
                }
            }
        }
    };

    if !should_install {
        return existing;
    }

    if !is_validly_signed(&src) {
        tracing::warn!(path = %src.display(), "skipping unsigned extension bundle");
        return existing;
    }

    let apps_dir = home.join("Applications");
    if std::fs::create_dir_all(&apps_dir).is_err() {
        return existing;
    }
    let tmp = apps_dir.join(".Magic Mirror.app.staging");
    let _ = std::fs::remove_dir_all(&tmp);
    let copied = std::process::Command::new("ditto")
        .arg(&src)
        .arg(&tmp)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !copied {
        let _ = std::fs::remove_dir_all(&tmp);
        return existing;
    }
    if target.exists() {
        let _ = std::fs::remove_dir_all(&target);
    }
    if std::fs::rename(&tmp, &target).is_ok() {
        tracing::info!(src = %src.display(), dst = %target.display(), "synced macOS extension bundle to ~/Applications");
        Some(target)
    } else {
        let _ = std::fs::remove_dir_all(&tmp);
        existing
    }
}

#[cfg(target_os = "macos")]
pub fn read_mirror_group(app: &Path) -> Option<String> {
    let plist = app.join("Contents/Info.plist");
    let out = std::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :MirrorGroup"])
        .arg(&plist)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() || val.contains("$(") {
        None
    } else {
        Some(val)
    }
}

#[cfg(target_os = "macos")]
pub fn ensure_app_group_dir(app: Option<&Path>) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let group_root = home.join("Library/Group Containers");
    if let Some(app_path) = app {
        if let Some(group_id) = read_mirror_group(app_path) {
            let dir = group_root.join(group_id);
            let _ = std::fs::create_dir_all(&dir);
            return Some(dir);
        }
    }
    if let Ok(entries) = std::fs::read_dir(&group_root) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.ends_with(".art.arcane.magicmirror") {
                    return Some(entry.path());
                }
            }
        }
    }
    None
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_app_group_dir(_app: Option<&Path>) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "macos")]
fn query_pluginkit(bundle_id: &str) -> PluginStatus {
    let home = dirs::home_dir();
    let out = std::process::Command::new("pluginkit")
        .args(["-m", "-A", "-v", "-i", bundle_id])
        .output();
    match out {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            parse_pluginkit_output(&stdout, bundle_id, home.as_deref())
        }
        Err(_) => PluginStatus::default(),
    }
}

#[cfg(target_os = "macos")]
fn unregister_non_application_copies(bundle_id: &str) {
    let home = dirs::home_dir();
    let Ok(output) = std::process::Command::new("pluginkit")
        .args(["-m", "-A", "-v", "-i", bundle_id])
        .output()
    else {
        return;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if let Some(entry) = parse_pluginkit_line(line, bundle_id) {
            if !entry.path.is_empty() && !is_in_applications_str(&entry.path, home.as_deref()) {
                let _ = std::process::Command::new("pluginkit")
                    .args(["-r", &entry.path])
                    .output();
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub fn check_extension_health() -> ExtensionHealth {
    let installed = find_installed_extension_app();
    let app_installed = installed.is_some();
    let app_path = installed
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let unified = installed.as_deref().map(is_unified_bundle).unwrap_or(false);
    let group_dir = ensure_app_group_dir(installed.as_deref())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let fs_status = query_pluginkit(FINDER_SYNC_ID);
    let fp_status = query_pluginkit(FILE_PROVIDER_ID);

    let finder_sync_registered = fs_status.registered && fs_status.in_applications;
    let finder_sync_enabled = finder_sync_registered && fs_status.enabled;

    let file_provider_registered = fp_status.registered && fp_status.in_applications;
    // File Provider non-UI extensions use default (' ') or '+' when usable; '-' means explicitly disabled.
    let file_provider_enabled = file_provider_registered && !fp_status.disabled;

    let mut issues = Vec::new();
    if !app_installed {
        issues.push("Magic Mirror.app with Finder extensions is not installed in Applications.".into());
    } else {
        if !finder_sync_enabled {
            issues.push("Enable \"Magic Mirror Finder\" in System Settings → Login Items & Extensions → File Providers / Finder.".into());
        }
        if !file_provider_enabled {
            issues.push("Enable \"Magic Mirror\" File Provider extension in System Settings → Login Items & Extensions.".into());
        }
    }

    let needs_user_approval = app_installed && (!finder_sync_enabled || !file_provider_enabled);

    ExtensionHealth {
        supported: true,
        app_installed,
        app_path,
        unified_bundle: unified,
        finder_sync_registered,
        finder_sync_enabled,
        file_provider_registered,
        file_provider_enabled,
        app_group_dir: group_dir,
        needs_user_approval,
        issues,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn check_extension_health() -> ExtensionHealth {
    ExtensionHealth {
        supported: false,
        ..Default::default()
    }
}

#[cfg(target_os = "macos")]
pub fn setup_extensions() -> ExtensionHealth {
    if let Some(app) = ensure_installed_in_applications().or_else(find_installed_extension_app) {
        let _ = ensure_app_group_dir(Some(&app));

        // Remove stale build-dir registrations so macOS resolves to ~/Applications or /Applications.
        unregister_non_application_copies(FINDER_SYNC_ID);
        unregister_non_application_copies(FILE_PROVIDER_ID);

        if Path::new(LSREGISTER_PATH).is_file() {
            let _ = std::process::Command::new(LSREGISTER_PATH)
                .args(["-f", "-R", "-trusted"])
                .arg(&app)
                .output();
        }

        let finder_appex = app.join("Contents/PlugIns/MirrorFinderSync.appex");
        let provider_appex = app.join("Contents/PlugIns/MirrorProvider.appex");

        if finder_appex.is_dir() {
            let _ = std::process::Command::new("pluginkit")
                .arg("-a")
                .arg(&finder_appex)
                .output();
            let _ = std::process::Command::new("pluginkit")
                .args(["-e", "use", "-i", FINDER_SYNC_ID])
                .output();
        }
        if provider_appex.is_dir() {
            let _ = std::process::Command::new("pluginkit")
                .arg("-a")
                .arg(&provider_appex)
                .output();
            let _ = std::process::Command::new("pluginkit")
                .args(["-e", "use", "-i", FILE_PROVIDER_ID])
                .output();
        }
    }
    check_extension_health()
}

#[cfg(not(target_os = "macos"))]
pub fn setup_extensions() -> ExtensionHealth {
    check_extension_health()
}

#[cfg(target_os = "macos")]
pub fn open_extension_settings() -> Result<(), String> {
    let primary = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
        .status();
    if primary.map(|s| s.success()).unwrap_or(false) {
        return Ok(());
    }
    let fallback = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.ExtensionsPreferences")
        .status()
        .map_err(|e| e.to_string())?;
    if fallback.success() {
        Ok(())
    } else {
        Err("Could not open System Settings Extensions pane.".into())
    }
}

#[cfg(not(target_os = "macos"))]
pub fn open_extension_settings() -> Result<(), String> {
    Err("Extension settings are only available on macOS.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_enabled_disabled_and_default_pluginkit_lines() {
        let home = PathBuf::from("/Users/alice");

        let enabled_out = "+    art.arcane.magicmirror.findersync(0.1.0)\tUUID-1\t2026-12-03 10:00:00 +0000\t/Users/alice/Applications/Magic Mirror.app/Contents/PlugIns/MirrorFinderSync.appex\n (1 plug-in)\n";
        let st = parse_pluginkit_output(enabled_out, FINDER_SYNC_ID, Some(&home));
        assert!(st.registered);
        assert!(st.enabled);
        assert!(!st.disabled);
        assert!(st.in_applications);

        let disabled_out = "-    art.arcane.magicmirror.findersync(0.1.0)\tUUID-1\t2026-12-03 10:00:00 +0000\t/Applications/Magic Mirror.app/Contents/PlugIns/MirrorFinderSync.appex\n";
        let st2 = parse_pluginkit_output(disabled_out, FINDER_SYNC_ID, Some(&home));
        assert!(st2.registered);
        assert!(!st2.enabled);
        assert!(st2.disabled);
        assert!(st2.in_applications);

        let default_fp = "     art.arcane.magicmirror.provider(0.1.0)\tUUID-2\t2026-12-03 10:00:00 +0000\t/Users/alice/Applications/Magic Mirror.app/Contents/PlugIns/MirrorProvider.appex\n";
        let st3 = parse_pluginkit_output(default_fp, FILE_PROVIDER_ID, Some(&home));
        assert!(st3.registered);
        assert!(!st3.enabled);
        assert!(!st3.disabled);
        assert!(st3.in_applications);
    }

    #[test]
    fn prefers_applications_copy_over_build_dir_duplicate() {
        let home = PathBuf::from("/Users/alice");
        let mixed = concat!(
            "     art.arcane.magicmirror.findersync(0.1.0)\tUUID-1\t2026-12-03 10:00:00 +0000\t/Users/alice/dev/MagicMirror/.build/macos/Build/Products/Debug/Magic Mirror.app/Contents/PlugIns/MirrorFinderSync.appex\n",
            "+    art.arcane.magicmirror.findersync(0.1.0)\tUUID-2\t2026-12-03 10:01:00 +0000\t/Users/alice/Applications/Magic Mirror.app/Contents/PlugIns/MirrorFinderSync.appex\n"
        );
        let st = parse_pluginkit_output(mixed, FINDER_SYNC_ID, Some(&home));
        assert!(st.registered);
        assert!(st.enabled);
        assert!(st.in_applications);
        assert!(st.path.starts_with("/Users/alice/Applications/"));
    }

    #[test]
    fn detects_build_dir_only_as_not_in_applications() {
        let home = PathBuf::from("/Users/alice");
        let build_only = "+    art.arcane.magicmirror.findersync(0.1.0)\tUUID-1\t2026-12-03 10:00:00 +0000\t/Users/alice/dev/MagicMirror/.build/macos/Magic Mirror.app/Contents/PlugIns/MirrorFinderSync.appex\n";
        let st = parse_pluginkit_output(build_only, FINDER_SYNC_ID, Some(&home));
        assert!(st.registered);
        assert!(st.enabled);
        assert!(!st.in_applications);
    }

    #[test]
    fn handles_empty_and_unrelated_pluginkit_output() {
        let home = PathBuf::from("/Users/alice");
        let other = "+    com.google.drivefs.finderhelper.findersync(133.0)\tUUID-1\t2026-11-13 09:57:33 +0000\t/Applications/Google Drive.app/Contents/PlugIns/FinderSyncExtension.appex\n";
        let st = parse_pluginkit_output(other, FINDER_SYNC_ID, Some(&home));
        assert!(!st.registered);
        assert!(!st.enabled);
        assert!(!st.in_applications);
    }
}
