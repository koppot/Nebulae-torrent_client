//! Runtime Tauri asset-protocol scope helpers.
//!
//! Instead of widening `tauri.conf.json` with whole drives (such as `D:/**`),
//! grant recursive read access only to specific, existing directories the user
//! has configured or added (download directories, recent download directories,
//! library/torrent save paths, and external media folders).

use std::path::{Path, PathBuf};
use tauri::Manager;

/// Strip Windows verbatim prefixes (`\\?\` and `\\?\UNC\`) so scope patterns
/// match both verbatim and standard drive-letter paths.
pub(crate) fn strip_windows_verbatim_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns true when `raw` is empty, a filesystem root (`/`), a Windows drive
/// root (`C:`, `C:\`, `D:/`), or a bare UNC server/share root (`\\srv\share`).
pub(crate) fn is_disallowed_asset_root(raw: &str) -> bool {
    let cleaned = strip_windows_verbatim_str(raw);
    if cleaned.is_empty() {
        return true;
    }

    // Unix root ("/", "///", etc.)
    if cleaned.chars().all(|c| c == '/' || c == '\\') {
        return true;
    }

    // Windows drive root: "D:", "D:\", "D:/", "D:\\\"
    let bytes = cleaned.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let rest = &cleaned[2..];
        if rest.is_empty() || rest.chars().all(|c| c == '\\' || c == '/') {
            return true;
        }
    }

    // Bare UNC server or share root: "\\server" or "\\server\share"
    if cleaned.starts_with("\\\\") || cleaned.starts_with("//") {
        let parts: Vec<&str> = cleaned
            .trim_start_matches(['\\', '/'])
            .split(['\\', '/'])
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() <= 2 {
            return true;
        }
    }

    // Top-level macOS mount root "/Volumes" or "/Volumes/<VolName>" is too broad
    let unix_norm = cleaned.replace('\\', "/");
    let unix_trimmed = unix_norm.trim_end_matches('/');
    if unix_trimmed == "/Volumes" {
        return true;
    }

    false
}

/// Resolve a candidate path string to a specific, existing, non-root directory
/// suitable for `asset_protocol_scope().allow_directory(dir, true)`.
///
/// If `raw` points to a file (for example, a poster or single-file external
/// media item), returns its parent directory as long as that parent is not a
/// disallowed root.
pub(crate) fn resolve_allowed_asset_dir(raw: &str) -> Option<PathBuf> {
    if is_disallowed_asset_root(raw) {
        return None;
    }
    let cleaned = strip_windows_verbatim_str(raw);
    let candidate = PathBuf::from(&cleaned);
    let dir = if candidate.is_file() {
        candidate.parent()?.to_path_buf()
    } else if candidate.is_dir() {
        candidate
    } else {
        return None;
    };

    let dir_str = dir.to_string_lossy();
    if is_disallowed_asset_root(&dir_str) {
        return None;
    }
    Some(dir)
}

/// Dynamically allow an existing, non-root directory (and its subdirectories)
/// in Tauri's runtime asset protocol scope.
pub fn allow_asset_dir(app: &tauri::AppHandle, raw: &str) {
    let Some(dir) = resolve_allowed_asset_dir(raw) else {
        return;
    };
    let scope = app.asset_protocol_scope();
    if let Err(e) = scope.allow_directory(&dir, true) {
        tracing::warn!(
            "[asset-scope] failed to allow directory '{}': {e}",
            dir.display()
        );
    }

    // On platforms where symlinks or verbatim paths differ from the literal
    // path string, also register the canonical path if it is not a root.
    if let Ok(canon) = std::fs::canonicalize(&dir) {
        let canon_clean = strip_windows_verbatim_str(&canon.to_string_lossy());
        if !is_disallowed_asset_root(&canon_clean) {
            let canon_path = Path::new(&canon_clean);
            if canon_path != dir.as_path() {
                let _ = scope.allow_directory(canon_path, true);
            }
        }
    }
}

/// Allow configured download folders, external media paths, and known torrent
/// save paths at application startup.
pub fn allow_initial_asset_dirs(app: &tauri::AppHandle, db: &crate::db::Database) {
    if let Ok(Some(json)) = db.get_setting("user_settings_json") {
        if let Ok(settings) = serde_json::from_str::<crate::commands::settings::UserSettings>(&json)
        {
            allow_asset_dir(app, &settings.download_directory);
            for recent in &settings.recent_download_directories {
                allow_asset_dir(app, recent);
            }
        }
    }

    for item in crate::commands::media::read_external_store(app) {
        allow_asset_dir(app, &item.path);
    }

    if let Ok(all_meta) = db.list_all_torrent_metadata() {
        for (_, meta) in all_meta {
            if let Some(save_path) = meta.save_path.as_deref() {
                allow_asset_dir(app, save_path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_roots_drives_and_bare_unc_shares() {
        for bad in [
            "",
            "   ",
            "/",
            "///",
            "C:",
            "C:\\",
            "D:/",
            "\\\\?\\D:\\",
            "\\\\server",
            "\\\\server\\share",
            "\\\\server\\share\\",
            "\\\\?\\UNC\\server\\share",
            "/Volumes",
        ] {
            assert!(
                is_disallowed_asset_root(bad),
                "expected '{bad}' to be rejected as too broad"
            );
        }
    }

    #[test]
    fn allows_specific_nested_directories() {
        for ok in [
            "D:\\Media\\Anime",
            "D:/Downloads/Torrents",
            "\\\\?\\D:\\Media\\Outlanders",
            "\\\\nas\\media\\anime",
            "/Volumes/2TB/Downloads",
            "/Users/dev/Movies/Anime",
        ] {
            assert!(
                !is_disallowed_asset_root(ok),
                "expected '{ok}' to be allowed"
            );
        }
    }

    #[test]
    fn resolve_allowed_asset_dir_handles_existing_dir_file_and_missing_path() {
        let base = std::env::temp_dir().join(format!(
            "nebulae_asset_scope_test_{}",
            std::process::id()
        ));
        let nested = base.join("library");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("Cover.png");
        std::fs::write(&file, b"png").unwrap();

        let from_dir = resolve_allowed_asset_dir(&nested.to_string_lossy());
        assert_eq!(from_dir.as_deref(), Some(nested.as_path()));

        let from_file = resolve_allowed_asset_dir(&file.to_string_lossy());
        assert_eq!(from_file.as_deref(), Some(nested.as_path()));

        let missing = resolve_allowed_asset_dir(&nested.join("missing").to_string_lossy());
        assert!(missing.is_none());

        assert!(resolve_allowed_asset_dir("D:\\").is_none());

        let _ = std::fs::remove_dir_all(&base);
    }
}
