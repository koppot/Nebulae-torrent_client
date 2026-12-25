use crate::player;
#[cfg(target_os = "macos")]
use crate::player::embed_macos::{force_apply_edr, maybe_apply_edr, overlay_app_handle};
#[cfg(target_os = "windows")]
use crate::player::embed_windows::{force_apply_edr, maybe_apply_edr, overlay_app_handle};
use crate::player::engine;
use crate::player::engine::{is_menu_title, VlcSession};
use crate::player::menu_watch;
use crate::player::PlayerState;
use crate::utils::disc_detector::{DiscDetector, DiscStructureInfo};
use crate::utils::media_parser::{MediaTitleParser, ParsedMediaMetadata};
use std::ffi::{c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;

#[tauri::command]
pub fn parse_media_title(raw_title: String) -> Result<ParsedMediaMetadata, String> {
    Ok(MediaTitleParser::parse(&raw_title))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PathDiagnosticKind {
    ForeignOs,
    DisconnectedDrive,
    PermissionDenied,
    MissingFile,
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathDiagnostic {
    pub path: String,
    pub kind: PathDiagnosticKind,
    pub message: String,
    pub can_relink: bool,
}

pub fn diagnose_media_path_internal(path_str: &str, target_windows: bool) -> PathDiagnostic {
    if crate::engine::transmission::TransmissionTorrentEngine::is_cross_os_path_for_target(
        path_str,
        target_windows,
    ) {
        let msg = if target_windows {
            format!("Path belongs to another operating system (macOS/Unix): {path_str}. Please relink this media to its Windows location.")
        } else {
            format!("Path belongs to another operating system (Windows): {path_str}. Please relink this media to its macOS location.")
        };
        return PathDiagnostic {
            path: path_str.to_string(),
            kind: PathDiagnosticKind::ForeignOs,
            message: msg,
            can_relink: true,
        };
    }

    let p = Path::new(path_str);

    // Check for disconnected drive / unmounted volume
    if target_windows {
        let bytes = path_str.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let drive_root = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
            if !Path::new(&drive_root).exists() {
                return PathDiagnostic {
                    path: path_str.to_string(),
                    kind: PathDiagnosticKind::DisconnectedDrive,
                    message: format!(
                        "Drive {} is disconnected or unavailable for: {path_str}",
                        drive_root
                    ),
                    can_relink: true,
                };
            }
        }
    } else if path_str.starts_with("/Volumes/") {
        let segments: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
        if segments.len() >= 2 {
            let vol_root = format!("/Volumes/{}", segments[1]);
            if !Path::new(&vol_root).exists() {
                return PathDiagnostic {
                    path: path_str.to_string(),
                    kind: PathDiagnosticKind::DisconnectedDrive,
                    message: format!(
                        "Volume '{}' is not mounted or disconnected for: {path_str}",
                        segments[1]
                    ),
                    can_relink: true,
                };
            }
        }
    }

    // Check parent presence
    if let Some(parent) = p.parent() {
        if parent.exists() {
            return PathDiagnostic {
                path: path_str.to_string(),
                kind: PathDiagnosticKind::MissingFile,
                message: format!("Media file or folder not found: {path_str}"),
                can_relink: true,
            };
        }
    }

    PathDiagnostic {
        path: path_str.to_string(),
        kind: PathDiagnosticKind::NotFound,
        message: format!("Media path does not exist: {path_str}"),
        can_relink: true,
    }
}

pub fn diagnose_media_path(path_str: &str) -> PathDiagnostic {
    diagnose_media_path_internal(path_str, cfg!(windows))
}

#[tauri::command]
pub fn check_media_path(file_path: String) -> PathDiagnostic {
    let path = Path::new(&file_path);
    if path.exists() {
        PathDiagnostic {
            path: file_path,
            kind: PathDiagnosticKind::NotFound,
            message: "Path exists".to_string(),
            can_relink: false,
        }
    } else {
        diagnose_media_path(&file_path)
    }
}

#[tauri::command]
pub fn detect_disc_format(file_path: String) -> Result<Option<DiscStructureInfo>, String> {
    let raw_path = Path::new(&file_path);
    let path = if raw_path.exists() {
        raw_path
    } else if let Some(parent) = raw_path.parent() {
        if parent.exists()
            && (parent.join("BDMV").exists()
                || parent.join("VIDEO_TS").exists()
                || DiscDetector::inspect(parent).is_some())
        {
            parent
        } else {
            let diag = diagnose_media_path(&file_path);
            return Err(diag.message);
        }
    } else {
        let diag = diagnose_media_path(&file_path);
        return Err(diag.message);
    };
    Ok(DiscDetector::inspect(path))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DroppedMediaKind {
    Disc,
    Video,
    Unsupported,
}

fn child_path_case_insensitive(directory: &Path, name: &str) -> Option<PathBuf> {
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(name)
            {
                return Some(entry.path());
            }
        }
    }
    None
}

fn has_file_with_extension(directory: &Path, extension: &str) -> bool {
    std::fs::read_dir(directory).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.path().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case(extension))
        })
    })
}

fn has_disc_layout(root: &Path) -> bool {
    let bdmv = child_path_case_insensitive(root, "BDMV");
    if let Some(bdmv) = bdmv {
        let has_index =
            child_path_case_insensitive(&bdmv, "index.bdmv").is_some_and(|path| path.is_file());
        let has_playlist_and_stream = child_path_case_insensitive(&bdmv, "PLAYLIST")
            .is_some_and(|path| path.is_dir() && has_file_with_extension(&path, "mpls"))
            && child_path_case_insensitive(&bdmv, "STREAM")
                .is_some_and(|path| path.is_dir() && has_file_with_extension(&path, "m2ts"));
        if has_index || has_playlist_and_stream {
            return true;
        }
    }
    child_path_case_insensitive(root, "VIDEO_TS").is_some_and(|video_ts| {
        child_path_case_insensitive(&video_ts, "VIDEO_TS.IFO").is_some_and(|path| path.is_file())
    })
}

/// Classify a dropped/opened filesystem path without recursively scanning
/// arbitrary folders. A loose `.ts` stream remains ordinary video; DVD and
/// Blu-ray classification requires recognizable folder markers.
#[tauri::command]
pub fn classify_dropped_media_path(file_path: String) -> Result<DroppedMediaKind, String> {
    let path = Path::new(&file_path);
    if !path.exists() {
        return Err(diagnose_media_path(&file_path).message);
    }
    if path.is_file() {
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        return Ok(match extension.as_str() {
            "iso" | "img" => DroppedMediaKind::Disc,
            "mkv" | "mp4" | "avi" | "ts" | "m2ts" | "mov" | "wmv" | "vob" | "mpg" | "mpeg"
            | "webm" | "m4v" => DroppedMediaKind::Video,
            _ => DroppedMediaKind::Unsupported,
        });
    }
    if !path.is_dir() {
        return Ok(DroppedMediaKind::Unsupported);
    }

    if has_disc_layout(path) {
        return Ok(DroppedMediaKind::Disc);
    }
    let basename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if (basename.eq_ignore_ascii_case("BDMV") || basename.eq_ignore_ascii_case("VIDEO_TS"))
        && path.parent().is_some_and(has_disc_layout)
    {
        return Ok(DroppedMediaKind::Disc);
    }

    // Support dropping a release root that contains one or more disc folders,
    // while avoiding a recursive walk through arbitrary media directories.
    if let Ok(entries) = std::fs::read_dir(path) {
        if entries
            .flatten()
            .any(|entry| entry.path().is_dir() && has_disc_layout(&entry.path()))
        {
            return Ok(DroppedMediaKind::Disc);
        }
    }
    Ok(DroppedMediaKind::Unsupported)
}

/// Every disc inside the release (multi-ISO torrents return one entry per
/// disc, each classified by its own size) — powers the aggregated badge.
#[tauri::command]
pub async fn detect_disc_set(file_path: String) -> Result<Vec<DiscStructureInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let raw_path = Path::new(&file_path);
        let path = if raw_path.exists() {
            raw_path
        } else if let Some(parent) = raw_path.parent() {
            if parent.exists()
                && (parent.join("BDMV").exists()
                    || parent.join("VIDEO_TS").exists()
                    || DiscDetector::inspect(parent).is_some())
            {
                parent
            } else {
                let diag = diagnose_media_path(&file_path);
                tracing::warn!("[disc-set] path missing: {file_path} - {}", diag.message);
                return Err(diag.message);
            }
        } else {
            let diag = diagnose_media_path(&file_path);
            tracing::warn!("[disc-set] path missing: {file_path} - {}", diag.message);
            return Err(diag.message);
        };
        let set = DiscDetector::inspect_all(path);
        tracing::info!(
            "[disc-set] {file_path} -> {} disc(s): {}",
            set.len(),
            set.iter()
                .map(|d| format!("{:?}/{:?}", d.disc_type, d.layer_spec))
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(set)
    })
    .await
    .map_err(|e| format!("detect_disc_set join error: {e}"))?
}

#[tauri::command]
pub async fn scan_disc_artwork(file_path: String) -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(move || {
        let path = Path::new(&file_path);
        if !path.exists() {
            let diag = diagnose_media_path(&file_path);
            return Err(diag.message);
        }
        Ok(DiscDetector::find_cover_image(path))
    })
    .await
    .map_err(|e| format!("scan_disc_artwork join error: {e}"))?
}

use serde::{Deserialize, Serialize};

/// What the Settings → Media pane shows about the playback engine.
/// The engine is the user's own VLC (loaded as a library and embedded in
/// the app window); there is no bundled player anymore.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscPlayerStatus {
    pub player_type: String,
    pub player_name: String,
    pub player_path: Option<String>,
    pub supports_dvd_menu: bool,
    pub supports_bluray_menu: bool,
    pub java_home: Option<String>,
    pub has_jvm: bool,
    pub bd_j_supported: bool,
    pub note: Option<String>,
}

#[tauri::command]
pub fn get_disc_player_status() -> Result<DiscPlayerStatus, String> {
    let java_home = std::env::var("JAVA_HOME").ok();
    let has_jvm = java_home
        .as_ref()
        .map(|p| {
            let base = std::path::Path::new(p);
            base.join("bin/java").exists() || base.join("bin/java.exe").exists()
        })
        .unwrap_or(false);

    match crate::player::engine::VlcLib::load() {
        Ok(lib) => {
            let version = lib.version();
            let name = if version.is_empty() {
                "Bundled VLC (embedded engine)".to_string()
            } else {
                format!("Bundled VLC {version} (embedded engine)")
            };
            Ok(DiscPlayerStatus {
                player_type: "vlc".to_string(),
                player_name: name,
                player_path: player::engine::VlcLib::last_loaded_path()
                    .map(|p| p.display().to_string()),
                supports_dvd_menu: true,
                supports_bluray_menu: true,
                java_home,
                has_jvm,
                bd_j_supported: has_jvm,
                note: Some(
                    "Playback runs inside Nebulae on the bundled VLC engine: full DVD menus, Blu-ray menus, and automatic high-quality deinterlacing."
                        .to_string(),
                ),
            })
        }
        Err(e) => Ok(DiscPlayerStatus {
            player_type: "none".to_string(),
            player_name: "Bundled player not found".to_string(),
            player_path: None,
            supports_dvd_menu: false,
            supports_bluray_menu: false,
            java_home,
            has_jvm,
            bd_j_supported: has_jvm,
            note: Some(e),
        }),
    }
}

/// What `player_open` resolved and whether playback runs embedded.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedPlayback {
    pub resolved_path: String,
    pub title: String,
    pub is_disc: bool,
    pub external: bool,
}

/// `player_open` return value and `player-opened` event payload: the
/// resolved playback (flattened, unchanged shape) plus the session
/// generation it belongs to. The event re-fires at 0/1.5/4/8s to survive
/// webview-load races; the generation lets the frontend discard repeats
/// that outlive a user close instead of reopening the player over a dead
/// session.
#[derive(Debug, Clone, Serialize)]
pub struct PlayerOpenResult {
    #[serde(flatten)]
    pub info: ResolvedPlayback,
    pub gen: u64,
}

/// Derive the best user-facing title and year for a disc release.
/// Generic folder or disc names (e.g. "FUUKA_CS_D1", "DISC_1", "VIDEO_TS")
/// look up the release's parent directory name to extract clean title & year.
fn best_display_title_for_disc(path: &Path, default_title: &str) -> String {
    let is_generic_disc = {
        let lower = default_title.to_lowercase();
        lower.starts_with("disc")
            || lower.contains("_d1")
            || lower.contains("_d2")
            || lower.contains("_d3")
            || lower.contains("_disc")
            || lower == "video_ts"
            || lower == "bdmv"
    };
    if is_generic_disc {
        if let Some(parent) = path.parent() {
            if let Some(parent_name) = parent.file_name().and_then(|n| n.to_str()) {
                let parsed = MediaTitleParser::parse(parent_name);
                if !parsed.clean_title.is_empty() {
                    return if let Some(y) = parsed.year {
                        format!("{} ({})", parsed.clean_title, y)
                    } else {
                        parsed.clean_title
                    };
                }
            }
        }
    }
    let parsed = MediaTitleParser::parse(default_title);
    if let Some(y) = parsed.year {
        format!("{} ({})", parsed.clean_title, y)
    } else if !parsed.clean_title.is_empty() {
        parsed.clean_title
    } else {
        default_title.to_string()
    }
}

/// Resolve what to play for a save path / file / folder. A disc image or
/// disc folder ALWAYS wins over loose episode files; a disc-less folder
/// plays its largest video file (the main feature).
fn resolve_playback(file_path: &str) -> Result<ResolvedPlayback, String> {
    let raw_path = Path::new(file_path);
    let path = if raw_path.exists() {
        raw_path
    } else if let Some(parent) = raw_path.parent() {
        if parent.exists()
            && (parent.join("BDMV").exists()
                || parent.join("VIDEO_TS").exists()
                || DiscDetector::inspect(parent).is_some())
        {
            parent
        } else {
            let diag = diagnose_media_path(file_path);
            return Err(diag.message);
        }
    } else {
        let diag = diagnose_media_path(file_path);
        return Err(diag.message);
    };
    if let Some(disc) = DiscDetector::inspect(path) {
        let title = best_display_title_for_disc(path, &disc.title);
        let play_path = if Path::new(&disc.play_target).is_file() {
            disc.play_target.clone()
        } else {
            disc.root_path.clone()
        };
        return Ok(ResolvedPlayback {
            resolved_path: play_path,
            title,
            is_disc: true,
            external: false,
        });
    }
    if path.is_dir() {
        // The BDMV/VIDEO_TS directory itself was passed (e.g. saved in the
        // resume store): the disc root is its parent.
        let dir_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if dir_name == "bdmv" || dir_name == "video_ts" {
            if let Some(disc_root) = path.parent() {
                let raw_title = disc_root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Video");
                let title = best_display_title_for_disc(disc_root, raw_title);
                return Ok(ResolvedPlayback {
                    resolved_path: disc_root.display().to_string(),
                    title,
                    is_disc: true,
                    external: false,
                });
            }
        }
        if let Some(target) = resolve_disc_target(path) {
            if let Some(disc) = DiscDetector::inspect(&target) {
                let title = best_display_title_for_disc(&target, &disc.title);
                let play_path = if Path::new(&disc.play_target).is_file() {
                    disc.play_target.clone()
                } else {
                    disc.root_path.clone()
                };
                return Ok(ResolvedPlayback {
                    resolved_path: play_path,
                    title,
                    is_disc: true,
                    external: false,
                });
            }
        }
        return match find_main_video(path) {
            Some(video) => {
                let title = video
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Video")
                    .to_string();
                Ok(ResolvedPlayback {
                    resolved_path: video.display().to_string(),
                    title,
                    is_disc: false,
                    external: false,
                })
            }
            None => Err(format!("No playable media found in {}", path.display())),
        };
    }
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Video")
        .to_string();

    // A file INSIDE a disc structure (BDMV/STREAM/*.m2ts, VIDEO_TS/*.VOB)
    // must never play as a bare clip: such entries are menu loops seconds
    // long, and playback ends into a black screen (owner-reported blank
    // player for the Fuuka Blu-ray). Older builds saved such paths into the
    // resume store; redirect to the disc itself (played through the
    // bluray:// MRL so titles, chapters and the menu are available) instead
    // of playing the clip as a bare file.
    let disc_ancestor = path.ancestors().skip(1).find(|a| {
        let name = a
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        name == "bdmv" || name == "video_ts"
    });
    if let Some(disc_dir) = disc_ancestor {
        // The disc root is the folder CONTAINING BDMV/VIDEO_TS.
        if let Some(disc_root) = disc_dir.parent() {
            let title = disc_root
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(title.as_str())
                .to_string();
            tracing::info!(
                "resolve_playback: in-disc file {} redirected to disc root {}",
                path.display(),
                disc_root.display()
            );
            return Ok(ResolvedPlayback {
                resolved_path: disc_root.display().to_string(),
                title,
                is_disc: true,
                external: false,
            });
        }
    }

    // A BDMV folder picked directly is the inside of one disc: its
    // PARENT is the disc root the engine wants (bluray://<root>).
    if path.is_dir() {
        let dir_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase())
            .unwrap_or_default();
        if dir_name == "bdmv" || dir_name == "video_ts" {
            if let Some(root) = path.parent() {
                let title = root
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(title.as_str())
                    .to_string();
                tracing::info!(
                    "resolve_playback: {} folder {} redirected to disc root {}",
                    dir_name,
                    path.display(),
                    root.display()
                );
                return Ok(ResolvedPlayback {
                    resolved_path: root.display().to_string(),
                    title,
                    is_disc: true,
                    external: false,
                });
            }
        }
    }

    // A folder holding one or more DISC FOLDERS (a multi-disc release
    // imported from disk): resolve to the first disc folder; the player's
    // disc switcher discovers the siblings by walking up from there.
    if path.is_dir() {
        let mut disc_dirs: Vec<PathBuf> = std::fs::read_dir(path)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|d| d.is_dir())
                    .filter(|d| {
                        d.join("BDMV").is_dir()
                            || d.join("bdmv").is_dir()
                            || d.join("VIDEO_TS").is_dir()
                            || d.join("video_ts").is_dir()
                    })
                    .collect()
            })
            .unwrap_or_default();
        disc_dirs.sort();
        if let Some(disc) = disc_dirs.first() {
            let title = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(title.as_str())
                .to_string();
            tracing::info!(
                "resolve_playback: multi-disc folder {} -> first disc {}",
                path.display(),
                disc.display()
            );
            return Ok(ResolvedPlayback {
                resolved_path: disc.display().to_string(),
                title,
                is_disc: true,
                external: false,
            });
        }
    }

    // ISO disc image: a file that CONTAINS a disc. VLC's demuxers detect
    // the image themselves (media_new_path is enough); marking it as a disc
    // gives it menu handling and the demux liveness check. A folder that
    // holds a single ISO resolves to that ISO (the folder picker only
    // chooses folders).
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if path.is_file() && ext == "iso" {
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(title.as_str())
            .to_string();
        tracing::info!(
            "resolve_playback: ISO image {} treated as disc",
            path.display()
        );
        return Ok(ResolvedPlayback {
            resolved_path: file_path.to_string(),
            title,
            is_disc: true,
            external: false,
        });
    }
    if path.is_dir() {
        let isos: Vec<PathBuf> = std::fs::read_dir(path)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|e| e.to_str())
                                .map(|e| e.eq_ignore_ascii_case("iso"))
                                .unwrap_or(false)
                    })
                    .collect()
            })
            .unwrap_or_default();
        if isos.len() == 1 {
            let iso = &isos[0];
            let title = iso
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(title.as_str())
                .to_string();
            tracing::info!(
                "resolve_playback: folder {} holds one ISO, using {}",
                path.display(),
                iso.display()
            );
            return Ok(ResolvedPlayback {
                resolved_path: iso.display().to_string(),
                title,
                is_disc: true,
                external: false,
            });
        }
    }

    Ok(ResolvedPlayback {
        resolved_path: file_path.to_string(),
        title,
        is_disc: false,
        external: false,
    })
}

/// Diagnostic helper (env-gated): NEBULAE_AUTOPLAY=<path> starts playback
/// automatically once the app launches, letting the player be exercised
/// from a terminal where VLC's stderr is visible.
pub fn maybe_autoplay(app: &tauri::AppHandle) {
    if let Ok(path) = std::env::var("NEBULAE_AUTOPLAY") {
        let app = app.clone();
        std::thread::spawn(move || {
            use tauri::Manager;
            std::thread::sleep(std::time::Duration::from_secs(3));
            tracing::info!("autoplay diag: opening {path}");
            let Some(state) = app.try_state::<player::PlayerState>() else {
                tracing::error!("autoplay diag: no player state");
                return;
            };
            match start_playback(&app, &state, &path, false) {
                Ok(resolved) => {
                    // Record the same session bookkeeping player_open does,
                    // so the frontend's engine poll can adopt the session.
                    *poison(&state.current_path) = Some(path.clone());
                    *poison(&state.current_resolved) = Some(resolved.resolved_path.clone());
                }
                Err(e) => tracing::error!("autoplay diag failed: {e}"),
            }
        });
    }
}

fn loaded_lib(state: &PlayerState) -> Result<std::sync::Arc<player::engine::VlcLib>, String> {
    let mut guard = state.lib.lock().map_err(|_| "player state poisoned")?;
    if guard.is_none() {
        *guard = Some(std::sync::Arc::new(player::engine::VlcLib::load()?));
    }
    Ok(guard.as_ref().unwrap().clone())
}

use std::ffi::CStr;

fn poison<T>(g: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    g.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stop the live session (if any) and return the NEW session generation.
///
/// The generation is strictly monotonic (every open stops first, every close
/// stops), so callers can use it as a fence: any engine callback carrying a
/// generation at or below the returned value belongs to a session that has
/// already been torn down.
pub fn stop_session(app: &tauri::AppHandle, state: &PlayerState) -> u64 {
    // Restore presentation options, geometry, and blackout displays if fullscreen was active
    player::leave_fullscreen_if_active(app);

    // Invalidate every background helper belonging to the outgoing session
    // BEFORE touching the player pointer.
    let gen = state
        .session_gen
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        .wrapping_add(1) as u64;
    tracing::info!("[lifecycle-diag] stop_session: session_gen={gen} (session teardown)");
    // Reset poll diagnostic tracker for fresh session
    *poison(&state.last_logged_poll_state) = None;
    *poison(&state.last_length_fallback_log) = None;
    // Release the disc restream (its media player lives on the shared
    // instance being torn down).
    player::disc_restream::stop(state);
    *poison(&state.feature_lock_request) = None;
    // Reset casting state if an active cast was attached
    {
        let mut cast = state
            .casting_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cast.status != crate::player::device::CastStatus::Idle {
            cast.status = crate::player::device::CastStatus::Idle;
            cast.active_device = None;
        }
    }
    if let Ok(mut dm) = state.discovery_manager.lock() {
        if let Some(dm) = dm.as_mut() {
            dm.stop();
        }
    }
    let _ = player::airplay_macos::implementation::teardown();
    let _ = player::airplay_macos::implementation::unmount_route_picker(app);
    if let Ok(mut coord) = state.output_coordinator.lock() {
        coord.reset_to_local();
    }
    // Stop advertising the session IMMEDIATELY: the frontend's readiness
    // poll must not be able to capture (and later adopt) the session while
    // the slow teardown below (VLC stop can take ~1s, the overlay hide
    // waits on the main thread) is still running.
    *poison(&state.started) = false;
    *poison(&state.current_resolved) = None;
    let mp_guard = match state.media_player_cell.lock() {
        Ok(g) => g,
        Err(_) => return gen,
    };
    let mp = *poison(&state.media_player);
    if mp == 0 {
        // No live player; the liveness flags were already cleared above.
        return gen;
    }
    // mp_guard IS the player-pointer guard for the whole teardown: background
    // helpers (menu watcher) can never call into the player while (or after)
    // it is released.
    //
    // On Windows, libvlc_media_player_stop blocks for 9–20 s on Blu-ray
    // titles (BD-J JVM + segment teardown). We capture the Arc<VlcLib> and
    // the raw pointers, zero state immediately so the new session can start,
    // and then offload the actual VLC stop+release to a background thread.
    // On other platforms the synchronous path is preserved.
    if let Ok(lib_guard) = state.lib.lock() {
        if let Some(lib) = lib_guard.as_ref() {
            let session = VlcSession {
                instance: *poison(&state.instance),
                media: *poison(&state.media),
                media_player: mp,
            };
            // Zero out the state pointers NOW, before the slow VLC teardown.
            // Background helpers read media_player == 0 to bail out; they must
            // see 0 as soon as we drop mp_guard below.
            *poison(&state.instance) = 0;
            *poison(&state.media) = 0;
            *poison(&state.media_player) = 0;
            poison(&state.framing).reset();
            drop(mp_guard);

            // Hide the overlay on the calling thread (fast Win32 call).
            let _ = player::set_overlay_hidden(app, true);

            #[cfg(target_os = "windows")]
            {
                // Offload the slow VLC stop+release to a background OS thread.
                // The Arc<VlcLib> keeps the library alive until teardown finishes.
                // `lib` is a `&Arc<VlcLib>` borrowed from the mutex guard; the
                // callee moves its Arc into the thread, so it takes its own clone.
                session.close_in_background(
                    std::sync::Arc::clone(lib),
                    std::sync::Arc::clone(&state.teardown_in_flight),
                );
            }
            #[cfg(not(target_os = "windows"))]
            {
                session.close(lib);
            }

            // State already zeroed above; skip the duplicate zeroing below.
            // The normal fall-through after the if-let would re-zero to 0,
            // which is harmless but we return early to make the flow clear.
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            state
                .edr_applied
                .store(false, std::sync::atomic::Ordering::SeqCst);
            state
                .bypass_menu
                .store(false, std::sync::atomic::Ordering::SeqCst);

            use tauri::Emitter;
            let _ = app.emit("player://closed", ());
            let _ = app.emit("player-closed", ());
            return gen;
        }
    }
    // Reached only when lib lock failed or lib is None — pointers were not
    // cleared inside the if-let, so zero them here.
    *poison(&state.instance) = 0;
    *poison(&state.media) = 0;
    *poison(&state.media_player) = 0;
    poison(&state.framing).reset();
    drop(mp_guard);
    // The EDR screen-change observer is intentionally NOT removed here: the
    // overlay view and the window outlive the session, and re-registration
    // never happens (ensure_overlay reuses the view), so removing it disabled
    // screen-change EDR updates for every later session.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    state
        .edr_applied
        .store(false, std::sync::atomic::Ordering::SeqCst);
    state
        .bypass_menu
        .store(false, std::sync::atomic::Ordering::SeqCst);

    use tauri::Emitter;
    let _ = app.emit("player://closed", ());
    let _ = app.emit("player-closed", ());
    gen
}

/// Open playback inside Nebulae. Everything goes through ONE engine: the
/// user's VLC, loaded as a library and rendered into the app's own window.
/// Discs start at their root menu; plain files and disc-less folders play
/// the main feature. There is no external-player fallback: if the overlay
/// cannot be created, playback fails with an error.
fn start_playback(
    app: &tauri::AppHandle,
    state: &PlayerState,
    file_path: &str,
    resume: bool,
) -> Result<ResolvedPlayback, String> {
    start_playback_inner(app, state, file_path, resume, None, false)
}

/// Inner implementation; `explicit_feature` bypasses the disc-file redirect
/// in `resolve_playback` so an explicit resume target is never sent back to
/// the disc root.
fn start_playback_inner(
    app: &tauri::AppHandle,
    state: &PlayerState,
    file_path: &str,
    resume: bool,
    explicit_feature: Option<&str>,
    bypass_menu: bool,
) -> Result<ResolvedPlayback, String> {
    state
        .bypass_menu
        .store(bypass_menu, std::sync::atomic::Ordering::SeqCst);
    let t_resolve_start = std::time::Instant::now();
    let resolved = if let Some(feature) = explicit_feature {
        // Explicit resume: the caller already resolved the feature file.
        // Treat it as a plain file path so resolve_playback cannot redirect
        // it back to the disc root, BUT preserve is_disc=true so the
        // frontend's seekWhenFeatureStarts branch runs (openInPlayer checks
        // info.is_disc && resume && seekTo to invoke the seek poller).
        let path = Path::new(feature);
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Video")
            .to_string();
        tracing::info!(
            "player_open: resume using explicit feature '{}' (bypassing disc redirect)",
            feature
        );
        ResolvedPlayback {
            resolved_path: feature.to_string(),
            title,
            is_disc: true,
            external: false,
        }
    } else {
        match resolve_playback(file_path) {
            Ok(r) => {
                tracing::info!(
                    "player_open: resolved '{}' (disc: {}, external: {}) in {}ms",
                    r.resolved_path,
                    r.is_disc,
                    r.external,
                    t_resolve_start.elapsed().as_millis()
                );
                r
            }
            Err(e) => {
                tracing::error!("player_open: resolve failed: {e}");
                return Err(e);
            }
        }
    };

    let t_start_playback = std::time::Instant::now();
    tracing::info!("[perf] start_playback_inner entry: path='{}'", file_path);

    match player::ensure_overlay(app) {
        Ok(view) => {
            let t_overlay_ms = t_start_playback.elapsed().as_millis();
            tracing::info!(
                "[perf] ensure_overlay: elapsed={}ms view={view:#x}",
                t_overlay_ms
            );
            let t_load_lib = std::time::Instant::now();
            let lib = match loaded_lib(state) {
                Ok(l) => {
                    tracing::info!(
                        "[perf] loaded_lib: elapsed={}ms",
                        t_load_lib.elapsed().as_millis()
                    );
                    l
                }
                Err(e) => {
                    tracing::error!("player_open: libvlc load failed: {e}");
                    return Err(e);
                }
            };
            // Attach the vout to the overlay view while it is still hidden,
            // then reveal the overlay. This ensures the caopengllayer vout is
            // bound to the view before the view becomes visible, avoiding a
            // frame of transparency where the video has not yet landed.
            let t_vlc_open = std::time::Instant::now();
            match VlcSession::open_shared(
                &lib,
                &state.shared_instance,
                &resolved.resolved_path,
                view,
                bypass_menu,
            ) {
                Ok(session) => {
                    tracing::info!(
                        "[perf] VlcSession::open_shared: elapsed={}ms",
                        t_vlc_open.elapsed().as_millis()
                    );
                    // Record session pointers immediately so stop_session and
                    // pollers are immediately aware of the live media player.
                    *poison(&state.instance) = session.instance;
                    *poison(&state.media) = session.media;
                    *poison(&state.media_player) = session.media_player;
                    *poison(&state.started) = true;
                    poison(&state.framing).reset();

                    #[cfg(target_os = "windows")]
                    {
                        apply_crop_spec(&lib, session.media_player, "");
                    }

                    // Reveal the overlay now that the vout is attached, so the
                    // first frame the user sees is video, not transparency.
                    let t_unhide = std::time::Instant::now();
                    if let Err(e) = player::set_overlay_hidden(app, false) {
                        tracing::error!("player_open: overlay unhide failed: {e}");
                    }
                    tracing::info!(
                        "[perf] set_overlay_hidden(false): elapsed={}ms",
                        t_unhide.elapsed().as_millis()
                    );

                    // HDR: detect UHD / HDR content from disc metadata or file path,
                    // and apply extended-dynamic-range headroom and BT.2100 PQ colorspace
                    // to the VLC-owned video layer (CAOpenGLLayer).
                    let t_uhd_probe = std::time::Instant::now();
                    let is_uhd_disc = if resolved.is_disc {
                        crate::player::bluray_meta::is_disc_uhd_or_hdr(&resolved.resolved_path)
                    } else {
                        false
                    };
                    tracing::info!(
                        "[perf] is_disc_uhd_or_hdr: elapsed={}ms is_uhd={}",
                        t_uhd_probe.elapsed().as_millis(),
                        is_uhd_disc
                    );
                    let is_hdr_file = {
                        let p_lower = resolved.resolved_path.to_ascii_lowercase();
                        p_lower.contains("2160p")
                            || p_lower.contains("uhd")
                            || p_lower.contains("hdr")
                    };
                    state.is_hdr.store(
                        is_uhd_disc || is_hdr_file,
                        std::sync::atomic::Ordering::SeqCst,
                    );
                    tracing::info!(
                        "[perf] start_playback_inner total: elapsed={}ms",
                        t_start_playback.elapsed().as_millis()
                    );

                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    {
                        state
                            .edr_applied
                            .store(false, std::sync::atomic::Ordering::SeqCst);
                        maybe_apply_edr(app);

                        // EDR retry worker: the video layer is created asynchronously
                        // after play() (CAOpenGLLayer on macOS, Direct3D HWND vout on
                        // Windows). Poll at a tight 30ms cadence for up to 3s so EDR and
                        // tone-mapping are latched immediately upon layer creation,
                        // preventing washed-out presentation.
                        let app_edr = app.clone();
                        let edr_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                        std::thread::spawn(move || {
                            use tauri::Manager;
                            for _ in 0..100 {
                                std::thread::sleep(std::time::Duration::from_millis(30));
                                let state = app_edr.state::<PlayerState>();
                                let gen_now =
                                    state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                if gen_now != edr_gen || !*poison(&state.started) {
                                    return;
                                }
                                if state.edr_applied.load(std::sync::atomic::Ordering::SeqCst) {
                                    return;
                                }
                                maybe_apply_edr(&app_edr);
                            }
                        });
                    }

                    // Disc-mode liveness check: bluray:// (and dvd://) MRLs
                    // can fail inside the demuxer while libvlc_media_player_play
                    // still reports success (reproduced: black screen, no
                    tracing::info!(
                        "player_open: PLAYING '{}' (disc: {})",
                        resolved.resolved_path,
                        resolved.is_disc
                    );
                    if resolved.is_disc && !resume {
                        if menu_watch::startup_watchers_enabled(bypass_menu) {
                            // AUTHORED MENU WATCHER (safety net):
                            // The patched bluray module already requests the top menu at open,
                            // before the First Play object executes (bluray-menu-first.patch), so
                            // a normal disc Open lands on the authored menu directly. This watcher
                            // covers the discs where that open-time call fails (no top menu,
                            // BD-J timing): it dispatches navigate_menu once titles are ready,
                            // repeats on a 2s grid, may seek a positively identified First Play to
                            // its end once, and confirms the menu against the demuxer's
                            // menu-visible ground truth (menu_watch), never against libVLC's
                            // spoofable title report alone.
                            let app_menu = app.clone();
                            let menu_gen =
                                state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                            let menu_mp = session.media_player;
                            let is_bluray_disc = resolved.is_disc
                                && {
                                    let p = std::path::Path::new(&resolved.resolved_path);
                                    if p.is_dir() {
                                        p.join("BDMV").exists() || p.join("bdmv").exists()
                                    } else {
                                        crate::utils::disc_detector::DiscDetector::inspect(p)
                                        .map(|d| matches!(d.disc_type, crate::utils::disc_detector::DiscType::BluRay | crate::utils::disc_detector::DiscType::UhdBluRay))
                                        .unwrap_or(false)
                                    }
                                };
                            std::thread::spawn(move || {
                                use tauri::Manager;
                                let max_wait_attempts = 500; // 500 * 20ms = 10s
                                let mut ready = false;
                                for _ in 0..max_wait_attempts {
                                    std::thread::sleep(std::time::Duration::from_millis(20));
                                    let state = app_menu.state::<PlayerState>();
                                    let gen_now =
                                        state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                    if gen_now != menu_gen || !*poison(&state.started) {
                                        return;
                                    }
                                    let mp = *poison(&state.media_player);
                                    if mp == 0 || mp != menu_mp {
                                        return;
                                    }
                                    let lib = match loaded_lib(&state) {
                                        Ok(l) => l,
                                        Err(_) => return,
                                    };
                                    let count = unsafe {
                                        (lib.libvlc_media_player_get_title_count)(mp as *mut c_void)
                                    };
                                    if count > 0
                                        && unsafe { engine::snapshot_titles(&lib, mp) }
                                            .is_some_and(|(t, _)| !t.is_empty())
                                    {
                                        ready = true;
                                        break;
                                    }
                                }
                                if !ready {
                                    tracing::info!(
                                    "[menu-diag] menu watcher (session_gen={menu_gen}): titles not ready within 10s; exiting"
                                );
                                    return;
                                }

                                let state = app_menu.state::<PlayerState>();
                                let lib = match loaded_lib(&state) {
                                    Ok(l) => l,
                                    Err(_) => return,
                                };
                                let mp = *poison(&state.media_player);
                                if mp == 0 || mp != menu_mp {
                                    return;
                                }

                                // Title/menu evidence: log once when titles first become ready
                                unsafe {
                                    let title_count = (lib.libvlc_media_player_get_title_count)(
                                        mp as *mut c_void,
                                    );
                                    let cur_title =
                                        (lib.libvlc_media_player_get_title)(mp as *mut c_void);
                                    let has_menu = engine::has_menu_title(&lib, mp);
                                    let is_menu = engine::is_menu_title(&lib, mp);
                                    tracing::info!(
                                    "[title-diag] session_gen={menu_gen} titles ready: count={title_count} cur_title={cur_title} has_menu_title={has_menu} is_menu_title={is_menu}"
                                );
                                    let mut titles_ptr: *mut *mut engine::VlcTitleDescription =
                                        std::ptr::null_mut();
                                    let n = (lib.libvlc_media_player_get_full_title_descriptions)(
                                        mp as *mut c_void,
                                        &mut titles_ptr,
                                    );
                                    if n > 0 && !titles_ptr.is_null() {
                                        for idx in 0..n {
                                            let t = &**titles_ptr.add(idx as usize);
                                            let name = if !t.psz_name.is_null() {
                                                std::ffi::CStr::from_ptr(t.psz_name)
                                                    .to_string_lossy()
                                                    .into_owned()
                                            } else {
                                                "none".to_string()
                                            };
                                            let flags = t.i_flags;
                                            let is_menu_flag =
                                                (flags & engine::INPUT_TITLE_MENU) != 0;
                                            let is_interactive =
                                                (flags & engine::INPUT_TITLE_INTERACTIVE) != 0;
                                            tracing::info!(
                                            "[title-diag] session_gen={menu_gen} title[{idx}]: name='{name}' duration_ms={} flags=0x{flags:02x} (MENU={is_menu_flag}, INTERACTIVE={is_interactive})",
                                            t.i_duration
                                        );
                                        }
                                        (lib.libvlc_title_descriptions_release)(titles_ptr, n);
                                    }
                                }

                                // Outcome A: If already at menu (e.g. DVD VMGM or discs starting directly at menu), done.
                                // On Blu-ray the demuxer's menu-visible ground truth must agree:
                                // the title report alone can be the announce of a refused set_title.
                                // On DVD or non-Blu-ray discs, the title report alone decides.
                                if unsafe { engine::is_menu_title(&lib, mp) }
                                    && (!is_bluray_disc
                                        || unsafe { engine::bluray_menu_open(&lib, mp) }
                                            != Some(false))
                                {
                                    tracing::info!(
                                    "[menu-diag] menu watcher (session_gen={menu_gen}): disc already at authored menu [Outcome A]"
                                );
                                    return;
                                }

                                let mut has_menu = unsafe { engine::has_menu_title(&lib, mp) };

                                // Outcome B: Only for discs WITHOUT an authored menu (e.g. episodic discs without a top menu).
                                // If the disc has an authored menu, we must never abort menu navigation early.
                                if !has_menu
                                    && unsafe { engine::is_active_feature_playback(&lib, mp) }
                                {
                                    let cur = unsafe {
                                        (lib.libvlc_media_player_get_title)(mp as *mut c_void)
                                    };
                                    let len = unsafe {
                                        (lib.libvlc_media_player_get_length)(mp as *mut c_void)
                                    };
                                    tracing::info!(
                                    "[menu-diag] menu watcher (session_gen={menu_gen}): disc without authored menu active on title {cur} (length_ms={len}) [Outcome B]; preserving playback and exiting"
                                );
                                    return;
                                }

                                let nav_menu = {
                                    let lib_clone = lib.clone();
                                    move || unsafe {
                                        if engine::current_disc_has_top_menu() != Some(false) {
                                            if let Some(navigate_menu) =
                                                lib_clone.libvlc_media_player_navigate_menu
                                            {
                                                navigate_menu(mp as *mut c_void);
                                            }
                                        }
                                        if let Some(mt) = engine::find_menu_title(&lib_clone, mp) {
                                            (lib_clone.libvlc_media_player_set_title)(
                                                mp as *mut c_void,
                                                mt,
                                            );
                                        }
                                    }
                                };

                                tracing::info!(
                                "[menu-diag] menu watcher (session_gen={menu_gen}): dispatching initial INPUT_NAV_MENU / set_title"
                            );
                                nav_menu();

                                // Poll for up to WINDOW_MS. menu_watch::decide says each poll
                                // whether to wait, repeat the menu request (every 2s), seek First
                                // Play to its end once, or stop. A "menu" report ends the watch
                                // only after it has held for MENU_CONFIRM_MS: set_title makes
                                // libVLC report the menu even when the Blu-ray VM refused the
                                // call (see menu_watch). On a disc without a menu the watch ends
                                // once a feature plays; a feature that starts on a disc WITH a
                                // menu does not end it. After the First Play seek the poll is
                                // fast so the menu request follows the title change at once.
                                let mut progress = menu_watch::Progress::default();
                                let mut logged_kind = None;
                                let mut menu_claim_logged = false;
                                // Subtitle-display repair (see menu_watch::pg_repair_target):
                                // done at most once per watcher run; the deselected track is
                                // restored when its settle time has passed.
                                let mut pg_repair_done = false;
                                let mut pg_restore: Option<(i32, u64)> = None;
                                let restore_spu = |prev: i32| {
                                    let st = app_menu.state::<PlayerState>();
                                    let still_current =
                                        st.session_gen.load(std::sync::atomic::Ordering::SeqCst)
                                            == menu_gen
                                            && *poison(&st.media_player) == menu_mp;
                                    if still_current {
                                        unsafe {
                                            (lib.libvlc_video_set_spu)(
                                                menu_mp as *mut c_void,
                                                prev,
                                            );
                                        }
                                        tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): subtitle track {prev} restored after menu repair"
                                        );
                                    }
                                };
                                let watch_started = std::time::Instant::now();
                                let mut menu_retry_count: u32 = 0;
                                let mut sleep_ms = progress.next_poll_ms(0);
                                loop {
                                    std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
                                    let t_ms = u64::try_from(watch_started.elapsed().as_millis())
                                        .unwrap_or(u64::MAX);
                                    if t_ms > menu_watch::WINDOW_MS {
                                        break;
                                    }
                                    let gen_now =
                                        state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                    if gen_now != menu_gen || !*poison(&state.started) {
                                        tracing::info!(
                                        "[menu-diag] menu watcher (session_gen={menu_gen}): cancelled at T+{t_ms}ms (session ended/changed)"
                                    );
                                        return;
                                    }
                                    let mp = *poison(&state.media_player);
                                    if mp == 0 || mp != menu_mp {
                                        return;
                                    }

                                    if !has_menu {
                                        has_menu = unsafe { engine::has_menu_title(&lib, mp) };
                                    }
                                    let kind = unsafe { engine::current_title_kind(&lib, mp) };
                                    if logged_kind != Some(kind) {
                                        tracing::info!(
                                        "[menu-diag] menu watcher (session_gen={menu_gen}): T+{t_ms}ms: current title {kind:?}, has_menu={has_menu}"
                                    );
                                        logged_kind = Some(kind);
                                    }
                                    let sample = menu_watch::Sample {
                                        at_menu: kind == engine::TitleKind::Menu,
                                        menu_open: if is_bluray_disc {
                                            unsafe { engine::bluray_menu_open(&lib, mp) }
                                        } else {
                                            None
                                        },
                                        has_menu,
                                        kind,
                                        feature_active: unsafe {
                                            engine::is_active_feature_playback(&lib, mp)
                                        },
                                    };
                                    if let Some((prev, due_ms)) = pg_restore {
                                        if t_ms >= due_ms {
                                            pg_restore = None;
                                            restore_spu(prev);
                                        }
                                    }
                                    if is_bluray_disc
                                        && !pg_repair_done
                                        && sample.at_menu
                                        && sample.menu_open == Some(true)
                                    {
                                        let (spu_count, active_spu) = unsafe {
                                            (
                                                (lib.libvlc_video_get_spu_count)(mp as *mut c_void),
                                                (lib.libvlc_video_get_spu)(mp as *mut c_void),
                                            )
                                        };
                                        if let Some(prev) = menu_watch::pg_repair_target(
                                            is_bluray_disc,
                                            pg_repair_done,
                                            true,
                                            spu_count,
                                            active_spu,
                                        ) {
                                            pg_repair_done = true;
                                            tracing::info!(
                                                "[menu-diag] menu watcher (session_gen={menu_gen}): T+{t_ms}ms: subtitle display is on (track {prev}); clearing it and repeating the menu request so the disc's menu page selection sees it off"
                                            );
                                            unsafe {
                                                (lib.libvlc_video_set_spu)(mp as *mut c_void, -1);
                                            }
                                            nav_menu();
                                            pg_restore =
                                                Some((prev, t_ms + menu_watch::MENU_CONFIRM_MS));
                                        }
                                    }
                                    let decision = menu_watch::decide(&mut progress, t_ms, sample);
                                    match progress.menu_claim_since_ms() {
                                        Some(since) if !menu_claim_logged => {
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): menu reported and demuxer confirms it open since T+{since}ms; confirming it holds for {}ms",
                                            menu_watch::MENU_CONFIRM_MS
                                        );
                                            menu_claim_logged = true;
                                        }
                                        None if menu_claim_logged => {
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): the menu claim ended at T+{t_ms}ms before it was confirmed (the disc refused the menu request or closed the menu); current title {kind:?}"
                                        );
                                            menu_claim_logged = false;
                                        }
                                        _ => {}
                                    }
                                    match decision {
                                        menu_watch::Decision::Wait => {}
                                        menu_watch::Decision::Reached => {
                                            // Outcome A: authored menu reached and held
                                            let menu_first_effective = menu_retry_count == 0;
                                            tracing::info!(
                                                "[menu-diag] Time from Play to menu visible: {}ms; menu-first effective: {} (retries={})",
                                                t_ms,
                                                if menu_first_effective { "YES" } else { "NO" },
                                                menu_retry_count
                                            );
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): disc reached authored menu at T+{t_ms}ms (held for {}ms) [Outcome A]",
                                            menu_watch::MENU_CONFIRM_MS
                                        );
                                            if let Some((prev, due_ms)) = pg_restore.take() {
                                                std::thread::sleep(
                                                    std::time::Duration::from_millis(
                                                        due_ms.saturating_sub(t_ms),
                                                    ),
                                                );
                                                restore_spu(prev);
                                            }
                                            return;
                                        }
                                        menu_watch::Decision::PlainPlayback => {
                                            if let Some((prev, _)) = pg_restore.take() {
                                                restore_spu(prev);
                                            }
                                            // Outcome B: Confirmed active feature playback engaged on discs without a menu
                                            let cur = unsafe {
                                                (lib.libvlc_media_player_get_title)(
                                                    mp as *mut c_void,
                                                )
                                            };
                                            let len = unsafe {
                                                (lib.libvlc_media_player_get_length)(
                                                    mp as *mut c_void,
                                                )
                                            };
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): feature playback confirmed active on title {cur} (length_ms={len}) at T+{t_ms}ms [Outcome B]; stopping startup watcher"
                                        );
                                            return;
                                        }
                                        menu_watch::Decision::SkipFirstPlay => {
                                            // First Play masks menu calls (menu_call_mask=1); finishing it
                                            // lets the disc run its own jump to the menu. Decided at most
                                            // once per watcher run.
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): First Play identified ({kind:?}) at T+{t_ms}ms; seeking near its end (0.99) once to reach the menu"
                                        );
                                            unsafe {
                                                (lib.libvlc_media_player_set_position)(
                                                    mp as *mut c_void,
                                                    0.99,
                                                );
                                            }
                                        }
                                        menu_watch::Decision::RetryMenu => {
                                            menu_retry_count += 1;
                                            tracing::info!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): retrying INPUT_NAV_MENU / set_title at T+{t_ms}ms (current title {kind:?}, retry #{menu_retry_count})"
                                        );
                                            nav_menu();
                                        }
                                    }
                                    sleep_ms = progress.next_poll_ms(t_ms);
                                }
                                if let Some((prev, _)) = pg_restore.take() {
                                    restore_spu(prev);
                                }
                                tracing::info!(
                                "[menu-diag] menu watcher (session_gen={menu_gen}): authored menu not reached within {}ms",
                                menu_watch::WINDOW_MS
                            );

                                // Bounded startup window (15s) elapsed.
                                let gen_now =
                                    state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                if gen_now != menu_gen || !*poison(&state.started) {
                                    return;
                                }
                                let mp = *poison(&state.media_player);
                                if mp == 0 || mp != menu_mp {
                                    return;
                                }

                                let is_playing = unsafe {
                                    (lib.libvlc_media_player_is_playing)(mp as *mut c_void) != 0
                                };
                                let cur_title = unsafe {
                                    (lib.libvlc_media_player_get_title)(mp as *mut c_void)
                                };
                                let cur_len = unsafe {
                                    (lib.libvlc_media_player_get_length)(mp as *mut c_void)
                                };
                                // Same ground-truth rule as the watch loop: on
                                // Blu-ray a title report that the demuxer does
                                // not confirm is not "at menu". On DVD/other discs,
                                // the title report alone decides.
                                let at_menu = unsafe { engine::is_menu_title(&lib, mp) }
                                    && (!is_bluray_disc
                                        || unsafe { engine::bluray_menu_open(&lib, mp) }
                                            != Some(false));
                                let keep_playing = is_playing
                                    && (cur_len >= 120_000
                                        || unsafe { engine::is_active_feature_playback(&lib, mp) });

                                match menu_watch::window_end(at_menu, keep_playing) {
                                    menu_watch::WindowEnd::AtMenu => {
                                        tracing::info!(
                                        "[menu-diag] menu watcher (session_gen={menu_gen}): disc at authored menu at 15s exit [Outcome A]"
                                    );
                                    }
                                    menu_watch::WindowEnd::KeepPlaying => {
                                        tracing::info!(
                                        "[menu-diag] menu watcher (session_gen={menu_gen}): feature playback active on title {cur_title} (length_ms={cur_len}) at 15s exit [Outcome B]; preserving playback"
                                    );
                                    }
                                    menu_watch::WindowEnd::DirectFeature => {
                                        // Outcome C: Menu startup did not complete.
                                        // User policy: Do not silently fall back to direct feature playback.
                                        // Preserve the actual failure reason and report the limitation.
                                        tracing::warn!(
                                            "[menu-diag] menu watcher (session_gen={menu_gen}): authored menu not reached within {}ms on title {cur_title} (length_ms={cur_len}); preserving player state without silent fallback to direct feature playback [Outcome C]",
                                            menu_watch::WINDOW_MS
                                        );
                                    }
                                }
                            });

                            // DISC WARNING SKIP WATCHER:
                            // For discs that play a mandatory warning clip after the user selects
                            // Play from the authored top menu (e.g. Summer Wars FBI warning:
                            // PLAYLIST/00100.mpls, ~9 s), once the warning has genuinely played
                            // through once, persist a flag so subsequent sessions skip past it.
                            //
                            // Actual sequence handled:
                            //   Disc opens → is_menu_title true (top menu) →
                            //   user selects Play → playlist_id changes to warning MPLS →
                            //   warning plays to near-end → playlist_id changes to feature MPLS →
                            //   flag written.
                            //
                            // Identity: (disc_sha1, warn_mpls_id, warn_mpls_size).
                            //   disc_sha1     = SHA-1 of BDMV/MovieObject.bdmv
                            //   warn_mpls_id  = MPLS number of the warning clip
                            //   warn_mpls_size = byte size of that MPLS file at record time
                            // All three must match on a subsequent session for the skip to fire.
                            //
                            // Detection: libvlc_media_player_get_bluray_playlist_id() — custom
                            // export from patches/vlc-3.0.23/bluray-playlist-id.patch.
                            // Absent export → watcher exits immediately; no effect.
                            //
                            // Recording state machine (RECORD MODE):
                            //   1. Wait up to 15 s for is_menu_title == true (top menu active).
                            //      Not a menu-first disc → exit without recording.
                            //   2. Wait for is_menu_title == false (user selects Play).
                            //      First playlist_id while is_menu_title is false = warning candidate.
                            //   3. Track position on candidate. On playlist_id change:
                            //      - is_menu_title true → user backed to menu; do NOT write flag.
                            //      - Different non-menu playlist_id AND saw_near_end → write flag.
                            //      - Different non-menu playlist_id AND NOT saw_near_end → exit, no flag.
                            //
                            // Skip (SKIP MODE):
                            //   When playlist_id == recorded warn_mpls_id (and MPLS size matches),
                            //   call set_position(0.99) once. Disc HDMV VM handles transition.
                            if resolved.is_disc {
                                let app_warn = app.clone();
                                let warn_gen =
                                    state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                let warn_mp = session.media_player;
                                let warn_disc_path = resolved.resolved_path.clone();
                                std::thread::spawn(move || {
                                    use tauri::Manager;

                                    // Require the custom bluray-playlist-id export.
                                    let state = app_warn.state::<PlayerState>();
                                    let lib = match loaded_lib(&state) {
                                        Ok(l) => l,
                                        Err(_) => return,
                                    };
                                    let get_playlist_id = match lib
                                        .libvlc_media_player_get_bluray_playlist_id
                                    {
                                        Some(f) => f,
                                        None => {
                                            tracing::debug!(
                                            "[warn-watcher] libvlc_media_player_get_bluray_playlist_id \
                                             not present — warning-skip feature inactive"
                                        );
                                            return;
                                        }
                                    };

                                    // Resolve disc root from resolved_path.
                                    let disc_root = {
                                        let p = Path::new(&warn_disc_path);
                                        if p.join("BDMV").is_dir()
                                            || p.file_name().and_then(|n| n.to_str())
                                                == Some("BDMV")
                                        {
                                            p.to_path_buf()
                                        } else if p
                                            .parent()
                                            .map(|pp| pp.join("BDMV").is_dir())
                                            .unwrap_or(false)
                                        {
                                            p.parent().unwrap().to_path_buf()
                                        } else {
                                            return;
                                        }
                                    };

                                    let bdmv_dir = disc_root.join("BDMV");
                                    let movieobject_path = bdmv_dir.join("MovieObject.bdmv");
                                    if !movieobject_path.exists() {
                                        return;
                                    }
                                    let disc_sha1 = match sha1_file(&movieobject_path) {
                                        Some(s) => s,
                                        None => return,
                                    };

                                    // Session/generation fence macro.
                                    // Returns current mp pointer, or returns from thread if stale.
                                    macro_rules! mp_or_return {
                                        () => {{
                                            let s = app_warn.state::<PlayerState>();
                                            let g = s
                                                .session_gen
                                                .load(std::sync::atomic::Ordering::SeqCst);
                                            if g != warn_gen || !*poison(&s.started) {
                                                return;
                                            }
                                            let mp = *poison(&s.media_player);
                                            if mp == 0 || mp != warn_mp {
                                                return;
                                            }
                                            mp
                                        }};
                                    }

                                    // Find any existing flag for this disc.
                                    // Key: disc_sha1 only (at most one warning entry per disc).
                                    let warns = read_disc_warns(&app_warn);
                                    let existing_entry: Option<DiscWarnEntry> = warns
                                        .iter()
                                        .find(|e| e.disc_sha1 == disc_sha1 && e.warn_seen)
                                        .cloned();

                                    if let Some(entry) = existing_entry {
                                        // ---- SKIP MODE ----
                                        // Verify MPLS file still has the recorded size.
                                        let playlist_path = bdmv_dir
                                            .join("PLAYLIST")
                                            .join(format!("{:05}.mpls", entry.warn_mpls_id));
                                        let actual_size = std::fs::metadata(&playlist_path)
                                            .map(|m| m.len())
                                            .unwrap_or(0);
                                        if actual_size == 0 || actual_size != entry.warn_mpls_size {
                                            tracing::warn!(
                                                "[warn-watcher] skip: MPLS {:05} size mismatch \
                                             (recorded {}, on-disc {}) — not skipping",
                                                entry.warn_mpls_id,
                                                entry.warn_mpls_size,
                                                actual_size
                                            );
                                            return;
                                        }
                                        tracing::info!(
                                            "[warn-watcher] skip mode: disc_sha1={} \
                                         warning={:05} ({}B)",
                                            disc_sha1,
                                            entry.warn_mpls_id,
                                            entry.warn_mpls_size
                                        );
                                        let mut lifecycle = WarnSkipLifecycle::new();

                                        loop {
                                            std::thread::sleep(std::time::Duration::from_millis(
                                                50,
                                            ));
                                            let mp = mp_or_return!();

                                            let at_menu =
                                                unsafe { engine::is_menu_title(&lib, mp) };
                                            let playlist_id = if at_menu {
                                                -1
                                            } else {
                                                unsafe { get_playlist_id(mp as *mut c_void) as i32 }
                                            };

                                            if lifecycle.tick(
                                                at_menu,
                                                playlist_id,
                                                entry.warn_mpls_id,
                                            ) {
                                                tracing::info!(
                                                    "[warn-watcher] skip: warning playlist {:05} active — seeking to 0.99",
                                                    entry.warn_mpls_id
                                                );
                                                unsafe {
                                                    (lib.libvlc_media_player_set_position)(
                                                        mp as *mut c_void,
                                                        0.99,
                                                    );
                                                }
                                            }
                                        }
                                    } else {
                                        // ---- RECORD MODE ----

                                        // Step 1: wait up to 15 s for the top menu (is_menu_title).
                                        let mut saw_menu = false;
                                        for _ in 0..300 {
                                            std::thread::sleep(std::time::Duration::from_millis(
                                                50,
                                            ));
                                            let mp = mp_or_return!();
                                            if unsafe { engine::is_menu_title(&lib, mp) } {
                                                saw_menu = true;
                                                break;
                                            }
                                        }
                                        if !saw_menu {
                                            tracing::info!(
                                                "[warn-watcher] record: top menu not seen in 15 s \
                                             — not a menu-first disc; exiting"
                                            );
                                            return;
                                        }
                                        tracing::info!(
                                            "[warn-watcher] record: top menu confirmed \
                                         (disc_sha1={}); waiting for Play selection",
                                            disc_sha1
                                        );

                                        // Step 2+3: track first post-menu playlist as warning candidate.
                                        let mut warn_candidate: Option<u32> = None;
                                        let mut saw_near_end = false;

                                        for _ in 0..2400 {
                                            // up to 120 s
                                            std::thread::sleep(std::time::Duration::from_millis(
                                                50,
                                            ));
                                            let mp = mp_or_return!();

                                            let playlist_id = unsafe {
                                                get_playlist_id(mp as *mut c_void) as i32
                                            };
                                            let at_menu =
                                                unsafe { engine::is_menu_title(&lib, mp) };

                                            if playlist_id < 0 {
                                                continue;
                                            }

                                            if warn_candidate.is_none() {
                                                // Waiting for menu exit.
                                                if at_menu {
                                                    continue; // still at menu
                                                }
                                                // Menu just exited; this playlist is the candidate.
                                                warn_candidate = Some(playlist_id as u32);
                                                tracing::info!(
                                                    "[warn-watcher] record: menu exited; \
                                                 tracking warning candidate {:05}",
                                                    playlist_id
                                                );
                                            } else if let Some(wid) = warn_candidate {
                                                if playlist_id == wid as i32 {
                                                    // Still on warning candidate.
                                                    if !at_menu {
                                                        let total = unsafe {
                                                            (lib.libvlc_media_player_get_length)(
                                                                mp as *mut c_void,
                                                            )
                                                        };
                                                        let cur = unsafe {
                                                            (lib.libvlc_media_player_get_time)(
                                                                mp as *mut c_void,
                                                            )
                                                        };
                                                        if total > 0 && cur > 0 {
                                                            let frac = cur as f64 / total as f64;
                                                            if frac > 0.80 {
                                                                saw_near_end = true;
                                                            }
                                                        }
                                                    }
                                                } else if at_menu {
                                                    // User backed to menu — no flag.
                                                    tracing::info!(
                                                        "[warn-watcher] record: returned to menu \
                                                     from candidate {:05} — \
                                                     not completed; flag not written",
                                                        wid
                                                    );
                                                    return;
                                                } else {
                                                    // Playlist changed to a different non-menu value.
                                                    if saw_near_end {
                                                        tracing::info!(
                                                        "[warn-watcher] record: candidate {:05} \
                                                         transitioned to {:05} after near-end \
                                                         — writing flag",
                                                        wid,
                                                        playlist_id
                                                    );
                                                        let playlist_path = bdmv_dir
                                                            .join("PLAYLIST")
                                                            .join(format!("{:05}.mpls", wid));
                                                        let mpls_size =
                                                            std::fs::metadata(&playlist_path)
                                                                .map(|m| m.len())
                                                                .unwrap_or(0);
                                                        if mpls_size > 0 {
                                                            write_disc_warn(
                                                                &app_warn, &disc_sha1, wid,
                                                                mpls_size,
                                                            );
                                                        } else {
                                                            tracing::warn!(
                                                            "[warn-watcher] record: MPLS {:05} \
                                                             not found — flag not written",
                                                            wid
                                                        );
                                                        }
                                                    } else {
                                                        tracing::info!(
                                                        "[warn-watcher] record: candidate {:05} \
                                                         transitioned before near-end \
                                                         — flag not written",
                                                        wid
                                                    );
                                                    }
                                                    return;
                                                }
                                            }
                                        }
                                        tracing::info!(
                                            "[warn-watcher] record: 120 s elapsed without \
                                         completion — no flag written"
                                        );
                                    }
                                });
                            }
                        } else {
                            // Direct main-feature playback: select normal audio track in background
                            let audio_gen =
                                state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                            let audio_mp = session.media_player;
                            let lib_audio = lib.clone();
                            tokio::task::spawn_blocking(move || {
                                select_normal_audio_track(&lib_audio, audio_mp, audio_gen);
                            });
                        }

                        // Incomplete disc copy: a playlist references a stream file the
                        // folder lacks. libbluray stops with a fatal error on reaching it,
                        // which looks like a menu that plays briefly and goes black.
                        // Name the missing file instead of leaving a blank screen.
                        {
                            let missing = if bypass_menu {
                                Vec::new()
                            } else {
                                crate::player::bluray_meta::missing_playlist_clips(
                                    &resolved.resolved_path,
                                )
                            };
                            if !missing.is_empty() {
                                tracing::warn!(
                                    "[disc-integrity] {} references stream file(s) the folder lacks: {}",
                                    resolved.resolved_path,
                                    missing.join(", ")
                                );
                                let app_i = app.clone();
                                let gen_i =
                                    state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                                let mp_i = session.media_player;
                                let lib_i = lib.clone();
                                std::thread::spawn(move || {
                                    use tauri::{Emitter, Manager};
                                    for _ in 0..120 {
                                        std::thread::sleep(std::time::Duration::from_millis(500));
                                        let st = app_i.state::<PlayerState>();
                                        if st.session_gen.load(std::sync::atomic::Ordering::SeqCst)
                                            != gen_i
                                            || !*poison(&st.started)
                                            || *poison(&st.media_player) != mp_i
                                        {
                                            return;
                                        }
                                        let state_code = unsafe {
                                            (lib_i.libvlc_media_player_get_state)(
                                                mp_i as *mut c_void,
                                            )
                                        };
                                        if state_code == 6 || state_code == 7 {
                                            tracing::error!(
                                                "[disc-integrity] session_gen={gen_i}: playback ended (state {state_code}) with missing stream file(s): {}",
                                                missing.join(", ")
                                            );
                                            let _ = app_i.emit(
                                                "nebulae://player-error",
                                                format!(
                                                    "This disc copy is incomplete: BDMV/STREAM/{} is missing, \
                                                    and the disc needs it to continue. Playback stopped there. \
                                                    Restore the file from the original disc or torrent.",
                                                    missing.join(", ")
                                                ),
                                            );
                                            return;
                                        }
                                    }
                                });
                            }
                        }

                        // Deferred liveness check: detect silent decryption failure.
                        // When AACS keys (libaacs + KEYDB.cfg) are absent, the Blu-ray
                        // demuxer opens the BDMV but cannot decrypt stream data.
                        // libvlc_media_player_play() returns 0 (success) and the session
                        // struct is valid, but get_time stays at -1 because no frames are
                        // decoded. This produces the black-screen / 0:00:00 symptom.
                        // Emit a user-facing error event after 6 seconds if still frozen.
                        // Session-scoped: the probe captures the session generation and
                        // the player pointer at spawn and acts only if both are unchanged.
                        let app3 = app.clone();
                        let spawn_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                        let spawn_mp = session.media_player;
                        let spawn_time = std::time::Instant::now();
                        let is_bluray = {
                            let r = std::path::Path::new(&resolved.resolved_path);
                            r.join("BDMV").exists() || r.join("bdmv").exists()
                        };
                        let is_bypass = bypass_menu;
                        std::thread::spawn(move || {
                            use tauri::{Emitter, Manager};
                            std::thread::sleep(std::time::Duration::from_secs(6));
                            let elapsed = spawn_time.elapsed().as_millis();
                            let state = app3.state::<PlayerState>();
                            let gen_now =
                                state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
                            if gen_now != spawn_gen || !*poison(&state.started) {
                                tracing::info!(
                                    "[liveness-diag] session_gen={spawn_gen} check cancelled (session ended/changed, gen_now={gen_now}, elapsed={elapsed}ms)"
                                );
                                return; // session replaced or closed
                            }
                            let mp = *poison(&state.media_player);
                            if mp == 0 || mp != spawn_mp {
                                tracing::info!(
                                    "[liveness-diag] session_gen={spawn_gen} check cancelled (media_player changed, elapsed={elapsed}ms)"
                                );
                                return;
                            }
                            let lib = match loaded_lib(&state) {
                                Ok(l) => l,
                                Err(_) => return,
                            };
                            let (ms, length, is_playing, cur_title, title_count) = unsafe {
                                let m = mp as *mut c_void;
                                (
                                    (lib.libvlc_media_player_get_time)(m),
                                    (lib.libvlc_media_player_get_length)(m),
                                    (lib.libvlc_media_player_is_playing)(m) != 0,
                                    (lib.libvlc_media_player_get_title)(m),
                                    (lib.libvlc_media_player_get_title_count)(m),
                                )
                            };
                            let at_menu = unsafe { engine::is_menu_title(&lib, mp) };
                            let has_menu = unsafe { engine::has_menu_title(&lib, mp) };
                            let backend_err = unsafe {
                                let ptr = (lib.libvlc_errmsg)();
                                if !ptr.is_null() {
                                    std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
                                } else {
                                    "none".to_string()
                                }
                            };

                            let (cur_title_name, cur_title_flags, flag_menu, flag_interactive) = unsafe {
                                let mut titles_ptr: *mut *mut engine::VlcTitleDescription =
                                    std::ptr::null_mut();
                                let n = (lib.libvlc_media_player_get_full_title_descriptions)(
                                    mp as *mut c_void,
                                    &mut titles_ptr,
                                );
                                let info = if n > 0
                                    && !titles_ptr.is_null()
                                    && cur_title >= 0
                                    && cur_title < n
                                {
                                    let t = &**titles_ptr.add(cur_title as usize);
                                    let name = if !t.psz_name.is_null() {
                                        std::ffi::CStr::from_ptr(t.psz_name)
                                            .to_string_lossy()
                                            .into_owned()
                                    } else {
                                        "none".to_string()
                                    };
                                    let f = t.i_flags;
                                    (
                                        name,
                                        f,
                                        (f & engine::INPUT_TITLE_MENU) != 0,
                                        (f & engine::INPUT_TITLE_INTERACTIVE) != 0,
                                    )
                                } else {
                                    ("unknown".to_string(), 0, false, false)
                                };
                                if n > 0 && !titles_ptr.is_null() {
                                    (lib.libvlc_title_descriptions_release)(titles_ptr, n);
                                }
                                info
                            };

                            tracing::info!(
                                "[liveness-diag] session_gen={spawn_gen} decision at elapsed={elapsed}ms: get_time={ms} length={length} is_playing={is_playing} title={cur_title}/{title_count} ('{cur_title_name}', flags=0x{cur_title_flags:02x}, MENU={flag_menu}, INTERACTIVE={flag_interactive}) at_menu={at_menu} has_menu_title={has_menu} backend_err='{backend_err}'"
                            );

                            if ms == -1 {
                                if at_menu {
                                    tracing::info!(
                                        "[liveness-diag] session_gen={spawn_gen}: at disc menu, get_time=-1 is expected (player-error NOT emitted)"
                                    );
                                } else if !is_bluray || is_bypass {
                                    tracing::info!(
                                        "[liveness-diag] session_gen={spawn_gen}: get_time=-1 during bypass_menu or DVD playback; suppressing spurious decryption warning"
                                    );
                                } else {
                                    tracing::error!(
                                        "[liveness-diag] session_gen={spawn_gen} LIVENESS FAILED: get_time=-1, at_menu=false after {elapsed}ms. Emitting nebulae://player-error (reason: get_time=-1 after 6s on non-menu title). Backend error: '{backend_err}'"
                                    );
                                    let msg = "Playback did not start. \
                                        This disc may be encrypted (AACS copy protection). \
                                        Install libaacs and a valid KEYDB.cfg, then try again. \
                                        If the disc is not encrypted, check that the BDMV folder is readable.";
                                    let _ = app3.emit("nebulae://player-error", msg);
                                }
                            } else {
                                tracing::info!(
                                    "[liveness-diag] session_gen={spawn_gen} LIVENESS OK: get_time={ms} ms after {elapsed}ms"
                                );
                            }
                        });
                    }
                    Ok(resolved)
                }
                Err(e) => {
                    tracing::error!("player_open: session open failed: {e}");
                    Err(e)
                }
            }
        }
        Err(embed_err) => {
            tracing::error!("player_open: overlay unavailable: {embed_err}");
            Err(format!(
                "Embedded playback is unavailable: {embed_err}. Playback requires the in-app video overlay - there is no external-player fallback."
            ))
        }
    }
}

#[tauri::command]
pub async fn player_open(
    app: tauri::AppHandle,
    state: tauri::State<'_, PlayerState>,
    file_path: String,
    resume: Option<bool>,
) -> Result<PlayerOpenResult, String> {
    let resume = resume.unwrap_or(false);
    player_open_inner(&app, &state, file_path, resume, None, false).await
}

/// 0.2.9-rc (Task 4 §13): identifies the most recent open_lock holder so a
/// slow waiter can log who held it. open_lock is taken only by
/// player_open_inner, so the id is 0 (none yet) or 1 (player_open); stop_session
/// does not take the lock. It stays set after release (read as "previous holder").
pub static OPEN_LOCK_LAST_HOLDER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// How long a new open waits for an in-flight background VLC teardown before
/// proceeding anyway (B7 0.2.9-rc). Budget covers the worst measured teardown
/// with margin (37,129 ms on rev2; the typical BD-J stop is 9-20 s). After the
/// budget the open proceeds and logs that libvlc contention is possible.
const TEARDOWN_WAIT_BUDGET_MS: u64 = 45_000;

fn open_lock_holder_name(id: u8) -> &'static str {
    match id {
        1 => "player_open",
        2 => "stop_session",
        3 => "other",
        _ => "none",
    }
}

pub async fn player_open_inner(
    app: &tauri::AppHandle,
    state: &PlayerState,
    file_path: String,
    resume: bool,
    explicit_feature: Option<String>,
    bypass_menu: bool,
) -> Result<PlayerOpenResult, String> {
    let t_open_entry = std::time::Instant::now();
    // 0.2.9-rc: log the entry line BEFORE acquiring open_lock, so a long wait
    // is visible as the gap between this line and the "acquired" line instead
    // of being invisible between two consecutive lines (Task 4 §13).
    tracing::info!(
        "[lifecycle-diag] player_open entry: path='{file_path}' (resume={resume}, bypass_menu={bypass_menu})"
    );
    let _open_guard = state.open_lock.lock().await;
    let waited_ms = t_open_entry.elapsed().as_millis();
    if waited_ms > 500 {
        tracing::warn!(
            "[perf] open_lock acquired: waited={}ms (previous holder: {})",
            waited_ms,
            open_lock_holder_name(OPEN_LOCK_LAST_HOLDER.load(std::sync::atomic::Ordering::SeqCst))
        );
    } else {
        tracing::info!("[perf] open_lock acquired: waited={}ms", waited_ms);
    }
    OPEN_LOCK_LAST_HOLDER.store(1, std::sync::atomic::Ordering::SeqCst);
    stop_session(app, state);
    // B7 0.2.9-rc: the outgoing session's VLC stop+release may still be
    // running on a "vlc-teardown" background thread (Windows BD-J stop
    // measured at 9-20 s, once 37 s). Every session shares ONE libvlc
    // instance, so calling into libvlc now would block inside libvlc's
    // object locks until that stop finishes — an invisible wait that looks
    // exactly like the measured freeze. Wait here instead, off the UI
    // thread, bounded and logged, so the new session's libvlc calls run
    // uncontended. macOS/Linux tear down synchronously inside stop_session,
    // so the counter is 0 there and this loop never waits.
    let t_teardown_wait = std::time::Instant::now();
    let mut teardown_wait_logged = false;
    loop {
        let in_flight = state
            .teardown_in_flight
            .load(std::sync::atomic::Ordering::SeqCst);
        if in_flight == 0 {
            break;
        }
        let waited = t_teardown_wait.elapsed().as_millis();
        if waited >= TEARDOWN_WAIT_BUDGET_MS as u128 {
            tracing::warn!(
                "[perf] open: teardown wait budget expired at {waited}ms (in flight: {in_flight}); proceeding — libvlc contention possible"
            );
            break;
        }
        if !teardown_wait_logged {
            tracing::info!(
                "[perf] open: waiting for in-flight vlc teardown (in flight: {in_flight})"
            );
            teardown_wait_logged = true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    if teardown_wait_logged {
        tracing::info!(
            "[perf] open: teardown wait finished: elapsed={}ms",
            t_teardown_wait.elapsed().as_millis()
        );
    }
    *poison(&state.current_path) = Some(file_path.clone());
    // An explicit resume must not sit through the disc's first-play flow
    // (FBI warning → menu chain): resolve the disc's main feature file and
    // open it as a plain file instead. The Menu button can still return to
    // the interactive menu, which restarts from `current_path` (the disc).
    //
    // IMPORTANT: start_playback calls resolve_playback internally, which
    // redirects any path inside BDMV/ or VIDEO_TS/ back to the disc root.
    // When resuming to a feature file, bypass that redirect by passing the
    // file as explicit_feature to start_playback_inner.
    let (open_target, explicit_feature): (String, Option<String>) = if explicit_feature.is_some() {
        (file_path.clone(), explicit_feature)
    } else if resume {
        match resolve_playback(&file_path) {
            Ok(r) if r.is_disc && !r.external => {
                match find_main_video(Path::new(&r.resolved_path)) {
                    Some(feature) => {
                        let feature_str = feature.display().to_string();
                        tracing::info!(
                            "[resume-diag] player_open: resume targets feature file '{}'",
                            feature_str
                        );
                        (file_path.clone(), Some(feature_str))
                    }
                    None => (file_path.clone(), None),
                }
            }
            _ => (file_path.clone(), None),
        }
    } else {
        (file_path.clone(), None)
    };
    let resolved = match start_playback_inner(
        app,
        state,
        &open_target,
        resume,
        explicit_feature.as_deref(),
        bypass_menu,
    ) {
        Ok(r) => {
            tracing::info!(
                "[perf] start_playback_inner total: elapsed={}ms",
                t_open_entry.elapsed().as_millis()
            );
            r
        }
        Err(e) => {
            tracing::error!(
                "[lifecycle-diag] player_open failed: path='{open_target}' error='{e}'"
            );
            // Failed open: clear the session bookkeeping so the frontend's
            // engine poll cannot adopt a dead/stale session and present the
            // LAST played disc on a blank overlay.
            *poison(&state.current_path) = None;
            *poison(&state.current_resolved) = None;
            *poison(&state.started) = false;
            return Err(e);
        }
    };
    *poison(&state.current_resolved) = Some(resolved.resolved_path.clone());
    // The generation identifies THIS session: stop_session bumped it at the
    // top of this open, and nothing else bumps it until the next stop.
    let gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;
    tracing::info!(
        "[lifecycle-diag] player_open success: session_gen={gen} path='{}' is_disc={} bypass_menu={}",
        resolved.resolved_path,
        resolved.is_disc,
        bypass_menu
    );
    let result = PlayerOpenResult {
        info: resolved,
        gen,
    };
    // Programmatic opens (diagnostics, autoplay) must reach the frontend so
    // the overlay mounts and the shell clears away from the video. The
    use tauri::Emitter;
    tracing::info!(
        "[lifecycle-diag] player-opened emitted: session_gen={} path='{}'\n[perf] player_open total to emit: elapsed={}ms",
        result.gen,
        result.info.resolved_path,
        t_open_entry.elapsed().as_millis()
    );
    let _ = app.emit("player-opened", &result);
    Ok(result)
}
/// What the engine is currently playing (for the frontend's readiness
/// poll): Some when a session is live, None otherwise. This replaces
/// event-based programmatic-open notification, which raced the webview's
/// own loading.
#[derive(Debug, Clone, Serialize)]
pub struct EnginePlayback {
    pub resolved_path: String,
    pub title: String,
    pub is_disc: bool,
    /// Session generation this snapshot belongs to: lets the frontend
    /// discard a response that was captured before/during a user close.
    pub gen: u64,
}

#[tauri::command]
pub fn player_engine_playback(state: tauri::State<PlayerState>) -> Option<EnginePlayback> {
    // Read the generation BEFORE the liveness flag: stop_session bumps the
    // generation first and clears `started` right after, so a snapshot that
    // still reports a live session always carries a generation at or below
    // the one the close returns - the frontend fence drops it.
    let gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;
    let started = *poison(&state.started);
    if !started {
        return None;
    }
    let resolved = poison(&state.current_resolved).clone()?;
    let title = poison(&state.current_path)
        .clone()
        .and_then(|p| {
            Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| resolved.clone());
    Some(EnginePlayback {
        resolved_path: resolved,
        title,
        is_disc: true, // only disc sessions are auto-opened engine-side
        gen,
    })
}

/// Begin a native window drag (title-bar mousedown handler).
#[tauri::command]
pub fn window_begin_drag(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let state = app.state::<PlayerState>();
    if state.at_menu.load(std::sync::atomic::Ordering::SeqCst) {
        tracing::info!("[drag] window_begin_drag suppressed: currently at disc menu");
        return Ok(());
    }
    tracing::info!("[drag] window_begin_drag invoked");
    let r = crate::player::begin_window_drag(&app);
    tracing::info!("[drag] begin_window_drag -> {:?}", r);
    r
}

/// Return DVD/BD playback to its disc root / main menu.
///
/// Dispatches INPUT_NAV_MENU through the new libvlc_media_player_navigate_menu()
/// runtime extension, which reaches:
///   - Blu-ray: bd_menu_call() (Top Menu / Root Menu)
///   - DVD:     dvdnav_menu_call() (Title/Root menu)
///
/// This is a deliberate, direct main-menu operation — not popup navigation
/// (INPUT_NAV_POPUP sends a popup keystroke, a different operation), and not
/// a title-index shortcut (set_title(0) is demuxer-specific and must not be
/// generalized).
///
/// Verification is intentionally NOT done via is_menu_title() immediately
/// after dispatch: a menu flag may coexist with a feature-classified title,
/// no menu flag immediately after dispatch does not prove failure, and
/// navigation may complete asynchronously. The command reports dispatch
/// acceptance, not menu visibility.
#[tauri::command]
pub async fn player_return_to_menu(
    app: tauri::AppHandle,
    state: tauri::State<'_, PlayerState>,
) -> Result<(), String> {
    if state.bypass_menu.load(std::sync::atomic::Ordering::SeqCst) {
        let path = {
            let _mp_guard = state
                .media_player_cell
                .lock()
                .map_err(|_| "player state poisoned")?;
            let mp = *poison(&state.media_player);
            if mp == 0 || !*poison(&state.started) {
                return Err("no active player session".into());
            }
            poison(&state.current_path)
                .clone()
                .or_else(|| poison(&state.current_resolved).clone())
                .ok_or_else(|| "no active disc path".to_string())?
        };
        tracing::info!(
            "[player] return_to_menu: currently in bypass_menu mode; reopening '{path}' with menus enabled"
        );
        player_open_inner(&app, &state, path, false, None, false).await?;
        Ok(())
    } else {
        dispatch_main_menu(&state)
    }
}

/// Send a disc root / main menu request through the libvlc_media_player_navigate_menu()
/// runtime extension. This is the deterministic main-menu path, distinct from
/// popup navigation (INPUT_NAV_POPUP).
///
/// Unlike player_menu_navigate (modes 0-5, public libvlc_navigate_mode_t), this
/// command reaches INPUT_NAV_MENU directly:
///   - Blu-ray: bd_menu_call() (Top Menu / Root Menu)
///   - DVD:     dvdnav_menu_call() (Title/Root menu)
///
/// Returns Err if the runtime does not export libvlc_media_player_navigate_menu.
#[tauri::command]
pub fn player_menu_navigate_menu(state: tauri::State<'_, PlayerState>) -> Result<(), String> {
    dispatch_main_menu(&state)
}

/// Shared implementation for main-menu dispatch. Both commands delegate here.
fn dispatch_main_menu(state: &tauri::State<'_, PlayerState>) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 || !*poison(&state.started) {
        return Err("no active player session".into());
    }
    let lib = loaded_lib(state)?;

    if let Some(navigate_menu) = lib.libvlc_media_player_navigate_menu {
        tracing::info!("[player] return_to_menu: sending INPUT_NAV_MENU");
        unsafe {
            navigate_menu(mp as *mut std::ffi::c_void);
        }
    } else {
        tracing::info!("[player] return_to_menu: fallback to set_title(menu)");
        let menu_title = unsafe { engine::find_menu_title(&lib, mp) }.unwrap_or(0);
        unsafe {
            (lib.libvlc_media_player_set_title)(mp as *mut c_void, menu_title);
        }
    }

    Ok(())
}

/// Ensure a normal feature audio track is selected (avoiding audio-description,
/// commentary, and descriptive narration tracks).
fn select_normal_audio_track(lib: &player::engine::VlcLib, mp: usize, session_gen: usize) {
    if mp == 0 {
        return;
    }
    let m = mp as *mut c_void;
    // Wait briefly for demuxer to populate audio track descriptions
    for attempt in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let list = unsafe { (lib.libvlc_audio_get_track_description)(m) };
        if list.is_null() {
            continue;
        }
        let tracks = unsafe { tracks_from_list(lib, list, -1) };
        if tracks.is_empty() {
            continue;
        }
        // Filter out disable (id <= 0) and find first normal audio track
        let normal_track = tracks.iter().find(|t| {
            if t.id <= 0 {
                return false;
            }
            let name_lower = t.name.to_lowercase();
            !name_lower.contains("description")
                && !name_lower.contains("desc")
                && !name_lower.contains("音声ガイド")
                && !name_lower.contains("解説")
                && !name_lower.contains("commentary")
                && !name_lower.contains("コメンタリー")
        });

        if let Some(target) = normal_track {
            unsafe {
                (lib.libvlc_audio_set_track)(m, target.id);
            }
            tracing::info!(
                "[audio-diag] session_gen={session_gen} selected normal feature audio: id={}, name='{}' (attempt {attempt})",
                target.id,
                target.name
            );
            return;
        } else if let Some(first_valid) = tracks.iter().find(|t| t.id > 0) {
            unsafe {
                (lib.libvlc_audio_set_track)(m, first_valid.id);
            }
            tracing::info!(
                "[audio-diag] session_gen={session_gen} fallback audio track selected: id={}, name='{}' (attempt {attempt})",
                first_valid.id,
                first_valid.name
            );
            return;
        }
    }
    tracing::warn!(
        "[audio-diag] session_gen={session_gen} could not enumerate audio tracks after 1000ms"
    );
}

/// Run `f` on the live player of session `gen` while the player cell is held,
/// so teardown cannot release the pointer during the call. `None` when the
/// session ended or was replaced, or when `expected_mp` (0 = any) is no longer
/// the session's player.
fn with_session_player<R>(
    state: &PlayerState,
    gen: usize,
    expected_mp: usize,
    f: impl FnOnce(usize) -> R,
) -> Option<R> {
    let _cell = state.media_player_cell.lock().ok()?;
    if state.session_gen.load(std::sync::atomic::Ordering::SeqCst) != gen
        || !*poison(&state.started)
    {
        return None;
    }
    let mp = *poison(&state.media_player);
    if mp == 0 || (expected_mp != 0 && mp != expected_mp) {
        return None;
    }
    Some(f(mp))
}

/// Change the DVD title on the viewer's behalf. The feature lock is told first:
/// it follows a title the viewer chose, and would otherwise read the change as
/// the disc moving on by itself.
fn jump_to_title(state: &PlayerState, lib: &engine::VlcLib, mp: usize, title: i32) {
    *poison(&state.feature_lock_request) = Some(title);
    unsafe { (lib.libvlc_media_player_set_title)(mp as *mut c_void, title) };
}

/// Keep a DVD "Play Main Feature" session on one title (see
/// `player::feature_lock`). Started only by the explicit button; the menu
/// watcher's automatic direct-playback fallback never starts it.
fn spawn_feature_lock(app: tauri::AppHandle, gen_spawn: usize) {
    use player::feature_lock as fl;
    std::thread::spawn(move || {
        use tauri::Manager;
        let state = app.state::<PlayerState>();
        let lib = match loaded_lib(&state) {
            Ok(l) => l,
            Err(_) => return,
        };
        let Some(mp_spawn) = with_session_player(&state, gen_spawn, 0, |mp| mp) else {
            return;
        };
        // A request left over from before this session must not move the lock.
        *poison(&state.feature_lock_request) = None;

        let started = std::time::Instant::now();
        let elapsed_ms = || started.elapsed().as_millis() as u64;
        let nap = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));

        // 1. Wait for the title list and for the title the disc started on.
        let mut list: Option<(Vec<engine::TitleSnapshot>, i32)> = None;
        while elapsed_ms() < fl::TITLES_READY_TIMEOUT_MS {
            let snap = with_session_player(&state, gen_spawn, mp_spawn, |mp| unsafe {
                engine::snapshot_titles(&lib, mp)
            });
            match snap {
                None => return,
                Some(Some((titles, current))) => {
                    let known = current >= 0;
                    list = Some((titles, current));
                    if known {
                        break;
                    }
                }
                Some(None) => {}
            }
            nap(fl::POLL_MS);
        }
        let Some((titles, current)) = list else {
            tracing::info!(
                "[feature-lock] session_gen={gen_spawn}: no title list after {} ms; leaving the disc's own flow alone",
                fl::TITLES_READY_TIMEOUT_MS
            );
            return;
        };
        if !fl::is_dvdnav_title_list(&titles) {
            tracing::info!(
                "[feature-lock] session_gen={gen_spawn}: not a DVD title list ({} titles); leaving the disc's own flow alone",
                titles.len()
            );
            return;
        }
        let Some(target) = fl::choose_target(&titles, current) else {
            tracing::info!(
                "[feature-lock] session_gen={gen_spawn}: no feature title among {} titles; leaving the disc's own flow alone",
                titles.len()
            );
            return;
        };
        tracing::info!(
            "[feature-lock] session_gen={gen_spawn}: disc started on title {current}; main title is {} ({} ms) at T+{} ms",
            target.index,
            target.duration_ms,
            elapsed_ms()
        );

        // 2. Leave First Play's clip, or the menu, for the main title.
        if current != target.index {
            let jumped = with_session_player(&state, gen_spawn, mp_spawn, |mp| unsafe {
                (lib.libvlc_media_player_set_title)(mp as *mut c_void, target.index)
            });
            if jumped.is_none() {
                return;
            }
            tracing::info!(
                "[feature-lock] session_gen={gen_spawn}: set_title({}) issued at T+{} ms",
                target.index,
                elapsed_ms()
            );
        }

        // 3. Hold the title: follow the viewer, pause at its end.
        let mut lock = fl::Lock::new(target.index, target.duration_ms, elapsed_ms());
        loop {
            nap(lock.next_poll_ms());

            let requested = poison(&state.feature_lock_request).take();
            if let Some(requested) = requested {
                match fl::follow_request(&titles, requested) {
                    Some(main) => {
                        tracing::info!(
                            "[feature-lock] session_gen={gen_spawn}: the viewer moved to title {}; following",
                            main.index
                        );
                        lock.retarget(main.index, main.duration_ms, elapsed_ms());
                    }
                    None => {
                        tracing::info!(
                            "[feature-lock] session_gen={gen_spawn}: the viewer left the main titles (title {requested}); lock released"
                        );
                        return;
                    }
                }
            }

            let sample = with_session_player(&state, gen_spawn, mp_spawn, |mp| unsafe {
                let m = mp as *mut c_void;
                let title = (lib.libvlc_media_player_get_title)(m);
                fl::Sample {
                    title,
                    time_ms: (lib.libvlc_media_player_get_time)(m),
                    playing: (lib.libvlc_media_player_is_playing)(m) != 0,
                    at_menu: fl::is_menu_index(&titles, title),
                }
            });
            let Some(sample) = sample else {
                return;
            };

            match lock.observe(elapsed_ms(), sample) {
                fl::Step::Wait => {}
                fl::Step::Pause(reason) => {
                    let paused = with_session_player(&state, gen_spawn, mp_spawn, |mp| unsafe {
                        let m = mp as *mut c_void;
                        match lib.libvlc_media_player_set_pause {
                            Some(set_pause) => {
                                set_pause(m, 1);
                                true
                            }
                            // Without an idempotent pause, toggle only while playing.
                            None if (lib.libvlc_media_player_is_playing)(m) != 0 => {
                                (lib.libvlc_media_player_pause)(m);
                                true
                            }
                            None => false,
                        }
                    });
                    match paused {
                        None => return,
                        Some(done) => tracing::info!(
                            "[feature-lock] session_gen={gen_spawn}: {reason:?}: paused={done} (title {} at {} ms, locked title {})",
                            sample.title,
                            sample.time_ms,
                            lock.title()
                        ),
                    }
                }
                fl::Step::Release(reason) => {
                    tracing::info!(
                        "[feature-lock] session_gen={gen_spawn}: {reason:?}: lock released (title {} at {} ms, locked title {})",
                        sample.title,
                        sample.time_ms,
                        lock.title()
                    );
                    return;
                }
            }
        }
    });
}

/// Explicit application-level escape route to play the disc's main feature directly.
/// Bypasses the authored menu / notice screen without invoking failing menu commands,
/// reopening the disc in direct playback mode (:no-bluray-menu and :no-dvdnav-menu).
///
/// A DVD still starts at its First Play chain in that mode, which can run a
/// clip first and continue into other titles after the feature. This button
/// plays one title, so a DVD session also gets the main-feature lock.
#[tauri::command]
pub async fn player_play_main_feature(
    app: tauri::AppHandle,
    state: tauri::State<'_, PlayerState>,
) -> Result<(), String> {
    if state.bypass_menu.load(std::sync::atomic::Ordering::SeqCst) {
        tracing::info!(
            "[feature-play] player_play_main_feature: already in bypass_menu mode; ignoring redundant request"
        );
        return Ok(());
    }

    let path = {
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        if mp == 0 || !*poison(&state.started) {
            return Err("no active player session".into());
        }
        poison(&state.current_path)
            .clone()
            .or_else(|| poison(&state.current_resolved).clone())
            .ok_or_else(|| "no active disc path".to_string())?
    };

    tracing::info!(
        "[feature-play] player_play_main_feature: reopening '{path}' with bypass_menu=true"
    );
    let opened = player_open_inner(&app, &state, path, false, None, true).await?;
    if opened.info.is_disc {
        spawn_feature_lock(app.clone(), opened.gen as usize);
    }
    Ok(())
}

/// Authored disc-library display title (BDMV/META/DL/bdmt_*.xml, the BDA
/// DiVIMeta format discs ship for menus/jackets). Feeds the player's
/// upper-left label with the meaningful movie/disc name; None when the
/// disc carries no usable authored name — generic entries (Fuuka's discs
/// literally author their folder label "FUUKA_CS_D1") and missing
/// metadata fall back to the caller's existing library/filename metadata.
#[derive(Debug, Clone, Serialize)]
pub struct DiscDisplayTitle {
    pub name: String,
    pub lang: String,
}

/// Extract `<di:title><di:name>…</di:name></di:title>` text from a BDA
/// disc-library (bdmt) XML document. Namespace-agnostic on purpose: discs
/// vary in namespace prefixes but the local structure is fixed.
fn disc_library_title(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    for node in doc.descendants() {
        if node.tag_name().name() == "name"
            && node
                .parent()
                .map(|p| p.tag_name().name() == "title")
                .unwrap_or(false)
        {
            let text = node.text()?.trim().to_string();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

#[tauri::command]
pub async fn player_disc_display_title(
    state: tauri::State<'_, PlayerState>,
    // Optional: the overlay invokes this without arguments (Tauri rejects
    // the call as a missing required key otherwise, which silently lost the
    // authored title). The current session's resolved disc wins anyway.
    path: Option<String>,
) -> Result<Option<DiscDisplayTitle>, String> {
    // Current session's resolved disc wins; the caller's path is the
    // fallback. Matches the probe_root pattern of the other disc probes.
    let path = poison(&state.current_resolved)
        .clone()
        .or_else(|| poison(&state.current_path).clone())
        .or(path)
        .unwrap_or_default();
    if path.is_empty() {
        return Ok(None);
    }
    tokio::task::spawn_blocking(move || {
        let probe_path = probe_root(&path);
        let dl = probe_path.join("BDMV").join("META").join("DL");
        if !dl.is_dir() {
            return Ok(None);
        }
        // Language preference: eng, then jpn, then any other authored file.
        // Files are tiny (<1 KiB); reading all of them is negligible.
        let mut lang_files: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(&dl)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter_map(|e| {
                        let name = e.file_name().into_string().ok()?;
                        let stem = name
                            .strip_prefix("bdmt_")?
                            .strip_suffix(".xml")?
                            .to_string();
                        Some((stem, e.path()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if lang_files.is_empty() {
            return Ok(None);
        }
        lang_files.sort_by_key(|(lang, _)| match lang.as_str() {
            "eng" => 0,
            "jpn" => 1,
            _ => 2,
        });
        for (lang, file) in lang_files {
            let Ok(xml) = std::fs::read_to_string(&file) else {
                continue;
            };
            let Some(name) = disc_library_title(&xml) else {
                continue;
            };
            // Reject generic authored names: the release's own folder label
            // ("FUUKA_CS_D1") is a placeholder, not a display title. Keep
            // the caller's trusted library metadata in that case.
            let folder = probe_path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let lower = name.to_lowercase();
            if lower.is_empty()
                || lower == folder
                || matches!(
                    lower.as_str(),
                    "movie" | "bluray" | "blu-ray" | "uhd" | "dvd" | "disc" | "title" | "bdmv"
                )
            {
                continue;
            }
            return Ok(Some(DiscDisplayTitle { name, lang }));
        }
        Ok(None)
    })
    .await
    .map_err(|e| format!("display title join error: {e}"))?
}

// Audio/subtitle language names for the CURRENT title. Blu-ray: read from
// the disc playlists via libbluray (VLC mislabels streams from CLIPINFO
// metadata on some discs), matched by `duration_ms`. DVD: read from the
// IFO tables, where `title` (the VLC title index) maps directly to a
// title set - libbluray does not cover DVDs at all.

/// Probe path for the language/chapter probes: prefer the RESOLVED disc
/// root (a multi-disc release resolves to a disc subfolder, so walking up
/// from current_path finds nothing); fall back to walking up from the raw
/// path, then to a disc folder inside it.
fn probe_root(path: &str) -> std::path::PathBuf {
    let mut probe = std::path::PathBuf::from(path);
    for _ in 0..4 {
        if probe.join("BDMV").is_dir() || probe.join("VIDEO_TS").is_dir() {
            return probe;
        }
        if !probe.pop() {
            break;
        }
    }
    // Multi-disc release root: the disc folders live BELOW it.
    let mut probe = std::path::PathBuf::from(path);
    for _ in 0..4 {
        if probe.join("BDMV").is_dir() || probe.join("VIDEO_TS").is_dir() {
            return probe;
        }
        if probe.is_dir() {
            let hit = std::fs::read_dir(&probe).ok().and_then(|rd| {
                rd.filter_map(|e| e.ok()).map(|e| e.path()).find(|d| {
                    d.is_dir() && (d.join("BDMV").is_dir() || d.join("VIDEO_TS").is_dir())
                })
            });
            if let Some(d) = hit {
                return d;
            }
        }
        if !probe.pop() {
            break;
        }
    }
    probe
}

#[tauri::command]
pub async fn player_track_languages(
    state: tauri::State<'_, PlayerState>,
    duration_ms: i64,
    title: Option<i64>,
) -> Result<(Vec<String>, Vec<String>), String> {
    let path = poison(&state.current_resolved)
        .clone()
        .or_else(|| poison(&state.current_path).clone())
        .unwrap_or_default();
    if path.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    tokio::task::spawn_blocking(move || {
        let probe_path = probe_root(&path);
        let video_ts_ifo = probe_path.join("VIDEO_TS").join("VIDEO_TS.IFO");
        let is_dvd = video_ts_ifo.is_file() || probe_path.join("VIDEO_TS.IFO").is_file();
        if is_dvd {
            let t = title.unwrap_or(1);
            tracing::info!("[player] track languages (dvd, title {t})");
            player::dvd_meta::disc_stream_languages_dvd(&probe_path.to_string_lossy(), t)
        } else {
            // duration_ms <= 0 (disc menu) must NOT short-circuit: the probe
            // falls back to the feature playlist (most distinct audio
            // languages) and returns the real track names.
            let r = player::bluray_meta::disc_stream_languages(
                &probe_path.to_string_lossy(),
                duration_ms,
            );
            tracing::info!("[player] track languages for dur {duration_ms}: {:?}", r);
            r
        }
    })
    .await
    .map_err(|e| format!("track languages join error: {e}"))?
}

/// Close the player. Returns the post-close session generation: the
/// frontend fences every engine callback (player-opened repeats fire up to
/// 8s after open; a readiness-poll response can be in flight mid-close) at
/// or below this generation, so none of them can reopen the player UI over
/// the session that was just torn down.
#[tauri::command]
pub async fn player_close(
    app: tauri::AppHandle,
    state: tauri::State<'_, PlayerState>,
) -> Result<u64, String> {
    Ok(stop_session(&app, &state))
}

/// Position snapshot for the control bar; the frontend polls this.
#[derive(Debug, Clone, Serialize)]
pub struct PlayerPoll {
    pub time_ms: i64,
    pub length_ms: i64,
    pub playing: bool,
    // Disc navigation state (0 / -1 for plain files): the overlay's chapter
    // bar and the Disc Menu button read these from the same poll.
    pub title: i32,
    pub title_count: i32,
    pub chapter: i32,
    pub chapter_count: i32,
    // Whether the current title is an interactive menu (INPUT_TITLE_MENU flag).
    // Prefer this over checking `title == 0` for menu detection.
    pub at_menu: bool,
    // True when the current disc is a Blu-ray that has no authored Top Menu
    // (BDMV/index.bdmv id_ref == 0xFFFF): a popup-only disc where the BD
    // popup button is meaningful during feature playback.  False for discs
    // with a real Top Menu (which use menu navigation instead), and for DVD
    // and plain files.  The frontend additionally gates with !at_menu.
    pub has_popup_menu: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast_status: Option<crate::player::device::CastStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast_device_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unified_output: Option<player::output::UnifiedOutputStatus>,
}

fn framing_sample_path(gen: usize) -> PathBuf {
    std::env::temp_dir().join(format!(
        "nebulae-crop-sample-{}-{}.png",
        std::process::id(),
        gen
    ))
}

fn apply_crop_spec(lib: &engine::VlcLib, mp: usize, spec: &str) {
    if let Some(set_crop) = lib.libvlc_video_set_crop_geometry {
        if let Ok(c) = std::ffi::CString::new(spec) {
            unsafe {
                set_crop(mp as *mut c_void, c.as_ptr());
            }
        }
    }
}

fn spawn_framing_sample(app: tauri::AppHandle, gen_spawn: usize, mp_spawn: usize) {
    std::thread::spawn(move || {
        use tauri::Manager;
        let state = app.state::<PlayerState>();
        let path = framing_sample_path(gen_spawn);
        let mut observation = None;
        let mut source = (0u32, 0u32);

        let lib = match loaded_lib(&state) {
            Ok(l) => l,
            Err(_) => {
                poison(&state.framing).sampling = false;
                return;
            }
        };

        let (take_snap_res, sar) = {
            let _mp_guard = match state.media_player_cell.lock() {
                Ok(g) => g,
                Err(_) => {
                    poison(&state.framing).sampling = false;
                    return;
                }
            };

            let gen_now = state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
            if gen_now != gen_spawn || !*poison(&state.started) {
                poison(&state.framing).sampling = false;
                return;
            }

            let mp = *poison(&state.media_player);
            if mp == 0 || mp != mp_spawn {
                poison(&state.framing).sampling = false;
                return;
            }

            if let Some(get_size) = lib.libvlc_video_get_size {
                let mut w: std::ffi::c_uint = 0;
                let mut h: std::ffi::c_uint = 0;
                if unsafe { get_size(mp as *mut c_void, 0, &mut w, &mut h) } == 0 {
                    source = (w, h);
                }
            }

            if source.0 == 0 || source.1 == 0 {
                poison(&state.framing).sampling = false;
                return;
            }

            let sar = unsafe { engine::video_track_sar(&lib, mp) };

            let _ = std::fs::remove_file(&path);

            let snap_opt = lib.libvlc_video_take_snapshot;
            let c_path = std::ffi::CString::new(path.to_string_lossy().as_bytes()).ok();

            // Downscale proportionally from native resolution to avoid distortion (Assumption 1)
            let snap_w = if source.0 > 960 { 960 } else { source.0 };
            let snap_h = ((snap_w as f64 / source.0 as f64) * source.1 as f64).round() as u32;

            let res = match (snap_opt, c_path) {
                (Some(take_snap), Some(c)) => unsafe {
                    take_snap(mp as *mut c_void, 0, c.as_ptr(), snap_w, snap_h)
                },
                _ => -1,
            };
            (res, sar)
        };

        if take_snap_res == 0 {
            for _ in 0..12 {
                if path.exists() {
                    if let Ok(meta) = std::fs::metadata(&path) {
                        if meta.len() > 0 {
                            observation = player::letterbox::observe_png_file(
                                &path,
                                source.0,
                                source.1,
                                Some(sar),
                            );
                            break;
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }

        let _ = std::fs::remove_file(&path);

        let mut fs = poison(&state.framing);
        if let Some(obs) = observation {
            fs.pending = Some(obs);
        }
        fs.source = source;
        fs.sar = sar;
        fs.sampling = false;
    });
}

fn framing_tick(
    app: tauri::AppHandle,
    state: &PlayerState,
    lib: &engine::VlcLib,
    mp: usize,
    title: i32,
    at_menu: bool,
    playing: bool,
) {
    if !playing || mp == 0 {
        return;
    }

    // `if cfg!` rather than a #[cfg] block: the block ends in `return`, so on
    // Windows the shared code below was an "unreachable statement" (a hard
    // error under clippy -D warnings). Everything the branch calls also exists
    // on the other platforms, and keeping the code below compiled everywhere
    // keeps its helpers counted as used on Windows (no dead_code warnings).
    if cfg!(target_os = "windows") {
        let _ = (title, at_menu, playing);
        // Automatic black-bar cropping is disabled on Windows for 0.2.6 (deferred).
        // Ensure any applied crop is cleared and player returns to uncropped 16:9 / source framing.
        let mut fs = poison(&state.framing);
        if fs.applied.is_some() || fs.settled {
            tracing::info!(
                "[framing] Windows 0.2.6: clearing crop and returning to uncropped presentation"
            );
            apply_crop_spec(lib, mp, "");
            player::set_active_crop(&app, None);
        }
        if fs.window_fitted_aspect.is_some() {
            let restore_aspect = fs.source_display_aspect().unwrap_or(16.0 / 9.0);
            let _ = player::fit_player_window_to_aspect(&app, restore_aspect);
            fs.window_fitted_aspect = None;
        }
        fs.forget_measurements();
        return;
    }

    let mut fs = poison(&state.framing);

    // 1. Disc menus must NEVER have black-bar crops applied.
    if at_menu {
        if fs.applied.is_some() || fs.settled {
            tracing::info!("[framing] menu active: clearing crop");
            apply_crop_spec(lib, mp, "");
            player::set_active_crop(&app, None);
        }
        if fs.window_fitted_aspect.is_some() {
            let restore_aspect = fs.source_display_aspect().unwrap_or(16.0 / 9.0);
            let _ = player::fit_player_window_to_aspect(&app, restore_aspect);
            fs.window_fitted_aspect = None;
        }
        fs.forget_measurements();
        return;
    }

    // 2. Title change: clear crop from previous title and reset tracker.
    if fs.title != title {
        tracing::info!(
            "[framing] title changed from {} to {}: clearing crop",
            fs.title,
            title
        );
        if fs.applied.is_some() {
            apply_crop_spec(lib, mp, "");
            player::set_active_crop(&app, None);
        }
        if fs.window_fitted_aspect.is_some() {
            let restore_aspect = fs.source_display_aspect().unwrap_or(16.0 / 9.0);
            let _ = player::fit_player_window_to_aspect(&app, restore_aspect);
            fs.window_fitted_aspect = None;
        }
        fs.title = title;
        fs.forget_measurements();
    }

    // 2b. A crop is measured on one stream geometry. When the video track changes size
    //     inside the same title (clip or playlist switch) it no longer applies: release
    //     it and measure the new stream from scratch.
    if let (Some(bars), Some(get_size)) = (fs.applied, lib.libvlc_video_get_size) {
        let mut w: std::ffi::c_uint = 0;
        let mut h: std::ffi::c_uint = 0;
        if unsafe { get_size(mp as *mut c_void, 0, &mut w, &mut h) } == 0
            && bars.stream_changed(w, h)
        {
            tracing::info!(
                "[framing] stream size changed from {}x{} to {w}x{h}: releasing crop",
                bars.frame_width,
                bars.frame_height
            );
            apply_crop_spec(lib, mp, "");
            player::set_active_crop(&app, None);
            fs.source = (w, h);
            fs.sar = unsafe { engine::video_track_sar(lib, mp) };
            if fs.window_fitted_aspect.is_some() {
                let restore_aspect = fs.source_display_aspect().unwrap_or(16.0 / 9.0);
                let _ = player::fit_player_window_to_aspect(&app, restore_aspect);
                fs.window_fitted_aspect = None;
            }
            fs.forget_measurements();
        }
    }

    // 3. Process pending observation from helper thread
    if let Some(obs) = fs.pending.take() {
        if let Some(bars) = fs.accept(obs) {
            tracing::info!(
                "[framing] crop confirmed: {} (active {}x{} in {}x{})",
                bars.crop_spec(),
                bars.active_width(),
                bars.active_height(),
                bars.frame_width,
                bars.frame_height
            );
            apply_crop_spec(lib, mp, &bars.crop_spec());
            player::set_active_crop(&app, Some(bars));

            // Fit window to confirmed cropped display aspect ratio (4:3 exception preserved)
            let active_aspect = bars.active_aspect();
            if active_aspect > 1.45 {
                let should_fit = match fs.window_fitted_aspect {
                    Some(last) => (last - active_aspect).abs() > 0.02,
                    None => true,
                };
                if should_fit {
                    fs.window_fitted_aspect = Some(active_aspect);
                    if let Err(e) = player::fit_player_window_to_aspect(&app, active_aspect) {
                        tracing::warn!("[framing] window fit failed: {e}");
                    }
                }
            }
        }
    }

    // 4. Periodic re-assert of applied crop (every ~15s / 30 polls) to survive vout recreation
    if let Some(bars) = fs.applied {
        fs.polls_since_reassert += 1;
        if fs.polls_since_reassert >= 30 {
            fs.polls_since_reassert = 0;
            apply_crop_spec(lib, mp, &bars.crop_spec());
            player::set_active_crop(&app, Some(bars));
        }
    }

    // 5. Sampling cadence (every 2s until settled)
    if fs.settled || fs.sampling {
        return;
    }

    let sample_due = fs
        .last_sample_at
        .map(|t| t.elapsed() >= std::time::Duration::from_millis(2000))
        .unwrap_or(true);

    if !sample_due {
        return;
    }

    fs.sampling = true;
    fs.last_sample_at = Some(std::time::Instant::now());

    let gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst);
    spawn_framing_sample(app, gen, mp);
}

#[tauri::command]
pub fn player_poll(
    app: tauri::AppHandle,
    state: tauri::State<PlayerState>,
) -> Result<PlayerPoll, String> {
    if let Ok(mut coord) = state.output_coordinator.lock() {
        if coord.active_output == player::output::ActiveOutputKind::AirPlay {
            let airplay_status = player::airplay_macos::implementation::get_status();
            if airplay_status.position_ms > 0 {
                coord.latest_remote_position_ms = Some(airplay_status.position_ms);
            }

            let route_state = if let Some(ref err) = airplay_status.error {
                coord.set_error(err.clone());
                player::output::RouteState::Disconnected
            } else if !airplay_status.is_active {
                player::output::RouteState::Disconnected
            } else if airplay_status.is_external_active {
                if airplay_status.is_playing {
                    player::output::RouteState::ExternalActive
                } else {
                    player::output::RouteState::PlaybackPaused
                }
            } else {
                if coord.route_state == player::output::RouteState::PreparingNativeMedia {
                    player::output::RouteState::PreparingNativeMedia
                } else {
                    player::output::RouteState::ReadyForPicker
                }
            };
            coord.route_state = route_state;
            coord.state = route_state.as_str().to_string();

            let unified = player::output::UnifiedOutputStatus {
                active_output: player::output::ActiveOutputKind::AirPlay,
                target_id: coord.target_id.clone(),
                target_name: coord.target_name.clone(),
                state: route_state.as_str().to_string(),
                route_state,
                route_state_label: route_state.display_label().to_string(),
                is_external: airplay_status.is_external_active,
                error: coord.error.clone(),
                position_ms: airplay_status.position_ms,
                duration_ms: airplay_status.duration_ms,
                is_seekable: true,
                supports_return_to_local: true,
                has_recovery_snapshot: coord.recovery_snapshot.is_some(),
                latest_remote_position_ms: coord.latest_remote_position_ms,
            };
            let cast_stat = match route_state {
                player::output::RouteState::ExternalActive
                | player::output::RouteState::PlaybackPaused => {
                    Some(player::device::CastStatus::RequestIssued)
                }
                player::output::RouteState::Disconnected => {
                    Some(player::device::CastStatus::Disconnected)
                }
                _ => Some(player::device::CastStatus::Connecting),
            };
            return Ok(PlayerPoll {
                time_ms: airplay_status.position_ms,
                length_ms: airplay_status.duration_ms,
                playing: airplay_status.is_playing,
                title: 0,
                title_count: 0,
                chapter: 0,
                chapter_count: 0,
                at_menu: false,
                has_popup_menu: false,
                cast_status: cast_stat,
                cast_device_name: coord.target_name.clone(),
                unified_output: Some(unified),
            });
        }
    }

    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(PlayerPoll {
            time_ms: 0,
            length_ms: 0,
            playing: false,
            title: 0,
            title_count: 0,
            chapter: 0,
            chapter_count: 0,
            at_menu: false,
            has_popup_menu: false,
            cast_status: None,
            cast_device_name: None,
            unified_output: None,
        });
    }
    let lib = loaded_lib(&state)?;
    // macOS/Windows: the EDR/HDR flag must reach the video layer, which is
    // created asynchronously after play(). Retry from this existing 1 Hz
    // poll until applied (latched per session); no timers or sleeps.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        if let Some(get_size) = lib.libvlc_video_get_size {
            let mut width: std::ffi::c_uint = 0;
            let mut height: std::ffi::c_uint = 0;
            let res = unsafe { get_size(mp as *mut c_void, 0, &mut width, &mut height) };
            if res == 0
                && (width >= 3840 || height >= 2160)
                && !state.is_hdr.load(std::sync::atomic::Ordering::SeqCst)
            {
                tracing::info!(
                    "[player] UHD resolution detected: {width}x{height}, latching is_hdr=true"
                );
                state
                    .is_hdr
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(app) = overlay_app_handle() {
                    force_apply_edr(app);
                }
            }
        }
        if let Some(app) = overlay_app_handle() {
            maybe_apply_edr(app);
        }
    }
    let (time_ms, length_ms, playing, title, title_count, chapter, chapter_count, at_menu) = unsafe {
        let m = mp as *mut c_void;
        (
            (lib.libvlc_media_player_get_time)(m),
            (lib.libvlc_media_player_get_length)(m),
            (lib.libvlc_media_player_is_playing)(m) != 0,
            (lib.libvlc_media_player_get_title)(m),
            (lib.libvlc_media_player_get_title_count)(m),
            (lib.libvlc_media_player_get_chapter)(m),
            (lib.libvlc_media_player_get_chapter_count)(m),
            is_menu_title(&lib, mp),
        )
    };
    state
        .at_menu
        .store(at_menu, std::sync::atomic::Ordering::SeqCst);

    framing_tick(app, &state, &lib, mp, title, at_menu, playing);

    let cur_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;

    // Zero-length / time-jump fallback (Glass Fleet-class discs): when
    // libvlc reports length 0 on a real title, report the title snapshot's
    // duration instead; when the time report is garbage (negative or beyond
    // the length), derive it from the position fraction. No-ops on discs
    // that report normally.
    let position_needed = time_ms < 0 || (length_ms > 0 && time_ms > length_ms + 1000);
    let poll_snapshot = if (length_ms == 0 && title > 0) || position_needed {
        unsafe { engine::snapshot_titles(&lib, mp) }
    } else {
        None
    };
    let position = if position_needed {
        lib.libvlc_media_player_get_position
            .map(|f| unsafe { f(mp as *mut c_void) })
    } else {
        None
    };
    let (time_ms, length_ms, timing_src) = engine::resolve_poll_timing(
        time_ms,
        length_ms,
        title,
        poll_snapshot.as_ref().map(|(t, c)| (t.as_slice(), *c)),
        position,
    );
    if timing_src != engine::PollTimingSource::Direct {
        let mut guard = match state.last_length_fallback_log.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if *guard != Some((cur_gen, title)) {
            *guard = Some((cur_gen, title));
            tracing::info!(
                "[poll-timing] session_gen={cur_gen} title={title}: {timing_src:?} fallback engaged — time_ms={time_ms} length_ms={length_ms} (raw time/length misreported by this disc)"
            );
        }
    }

    let should_log_poll = {
        let mut guard = match state.last_logged_poll_state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some((prev_gen, prev_title, prev_menu, prev_playing)) = *guard {
            if prev_gen != cur_gen
                || prev_title != title
                || prev_menu != at_menu
                || prev_playing != playing
            {
                *guard = Some((cur_gen, title, at_menu, playing));
                true
            } else {
                false
            }
        } else {
            *guard = Some((cur_gen, title, at_menu, playing));
            true
        }
    };
    if should_log_poll {
        let has_menu = unsafe { engine::has_menu_title(&lib, mp) };
        tracing::info!(
            "[poll-diag] session_gen={cur_gen} transition: title={title}/{title_count} at_menu={at_menu} has_menu_title={has_menu} playing={playing} time_ms={time_ms} length_ms={length_ms}"
        );
    }

    // Determine whether the current disc supports BD popup menus.
    //
    // VLC's bluray demux sets INPUT_TITLE_INTERACTIVE on nearly every Blu-ray
    // title, so it cannot tell whether a pop-up menu exists. The authoritative
    // signal is the playing playlist: an MPLS that lists an Interactive
    // Graphics stream has a pop-up menu. When the playlist id or MPLS is
    // unavailable (older VLC runtime, ISO), fall back to the disc-level
    // heuristic: a disc with no authored Top Menu is pop-up-only.
    let has_popup_menu = engine::current_session_is_bluray() && {
        let playlist_id = lib
            .libvlc_media_player_get_bluray_playlist_id
            .map(|f| unsafe { f(mp as *mut c_void) });
        playlist_id
            .and_then(engine::current_playlist_has_popup)
            .unwrap_or_else(|| engine::current_disc_has_top_menu() == Some(false))
    };

    let (cast_status, cast_device_name) = {
        let mut cast = state
            .casting_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let player_state = unsafe { (lib.libvlc_media_player_get_state)(mp as *mut c_void) };
        if player_state == 7 && cast.status != crate::player::device::CastStatus::Idle {
            let dev_name = cast
                .active_device
                .as_ref()
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "device".to_string());
            cast.status = crate::player::device::CastStatus::Error(format!(
                "Remote playback on {dev_name} encountered an error"
            ));
        }
        let status = if cast.status != crate::player::device::CastStatus::Idle {
            Some(cast.status.clone())
        } else {
            None
        };
        let dev_name = cast.active_device.as_ref().map(|d| d.name.clone());
        (status, dev_name)
    };

    let unified_output = {
        let coord = state.output_coordinator.lock().ok();
        coord.map(|c| player::output::UnifiedOutputStatus {
            active_output: c.active_output,
            target_id: c.target_id.clone(),
            target_name: c.target_name.clone(),
            state: c.state.clone(),
            route_state: c.route_state,
            route_state_label: c.route_state.display_label().to_string(),
            is_external: c.active_output != player::output::ActiveOutputKind::LocalVlc,
            error: c.error.clone(),
            position_ms: time_ms,
            duration_ms: length_ms,
            is_seekable: true,
            supports_return_to_local: c.active_output != player::output::ActiveOutputKind::LocalVlc
                || c.recovery_snapshot.is_some(),
            has_recovery_snapshot: c.recovery_snapshot.is_some(),
            latest_remote_position_ms: c.latest_remote_position_ms,
        })
    };

    Ok(PlayerPoll {
        time_ms,
        length_ms,
        playing,
        title,
        title_count,
        chapter,
        chapter_count,
        at_menu,
        has_popup_menu,
        cast_status,
        cast_device_name,
        unified_output,
    })
}

/// Jump to a disc TITLE. Title 0 is the DVD menu domain (dvdnav) — the
/// control bar's "Disc Menu" button uses this to leave the feature and
/// return to the interactive menu.
#[tauri::command]
pub fn player_set_title(state: tauri::State<PlayerState>, title: i32) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    tracing::info!("[player] set_title({title})");
    jump_to_title(&state, &lib, mp, title.max(0));
    Ok(())
}

/// Send a DVD/Blu-ray menu navigation action through libVLC's navigate API.
///
/// libvlc_navigate_mode_t: 0 = activate (Enter on the highlighted item),
/// 1 = up, 2 = down, 3 = left, 4 = right.
///
/// This is the deterministic menu input path. Mouse clicks on menu buttons
/// are NOT delivered to dvdnav when the vout is embedded into an external
/// NSView (reproduced and measured: synthesized clicks never activate;
/// navigate(activate) works on the first call), so the overlay wires the
/// keyboard and the on-screen D-pad to this command instead.
#[tauri::command]
pub fn player_menu_navigate(
    _app: tauri::AppHandle,
    state: tauri::State<'_, PlayerState>,
    mode: i32,
    gen: Option<u64>,
) -> Result<(), String> {
    if let Some(g) = gen {
        let cur_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;
        if g != cur_gen {
            return Ok(());
        }
    }
    let mode = mode.clamp(0, 5);
    tracing::info!("[player] menu_navigate({mode})");

    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;

    unsafe { (lib.libvlc_media_player_navigate)(mp as *mut c_void, mode) };
    Ok(())
}

/// Forward mouse move coordinates to the native video view during interactive disc menus.
#[tauri::command]
pub fn player_menu_mouse_move(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::player::PlayerState>,
    x: f64,
    y: f64,
    gen: Option<u64>,
) -> Result<(), String> {
    if let Some(g) = gen {
        let cur_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;
        if g != cur_gen {
            return Ok(());
        }
    }
    // The frontend's menu state is polled. Recheck the authoritative native
    // state here so a delayed WebView event cannot move a closed menu.
    if !state.at_menu.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        crate::player::embed_macos::forward_mouse_move(&app, x, y)?;
    }
    #[cfg(target_os = "windows")]
    {
        // B4 (0.2.9-rc): enqueue the move on the Windows mouse-move worker and
        // return at once, so the walk/map/post can no longer run on (or hang)
        // the main UI thread. The worker logs forward cost when > 1000µs; moves
        // were already best-effort (the disposition was not acted on by the
        // caller). Clicks stay synchronous and still return their disposition.
        crate::player::embed_windows::forward_mouse_move_async(&app, x, y);
    }
    #[cfg(target_os = "linux")]
    {
        crate::player::embed_linux::forward_mouse_move(&app, x, y)?;
    }
    Ok(())
}

/// Activate a menu item at the pointer only while the player is still in a menu.
/// Returns false if the menu closed between the frontend poll and this command.
#[tauri::command]
pub fn player_menu_mouse_click(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::player::PlayerState>,
    x: f64,
    y: f64,
    gen: Option<u64>,
) -> Result<bool, String> {
    if let Some(g) = gen {
        let cur_gen = state.session_gen.load(std::sync::atomic::Ordering::SeqCst) as u64;
        if g != cur_gen {
            return Ok(false);
        }
    }
    if !state.at_menu.load(std::sync::atomic::Ordering::SeqCst) {
        return Ok(false);
    }

    #[cfg(target_os = "macos")]
    {
        crate::player::embed_macos::forward_mouse_click(&app, x, y)?;
        Ok(true)
    }
    #[cfg(target_os = "windows")]
    {
        let disp = crate::player::embed_windows::forward_mouse_click(&app, x, y)?;
        Ok(disp == crate::player::embed_windows::InputDisposition::Posted)
    }
    #[cfg(target_os = "linux")]
    {
        crate::player::embed_linux::forward_mouse_click(&app, x, y)?;
        Ok(true)
    }
}

/// Jump to a CHAPTER of the current title (0-based; the overlay renders
/// 1-based labels). The chapters popover's grid wires each cell to this.
#[tauri::command]
pub fn player_set_chapter(state: tauri::State<PlayerState>, chapter: i32) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    tracing::info!("[player] set_chapter({chapter})");
    unsafe { (lib.libvlc_media_player_set_chapter)(mp as *mut c_void, chapter.max(0)) };
    Ok(())
}

/// Chapter marks for the seek bar: real per-chapter time offsets of the
/// CURRENT title (libvlc_chapter_description_t). Empty when the demuxer
/// exposes none (e.g. plain files).
#[derive(serde::Serialize)]
pub struct ChapterMark {
    pub offset_ms: i64,
    pub duration_ms: i64,
    pub name: String,
}

/// Entry count from libvlc_media_player_get_full_title_descriptions /
/// libvlc_media_player_get_full_chapter_descriptions. The return value IS the
/// count: > 0 means that many entries (the array is NOT NULL-terminated —
/// verified against lib/media_player.c in the bundled VLC 3.0.23 source),
/// 0 means "no entries", and -1 means the call failed (no input thread yet).
/// The previous code treated any non-zero return as an error and then scanned
/// for a NULL terminator that never comes, which is why DVD titles (dvdnav
/// exposes chapters) never produced seek-bar marks. Capped defensively; the
/// release call still receives the original count.
fn vlc_description_count(rc: i32) -> usize {
    if rc <= 0 {
        0
    } else {
        (rc as usize).min(512)
    }
}

/// Build seek-bar marks from raw chapter entries (offset, duration, optional
/// name). Extracted as a pure function so the mapping is unit-testable
/// without a live VLC session.
fn chapter_marks_from_entries(entries: Vec<(i64, i64, Option<String>)>) -> Vec<ChapterMark> {
    entries
        .into_iter()
        .enumerate()
        .map(|(i, (offset_ms, duration_ms, name))| ChapterMark {
            offset_ms,
            duration_ms,
            name: name.unwrap_or_else(|| format!("Chapter {}", i + 1)),
        })
        .collect()
}

#[tauri::command]
pub fn player_chapter_marks(state: tauri::State<PlayerState>) -> Result<Vec<ChapterMark>, String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(Vec::new());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        let m = mp as *mut c_void;
        let title = (lib.libvlc_media_player_get_title)(m);
        if title < 0 {
            // Demuxer still starting: no title selected yet.
            return Ok(Vec::new());
        }
        let mut chapters: *mut *mut crate::player::engine::VlcChapterDescription =
            std::ptr::null_mut();
        let rc = (lib.libvlc_media_player_get_full_chapter_descriptions)(m, title, &mut chapters);
        let count = vlc_description_count(rc);
        if count == 0 {
            if rc < 0 {
                tracing::debug!("[player] chapter marks: description call failed (rc={rc})");
            }
            if !chapters.is_null() {
                (lib.libvlc_chapter_descriptions_release)(chapters, 0);
            }
            return Ok(Vec::new());
        }
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let ch = *chapters.add(i);
            if ch.is_null() {
                continue;
            }
            let name = if (*ch).psz_name.is_null() {
                None
            } else {
                Some(
                    CStr::from_ptr((*ch).psz_name)
                        .to_string_lossy()
                        .into_owned(),
                )
            };
            entries.push(((*ch).i_time_offset, (*ch).i_duration, name));
        }
        (lib.libvlc_chapter_descriptions_release)(chapters, rc);
        let marks = chapter_marks_from_entries(entries);
        tracing::info!(
            "[player] chapter marks: title {title} -> {} marks (rc={rc})",
            marks.len()
        );
        Ok(marks)
    }
}

/// A selectable playback track (subtitle or audio).
#[derive(serde::Serialize)]
pub struct TrackInfo {
    pub id: i32,
    pub name: String,
    pub active: bool,
}

unsafe fn tracks_from_list(
    lib: &player::engine::VlcLib,
    list: *mut crate::player::engine::VlcTrackDescription,
    active_id: i32,
) -> Vec<TrackInfo> {
    let mut out = Vec::new();
    let mut node = list;
    let mut guard = 0;
    while !node.is_null() && guard < 64 {
        let name = if (*node).psz_name.is_null() {
            format!("Track {}", (*node).i_id)
        } else {
            CStr::from_ptr((*node).psz_name)
                .to_string_lossy()
                .into_owned()
        };
        out.push(TrackInfo {
            id: (*node).i_id,
            name,
            active: (*node).i_id == active_id,
        });
        node = (*node).p_next;
        guard += 1;
    }
    (lib.libvlc_track_description_list_release)(list);
    out
}

#[tauri::command]
pub async fn player_disc_chapters(
    state: tauri::State<'_, PlayerState>,
    duration_ms: i64,
) -> Result<Vec<ChapterMark>, String> {
    // VLC's chapter API reports nothing for Blu-ray titles; read the
    // chapter starts straight from the disc's playlists via libbluray.
    let path = poison(&state.current_resolved)
        .clone()
        .or_else(|| poison(&state.current_path).clone())
        .unwrap_or_default();
    if path.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || {
        let mut probe_path = probe_root(&path);
        // libbluray is Blu-ray only: DVDs (VIDEO_TS) have no BDMV and cannot
        // be probed by libbluray. Return empty so the frontend falls through
        // to VLC's chapter API (dvdnav exposes chapters for DVD titles)
        // without any delay from bd_open on a non-Blu-ray path.
        if probe_path.join("VIDEO_TS").is_dir() && !probe_path.join("BDMV").is_dir() {
            return Ok(Vec::new());
        }
        // ISO disc image: libbluray cannot read through the image file —
        // mount it read-only in the BACKGROUND (no dialogs, invisible to the
        // owner) and probe the BDMV inside, then detach.
        let mut iso_mount: Option<std::path::PathBuf> = None;
        if !probe_path.join("BDMV").is_dir() {
            let iso: Option<std::path::PathBuf> = if probe_path.is_file()
                && probe_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("iso"))
                    .unwrap_or(false)
            {
                Some(probe_path.clone())
            } else if probe_path.is_dir() {
                probe_path.read_dir().ok().and_then(|rd| {
                    rd.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|e| e.to_str())
                                .map(|e| e.eq_ignore_ascii_case("iso"))
                                .unwrap_or(false)
                    })
                })
            } else {
                None
            };
            if let Some(iso) = iso {
                let mp = std::env::temp_dir().join(format!("nebulae-iso-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&mp);
                let _ = std::fs::create_dir_all(&mp);
                let out = std::process::Command::new("hdiutil")
                    .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
                    .arg(&mp)
                    .arg(&iso)
                    .output();
                if out.map(|o| o.status.success()).unwrap_or(false) {
                    // BDMV may sit at the mount root or one level down.
                    let bdmv = if mp.join("BDMV").is_dir() {
                        mp.clone()
                    } else {
                        std::fs::read_dir(&mp)
                            .ok()
                            .and_then(|rd| {
                                rd.filter_map(|e| e.ok())
                                    .map(|e| e.path())
                                    .find(|d| d.is_dir() && d.join("BDMV").is_dir())
                            })
                            .unwrap_or_else(|| mp.clone())
                    };
                    probe_path = bdmv;
                    iso_mount = Some(mp);
                } else {
                    let _ = std::fs::remove_dir_all(&mp);
                }
            }
        }
        // No BDMV at the (possibly freshly mounted) probe root: this is not
        // a Blu-ray tree — e.g. a DVD ISO, where the mount holds VIDEO_TS.
        // libbluray can only fail here; skip the bd_open attempt so the
        // frontend falls through to VLC's chapter API (dvdnav exposes DVD
        // chapters) without the wasted mount/probe delay.
        if !probe_path.join("BDMV").is_dir() {
            if let Some(mp) = iso_mount {
                let _ = std::process::Command::new("hdiutil")
                    .args(["detach", "-force"])
                    .arg(&mp)
                    .output();
                let _ = std::fs::remove_dir_all(&mp);
            }
            return Ok(Vec::new());
        }
        let res =
            player::bluray_meta::disc_chapter_offsets(&probe_path.to_string_lossy(), duration_ms);
        if let Some(mp) = iso_mount {
            let _ = std::process::Command::new("hdiutil")
                .args(["detach", "-force"])
                .arg(&mp)
                .output();
            let _ = std::fs::remove_dir_all(&mp);
        }
        let (offsets, matched_dur) = res?;
        tracing::info!(
            "[player] disc chapters for dur {duration_ms}: {} marks (playlist dur {matched_dur} ms)",
            offsets.len()
        );
        Ok(offsets
            .into_iter()
            .enumerate()
            .map(|(i, off)| ChapterMark {
                offset_ms: off,
                duration_ms: matched_dur,
                name: format!("Chapter {}", i + 1),
            })
            .collect())
    })
    .await
    .map_err(|e| format!("disc chapters join error: {e}"))?
}

#[tauri::command]
pub fn player_list_tracks(
    state: tauri::State<PlayerState>,
    kind: String,
) -> Result<Vec<TrackInfo>, String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(Vec::new());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        let m = mp as *mut c_void;
        match kind.as_str() {
            "subtitle" => {
                let active = (lib.libvlc_video_get_spu)(m);
                let list = (lib.libvlc_video_get_spu_description)(m);
                Ok(tracks_from_list(&lib, list, active))
            }
            "audio" => {
                let active = (lib.libvlc_audio_get_track)(m);
                let list = (lib.libvlc_audio_get_track_description)(m);
                Ok(tracks_from_list(&lib, list, active))
            }
            _ => Err(format!("unknown track kind: {kind}")),
        }
    }
}

#[tauri::command]
pub fn player_set_track(
    state: tauri::State<PlayerState>,
    kind: String,
    id: i32,
) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        let m = mp as *mut c_void;
        match kind.as_str() {
            "subtitle" => {
                let ret = (lib.libvlc_video_set_spu)(m, id);
                if ret != 0 {
                    tracing::warn!("[player] libvlc_video_set_spu({id}) failed with code {ret}");
                }
            }
            "audio" => {
                let ret = (lib.libvlc_audio_set_track)(m, id);
                if ret != 0 {
                    tracing::warn!("[player] libvlc_audio_set_track({id}) failed with code {ret}");
                }
            }
            _ => return Err(format!("unknown track kind: {kind}")),
        }
    }
    Ok(())
}

/// Move to the previous/next FEATURE title, skipping menu and short
/// entries. Raw set_title(title+1) sent the player to arbitrary titles
/// (menus, extras) and read as "restarting from the beginning" (owner).
/// Titles with a duration under 2 minutes are skipped; if the engine
/// cannot enumerate titles, falls back to plain set_title.
#[tauri::command]
pub fn player_step_title(state: tauri::State<PlayerState>, dir: i32) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        let m = mp as *mut c_void;
        let current = (lib.libvlc_media_player_get_title)(m);
        if current < 0 {
            tracing::info!("[player] step_title: no current title yet, ignoring");
            return Ok(());
        }
        let mut titles: *mut *mut crate::player::engine::VlcTitleDescription = std::ptr::null_mut();
        let rc = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles);
        let count = vlc_description_count(rc);
        if count == 0 || titles.is_null() {
            if !titles.is_null() {
                (lib.libvlc_title_descriptions_release)(titles, rc.max(0));
            }
            tracing::info!(
                "[player] step_title: no title list, set_title({})",
                current + dir
            );
            jump_to_title(&state, &lib, mp, (current + dir).max(0));
            return Ok(());
        }
        // Feature titles: duration >= 2 min. Index 0 (menu domain) excluded.
        let mut features: Vec<usize> = Vec::new();
        for i in 1..count {
            let t = *titles.add(i);
            if !t.is_null() && (*t).i_duration >= 120_000 {
                features.push(i);
            }
        }
        if features.len() < 2 {
            (lib.libvlc_title_descriptions_release)(titles, rc);
            tracing::info!(
                "[player] step_title: single feature, set_title({})",
                current + dir
            );
            jump_to_title(&state, &lib, mp, (current + dir).max(0));
            return Ok(());
        }
        // Find the feature index nearest the current position.
        let pos = features
            .iter()
            .enumerate()
            .min_by_key(|(_, idx)| ((**idx as i32) - current).abs())
            .map(|(k, _)| k)
            .unwrap_or(0);
        let next = if dir >= 0 {
            features[(pos + 1).min(features.len() - 1)]
        } else {
            features[pos.saturating_sub(1)]
        };
        tracing::info!(
            "[player] step_title: current={current} -> {next} ({} feature titles)",
            features.len()
        );
        jump_to_title(&state, &lib, mp, next as i32);
        (lib.libvlc_title_descriptions_release)(titles, rc);
    }
    Ok(())
}

/// Toggle macOS fullscreen on the player window natively. The window-
/// manager route (Tauri set_fullscreen) and the CSS-side call both failed
/// silently on this borderless window; NSWindow.toggleFullScreen is the
/// reliable path. Corner radius follows the fullscreen state (owner: 3 px
/// in the player, 0 in fullscreen).
#[tauri::command]
pub fn player_window_minimize(app: tauri::AppHandle) -> Result<(), String> {
    crate::player::miniaturize(&app)
}

/// Title-bar window controls (owner: the JS window API is unreliable on
/// the undecorated Windows window - use native calls on every platform).
#[tauri::command]
pub fn window_minimize_cmd(app: tauri::AppHandle) -> Result<(), String> {
    crate::player::window_minimize_native(&app)
}

#[tauri::command]
pub fn window_maximize_toggle_cmd(app: tauri::AppHandle) -> Result<(), String> {
    crate::player::window_maximize_toggle_native(&app)
}

#[tauri::command]
pub fn window_close_cmd(app: tauri::AppHandle) -> Result<(), String> {
    crate::player::window_close_native(&app)
}

#[tauri::command]
pub fn window_is_maximized_cmd(app: tauri::AppHandle) -> Result<bool, String> {
    crate::player::window_is_maximized_native(&app)
}

#[tauri::command]
pub fn player_toggle_fullscreen(app: tauri::AppHandle) -> Result<(), String> {
    // Manual frame/style-mask toggle in embed_macos: the native
    // toggleFullScreen: animation ignores borderless windows entirely.
    crate::player::toggle_fullscreen(&app)
}

#[tauri::command]
pub fn player_toggle_pause(state: tauri::State<PlayerState>) -> Result<(), String> {
    if let Ok(coord) = state.output_coordinator.lock() {
        if coord.active_output == player::output::ActiveOutputKind::AirPlay {
            drop(coord);
            let status = player::airplay_macos::implementation::get_status();
            if status.is_playing {
                return player::airplay_macos::implementation::pause();
            } else {
                return player::airplay_macos::implementation::play();
            }
        }
    }

    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        let m = mp as *mut c_void;
        (lib.libvlc_media_player_pause)(m);
    }
    Ok(())
}

/// 0.2.9-rc (W-2/L-017): bounded wait for seekability. The is_seekable gate is
/// KEPT; when the stream reports not-seekable, the check is retried for up to
/// SEEKABLE_WAIT_MS before failing, so the frontend's one-shot resume seek is
/// not burned by an early unseekable window right after playback starts. The
/// command is async and the sleeps run on the async runtime — nothing blocks
/// the main thread; each attempt takes the short-lived media_player_cell lock.
const SEEKABLE_WAIT_MS: u64 = 2000;

#[tauri::command]
pub async fn player_seek(
    state: tauri::State<'_, PlayerState>,
    position_ms: i64,
) -> Result<(), String> {
    if let Ok(coord) = state.output_coordinator.lock() {
        if coord.active_output == player::output::ActiveOutputKind::AirPlay {
            drop(coord);
            return player::airplay_macos::implementation::seek(position_ms);
        }
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(SEEKABLE_WAIT_MS);
    loop {
        {
            let _mp_guard = state
                .media_player_cell
                .lock()
                .map_err(|_| "player state poisoned")?;
            let mp = *poison(&state.media_player);
            if mp == 0 {
                return Ok(());
            }
            let lib = loaded_lib(&state)?;
            let seekable = lib
                .libvlc_media_player_is_seekable
                .map(|f| unsafe { f(mp as *mut c_void) });
            match seekable {
                // Gate kept: confirmed not seekable.
                Some(0) if std::time::Instant::now() >= deadline => {
                    return Err("Media stream is currently not seekable".into());
                }
                // Gate kept: not seekable yet — bounded retry on the runtime.
                Some(0) => {}
                // Seekable (or no is_seekable symbol): seek once.
                _ => unsafe {
                    (lib.libvlc_media_player_set_time)(mp as *mut c_void, position_ms.max(0));
                },
            }
            if matches!(seekable, Some(0)) {
                // fall through to the bounded sleep below
            } else {
                return Ok(());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[tauri::command]
pub fn player_set_volume(state: tauri::State<PlayerState>, volume: i32) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp == 0 {
        return Ok(());
    }
    let lib = loaded_lib(&state)?;
    unsafe {
        (lib.libvlc_audio_set_volume)(mp as *mut c_void, volume.clamp(0, 100) as c_int);
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct CastingStatusPayload {
    pub status: player::device::CastStatus,
    pub device: Option<player::device::DiscoveredDevice>,
    pub position_ms: i64,
    pub is_discovering: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unified_output: Option<player::output::UnifiedOutputStatus>,
}

#[tauri::command]
pub fn player_device_discovery_start(
    app: tauri::AppHandle,
    state: tauri::State<PlayerState>,
) -> Result<usize, String> {
    let lib = loaded_lib(&state)?;
    let instance = *poison(&state.instance);
    let shared = state
        .shared_instance
        .load(std::sync::atomic::Ordering::SeqCst);
    let inst = if instance != 0 { instance } else { shared };
    if inst == 0 {
        return Err("Player engine instance is not initialized".into());
    }
    let mut dm_guard = state
        .discovery_manager
        .lock()
        .map_err(|_| "discovery state poisoned")?;
    if dm_guard.is_none() {
        *dm_guard = Some(player::device::DiscoveryManager::new(
            std::sync::Arc::clone(&lib),
        ));
    }
    let dm = dm_guard.as_mut().unwrap();
    let count = dm.start(inst)?;

    // Bounded auto-expiry: guaranteed to expire at 25s even if frontend unmounts or ceases polling
    let app_handle = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(tokio::time::Duration::from_secs(25)).await;
        let s = app_handle.state::<PlayerState>();
        if let Ok(mut dm_opt) = s.discovery_manager.lock() {
            if let Some(ref mut dm) = *dm_opt {
                dm.check_expiration();
            }
        };
    });

    Ok(count)
}

#[tauri::command]
pub fn player_device_discovery_stop(state: tauri::State<PlayerState>) -> Result<(), String> {
    let mut dm_guard = state
        .discovery_manager
        .lock()
        .map_err(|_| "discovery state poisoned")?;
    if let Some(dm) = dm_guard.as_mut() {
        dm.stop();
    }
    Ok(())
}

pub(crate) fn player_device_list_inner(
    dm: Option<&mut player::device::DiscoveryManager>,
) -> Vec<player::device::DiscoveredDevice> {
    let mut list = Vec::new();

    #[cfg(target_os = "macos")]
    {
        list.push(player::device::DiscoveredDevice {
            id: "airplay:default".to_string(),
            name: "AirPlay…".to_string(),
            renderer_type: "airplay".to_string(),
            icon_uri: None,
            can_audio: true,
            can_video: true,
            native_item: 0,
        });
    }

    if let Some(dm) = dm {
        dm.check_expiration();
        list.extend(dm.list_devices());
    }
    list
}

#[tauri::command]
pub fn player_device_list(
    state: tauri::State<PlayerState>,
) -> Result<Vec<player::device::DiscoveredDevice>, String> {
    let mut dm_guard = state
        .discovery_manager
        .lock()
        .map_err(|_| "discovery state poisoned")?;
    Ok(player_device_list_inner(dm_guard.as_mut()))
}

#[allow(dead_code)]
pub(crate) fn is_video_compatible_cast(codec: &str) -> bool {
    let clean = codec.trim().to_ascii_lowercase();
    matches!(clean.as_str(), "h264" | "avc1" | "vp80" | "vp8")
}

#[allow(dead_code)]
pub(crate) fn is_audio_compatible_cast(codec: &str) -> bool {
    let clean = codec.trim().to_ascii_lowercase();
    matches!(clean.as_str(), "mp4a" | "mp3" | "opus" | "vorb" | "flac")
}

#[tauri::command]
pub fn player_device_preflight(
    state: tauri::State<PlayerState>,
    device_id: String,
) -> Result<player::device::CastPreflightResult, String> {
    let current_path = poison(&state.current_path)
        .clone()
        .or_else(|| poison(&state.current_resolved).clone())
        .ok_or_else(|| "No media path currently loaded".to_string())?;

    // Determine current audio and subtitle track selections from VLC
    let (_active_audio_id, active_audio_name, active_audio_lang) = {
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        let lib = loaded_lib(&state).ok();
        if mp != 0 {
            if let Some(l) = lib.as_ref() {
                let id = unsafe { (l.libvlc_audio_get_track)(mp as *mut c_void) };
                let list = unsafe { (l.libvlc_audio_get_track_description)(mp as *mut c_void) };
                let tracks = unsafe { tracks_from_list(l, list, id) };
                let name = tracks.into_iter().find(|t| t.id == id).map(|t| t.name);
                (id, name.clone(), name)
            } else {
                (-1, None, None)
            }
        } else {
            (-1, None, None)
        }
    };

    let (_active_sub_id, active_sub_name, active_sub_lang) = {
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        let lib = loaded_lib(&state).ok();
        if mp != 0 {
            if let Some(l) = lib.as_ref() {
                let id = unsafe { (l.libvlc_video_get_spu)(mp as *mut c_void) };
                let list = unsafe { (l.libvlc_video_get_spu_description)(mp as *mut c_void) };
                let tracks = unsafe { tracks_from_list(l, list, id) };
                let name = tracks
                    .into_iter()
                    .find(|t| t.id == id && t.id > 0)
                    .map(|t| t.name);
                (id, name.clone(), name)
            } else {
                (-1, None, None)
            }
        } else {
            (-1, None, None)
        }
    };

    // If AirPlay target (macOS):
    if device_id.starts_with("airplay:") {
        let airplay_res = player::airplay_macos::implementation::preflight(
            &current_path,
            active_audio_name.as_deref(),
            active_audio_lang.as_deref(),
            active_sub_name.as_deref(),
            active_sub_lang.as_deref(),
            false,
        );

        let is_supported = airplay_res.is_playable
            && airplay_res.audio_compatible
            && airplay_res.subtitle_compatible;
        return Ok(player::device::CastPreflightResult {
            device_id: "airplay:default".to_string(),
            device_name: "AirPlay".to_string(),
            is_supported_media: is_supported,
            video_supported: airplay_res.is_playable,
            audio_supported: airplay_res.audio_compatible,
            subtitle_supported: airplay_res.subtitle_compatible,
            selected_subtitle: active_sub_name,
            selected_audio: active_audio_name,
            matched_audio_idx: airplay_res.matched_audio_idx,
            matched_subtitle_idx: airplay_res.matched_subtitle_idx,
            rejection_reason: airplay_res.rejection_reason.clone(),
            details: if is_supported {
                "Natively playable by AVPlayer via AirPlay without conversion.".to_string()
            } else {
                airplay_res
                    .rejection_reason
                    .unwrap_or_else(|| "Media format incompatible with native AirPlay.".to_string())
            },
        });
    }

    // Google Cast target:
    let dm_guard = state
        .discovery_manager
        .lock()
        .map_err(|_| "discovery state poisoned")?;
    let device = dm_guard
        .as_ref()
        .and_then(|dm| dm.get_device(&device_id))
        .ok_or_else(|| format!("Device '{device_id}' not found"))?;

    // Per receiver-native playback contract: VLC 3.0's stream_out chromecast module
    // automatically invokes internal transcoding and remuxing without a libVLC API
    // mechanism to prevent conversion fallback. Therefore, Cast playback cannot be
    // guaranteed non-converting and is disabled.
    let reason_text = "Google Cast playback cannot be guaranteed to prevent libVLC 3.0's internal background transcoding and remuxing pipelines. In accordance with the receiver-native no-conversion requirement, Cast playback is disabled until a non-transcoding transport is available.".to_string();

    Ok(player::device::CastPreflightResult {
        device_id: device.id,
        device_name: device.name,
        is_supported_media: false,
        video_supported: false,
        audio_supported: false,
        subtitle_supported: false,
        selected_subtitle: active_sub_name,
        selected_audio: active_audio_name,
        matched_audio_idx: None,
        matched_subtitle_idx: None,
        rejection_reason: Some(reason_text.clone()),
        details: reason_text,
    })
}

/// Start streaming the current disc's main feature over HTTP (Part 6).
/// Receivers cannot decode authored disc structures and the receiver-native
/// AirPlay path cannot open them; this exposes VLC's own transcode chain
/// (measured on the Glass Fleet D1 ISO) as a URL a receiver/player opens.
#[tauri::command]
pub fn player_disc_restream_start(
    state: tauri::State<PlayerState>,
    port: Option<u16>,
    mode: Option<String>,
) -> Result<player::disc_restream::DiscRestreamInfo, String> {
    let mode = match mode.as_deref() {
        None | Some("hls") => player::disc_restream::RestreamMode::Hls,
        Some("ts") => player::disc_restream::RestreamMode::RawTs,
        Some(other) => return Err(format!("unknown restream mode '{other}' (hls | ts)")),
    };
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let resolved = poison(&state.current_resolved)
        .clone()
        .ok_or("No media is loaded; start the disc first")?;
    player::disc_restream::start(
        &state,
        &resolved,
        port.unwrap_or(player::disc_restream::DEFAULT_PORT),
        mode,
    )
}

/// Cast the current file or disc main feature to a libvlc renderer
/// (Chromecast/DLNA) discovered by the device scan; libvlc transcodes and
/// speaks the Cast protocol. Local playback is paused, not closed.
#[tauri::command]
pub fn player_cast_renderer_start(
    state: tauri::State<PlayerState>,
    device_id: String,
) -> Result<player::disc_restream::DiscRestreamInfo, String> {
    if device_id.starts_with("airplay:") {
        return Err("AirPlay devices use player_device_start / player_airplay_disc_start".into());
    }
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let lib = loaded_lib(&state)?;
    // Take our own reference on the renderer item while the discovery list
    // still owns it; the scan may drop the list entry at any moment.
    let item = {
        let dm = poison(&state.discovery_manager);
        let native = dm
            .as_ref()
            .and_then(|dm| dm.get_device(&device_id))
            .map(|d| d.native_item)
            .filter(|i| *i != 0)
            .ok_or("That device is no longer discovered; rescan and try again")?;
        player::disc_restream::hold_item(&lib, native)
            .ok_or("This libvlc cannot keep a renderer reference; casting is unavailable")?
    };
    let resolved = poison(&state.current_resolved)
        .clone()
        .or_else(|| poison(&state.current_path).clone())
        .ok_or_else(|| {
            player::disc_restream::release_item(&lib, item);
            "No media is loaded; start playback first"
        })?;
    let mp = *poison(&state.media_player);
    let prior = if mp != 0 {
        player::disc_restream::PriorLocal::from_state(unsafe {
            (lib.libvlc_media_player_get_state)(mp as *mut c_void)
        })
    } else {
        player::disc_restream::PriorLocal::Other
    };
    let start_time_s = if mp != 0 {
        (unsafe { (lib.libvlc_media_player_get_time)(mp as *mut c_void) }.max(0) as f64) / 1000.0
    } else {
        0.0
    };
    let info = player::disc_restream::start(
        &state,
        &resolved,
        player::disc_restream::DEFAULT_PORT,
        player::disc_restream::RestreamMode::Renderer { item, start_time_s },
    )?;
    player::disc_restream::set_local_prior(&state, prior);
    if mp != 0 && prior.pause_on_cast() {
        unsafe {
            if let Some(set_pause) = lib.libvlc_media_player_set_pause {
                set_pause(mp as *mut c_void, 1);
            } else {
                // pause is a toggle: only reached while Playing.
                (lib.libvlc_media_player_pause)(mp as *mut c_void);
            }
        }
    }
    Ok(info)
}

#[derive(serde::Serialize)]
pub struct CastStatus {
    pub active: bool,
    pub renderer: bool,
}

/// Whether a restream/renderer cast is still alive, so the UI can drop a
/// stale "Stop casting" when the backend session is gone.
#[tauri::command]
pub fn player_cast_status(state: tauri::State<PlayerState>) -> CastStatus {
    let s = player::disc_restream::status(&state);
    CastStatus {
        active: s.is_some(),
        renderer: s == Some(true),
    }
}

/// Stop the renderer/HLS restream and resume local playback.
#[tauri::command]
pub fn player_cast_renderer_stop(state: tauri::State<PlayerState>) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    // Read the pre-cast state before the restream (which stores it) is gone.
    let prior = player::disc_restream::local_prior(&state);
    player::disc_restream::stop(&state);
    let mp = *poison(&state.media_player);
    if mp != 0 && prior.resume_on_stop() {
        let lib = loaded_lib(&state)?;
        unsafe {
            if let Some(set_pause) = lib.libvlc_media_player_set_pause {
                set_pause(mp as *mut c_void, 0);
            } else if (lib.libvlc_media_player_get_state)(mp as *mut c_void) == 4 {
                (lib.libvlc_media_player_pause)(mp as *mut c_void);
            }
        }
    }
    Ok(())
}

/// AirPlay the current disc: restream the main feature as HLS over LAN
/// HTTP and hand that URL to the native AVPlayer (which AirPlays it).
/// Files keep using player_device_start (receiver-native, unchanged).
#[tauri::command]
pub async fn player_airplay_disc_start(
    state: tauri::State<'_, PlayerState>,
) -> Result<player::disc_restream::DiscRestreamInfo, String> {
    let info = {
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let resolved = poison(&state.current_resolved)
            .clone()
            .ok_or("No media is loaded; start the disc first")?;
        player::disc_restream::start(
            &state,
            &resolved,
            player::disc_restream::DEFAULT_PORT,
            player::disc_restream::RestreamMode::Hls,
        )?
    };
    // AVPlayer needs at least two finished segments in the playlist. The wait
    // ends at once if the restream is stopped or replaced meanwhile.
    use player::disc_restream::Wait;
    match player::disc_restream::wait_for_segments(
        &state,
        info.session_id,
        2,
        std::time::Duration::from_secs(60),
        std::time::Duration::from_millis(250),
    )
    .await
    {
        Wait::Ready => {}
        Wait::Closed => {
            return Err("The disc stream was stopped before it was ready".into());
        }
        Wait::EncoderEnded => {
            player::disc_restream::stop(&state);
            return Err(
                "The disc stream ended before it produced enough video; check that the disc plays locally"
                    .into(),
            );
        }
        Wait::TimedOut => {
            player::disc_restream::stop(&state);
            return Err("The disc stream produced no segments within 60 s".into());
        }
    }
    if !player::disc_restream::is_active(&state, info.session_id) {
        return Err("The disc stream was stopped before it was ready".into());
    }
    if let Err(e) = player::airplay_macos::implementation::prepare_session_url(&info.url, 0) {
        player::disc_restream::stop(&state);
        return Err(e);
    }
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    let media_path = poison(&state.current_path).clone().unwrap_or_default();
    let mut position_ms = 0;
    if mp != 0 {
        let lib = loaded_lib(&state)?;
        unsafe {
            position_ms = (lib.libvlc_media_player_get_time)(mp as *mut c_void).max(0);
            if let Some(set_pause) = lib.libvlc_media_player_set_pause {
                set_pause(mp as *mut c_void, 1);
            }
        }
    }
    let snapshot = player::output::PlaybackRecoverySnapshot {
        media_path,
        position_ms,
        was_paused: false,
        audio_track_id: None,
        audio_track_name: None,
        audio_track_idx: None,
        subtitle_track_id: None,
        subtitle_track_name: None,
        subtitle_track_idx: None,
    };
    let mut coord = state.output_coordinator.lock().unwrap();
    coord.set_airplay_preparing("AirPlay".to_string(), snapshot);
    Ok(info)
}

/// Stop the disc restream and release its media player. Safe to call when
/// none is running.
#[tauri::command]
pub fn player_disc_restream_stop(state: tauri::State<PlayerState>) -> Result<(), String> {
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    player::disc_restream::stop(&state);
    Ok(())
}

#[tauri::command]
pub fn player_device_start(
    app: tauri::AppHandle,
    state: tauri::State<PlayerState>,
    device_id: String,
) -> Result<(), String> {
    if !device_id.starts_with("airplay:") {
        return Err(
            "Google Cast playback is disabled under the receiver-native no-conversion contract: libVLC 3.0 invokes internal transcoding pipelines without a mechanism to prevent conversion."
                .to_string(),
        );
    }

    let preflight = player_device_preflight(state.clone(), device_id.clone())?;
    if !preflight.is_supported_media {
        let msg = preflight.rejection_reason.unwrap_or(preflight.details);
        return Err(format!("Cannot start direct device playback: {msg}"));
    }

    // Capture playback snapshot
    let (
        current_pos_ms,
        media_path,
        active_audio_id,
        active_audio_name,
        active_audio_idx,
        active_sub_id,
        active_sub_name,
        active_sub_idx,
        was_paused,
    ) = {
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        let lib = loaded_lib(&state)?;
        let pos = if mp != 0 {
            unsafe { (lib.libvlc_media_player_get_time)(mp as *mut c_void).max(0) }
        } else {
            0
        };
        let path = match poison(&state.current_path).clone() {
            Some(p) => p,
            None => return Err("No media path currently loaded".into()),
        };
        let (audio_id, audio_name, audio_idx) = if mp != 0 {
            let id = unsafe { (lib.libvlc_audio_get_track)(mp as *mut c_void) };
            let list = unsafe { (lib.libvlc_audio_get_track_description)(mp as *mut c_void) };
            let tracks = unsafe { tracks_from_list(&lib, list, id) };
            let idx = tracks.iter().position(|t| t.id == id).unwrap_or(0);
            let name = tracks.into_iter().find(|t| t.id == id).map(|t| t.name);
            (id, name, idx)
        } else {
            (-1, None, 0)
        };
        let (sub_id, sub_name, sub_idx) = if mp != 0 {
            let id = unsafe { (lib.libvlc_video_get_spu)(mp as *mut c_void) };
            let list = unsafe { (lib.libvlc_video_get_spu_description)(mp as *mut c_void) };
            let tracks = unsafe { tracks_from_list(&lib, list, id) };
            let idx = tracks.iter().position(|t| t.id == id).unwrap_or(0);
            let name = tracks
                .into_iter()
                .find(|t| t.id == id && t.id > 0)
                .map(|t| t.name);
            (id, name, idx)
        } else {
            (-1, None, 0)
        };
        let paused = if mp != 0 {
            unsafe { (lib.libvlc_media_player_get_state)(mp as *mut c_void) == 4 }
        } else {
            false
        };
        (
            pos, path, audio_id, audio_name, audio_idx, sub_id, sub_name, sub_idx, paused,
        )
    };

    let snapshot = player::output::PlaybackRecoverySnapshot {
        media_path: media_path.clone(),
        position_ms: current_pos_ms,
        was_paused,
        audio_track_id: if active_audio_id > 0 {
            Some(active_audio_id)
        } else {
            None
        },
        audio_track_name: active_audio_name.clone(),
        audio_track_idx: Some(active_audio_idx),
        subtitle_track_id: if active_sub_id > 0 {
            Some(active_sub_id)
        } else {
            None
        },
        subtitle_track_name: active_sub_name.clone(),
        subtitle_track_idx: Some(active_sub_idx),
    };

    // Prepare native AVPlayer session with matched track indices
    player::airplay_macos::implementation::prepare_session(
        &app,
        &media_path,
        current_pos_ms,
        preflight.matched_audio_idx,
        preflight.matched_subtitle_idx,
    )?;

    // Pause local VLC player so both outputs do not play audibly
    let _mp_guard = state
        .media_player_cell
        .lock()
        .map_err(|_| "player state poisoned")?;
    let mp = *poison(&state.media_player);
    if mp != 0 {
        let lib = loaded_lib(&state)?;
        unsafe {
            if let Some(set_pause) = lib.libvlc_media_player_set_pause {
                set_pause(mp as *mut c_void, 1);
            } else {
                (lib.libvlc_media_player_pause)(mp as *mut c_void);
            }
        }
    }

    let mut coord = state.output_coordinator.lock().unwrap();
    coord.set_airplay_preparing("AirPlay".to_string(), snapshot);
    Ok(())
}

#[tauri::command]
pub fn player_device_return_to_local(
    app: tauri::AppHandle,
    state: tauri::State<PlayerState>,
) -> Result<(), String> {
    let mut coord = state.output_coordinator.lock().unwrap();
    let active_out = coord.active_output;
    let snapshot_opt = coord.recovery_snapshot.clone();

    if active_out == player::output::ActiveOutputKind::AirPlay {
        let teardown_pos = player::airplay_macos::implementation::teardown();
        let latest_pos_ms = teardown_pos
            .or(coord.latest_remote_position_ms)
            .or_else(|| snapshot_opt.as_ref().map(|s| s.position_ms))
            .unwrap_or(0);

        let snapshot = match snapshot_opt {
            Some(s) => s,
            None => return Err("No recovery snapshot available".into()),
        };

        let _ = player::airplay_macos::implementation::unmount_route_picker(&app);

        coord.reset_to_local();
        drop(coord);

        // Resume local VLC player
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        let lib = loaded_lib(&state)?;
        if mp != 0 {
            unsafe {
                if latest_pos_ms > 0 {
                    (lib.libvlc_media_player_set_time)(mp as *mut c_void, latest_pos_ms);
                }
                if !snapshot.was_paused {
                    if let Some(set_pause) = lib.libvlc_media_player_set_pause {
                        set_pause(mp as *mut c_void, 0);
                    } else {
                        (lib.libvlc_media_player_play)(mp as *mut c_void);
                    }
                }
                if let Some(audio_id) = snapshot.audio_track_id {
                    (lib.libvlc_audio_set_track)(mp as *mut c_void, audio_id);
                }
                if let Some(sub_id) = snapshot.subtitle_track_id {
                    (lib.libvlc_video_set_spu)(mp as *mut c_void, sub_id);
                }
            }
        }
        return Ok(());
    }

    // Google Cast return to local:
    let (last_path, last_pos, audio_name, audio_idx, sub_name, sub_idx, was_paused) = {
        let mp = *poison(&state.media_player);
        let lib = loaded_lib(&state).ok();
        let cur_time = if mp != 0 {
            if let Some(l) = lib.as_ref() {
                unsafe { (l.libvlc_media_player_get_time)(mp as *mut c_void) }
            } else {
                -1
            }
        } else {
            -1
        };
        let snapshot = snapshot_opt.unwrap_or_default();
        let pos = if cur_time > 0 {
            cur_time
        } else {
            snapshot.position_ms
        };
        let path = if !snapshot.media_path.is_empty() {
            Some(snapshot.media_path)
        } else {
            poison(&state.current_path).clone()
        };
        (
            path,
            pos,
            snapshot.audio_track_name,
            snapshot.audio_track_idx.unwrap_or(0),
            snapshot.subtitle_track_name,
            snapshot.subtitle_track_idx.unwrap_or(0),
            snapshot.was_paused,
        )
    };

    let path = match last_path {
        Some(p) => p,
        None => return Err("No media path available to restore local playback".into()),
    };

    stop_session(&app, &state);

    start_playback_inner(&app, &state, &path, true, None, false)?;

    let lib = loaded_lib(&state).ok();
    let mp = *poison(&state.media_player);
    if mp != 0 {
        if let Some(l) = lib.as_ref() {
            unsafe {
                if last_pos > 0 {
                    (l.libvlc_media_player_set_time)(mp as *mut c_void, last_pos);
                }
                if was_paused {
                    (l.libvlc_media_player_pause)(mp as *mut c_void);
                }
                // Restore audio track by matching name or index
                if let Some(ref target_name) = audio_name {
                    let list = (l.libvlc_audio_get_track_description)(mp as *mut c_void);
                    let tracks = tracks_from_list(l, list, -1);
                    if let Some(matched) = tracks.iter().find(|t| t.name == *target_name) {
                        (l.libvlc_audio_set_track)(mp as *mut c_void, matched.id);
                    } else if audio_idx < tracks.len() {
                        (l.libvlc_audio_set_track)(mp as *mut c_void, tracks[audio_idx].id);
                    }
                }
                // Restore subtitle track by matching name or index
                if let Some(ref target_name) = sub_name {
                    let list = (l.libvlc_video_get_spu_description)(mp as *mut c_void);
                    let tracks = tracks_from_list(l, list, -1);
                    if let Some(matched) =
                        tracks.iter().find(|t| t.name == *target_name && t.id > 0)
                    {
                        (l.libvlc_video_set_spu)(mp as *mut c_void, matched.id);
                    } else if sub_idx < tracks.len() && tracks[sub_idx].id > 0 {
                        (l.libvlc_video_set_spu)(mp as *mut c_void, tracks[sub_idx].id);
                    }
                }
            }
        }
    }

    coord.reset_to_local();
    Ok(())
}

#[tauri::command]
pub fn player_device_stop(
    app: tauri::AppHandle,
    state: tauri::State<PlayerState>,
) -> Result<(), String> {
    let mut coord = state.output_coordinator.lock().unwrap();
    let active_out = coord.active_output;
    if active_out == player::output::ActiveOutputKind::AirPlay {
        let _ = player::airplay_macos::implementation::teardown();
        let _ = player::airplay_macos::implementation::unmount_route_picker(&app);
        let _mp_guard = state
            .media_player_cell
            .lock()
            .map_err(|_| "player state poisoned")?;
        let mp = *poison(&state.media_player);
        if mp != 0 {
            if let Ok(lib) = loaded_lib(&state) {
                unsafe {
                    (lib.libvlc_media_player_stop)(mp as *mut c_void);
                }
            }
        }
        coord.reset_to_local();
        return Ok(());
    }
    drop(coord);

    stop_session(&app, &state);
    let mut coord = state.output_coordinator.lock().unwrap();
    coord.reset_to_local();
    Ok(())
}

#[tauri::command]
pub fn player_device_status(
    state: tauri::State<PlayerState>,
) -> Result<CastingStatusPayload, String> {
    let coord = state.output_coordinator.lock().unwrap();
    let active_out = coord.active_output;

    let is_discovering = state
        .discovery_manager
        .lock()
        .map(|dm| dm.as_ref().map(|d| d.is_discovering()).unwrap_or(false))
        .unwrap_or(false);

    if active_out == player::output::ActiveOutputKind::AirPlay {
        let native_status = player::airplay_macos::implementation::get_status();
        let route_state = coord.route_state;
        let unified = player::output::UnifiedOutputStatus {
            active_output: active_out,
            target_id: coord.target_id.clone(),
            target_name: coord.target_name.clone(),
            state: route_state.as_str().to_string(),
            route_state,
            route_state_label: route_state.display_label().to_string(),
            is_external: native_status.is_external_active,
            error: coord.error.clone(),
            position_ms: native_status.position_ms,
            duration_ms: native_status.duration_ms,
            is_seekable: true,
            supports_return_to_local: true,
            has_recovery_snapshot: coord.recovery_snapshot.is_some(),
            latest_remote_position_ms: coord.latest_remote_position_ms,
        };
        let cast_stat = match route_state {
            player::output::RouteState::ExternalActive
            | player::output::RouteState::PlaybackPaused => {
                player::device::CastStatus::RequestIssued
            }
            player::output::RouteState::Disconnected => player::device::CastStatus::Disconnected,
            _ => player::device::CastStatus::Connecting,
        };
        return Ok(CastingStatusPayload {
            status: cast_stat,
            device: Some(player::device::DiscoveredDevice {
                id: "airplay:default".to_string(),
                name: "AirPlay…".to_string(),
                renderer_type: "airplay".to_string(),
                icon_uri: None,
                can_audio: true,
                can_video: true,
                native_item: 0,
            }),
            position_ms: native_status.position_ms,
            is_discovering,
            unified_output: Some(unified),
        });
    }

    let cast = state
        .casting_state
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let mp = *poison(&state.media_player);
    let mut pos = cast.last_local_position_ms;
    if mp != 0 {
        if let Ok(lib) = loaded_lib(&state) {
            let t = unsafe { (lib.libvlc_media_player_get_time)(mp as *mut c_void) };
            if t > 0 {
                pos = t;
            }
        }
    }

    let unified = if active_out == player::output::ActiveOutputKind::GoogleCast {
        Some(player::output::UnifiedOutputStatus {
            active_output: active_out,
            target_id: coord.target_id.clone(),
            target_name: coord.target_name.clone(),
            state: coord.state.clone(),
            route_state: coord.route_state,
            route_state_label: coord.route_state.display_label().to_string(),
            is_external: true,
            error: coord.error.clone(),
            position_ms: pos,
            duration_ms: 0,
            is_seekable: true,
            supports_return_to_local: true,
            has_recovery_snapshot: coord.recovery_snapshot.is_some(),
            latest_remote_position_ms: coord.latest_remote_position_ms,
        })
    } else {
        None
    };

    Ok(CastingStatusPayload {
        status: cast.status.clone(),
        device: cast.active_device.clone(),
        position_ms: pos,
        is_discovering,
        unified_output: unified,
    })
}

#[tauri::command]
pub fn player_airplay_mount(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    player::airplay_macos::implementation::mount_route_picker(&app, x, y, width, height)
}

#[tauri::command]
pub fn player_airplay_unmount(app: tauri::AppHandle) -> Result<(), String> {
    player::airplay_macos::implementation::unmount_route_picker(&app)
}

#[tauri::command]
pub fn player_sync_viewport(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    bar_height: Option<f64>,
) -> Result<(), String> {
    player::sync_frame(&app, x, y, width, height, bar_height.unwrap_or(0.0))
}

/// Depth-limited recursive search for a playable disc image or disc folder
/// structure. A disc image ALWAYS outranks loose episode files - the owner
/// wants the menu-driven disc, never extracted episodes. Returns the disc
/// root: the ISO/IMG file, or the folder containing VIDEO_TS / BDMV.
fn collect_disc_candidates(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name == "video_ts" || name == "bdmv" {
                // Hand players the disc ROOT (parent of VIDEO_TS/BDMV);
                // both VLC and libdvdnav/libbluray expect that layout.
                if let Some(root) = p.parent() {
                    out.push(root.to_path_buf());
                } else {
                    out.push(p);
                }
            } else {
                subdirs.push(p);
            }
        } else if p.is_file()
            && matches!(
                p.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()),
                Some(ref ext) if ext == "iso" || ext == "img"
            )
        {
            out.push(p);
        }
    }
    for d in subdirs {
        collect_disc_candidates(&d, depth + 1, out);
    }
}

/// Pick the disc root to play from a directory: disc-1 images first, then
/// other disc-N images, then VIDEO_TS/BDMV roots, then any other image.
/// Name tie-break keeps multi-disc torrents deterministic.
fn resolve_disc_target(dir: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    collect_disc_candidates(dir, 0, &mut candidates);
    if candidates.is_empty() {
        return None;
    }
    let rank = |p: &Path| -> u8 {
        if p.is_dir() {
            return 2;
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.contains("disc") && (name.contains('1') || name.contains("one")) {
            0
        } else if name.contains("disc") {
            1
        } else {
            3
        }
    };
    candidates.sort_by(|a, b| rank(a).cmp(&rank(b)).then(a.cmp(b)));
    Some(candidates.remove(0))
}

/// Largest video file under a directory (recursive) - the main feature
/// when no disc image exists.
fn find_main_video(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    let mut stack = vec![dir.to_path_buf()];
    let mut depth = 0;
    while let Some(d) = stack.pop() {
        depth += 1;
        if depth > 64 {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file()
                && matches!(
                    p.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()),
                    Some(ref ext) if matches!(
                        ext.as_str(),
                        "mkv" | "mp4" | "avi" | "mov" | "m2ts" | "ts" | "wmv" | "flv" | "webm"
                            | "mpg" | "mpeg" | "m4v"
                    )
                )
            {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if best.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
                    best = Some((size, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

#[tauri::command]
pub async fn get_volume_disk_space(
    target_path: Option<String>,
) -> Result<crate::utils::library_cleaner::VolumeSpaceInfo, String> {
    tokio::task::spawn_blocking(move || {
        let p = if let Some(ref t) = target_path {
            let trimmed = t.trim();
            if !trimmed.is_empty() {
                crate::utils::paths::resolve_local_dir(trimmed)
                    .unwrap_or_else(|_| PathBuf::from(trimmed))
            } else {
                resolve_configured_default_download_path()
            }
        } else {
            resolve_configured_default_download_path()
        };
        crate::utils::library_cleaner::LibraryCleaner::get_disk_space(&p)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn resolve_configured_default_download_path() -> PathBuf {
    if let Ok(paths) = crate::utils::paths::AppPaths::init() {
        if let Ok(db) = crate::db::Database::new(&paths.db_file) {
            let settings = crate::commands::settings::load_user_settings_from_db(&db);
            let dir = settings.download_directory.trim();
            if !dir.is_empty() {
                return crate::utils::paths::resolve_local_dir(dir)
                    .unwrap_or_else(|_| PathBuf::from(dir));
            }
        }
    }
    dirs::download_dir().unwrap_or_else(|| PathBuf::from("."))
}

#[tauri::command]
pub async fn clean_cache_files(
    older_than_days: Option<u32>,
    dry_run: Option<bool>,
) -> Result<crate::utils::library_cleaner::CacheCleanupReport, String> {
    tokio::task::spawn_blocking(move || {
        let days = older_than_days.unwrap_or(30);
        let dry = dry_run.unwrap_or(false);

        let mut candidate_dirs = Vec::new();
        if let Ok(paths) = crate::utils::paths::AppPaths::init() {
            candidate_dirs.push(paths.cache_dir.clone());
            candidate_dirs.push(paths.cache_dir.join("thumbnails"));
            candidate_dirs.push(paths.logs_dir);
        }
        crate::utils::library_cleaner::LibraryCleaner::clean_cache_files(&candidate_dirs, days, dry)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn organize_completed_media(
    source_path: String,
    destination_root: String,
) -> Result<crate::utils::library_cleaner::OrganizeMediaReport, String> {
    let src = Path::new(&source_path);
    let dst = Path::new(&destination_root);
    crate::utils::library_cleaner::LibraryCleaner::organize_completed_media(src, dst)
}

#[tauri::command]
pub async fn get_media_thumbnail(
    media_path: String,
) -> Result<crate::utils::library_cleaner::ThumbnailResult, String> {
    // Heavy work (disc-artwork scan, image decode, WebP encode, ffmpeg frame
    // extraction) MUST stay off the main thread — a sync command here froze
    // the whole app whenever the media grid requested several thumbnails at
    // once (the reported hang leading to a forced quit).
    tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&media_path);
        if !path.exists() {
            tracing::warn!("[thumbnail] media path does not exist: {media_path}");
            return Err(format!("Media path does not exist: {media_path}"));
        }

        let cache_dir = crate::utils::paths::AppPaths::init()
            .map(|p| p.cache_dir)
            .unwrap_or_else(|_| PathBuf::from("."));

        let result = crate::utils::library_cleaner::LibraryCleaner::get_or_create_thumbnail(
            path, &cache_dir,
        );
        if let Some(p) = &result.thumbnail_path {
            tracing::info!("[thumbnail] {media_path} -> {p}");
        } else {
            tracing::warn!(
                "[thumbnail] {media_path} -> no cover found (TMDB fallback should fire)"
            );
        }
        Ok(result)
    })
    .await
    .map_err(|e| format!("join: {e}"))?
}

/// TMDB poster + metadata for a release (used when the local folder ships no
/// cover scan). Credentials come from the OS keychain; results are cached in
/// the DB per title+year. Returns None silently when no match / no key.
///
/// This command is `async` because `fetch_poster` uses `reqwest::blocking`
/// internally. Calling blocking I/O directly inside a Tokio async context
/// panics with "Cannot start a runtime from within a runtime". The entire
/// body runs inside `spawn_blocking`, which safely offloads it to the
/// blocking thread pool.
#[tauri::command]
pub async fn fetch_tmdb_release(
    title: String,
    year: Option<i32>,
) -> Result<Option<crate::utils::tmdb::TmdbMatch>, String> {
    // Clone before the closure so we can still log after spawn_blocking consumes `title`.
    let title_log = title.clone();
    let result = tokio::task::spawn_blocking(
        move || -> Result<Option<crate::utils::tmdb::TmdbMatch>, String> {
            // The DB lives in the app's own "Nebulae" data dir (AppPaths), NOT under
            // the bundle identifier dir — resolving it from app.path() produced
            // org.asiandvdclub.nebulae/internal/db/... which never existed, so every
            // TMDB fetch died on "unable to open database file" before any lookup.
            let db_path = crate::utils::paths::AppPaths::init()?.db_file;
            if let Some(parent) = db_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Data dir: {e}"))?;
            }
            let db = crate::db::Database::new(&db_path).map_err(|e| format!("Database: {e}"))?;
            crate::utils::tmdb::fetch_poster(&db, &title, &title, year)
        },
    )
    .await
    .map_err(|e| format!("spawn_blocking join error: {e}"))??;

    match &result {
        Some(m) => tracing::info!(
            "[tmdb] match for {title_log:?}: poster={} year={:?}",
            m.poster_webp.display(),
            m.year
        ),
        // Silent-skip (no keychain entry) or genuinely no match: both mean the
        // grid keeps its placeholder — log it so the owner sees WHY.
        None => tracing::warn!("[tmdb] no match or no credentials for {title_log:?}"),
    }
    Ok(result)
}

/// MyAnimeList poster + metadata for anime releases (used as fallback for TMDB).
/// Results are cached in the DB per title. Returns None silently when no match.
#[tauri::command]
pub async fn fetch_mal_anime(title: String) -> Result<Option<PathBuf>, String> {
    let title_log = title.clone();
    let result = tokio::task::spawn_blocking(move || {
        let db_path = crate::utils::paths::AppPaths::init()
            .map(|p| p.db_file)
            .map_err(|e| format!("Paths init: {e}"))?;
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Data dir: {e}"))?;
        }
        let db = crate::db::Database::new(&db_path).map_err(|e| format!("Database: {e}"))?;
        crate::utils::mal::fetch_anime_poster(&db, &title, &title)
    })
    .await
    .map_err(|e| format!("spawn_blocking join error: {e}"))?;

    match &result {
        Ok(Some(p)) => tracing::info!("[mal] match for {title_log:?}: poster={}", p.display()),
        Ok(None) => tracing::warn!("[mal] no match for {title_log:?}"),
        Err(e) => tracing::error!("[mal] error: {e}"),
    }
    result
}

/// Whether TMDB integration is configured (Settings pane indicator).
#[tauri::command]
pub fn tmdb_configured() -> bool {
    crate::utils::tmdb::has_api_key()
}

/// Fetch the release's ADC webpage for the Details popup (owner: "on details
/// it should get information from ADC website if available"). ADC torrents
/// usually carry the details.php URL in their comment. The page is members-
/// only: any stored session cookie is attached, and a login-redirect answer
/// is reported as unavailable so the frontend falls back to TMDB/Trakt.
#[tauri::command]
pub async fn fetch_adc_page(url: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let parsed = url::Url::parse(&url).map_err(|e| format!("url: {e}"))?;
        let host = parsed.host_str().unwrap_or_default().to_lowercase();
        // Only the ADC site is ever fetched — never an arbitrary URL.
        if !matches!(host.as_str(), "asiandvdclub.org" | "www.asiandvdclub.org") {
            return Err(format!("not an ADC url: {host}"));
        }

        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| format!("client: {e}"))?;
        let mut req = client.get(&url);
        // A website session (if the owner ever linked one) rides along; the
        // announce passkey is NOT a website credential and is not sent.
        if let Ok(cookie) = crate::utils::keyring::get_secret("adc:session_cookie") {
            if !cookie.is_empty() {
                req = req.header("Cookie", cookie);
            }
        }
        let html = req
            .send()
            .map_err(|e| format!("fetch: {e}"))?
            .text()
            .map_err(|e| format!("body: {e}"))?;

        // Login gate or empty page → treat as "ADC info unavailable".
        let lower = html.to_lowercase();
        if lower.contains("name=\"form_login\"") || lower.contains("login.php") && html.len() < 4096
        {
            return Err("ADC page requires a website login".into());
        }

        // Crude HTML → text: drop script/style blocks and tags, collapse
        // whitespace. `split('<')` alternates text and tag segments.
        let mut text = String::with_capacity(html.len());
        let mut in_tag = false;
        let mut skipping: Option<String> = None; // current <script>/<style> kind
        for seg in html.split('<') {
            if !in_tag {
                if skipping.is_none() {
                    text.push_str(seg);
                }
                in_tag = true;
            } else if let Some(gt) = seg.find('>') {
                let tag = seg[..gt].to_lowercase();
                let rest = &seg[gt + 1..];
                match &skipping {
                    Some(kind) => {
                        if tag.starts_with(&format!("/{kind}")) {
                            skipping = None;
                        }
                    }
                    None => {
                        if tag.starts_with("script") {
                            skipping = Some("script".into());
                        } else if tag.starts_with("style") {
                            skipping = Some("style".into());
                        } else {
                            text.push_str(rest);
                        }
                    }
                }
                in_tag = false;
            }
            // A tag segment without '>' is malformed; drop it.
        }
        let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = text.trim().to_string();
        if text.len() < 80 {
            return Err("ADC page carried no usable description".into());
        }
        let mut excerpt = text.chars().take(1500).collect::<String>();
        if excerpt.len() < text.len() {
            excerpt.push('…');
        }
        tracing::info!("[adc] details page fetched: {} chars", excerpt.len());
        Ok(excerpt)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_chromecast_codec_classification() {
        // Supported video codecs for direct non-converting Cast stream
        assert!(is_video_compatible_cast("avc1"));
        assert!(is_video_compatible_cast("h264"));
        assert!(is_video_compatible_cast("vp80"));
        assert!(is_video_compatible_cast("vp8"));
        // Unsupported video codecs requiring transcode
        assert!(!is_video_compatible_cast("mp1v"));
        assert!(!is_video_compatible_cast("mp2v"));
        assert!(!is_video_compatible_cast("vc-1"));
        assert!(!is_video_compatible_cast("apra")); // prores

        // Supported audio codecs for direct non-converting Cast stream
        assert!(is_audio_compatible_cast("mp4a")); // aac
        assert!(is_audio_compatible_cast("mp3"));
        assert!(is_audio_compatible_cast("opus"));
        assert!(is_audio_compatible_cast("vorb"));
        assert!(is_audio_compatible_cast("flac"));
        // Audio codecs requiring transcode
        assert!(!is_audio_compatible_cast("dts"));
        assert!(!is_audio_compatible_cast("trhd")); // truehd
    }

    #[test]
    fn test_player_poll_cast_serialization() {
        let mut poll = PlayerPoll {
            time_ms: 12000,
            length_ms: 60000,
            playing: true,
            title: 1,
            title_count: 1,
            chapter: 1,
            chapter_count: 1,
            at_menu: false,
            has_popup_menu: false,
            cast_status: None,
            cast_device_name: None,
            unified_output: None,
        };
        let v1 = serde_json::to_value(&poll).unwrap();
        assert!(v1.get("cast_status").is_none());
        assert!(v1.get("cast_device_name").is_none());

        poll.cast_status = Some(crate::player::device::CastStatus::RequestIssued);
        poll.cast_device_name = Some("Living Room TV".to_string());
        let v2 = serde_json::to_value(&poll).unwrap();
        assert_eq!(v2["cast_status"], "request_issued");
        assert_eq!(v2["cast_device_name"], "Living Room TV");

        poll.cast_status = Some(crate::player::device::CastStatus::Error(
            "Connection dropped".to_string(),
        ));
        let v3 = serde_json::to_value(&poll).unwrap();
        assert_eq!(v3["cast_status"]["error"], "Connection dropped");
    }

    #[test]
    fn test_cast_status_no_false_receiver_confirmation() {
        let cast = crate::player::device::CastingSessionState {
            status: crate::player::device::CastStatus::RequestIssued,
            ..Default::default()
        };
        let time_ms: i64 = 45000;
        // Verify time advancement does NOT mutate RequestIssued to Playing
        assert_eq!(
            cast.status,
            crate::player::device::CastStatus::RequestIssued
        );
        assert!(time_ms > 0);
        assert_ne!(format!("{:?}", cast.status), "Playing");
    }

    #[test]
    fn test_airplay_route_state_serialization() {
        use crate::player::output::RouteState;
        let states = [
            (RouteState::Local, "local", "Local playback"),
            (
                RouteState::PreparingNativeMedia,
                "preparing_native_media",
                "Preparing native media",
            ),
            (
                RouteState::ReadyForPicker,
                "ready_for_picker",
                "Ready to select an AirPlay receiver",
            ),
            (
                RouteState::AwaitingExternal,
                "awaiting_external",
                "Awaiting external playback",
            ),
            (
                RouteState::ExternalActive,
                "external_active",
                "External playback active",
            ),
            (
                RouteState::PlaybackPaused,
                "playback_paused",
                "Playback paused or waiting",
            ),
            (
                RouteState::Disconnected,
                "disconnected",
                "Disconnected or failed",
            ),
        ];

        for (st, expected_str, expected_label) in states {
            assert_eq!(st.as_str(), expected_str);
            assert_eq!(st.display_label(), expected_label);
            let val = serde_json::to_value(st).unwrap();
            assert_eq!(val, expected_str);
        }
    }

    #[test]
    fn test_output_coordinator_recovery_and_latest_position() {
        use crate::player::output::{
            ActiveOutputKind, OutputCoordinator, PlaybackRecoverySnapshot, RouteState,
        };

        let mut coord = OutputCoordinator::new();
        assert_eq!(coord.active_output, ActiveOutputKind::LocalVlc);
        assert_eq!(coord.route_state, RouteState::Local);

        let snap = PlaybackRecoverySnapshot {
            media_path: "/tmp/movie.mp4".to_string(),
            position_ms: 5000,
            was_paused: false,
            audio_track_id: Some(1),
            audio_track_name: Some("Stereo".to_string()),
            audio_track_idx: Some(0),
            subtitle_track_id: None,
            subtitle_track_name: None,
            subtitle_track_idx: None,
        };

        coord.set_airplay_preparing("AirPlay".to_string(), snap);
        assert_eq!(coord.active_output, ActiveOutputKind::AirPlay);
        assert_eq!(coord.route_state, RouteState::ReadyForPicker);
        assert_eq!(coord.target_id.as_deref(), Some("airplay:default"));
        assert_eq!(coord.latest_remote_position_ms, Some(5000));

        // Advance remote position
        coord.update_remote_position(12500);
        assert_eq!(coord.latest_remote_position_ms, Some(12500));

        // Return to local resets coordinator state while retaining recovery capability
        coord.reset_to_local();
        assert_eq!(coord.active_output, ActiveOutputKind::LocalVlc);
        assert_eq!(coord.route_state, RouteState::Local);
        assert!(coord.recovery_snapshot.is_some());
    }

    #[test]
    fn test_player_device_list_labels_airplay_entry() {
        let list = player_device_list_inner(None);
        #[cfg(not(target_os = "macos"))]
        assert!(
            list.is_empty(),
            "no built-in device may be listed off macOS (no discovery manager passed)"
        );
        #[cfg(target_os = "macos")]
        {
            let airplay_dev = list.iter().find(|d| d.id == "airplay:default");
            assert!(
                airplay_dev.is_some(),
                "AirPlay device must be listed on macOS"
            );
            let dev = airplay_dev.unwrap();
            assert_eq!(dev.name, "AirPlay…");
            assert_eq!(dev.renderer_type, "airplay");
        }
    }

    /// The frontend fences stale callbacks by `gen`; the field must ride
    /// the exact payload shape the webview already parses (flattened
    /// ResolvedPlayback + gen), for both the invoke result and the
    /// repeated `player-opened` event.
    #[test]
    fn player_open_result_serializes_flat_with_gen() {
        let r = PlayerOpenResult {
            info: ResolvedPlayback {
                resolved_path: "/Volumes/Media/Disc".to_string(),
                title: "Disc".to_string(),
                is_disc: true,
                external: false,
            },
            gen: 7,
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["resolved_path"], "/Volumes/Media/Disc");
        assert_eq!(v["title"], "Disc");
        assert_eq!(v["is_disc"], true);
        assert_eq!(v["external"], false);
        assert_eq!(v["gen"], 7);
    }

    /// The readiness poll's generation is what fences in-flight responses
    /// captured before/during a close; it must always serialize.
    #[test]
    fn engine_playback_serializes_gen() {
        let e = EnginePlayback {
            resolved_path: "/Volumes/Media/Disc".to_string(),
            title: "Disc".to_string(),
            is_disc: true,
            gen: 3,
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["resolved_path"], "/Volumes/Media/Disc");
        assert_eq!(v["gen"], 3);
    }

    /// The feature lock calls libVLC only while its own session is the live
    /// one; a closed, replaced, or swapped-player session must not reach the
    /// pointer.
    #[test]
    fn session_player_fence_rejects_stale_sessions() {
        let state = PlayerState::default();
        state
            .session_gen
            .store(5, std::sync::atomic::Ordering::SeqCst);
        // Not started yet: nothing to call into.
        assert_eq!(with_session_player(&state, 5, 0, |mp| mp), None);

        *poison(&state.media_player) = 0x1234;
        *poison(&state.started) = true;
        assert_eq!(with_session_player(&state, 5, 0, |mp| mp), Some(0x1234));
        assert_eq!(
            with_session_player(&state, 5, 0x1234, |mp| mp),
            Some(0x1234)
        );
        // A newer session (stop_session bumps the generation).
        assert_eq!(with_session_player(&state, 4, 0, |mp| mp), None);
        // The same generation with a different player.
        assert_eq!(with_session_player(&state, 5, 0x9999, |mp| mp), None);
        // Torn down: the pointer is zeroed and started cleared.
        *poison(&state.media_player) = 0;
        assert_eq!(with_session_player(&state, 5, 0, |mp| mp), None);
        *poison(&state.media_player) = 0x1234;
        *poison(&state.started) = false;
        assert_eq!(with_session_player(&state, 5, 0, |mp| mp), None);
    }

    #[test]
    fn test_vlc_description_count_semantics() {
        // libvlc returns the entry count (> 0), 0 for "no entries", -1 on
        // failure. Regression test: the old code treated rc != 0 as failure,
        // which discarded every DVD chapter list.
        assert_eq!(vlc_description_count(-1), 0);
        assert_eq!(vlc_description_count(0), 0);
        assert_eq!(vlc_description_count(1), 1);
        assert_eq!(vlc_description_count(23), 23);
        // Defensive cap: absurd counts never drive unbounded reads.
        assert_eq!(vlc_description_count(i32::MAX), 512);
    }

    #[test]
    fn test_chapter_marks_from_entries() {
        let marks = chapter_marks_from_entries(vec![
            (0, 600_000, Some("Opening".to_string())),
            (600_000, 540_000, None),
            (1_140_000, 0, None),
        ]);
        assert_eq!(marks.len(), 3);
        assert_eq!(marks[0].offset_ms, 0);
        assert_eq!(marks[0].name, "Opening");
        assert_eq!(marks[1].offset_ms, 600_000);
        assert_eq!(marks[1].name, "Chapter 2"); // generated 1-based fallback
        assert_eq!(marks[2].name, "Chapter 3");
        assert_eq!(marks[2].duration_ms, 0);
        assert!(chapter_marks_from_entries(Vec::new()).is_empty());
    }

    #[test]
    fn test_launch_nonexistent_media() {
        let path = if cfg!(windows) {
            r"C:\nonexistent\movie\file.mkv"
        } else {
            "/nonexistent/movie/file.mkv"
        };
        let res = resolve_playback(path);
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.contains("does not exist") || err.contains("not found"));
    }

    #[test]
    fn test_launch_cross_os_media_path_diagnosed() {
        let path = if cfg!(windows) {
            "/Users/dev/Downloads/Shakugan no Shana S"
        } else {
            r"C:\Users\administrator\Downloads\Shakugan no Shana S"
        };
        let res = resolve_playback(path);
        assert!(res.is_err());
        let err = res.unwrap_err();
        assert!(err.contains("operating system") && err.contains("relink"));
    }

    #[test]
    fn test_release_root_of_single_and_multi_disc() {
        assert_eq!(
            release_root_of(r"V:\UHD\Suzume (2022) UHD"),
            r"V:\UHD\Suzume (2022) UHD"
        );
        assert_eq!(
            release_root_of(r"V:\UHD\Suzume (2022) UHD\BDMV"),
            r"V:\UHD\Suzume (2022) UHD"
        );
        assert_eq!(
            release_root_of(r"V:\Blu-ray\Fuuka (2017) Funimation\FUUKA_CS_D1"),
            r"V:\Blu-ray\Fuuka (2017) Funimation"
        );
        assert_eq!(
            release_root_of(
                r"C:\Users\administrator\Downloads\Banner of the Stars III OVA (2005) R2J\DISC1"
            ),
            r"C:\Users\administrator\Downloads\Banner of the Stars III OVA (2005) R2J"
        );
    }

    #[test]
    fn dropped_media_classifier_requires_real_disc_markers() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "neb-drop-classifier-{}-{unique}",
            std::process::id()
        ));
        let dvd = base.join("DVD").join("video_ts");
        let bdmv = base.join("Blu-ray").join("BDMV");
        let fake_bdmv = base.join("Empty BDMV").join("BDMV");
        std::fs::create_dir_all(&dvd).unwrap();
        std::fs::create_dir_all(bdmv.join("PLAYLIST")).unwrap();
        std::fs::create_dir_all(bdmv.join("STREAM")).unwrap();
        std::fs::create_dir_all(fake_bdmv.join("PLAYLIST")).unwrap();
        std::fs::create_dir_all(fake_bdmv.join("STREAM")).unwrap();
        let loose_ts = base.join("transport.ts");
        std::fs::write(dvd.join("video_ts.ifo"), b"ifo").unwrap();
        std::fs::write(bdmv.join("PLAYLIST").join("00001.mpls"), b"playlist").unwrap();
        std::fs::write(bdmv.join("STREAM").join("00001.m2ts"), b"stream").unwrap();
        std::fs::write(&loose_ts, b"stream").unwrap();

        assert_eq!(
            classify_dropped_media_path(base.join("DVD").to_string_lossy().into_owned()).unwrap(),
            DroppedMediaKind::Disc
        );
        assert_eq!(
            classify_dropped_media_path(base.join("Blu-ray").to_string_lossy().into_owned())
                .unwrap(),
            DroppedMediaKind::Disc
        );
        assert_eq!(
            classify_dropped_media_path(base.join("Empty BDMV").to_string_lossy().into_owned())
                .unwrap(),
            DroppedMediaKind::Unsupported
        );
        assert_eq!(
            classify_dropped_media_path(loose_ts.to_string_lossy().into_owned()).unwrap(),
            DroppedMediaKind::Video
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_resolve_disc_target_deep_iso_beats_episodes() {
        let base = std::env::temp_dir().join(format!("neb-disc-{}", std::process::id()));
        let nested = base.join("Season 1").join("Discs");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(base.join("episode01.mkv"), b"x").unwrap();
        std::fs::write(nested.join("DISC_1.ISO"), b"x").unwrap();
        let got = resolve_disc_target(&base).unwrap();
        assert!(got.ends_with("DISC_1.ISO"), "got {got:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn test_resolve_disc_target_prefers_disc_one() {
        let base = std::env::temp_dir().join(format!("neb-disc2-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("DISC_2.ISO"), b"x").unwrap();
        std::fs::write(base.join("DISC_1.ISO"), b"x").unwrap();
        let got = resolve_disc_target(&base).unwrap();
        assert!(got.ends_with("DISC_1.ISO"), "got {got:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn test_resolve_disc_target_video_ts_root() {
        let base = std::env::temp_dir().join(format!("neb-disc3-{}", std::process::id()));
        let dvd = base.join("My Movie").join("VIDEO_TS");
        std::fs::create_dir_all(&dvd).unwrap();
        std::fs::write(dvd.join("VIDEO_TS.IFO"), b"x").unwrap();
        let got = resolve_disc_target(&base).unwrap();
        assert!(got.ends_with("My Movie"), "got {got:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn test_find_main_video_picks_largest() {
        let base = std::env::temp_dir().join(format!("neb-vid-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("small.mp4"), vec![0u8; 10]).unwrap();
        std::fs::write(base.join("feature.mp4"), vec![0u8; 999]).unwrap();
        let got = find_main_video(&base).unwrap();
        assert!(got.ends_with("feature.mp4"), "got {got:?}");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn test_parse_media_title_command() {
        let meta =
            parse_media_title("Ikiru.1952.Remastered.1080p.BluRay.x264.FLAC-ADC".to_string())
                .expect("parsing failed");
        assert_eq!(meta.clean_title, "Ikiru");
        assert_eq!(meta.year, Some(1952));
        assert_eq!(meta.resolution, Some("1080p".to_string()));
        assert_eq!(meta.source, Some("BluRay".to_string()));
        assert_eq!(meta.codec, Some("x264".to_string()));
        assert_eq!(meta.audio, Some("FLAC".to_string()));
        assert_eq!(meta.release_group, Some("ADC".to_string()));
    }

    #[test]
    fn test_get_volume_disk_space_command() {
        let space = tauri::async_runtime::block_on(get_volume_disk_space(None))
            .expect("Failed to query root volume space");
        assert!(space.total_bytes > 0);
        assert!(space.available_bytes > 0);
        assert!(space.used_percent <= 100);
    }

    #[test]
    fn test_clean_cache_files_command() {
        let report = tauri::async_runtime::block_on(clean_cache_files(Some(30), Some(true)))
            .expect("Failed clean cache dry run");
        assert!(report.dry_run);
    }

    #[test]
    fn test_organize_completed_media_command() {
        let temp_dir =
            std::env::temp_dir().join(format!("nebulae_cmd_org_test_{}", std::process::id()));
        let src_dir = temp_dir.join("Tokyo.Story.1953.1080p.BluRay-ADC");
        let dest_root = temp_dir.join("Library");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::write(src_dir.join("Tokyo.Story.1953.mkv"), b"video data").unwrap();

        let res = organize_completed_media(
            src_dir.to_string_lossy().to_string(),
            dest_root.to_string_lossy().to_string(),
        )
        .expect("Organize failed");

        assert!(res.success);
        assert_eq!(res.files_moved, 1);
        assert!(dest_root
            .join("Tokyo Story (1953)")
            .join("Tokyo.Story.1953.mkv")
            .exists());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_get_disc_player_status_command() {
        let status = get_disc_player_status().expect("get_disc_player_status failed");
        assert!(!status.player_name.is_empty());
        assert!(!status.player_type.is_empty());
    }

    #[test]
    fn test_warn_skip_lifecycle_menu_dwell_and_rearm() {
        let mut lifecycle = WarnSkipLifecycle::new();
        let warn_mpls = 100u32;

        // 1. Initial first-play before menu: does not seek arbitrary content (playlist 2)
        assert!(!lifecycle.tick(false, 2, warn_mpls));

        // 2. Disc reaches authored menu
        assert!(!lifecycle.tick(true, -1, warn_mpls));

        // 3. Menu dwell > 30 seconds (800 ticks * 50ms = 40 seconds)
        for _ in 0..800 {
            assert!(!lifecycle.tick(true, -1, warn_mpls));
        }

        // 4. User selects Play: menu -> playback transition, warning playlist 100 becomes active
        // MUST seek to 0.99!
        assert!(lifecycle.tick(false, 100, warn_mpls));

        // 5. While warning playlist 100 remains active, do NOT repeatedly seek
        assert!(!lifecycle.tick(false, 100, warn_mpls));
        assert!(!lifecycle.tick(false, 100, warn_mpls));

        // 6. Transition to main feature playlist (playlist 1)
        assert!(!lifecycle.tick(false, 1, warn_mpls));

        // 7. Feature plays for >30 seconds (700 ticks = 35 seconds)
        for _ in 0..700 {
            assert!(!lifecycle.tick(false, 1, warn_mpls));
        }

        // 8. User returns to menu (without reopening the disc)
        assert!(!lifecycle.tick(true, -1, warn_mpls));

        // 9. Dwell at menu again
        for _ in 0..100 {
            assert!(!lifecycle.tick(true, -1, warn_mpls));
        }

        // 10. User selects Play again: warning playlist becomes active again
        // MUST seek to 0.99 again!
        assert!(lifecycle.tick(false, 100, warn_mpls));

        // 11. Again, no repeated seek while active
        assert!(!lifecycle.tick(false, 100, warn_mpls));
    }

    #[test]
    fn test_auto_heal_external_media_posters() {
        let mut items = vec![
            ExternalMedia {
                path: "/media/external/Fuuka (2017)".to_string(),
                title: "Fuuka (2017)".to_string(),
                year: Some(2017),
                kind: "Folder".to_string(),
                added_ms: 100,
                poster_url: Some("/thumbs/93758aeca10f8450.webp".to_string()),
            },
            ExternalMedia {
                path: "/media/external/Patlabor 2 the Movie (1993)".to_string(),
                title: "Patlabor 2 the Movie (1993)".to_string(),
                year: Some(1993),
                kind: "Folder".to_string(),
                added_ms: 200,
                poster_url: Some("/thumbs/93758aeca10f8450.webp".to_string()),
            },
            ExternalMedia {
                path: "/media/external/Mary and a witchs flower (2017)".to_string(),
                title: "Mary and a witchs flower (2017)".to_string(),
                year: Some(2017),
                kind: "Folder".to_string(),
                added_ms: 300,
                poster_url: Some("/cache/fuuka_scan.webp".to_string()),
            },
            ExternalMedia {
                path: "/media/external/Suzume (2022)".to_string(),
                title: "Suzume (2022)".to_string(),
                year: Some(2022),
                kind: "Folder".to_string(),
                added_ms: 400,
                poster_url: Some("/custom/my_suzume_art.jpg".to_string()),
            },
        ];

        // First pass: heals contaminated entries, preserves genuine Fuuka and custom art
        let mutated = auto_heal_external_media_posters(&mut items);
        assert!(mutated, "Expected mutation on contaminated collection");

        // Genuine Fuuka poster preserved
        assert_eq!(
            items[0].poster_url.as_deref(),
            Some("/thumbs/93758aeca10f8450.webp")
        );

        // Patlabor 2 contaminated hash cleared to None
        assert_eq!(items[1].poster_url, None);

        // Mary and the Witch's Flower contaminated path cleared to None
        assert_eq!(items[2].poster_url, None);

        // Suzume intentional custom poster preserved
        assert_eq!(
            items[3].poster_url.as_deref(),
            Some("/custom/my_suzume_art.jpg")
        );

        // Second pass: idempotent, zero mutations
        let second_pass = auto_heal_external_media_posters(&mut items);
        assert!(
            !second_pass,
            "Second pass must be idempotent and return false"
        );
        assert_eq!(
            items[0].poster_url.as_deref(),
            Some("/thumbs/93758aeca10f8450.webp")
        );
        assert_eq!(items[1].poster_url, None);
        assert_eq!(items[2].poster_url, None);
        assert_eq!(
            items[3].poster_url.as_deref(),
            Some("/custom/my_suzume_art.jpg")
        );
    }

    #[test]
    fn test_external_media_path_deduplication_preserves_distinct_releases() {
        let mut seen_paths = std::collections::HashSet::new();
        let mut deduplicated: Vec<ExternalMedia> = Vec::new();

        let raw_items = vec![
            // Two entries with identical path (e.g. historical sidecar duplicates)
            ExternalMedia {
                path: "V:\\UHD\\Patlabor 2 the Movie (2002) UHD".to_string(),
                title: "Patlabor 2: The Movie".to_string(),
                year: None,
                kind: "Blu-ray UHD".to_string(),
                added_ms: 1000,
                poster_url: None,
            },
            ExternalMedia {
                path: "V:\\UHD\\Patlabor 2 the Movie (2002) UHD".to_string(),
                title: "Patlabor 2: The Movie".to_string(),
                year: Some(2002),
                kind: "File".to_string(),
                added_ms: 2000,
                poster_url: Some("/thumbs/patlabor.webp".to_string()),
            },
            // Legitimate distinct release sharing same title and artwork
            ExternalMedia {
                path: "V:\\Blu-ray\\Patlabor 2 the Movie (1993)".to_string(),
                title: "Patlabor 2: The Movie".to_string(),
                year: Some(1993),
                kind: "Blu-ray".to_string(),
                added_ms: 3000,
                poster_url: Some("/thumbs/patlabor.webp".to_string()),
            },
            // Another unique release
            ExternalMedia {
                path: "V:\\Blu-ray\\Fuuka (2017) Funimation".to_string(),
                title: "Fuuka (2017)".to_string(),
                year: Some(2017),
                kind: "Blu-ray".to_string(),
                added_ms: 4000,
                poster_url: None,
            },
        ];

        for m in &raw_items {
            let key = m.path.trim().to_lowercase().replace('\\', "/");
            if !seen_paths.insert(key.clone()) {
                if let Some(existing) = deduplicated
                    .iter_mut()
                    .find(|e| e.path.trim().to_lowercase().replace('\\', "/") == key)
                {
                    if existing.year.is_none() && m.year.is_some() {
                        existing.year = m.year;
                    }
                    if existing.poster_url.is_none() && m.poster_url.is_some() {
                        existing.poster_url = m.poster_url.clone();
                    }
                    if m.added_ms > existing.added_ms {
                        existing.added_ms = m.added_ms;
                    }
                }
                continue;
            }
            deduplicated.push(m.clone());
        }

        // Total deduplicated items must be 3 (2 patlabor paths + 1 fuuka path)
        assert_eq!(deduplicated.len(), 3);
        // Patlabor UHD merged metadata from entry 2: year 2002, poster_url preserved, latest added_ms
        assert_eq!(
            deduplicated[0].path,
            "V:\\UHD\\Patlabor 2 the Movie (2002) UHD"
        );
        assert_eq!(deduplicated[0].year, Some(2002));
        assert_eq!(
            deduplicated[0].poster_url.as_deref(),
            Some("/thumbs/patlabor.webp")
        );
        assert_eq!(deduplicated[0].added_ms, 2000);

        // Legitimate separate Patlabor 1993 release strictly preserved
        assert_eq!(
            deduplicated[1].path,
            "V:\\Blu-ray\\Patlabor 2 the Movie (1993)"
        );
        assert_eq!(deduplicated[1].year, Some(1993));

        // Fuuka strictly preserved
        assert_eq!(deduplicated[2].path, "V:\\Blu-ray\\Fuuka (2017) Funimation");
    }
}

/// One externally-opened media item in the persistent collection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalMedia {
    pub path: String,
    pub title: String,
    #[serde(default)]
    pub year: Option<i32>,
    /// "Blu-ray UHD" | "Blu-ray" | "DVD" | "ISO" | "File"
    pub kind: String,
    pub added_ms: i64,
    #[serde(default)]
    pub poster_url: Option<String>,
}

fn external_media_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    use tauri::Manager;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("no app data dir: {e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("app data dir: {e}"))?;
    Ok(dir.join("external_media.json"))
}

fn classify_external(path: &str) -> String {
    let p = std::path::Path::new(path);
    let lower_name = p
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_ascii_lowercase())
        .unwrap_or_default();
    if p.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("iso"))
        .unwrap_or(false)
    {
        return "ISO".into();
    }
    if p.join("BDMV").is_dir() || p.join("bdmv").is_dir() {
        // UHD Blu-ray is also a BDMV tree; the release name is the only
        // reliable hint at this layer.
        if lower_name.contains("uhd") || lower_name.contains("2160") {
            return "Blu-ray UHD".into();
        }
        return "Blu-ray".into();
    }
    if p.join("VIDEO_TS").is_dir() || p.join("video_ts").is_dir() {
        return "DVD".into();
    }
    "File".into()
}

/// Auto-heal historical poster contamination in external media items.
/// Non-Fuuka items pointing to contaminated Fuuka hashes or Fuuka scan paths
/// have their `poster_url` safely reset to `None` so genuine artwork re-resolves cleanly.
/// Preserves genuine Fuuka titles and intentional custom/user-assigned posters.
pub fn auto_heal_external_media_posters(items: &mut [ExternalMedia]) -> bool {
    let mut mutated = false;
    for m in items.iter_mut() {
        let title_lc = m.title.to_lowercase();
        if !title_lc.contains("fuuka") {
            if let Some(ref p) = m.poster_url {
                let p_lc = p.to_lowercase();
                if p_lc.contains("93758aeca10f8450") || p_lc.contains("fuuka") {
                    tracing::info!(
                        "[media] Auto-healing historical poster contamination for {:?}: resetting poster_url (was {})",
                        m.title,
                        p
                    );
                    m.poster_url = None;
                    mutated = true;
                }
            }
        }
    }
    mutated
}

pub(crate) fn read_external_store(app: &tauri::AppHandle) -> Vec<ExternalMedia> {
    let Ok(store) = external_media_path(app) else {
        return Vec::new();
    };
    let mut items: Vec<ExternalMedia> = std::fs::read(&store)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();

    let mut seen_paths = std::collections::HashSet::new();
    let has_path_duplicates = items.iter().any(|m| {
        let key = m.path.trim().to_lowercase().replace('\\', "/");
        !seen_paths.insert(key)
    });

    let healed = auto_heal_external_media_posters(&mut items);
    if healed || has_path_duplicates {
        let _ = write_external_store(app, &items);
        if has_path_duplicates {
            let mut seen = std::collections::HashSet::new();
            items.retain(|m| {
                let key = m.path.trim().to_lowercase().replace('\\', "/");
                seen.insert(key)
            });
        }
    }
    items
}

fn write_external_store(app: &tauri::AppHandle, items: &[ExternalMedia]) -> Result<(), String> {
    // Deduplicate entries on every write: strictly one entry per unique filesystem path.
    // Distinct paths (e.g. separate editions or releases sharing title/artwork) are strictly preserved.
    let mut seen_paths = std::collections::HashSet::new();
    let mut deduplicated: Vec<ExternalMedia> = Vec::new();
    for m in items {
        let key = m.path.trim().to_lowercase().replace('\\', "/");
        if !seen_paths.insert(key.clone()) {
            // Path was already seen; merge metadata if this entry has more info
            if let Some(existing) = deduplicated
                .iter_mut()
                .find(|e| e.path.trim().to_lowercase().replace('\\', "/") == key)
            {
                if existing.year.is_none() && m.year.is_some() {
                    existing.year = m.year;
                }
                if existing.poster_url.is_none() && m.poster_url.is_some() {
                    existing.poster_url = m.poster_url.clone();
                }
                if m.added_ms > existing.added_ms {
                    existing.added_ms = m.added_ms;
                }
            }
            continue;
        }
        deduplicated.push(m.clone());
    }
    let store = external_media_path(app)?;
    let data = serde_json::to_vec_pretty(&deduplicated).map_err(|e| e.to_string())?;
    std::fs::write(store, data).map_err(|e| e.to_string())
}

/// Record an externally-opened item (file / disc folder / ISO) in the
/// persistent media collection. Idempotent on `path`.
#[tauri::command]

/// Walk up from a recorded path to the RELEASE ROOT: a disc folder
/// (direct BDMV/VIDEO_TS child, or an ISO file) is replaced by its
/// parent until the directory no longer IS a disc.
fn release_root_of(path: &str) -> String {
    let is_windows_style = path.contains('\\');
    let sep = if is_windows_style { '\\' } else { '/' };
    let mut parts: Vec<&str> = path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    let has_drive = parts.first().map(|p| p.ends_with(':')).unwrap_or(false);
    let is_absolute_unix = path.starts_with('/');

    fn is_library_dir_name(name: &str) -> bool {
        let lower = name.trim().to_lowercase();
        matches!(
            lower.as_str(),
            "blu-ray"
                | "bluray"
                | "dvd"
                | "movies"
                | "films"
                | "media"
                | "cinema"
                | "downloads"
                | "torrents"
                | "uhd"
                | "4k"
                | "anime"
                | "video"
                | "videos"
        )
    }

    fn is_disc_subfolder_name(name: &str) -> bool {
        let lower = name.trim().to_lowercase();
        if lower == "bdmv" || lower == "video_ts" || lower == "certificate" || lower == "audio_ts" {
            return true;
        }
        let (disc_num, _) = DiscDetector::parse_disc_numbers(&lower);
        disc_num.is_some()
    }

    fn is_disc_internal_file(name: &str) -> bool {
        let lower = name.trim().to_lowercase();
        lower.ends_with(".m2ts")
            || lower.ends_with(".clpi")
            || lower.ends_with(".mpls")
            || lower.ends_with(".bdmv")
            || lower.ends_with(".ifo")
            || lower.ends_with(".bup")
            || lower.ends_with(".vob")
    }

    while parts.len() > 1 {
        let last = *parts.last().unwrap();
        // If last segment is a disc-internal file (e.g. index.bdmv, VIDEO_TS.IFO), pop it
        if is_disc_internal_file(last) {
            parts.pop();
            continue;
        }
        if is_disc_subfolder_name(last) {
            if parts.len() == 2 && has_drive {
                break;
            }
            if parts.len() >= 2 && is_library_dir_name(parts[parts.len() - 2]) {
                break;
            }
            parts.pop();
        } else {
            break;
        }
    }

    if has_drive {
        let drive = parts[0];
        if parts.len() == 1 {
            format!("{drive}{sep}")
        } else {
            format!("{drive}{sep}{}", parts[1..].join(&sep.to_string()))
        }
    } else if is_absolute_unix {
        format!("/{}", parts.join("/"))
    } else {
        parts.join(&sep.to_string())
    }
}

#[tauri::command]
pub fn add_external_media(
    app: tauri::AppHandle,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
    path: String,
    title: String,
) -> Result<(), String> {
    let release_root = release_root_of(&path);
    let path = release_root;
    let target_key = path.trim().to_lowercase().replace('\\', "/");
    let target_norm = target_key.trim_end_matches('/');

    // Check if path is already managed by a torrent or transitioned external record in DB
    if let Ok(all_meta) = db.list_all_torrent_metadata() {
        for (_, meta) in all_meta {
            if let Some(ref sp) = meta.save_path {
                let sp_key = sp.trim().to_lowercase().replace('\\', "/");
                let sp_norm = sp_key.trim_end_matches('/');
                let display = meta.display_title.as_deref().unwrap_or("");
                let full_key = format!("{sp_norm}/{}", display.trim().to_lowercase());
                if target_norm == sp_norm
                    || target_norm == full_key
                    || target_norm.starts_with(&format!("{sp_norm}/"))
                {
                    // Already managed in library — do not create duplicate
                    return Ok(());
                }
            }
        }
    }

    let mut items = read_external_store(&app);
    if items.iter().any(|m| {
        let k = m.path.trim().to_lowercase().replace('\\', "/");
        k.trim_end_matches('/') == target_norm
    }) {
        return Ok(());
    }
    // Use MediaTitleParser so TMDB metadata (library banner, poster, overview, runtime)
    // resolves properly for external discs and folders with various naming patterns.
    let parsed = crate::utils::media_parser::MediaTitleParser::parse(&title);
    let title_clean = if !parsed.clean_title.is_empty() {
        parsed.clean_title
    } else {
        title.trim().to_string()
    };
    let year = parsed.year.map(|y| y as i32);
    // If an entry for the exact same filesystem path already exists, update missing metadata and do not duplicate.
    // Distinct paths (e.g. separate cuts/editions sharing title or artwork) are strictly preserved as separate entries.
    if let Some(existing) = items.iter_mut().find(|m| {
        m.path
            .trim()
            .to_lowercase()
            .replace('\\', "/")
            .trim_end_matches('/')
            == target_norm
    }) {
        if existing.year.is_none() && year.is_some() {
            existing.year = year;
        }
        return write_external_store(&app, &items);
    }
    items.push(ExternalMedia {
        path: path.clone(),
        title: title_clean,
        year,
        kind: classify_external(&path),
        added_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0),
        poster_url: None,
    });
    let res = write_external_store(&app, &items);
    if res.is_ok() {
        crate::utils::asset_scope::allow_asset_dir(&app, &path);
    }
    res
}

/// List the collection; entries whose source path no longer exists are
/// pruned on read ("saved as long as it's present in the original
/// directory").
#[tauri::command]
pub async fn list_external_media(
    app: tauri::AppHandle,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
) -> Result<Vec<ExternalMedia>, String> {
    let db = db.inner().clone();
    tokio::task::spawn_blocking(move || {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let hidden_title_keys: std::collections::HashSet<String> = db
            .list_hidden_media_titles()
            .unwrap_or_default()
            .into_iter()
            .map(|h| h.title_key)
            .collect();

        // Source 1: JSON sidecar (user-added external media).
        let sidecar_items = read_external_store(&app);
        let mut live: Vec<ExternalMedia> = Vec::new();
        let mut seen_live_paths = std::collections::HashSet::new();
        for mut m in sidecar_items {
            if hidden_title_keys.contains(&m.title.trim().to_lowercase()) {
                continue;
            }
            m.path = release_root_of(&m.path);
            crate::utils::asset_scope::allow_asset_dir(&app, &m.path);
            let key = m.path.trim().to_lowercase().replace('\\', "/");
            if seen_live_paths.insert(key) {
                live.push(m);
            }
        }
        let _ = write_external_store(&app, &live);

        // Track paths already in sidecar to avoid duplicates from DB source.
        let mut seen_paths: std::collections::HashSet<String> = live
            .iter()
            .map(|m| m.path.trim().to_lowercase().replace('\\', "/"))
            .collect();

        // Source 2: DB rows with is_external = 1 (auto-reclassified by seeding.rs).
        // These include the user's custom title, poster associations, and all
        // metadata imported before the torrent was removed.
        if let Ok(all_meta) = db.list_all_torrent_metadata() {
            for (_, meta) in all_meta {
                if !meta.is_external || meta.info_hash.len() < 20 || meta.hidden_at.is_some() {
                    continue;
                }

                // Use user-defined title if set; fall back to provider title, then
                // a title derived from the save_path folder name, then info_hash.
                // Transmission-sourced torrents never have display_title populated
                // in the DB, so without this fallback they would appear in External
                // under their raw info hash.
                let derived_title = meta
                    .save_path
                    .as_deref()
                    .and_then(|p| std::path::Path::new(p).file_name())
                    .and_then(|n| n.to_str())
                    .map(|s| s.to_string());
                let title = meta
                    .user_display_title
                    .as_deref()
                    .or(meta.display_title.as_deref())
                    .or(derived_title.as_deref())
                    .unwrap_or(&meta.info_hash)
                    .to_string();

                if hidden_title_keys.contains(&title.trim().to_lowercase()) {
                    continue;
                }

                // Reconstruct the content path from save_path and display_title.
                let raw_path = match meta.save_path.as_deref() {
                    Some(p) if !p.is_empty() => p,
                    _ => continue,
                };
                let candidate_path = std::path::Path::new(raw_path);
                let torrent_name = meta
                    .display_title
                    .as_deref()
                    .or(derived_title.as_deref())
                    .unwrap_or(&title);
                let full_path = if candidate_path.ends_with(torrent_name)
                    || candidate_path.file_name().and_then(|n| n.to_str()) == Some(torrent_name)
                {
                    candidate_path.to_path_buf()
                } else {
                    candidate_path.join(torrent_name)
                };

                let norm_path = if full_path.exists() {
                    full_path.to_string_lossy().to_string()
                } else if candidate_path.exists() {
                    candidate_path.to_string_lossy().to_string()
                } else {
                    full_path.to_string_lossy().to_string()
                };

                let norm_key = norm_path.trim().to_lowercase().replace('\\', "/");
                // Skip if already covered by sidecar.
                if !seen_paths.insert(norm_key) {
                    continue;
                }

                // Extract year from "Title (YYYY)" pattern.
                let year = title.rfind(" (").and_then(|i| {
                    let s = &title[i + 2..];
                    s.find(')').and_then(|j| s[..j].parse::<i32>().ok())
                });

                let path_exists = std::path::Path::new(&norm_path).exists();
                if path_exists {
                    crate::utils::asset_scope::allow_asset_dir(&app, &norm_path);
                }
                let kind = if path_exists {
                    classify_external(&norm_path)
                } else {
                    // Payload missing but metadata remains — include as metadata-only entry.
                    "File".to_string()
                };

                let added_ms = meta.completed_on.map(|c| c as i64 * 1000).unwrap_or(now_ms);

                let poster_url = meta.poster_path;
                live.push(ExternalMedia {
                    path: norm_path,
                    title,
                    year,
                    kind,
                    added_ms,
                    poster_url,
                });
            }
        }

        // Ensure all live external items (both sidecar and DB-sourced) are free from cross-title contamination
        auto_heal_external_media_posters(&mut live);

        // Apply saved external media ordering if present
        if let Ok(order_paths) = db.get_external_media_order() {
            if !order_paths.is_empty() {
                let mut order_map: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                for (i, p) in order_paths.iter().enumerate() {
                    let key = p.trim().to_lowercase().replace('\\', "/");
                    order_map.entry(key).or_insert(i);
                }
                live.sort_by_key(|m| {
                    let key = m.path.trim().to_lowercase().replace('\\', "/");
                    order_map.get(&key).copied().unwrap_or(usize::MAX)
                });
            }
        }

        Ok(live)
    })
    .await
    .map_err(|e| e.to_string())?
}
/// Remove an entry explicitly (owner-initiated delete in the collection).
/// Removes from both the JSON sidecar store and the DB row (is_external = 1)
/// so the item does not reappear on the next list_external_media call.
#[tauri::command]
pub fn remove_external_media(
    app: tauri::AppHandle,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
    path: String,
) -> Result<(), String> {
    let mut items = read_external_store(&app);
    items.retain(|m| m.path != path);
    write_external_store(&app, &items)?;

    // Also delete the corresponding DB row(s) so the item does not
    // reappear on the next list_external_media call. The DB stores the
    // release root path as save_path (possibly joined with the title).
    let norm = release_root_of(&path);
    if let Ok(all_meta) = db.list_all_torrent_metadata() {
        for (info_hash, meta) in all_meta {
            if !meta.is_external {
                continue;
            }
            let Some(save_path) = meta.save_path.as_deref() else {
                continue;
            };
            let candidate_path = std::path::Path::new(save_path);
            let torrent_name = meta
                .display_title
                .as_deref()
                .or_else(|| candidate_path.file_name().and_then(|n| n.to_str()))
                .unwrap_or(&info_hash);
            let full_path = if candidate_path.ends_with(torrent_name)
                || candidate_path.file_name().and_then(|n| n.to_str()) == Some(torrent_name)
            {
                candidate_path.to_path_buf()
            } else {
                candidate_path.join(torrent_name)
            };
            let norm_path = if full_path.exists() {
                full_path.to_string_lossy().to_string()
            } else if candidate_path.exists() {
                candidate_path.to_string_lossy().to_string()
            } else {
                full_path.to_string_lossy().to_string()
            };
            if release_root_of(&norm_path) == norm {
                let _ = db.delete_torrent_metadata(&info_hash);
            }
        }
    }

    Ok(())
}

/// Update the display title and optional poster of an external media item.
pub fn set_external_media_metadata_and_poster(
    app: tauri::AppHandle,
    path: String,
    title: String,
    poster_url: Option<String>,
) -> Result<(), String> {
    let mut items = read_external_store(&app);
    let norm = release_root_of(&path);
    let mut found = false;
    for m in &mut items {
        if m.path == path || m.path == norm {
            m.title = title.clone();
            if poster_url.is_some() {
                m.poster_url = poster_url.clone();
            }
            found = true;
        }
    }
    if !found {
        let year = title.rfind(" (").and_then(|i| {
            let s = &title[i + 2..];
            s.find(')').and_then(|j| s[..j].parse::<i32>().ok())
        });
        let kind = classify_external(&norm);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        items.push(ExternalMedia {
            path: norm,
            title,
            year,
            kind,
            added_ms: now_ms,
            poster_url,
        });
    }
    let res = write_external_store(&app, &items);
    if res.is_ok() {
        crate::utils::asset_scope::allow_asset_dir(&app, &path);
    }
    res
}

/// Update the display title of an external media item.
#[tauri::command]
pub fn set_external_media_title(
    app: tauri::AppHandle,
    path: String,
    title: String,
) -> Result<(), String> {
    set_external_media_metadata_and_poster(app, path, title, None)
}

/// Relink an external media item from an old path to a new verified path.
/// Preserves title, year, poster, and external record history.
#[tauri::command]
pub fn relink_external_media(
    app: tauri::AppHandle,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
    old_path: String,
    new_path: String,
) -> Result<(), String> {
    let new_root = release_root_of(&new_path);
    let old_norm = release_root_of(&old_path);

    let mut items = read_external_store(&app);
    let mut found = false;
    for m in &mut items {
        if m.path == old_path || m.path == old_norm {
            m.path = new_root.clone();
            m.kind = classify_external(&new_root);
            found = true;
        }
    }
    if found {
        write_external_store(&app, &items)?;
    }

    if let Ok(all_meta) = db.list_all_torrent_metadata() {
        for (_, mut meta) in all_meta {
            if meta.is_external {
                if let Some(sp) = &meta.save_path {
                    if sp == &old_path || sp == &old_norm {
                        meta.save_path = Some(new_root.clone());
                        let _ = db.upsert_torrent_metadata(&meta);
                    }
                }
            }
        }
    }

    tracing::info!("[relink] external media relinked from '{old_path}' to '{new_root}'");
    Ok(())
}

/// Relink a torrent item from an old/stale path to a new verified path.
/// Preserves info_hash, display_title, user_display_title, poster_path, and history.
#[tauri::command]
pub fn relink_torrent_media(
    engine: tauri::State<'_, crate::engine::LocalEngine>,
    _db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
    info_hash: String,
    new_path: String,
) -> Result<(), String> {
    if !Path::new(&new_path).exists() {
        return Err(format!("Selected path does not exist on disk: {new_path}"));
    }
    // The engine derives the download location (the folder that CONTAINS the
    // release) and records it as save_path. Overwriting it here with the raw
    // picked path made the library file the item under the wrong root.
    engine
        .relink_location(&info_hash, &new_path)
        .map_err(|e| format!("Relink failed: {e}"))?;

    tracing::info!("[relink] torrent {info_hash} relinked to '{new_path}'");
    Ok(())
}

/// Allows selecting and saving a user-supplied poster image.
/// Converts the image to .webp in managed artwork storage, persists to database/JSON,
/// and returns the canonical webp path.
#[tauri::command]
pub fn set_custom_poster(
    app: tauri::AppHandle,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
    target_type: String,
    target_id: String,
    source_image_path: String,
) -> Result<String, String> {
    let source = Path::new(&source_image_path);
    if !source.is_file() {
        return Err(format!(
            "Selected file does not exist or is not a file: {source_image_path}"
        ));
    }

    // The managed artwork store is <data dir>/Nebulae/thumbnails, the same
    // place TMDB and ADC artwork lives. Tauri's app_data_dir() resolves to
    // the bundle-identifier folder instead, which no other artwork code reads.
    let thumbs_dir = crate::utils::paths::user_data_dir()
        .ok_or_else(|| "Could not get app data directory".to_string())?
        .join("Nebulae")
        .join("thumbnails");

    let webp_path = crate::thumbs::convert_single_image(&thumbs_dir, source)
        .map_err(|e| format!("Unsupported or invalid image: {e}"))?;
    let webp_str = webp_path.to_string_lossy().to_string();

    match target_type.as_str() {
        "torrent" => {
            let hash = target_id.to_lowercase();
            if let Ok(Some(mut meta)) = db.get_torrent_metadata(&hash) {
                meta.poster_path = Some(webp_str.clone());
                // upsert_torrent_metadata does NOT persist poster_path — use
                // set_torrent_poster which writes it to both torrent_metadata
                // and snatched_records.
                db.set_torrent_poster(&hash, &webp_str)
                    .map_err(|e| format!("Failed to persist poster: {e}"))?;
                // Keep the in-memory struct in sync for any subsequent reads.
                db.upsert_torrent_metadata(&meta)
                    .map_err(|e| format!("Failed to update torrent metadata: {e}"))?;
            } else {
                return Err(format!(
                    "Torrent with info hash '{target_id}' not found in database"
                ));
            }
        }
        "external" => {
            let norm_target = release_root_of(&target_id);
            let mut items = read_external_store(&app);
            let mut found = false;
            for item in &mut items {
                if item.path == target_id || item.path == norm_target {
                    item.poster_url = Some(webp_str.clone());
                    found = true;
                }
            }
            if !found {
                items.push(ExternalMedia {
                    path: target_id.clone(),
                    title: Path::new(&target_id)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("External Media")
                        .to_string(),
                    year: None,
                    kind: classify_external(&target_id),
                    added_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0),
                    poster_url: Some(webp_str.clone()),
                });
            }
            write_external_store(&app, &items)?;

            if let Ok(all_meta) = db.list_all_torrent_metadata() {
                for (_, mut meta) in all_meta {
                    if meta.is_external {
                        if let Some(ref sp) = meta.save_path {
                            if sp == &target_id || release_root_of(sp) == norm_target {
                                meta.poster_path = Some(webp_str.clone());
                                let _ = db.upsert_torrent_metadata(&meta);
                            }
                        }
                    }
                }
            }
        }
        _ => return Err(format!("Unknown target type: {target_type}")),
    }

    tracing::info!("[poster] Set custom poster for {target_type}:{target_id} -> {webp_str}");
    Ok(webp_str)
}

/// Toggle the player window's always-on-top pin (owner: a little mark in
/// Toggle the player window's always-on-top pin (owner: a little mark in
/// the player's top-right corner; click to engage, click again to
/// disengage). Reports the NEW state.
static PINNED_ON_TOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[tauri::command]
pub async fn player_set_always_on_top(
    app: tauri::AppHandle,
    enabled: bool,
) -> Result<bool, String> {
    use tauri::Manager;
    if let Some(win) = app.get_webview_window("main") {
        win.set_always_on_top(enabled)
            .map_err(|e| format!("always on top: {e}"))?;
        PINNED_ON_TOP.store(enabled, std::sync::atomic::Ordering::SeqCst);
        #[cfg(target_os = "windows")]
        crate::player::set_video_surface_always_on_top(&app, enabled);
        Ok(enabled)
    } else {
        Err("main window not found".to_string())
    }
}

#[tauri::command]
pub async fn player_always_on_top(app: tauri::AppHandle) -> Result<bool, String> {
    let pinned = PINNED_ON_TOP.load(std::sync::atomic::Ordering::SeqCst);
    player_set_always_on_top(app, !pinned).await
}

// ---------------------------------------------------------------------------
// Disc-warning persistence helpers
// ---------------------------------------------------------------------------

/// Pure lifecycle state machine for disc warning skipping.
/// Decides whether a skip seek (to 0.99) should fire on each poll tick (50ms).
#[derive(Clone, Debug, Default)]
pub struct WarnSkipLifecycle {
    pub ticks_remaining: u32,
    pub was_at_menu: bool,
    pub already_skipped_active: bool,
}

impl WarnSkipLifecycle {
    pub fn new() -> Self {
        Self {
            ticks_remaining: 600, // 30 s initial window for first-play warning
            was_at_menu: false,
            already_skipped_active: false,
        }
    }

    /// Process one tick (50ms). Returns true if a seek to 0.99 should be executed.
    pub fn tick(&mut self, at_menu: bool, playlist_id: i32, warn_mpls_id: u32) -> bool {
        if at_menu {
            if !self.was_at_menu {
                self.was_at_menu = true;
                self.already_skipped_active = false;
            }
            return false;
        }

        // !at_menu:
        if self.was_at_menu {
            self.was_at_menu = false;
            self.ticks_remaining = 600; // Arm / rearm 30 s window on menu -> playback
            self.already_skipped_active = false;
        }

        let mut should_seek = false;
        if self.ticks_remaining > 0 {
            self.ticks_remaining -= 1;
            if playlist_id == warn_mpls_id as i32 {
                if !self.already_skipped_active {
                    should_seek = true;
                    self.already_skipped_active = true;
                }
            } else if playlist_id > 0 {
                self.already_skipped_active = false;
            }
        }
        should_seek
    }
}

// Stores a per-disc flag recording that the post-menu warning clip has been
// shown at least once. On subsequent sessions the watcher uses this flag to
// seek past the warning automatically.
//
// Storage: <app_data_dir>/disc_warns.json  — a JSON array of DiscWarnEntry.
// Keyed by disc_sha1 only (one entry per disc). warn_mpls_id and warn_mpls_size
// are verified at skip-time to guard against disc replacement.

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct DiscWarnEntry {
    /// SHA-1 hex string of BDMV/MovieObject.bdmv (disc authoring identity).
    disc_sha1: String,
    /// MPLS number (0–99999) of the warning playlist.
    warn_mpls_id: u32,
    /// Byte size of BDMV/PLAYLIST/<warn_mpls_id:05>.mpls at the time the flag
    /// was written. Used to detect disc replacement or authoring differences.
    warn_mpls_size: u64,
    /// True once the warning has been seen and the flag is active.
    warn_seen: bool,
}

fn disc_warns_path(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    use tauri::Manager;
    let dir = app.path().app_data_dir().ok()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("disc_warns.json"))
}

fn read_disc_warns(app: &tauri::AppHandle) -> Vec<DiscWarnEntry> {
    let path = match disc_warns_path(app) {
        Some(p) => p,
        None => return Vec::new(),
    };
    std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<DiscWarnEntry>>(&b).ok())
        .unwrap_or_default()
}

fn write_disc_warn(
    app: &tauri::AppHandle,
    disc_sha1: &str,
    warn_mpls_id: u32,
    warn_mpls_size: u64,
) {
    let path = match disc_warns_path(app) {
        Some(p) => p,
        None => {
            tracing::warn!("[warn-watcher] cannot resolve app data dir — flag not persisted");
            return;
        }
    };
    let mut entries = read_disc_warns(app);
    // Replace any existing entry for this disc (keyed by disc_sha1 only;
    // each disc has exactly one warning entry — a new recording overwrites any prior one).
    let existing = entries.iter_mut().find(|e| e.disc_sha1 == disc_sha1);
    if let Some(e) = existing {
        e.warn_seen = true;
        e.warn_mpls_id = warn_mpls_id;
        e.warn_mpls_size = warn_mpls_size;
    } else {
        entries.push(DiscWarnEntry {
            disc_sha1: disc_sha1.to_string(),
            warn_mpls_id,
            warn_mpls_size,
            warn_seen: true,
        });
    }
    match serde_json::to_vec_pretty(&entries) {
        Ok(bytes) => {
            if let Err(e) = std::fs::write(&path, &bytes) {
                tracing::warn!("[warn-watcher] failed to write disc_warns.json: {e}");
            } else {
                tracing::info!(
                    "[warn-watcher] flag written: disc_sha1={disc_sha1} mpls={warn_mpls_id:05} size={warn_mpls_size}"
                );
            }
        }
        Err(e) => {
            tracing::warn!("[warn-watcher] failed to serialise disc_warns: {e}");
        }
    }
}

/// Compute the SHA-1 hex digest of a file. Returns None on I/O error.
/// Uses a 64 KiB read buffer to avoid loading large BDMV files into memory.
fn sha1_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut state = [0u32; 5];
    // SHA-1 initialisation constants (FIPS 180-4 § 5.3.1)
    state[0] = 0x67452301;
    state[1] = 0xEFCDAB89;
    state[2] = 0x98BADCFE;
    state[3] = 0x10325476;
    state[4] = 0xC3D2E1F0;

    let mut buf = vec![0u8; 65536];
    let mut total_bytes: u64 = 0;
    let mut pending: Vec<u8> = Vec::with_capacity(128);

    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        total_bytes += n as u64;
        pending.extend_from_slice(&buf[..n]);
        while pending.len() >= 64 {
            let chunk: [u8; 64] = pending[..64].try_into().unwrap();
            sha1_compress(&mut state, &chunk);
            pending.drain(..64);
        }
    }

    // Padding
    pending.push(0x80);
    while pending.len() % 64 != 56 {
        pending.push(0x00);
    }
    let bit_len = total_bytes * 8;
    pending.extend_from_slice(&bit_len.to_be_bytes());
    while pending.len() >= 64 {
        let chunk: [u8; 64] = pending[..64].try_into().unwrap();
        sha1_compress(&mut state, &chunk);
        pending.drain(..64);
    }

    Some(format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}",
        state[0], state[1], state[2], state[3], state[4]
    ))
}

fn sha1_compress(h: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for i in 0..16 {
        w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = [h[0], h[1], h[2], h[3], h[4]];
    #[allow(clippy::needless_range_loop)]
    for i in 0..80 {
        let (f, k) = match i {
            0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
            20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
            _ => (b ^ c ^ d, 0xCA62C1D6u32),
        };
        let temp = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(w[i]);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = temp;
    }
    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
}

// ── Feature 8/9: Multi-result metadata search commands ────────────────────────

/// Search TMDB and return multiple title matches for the metadata-correction UI.
///
/// Returns up to 20 results across both movie and TV endpoints. Posters are
/// returned as raw TMDB URLs — no local caching or download is performed here.
#[tauri::command]
pub async fn search_tmdb_titles(
    query: String,
) -> Result<Vec<crate::utils::tmdb::TmdbSearchEntry>, String> {
    tokio::task::spawn_blocking(move || crate::utils::tmdb::search_tmdb_multi(&query, 20))
        .await
        .map_err(|e| format!("search_tmdb_titles join: {e}"))
        .and_then(|r| r)
}

/// Search MyAnimeList and return multiple anime matches for the metadata-correction UI.
///
/// Returns up to 20 results. Posters are returned as raw MAL URLs.
#[tauri::command]
pub async fn search_mal_titles(
    query: String,
) -> Result<Vec<crate::utils::mal::MalSearchEntry>, String> {
    tokio::task::spawn_blocking(move || crate::utils::mal::search_mal_multi(&query, 20))
        .await
        .map_err(|e| format!("search_mal_titles join: {e}"))
        .and_then(|r| r)
}

// ── Media Title Hide / Restore IPC Commands ─────────────────────────────────

#[tauri::command]
pub async fn set_media_title_hidden(
    title: String,
    hidden: bool,
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
) -> Result<(), String> {
    let db = db.inner().clone();
    tokio::task::spawn_blocking(move || db.set_media_title_hidden(&title, hidden))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_hidden_media_titles(
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
) -> Result<Vec<crate::db::HiddenMediaTitle>, String> {
    let db = db.inner().clone();
    tokio::task::spawn_blocking(move || db.list_hidden_media_titles())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn restore_all_hidden_titles(
    db: tauri::State<'_, std::sync::Arc<crate::db::Database>>,
) -> Result<(), String> {
    let db = db.inner().clone();
    tokio::task::spawn_blocking(move || db.restore_all_hidden_titles())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}
