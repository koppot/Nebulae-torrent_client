use crate::db::Database;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tauri::State;

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct UserSettings {
    // 1. Behavior / General
    pub language: String,
    pub theme: String,
    pub start_on_boot: bool,
    pub start_minimized: bool,
    pub minimize_to_tray: bool,
    pub close_to_tray: bool,
    pub notify_on_download_finished: bool,
    pub notify_on_torrent_added: bool,
    pub notify_on_inbox_message: bool,
    pub notify_inbox_previews: bool,
    pub inhibit_sleep_when_active: bool,
    pub confirm_torrent_deletion: bool,
    pub confirm_exit_when_active: bool,
    pub save_log_to_disk: bool,
    pub max_log_size_mib: u32,
    pub auto_update_enabled: bool,

    // Splash Community Branding
    pub enable_splash: bool,
    pub splash_message: String,
    pub splash_url: String,

    // 2. Downloads
    pub download_directory: String,
    pub recent_download_directories: Vec<String>,
    pub temp_incomplete_directory: String,
    pub use_temp_incomplete_dir: bool,
    pub copy_torrent_files_to: String,
    pub copy_finished_torrents_to: String,
    pub watched_folder_directory: String,
    pub auto_management_mode: bool,
    pub do_not_start_automatically: bool,
    pub show_torrent_content_dialog: bool,
    pub append_neb_extension: bool,
    pub preallocate_disk_space: bool,
    pub run_external_program_on_finished: bool,
    pub external_program_command: String,

    // 3. Connection
    pub peer_connection_protocol: String,
    pub listening_port: u16,
    pub randomize_port_on_startup: bool,
    pub enable_upnp: bool,
    pub max_global_connections: u32,
    pub max_connections_per_torrent: u32,
    pub max_global_upload_slots: u32,
    pub max_upload_slots_per_torrent: u32,
    pub proxy_type: String,
    pub proxy_host: String,
    pub proxy_port: u16,
    pub proxy_auth_enabled: bool,
    pub proxy_username: String,
    pub proxy_password: String,
    pub proxy_peer_connections: bool,
    pub proxy_torrents: bool,
    pub proxy_rss: bool,
    pub proxy_disable_unsupported: bool,
    pub ip_filtering_enabled: bool,
    pub ip_filter_path: String,
    pub ip_filter_apply_to_trackers: bool,

    // 4. Speed
    pub max_download_speed_kib: u32,
    pub max_upload_speed_kib: u32,
    pub alt_download_speed_kib: u32,
    pub alt_upload_speed_kib: u32,
    pub alt_rate_limits_enabled: bool,
    pub alt_schedule_enabled: bool,
    pub alt_schedule_from_time: String,
    pub alt_schedule_to_time: String,
    pub alt_schedule_days: String,
    pub rate_limit_utp: bool,
    pub rate_limit_overhead: bool,
    pub rate_limit_lan_peers: bool,

    // 5. BitTorrent
    pub enable_dht: bool,
    pub enable_pex: bool,
    pub enable_lsd: bool,
    pub encryption_mode: String,
    pub anonymous_mode: bool,
    pub max_active_downloads: u32,
    pub max_active_uploads: u32,
    pub max_active_torrents: u32,
    pub ignore_slow_torrents_in_queue: bool,
    pub slow_torrent_dl_threshold_kib: u32,
    pub slow_torrent_ul_threshold_kib: u32,
    pub max_ratio_limit: f32,
    pub max_seeding_time_minutes: i32,
    pub seeding_limit_action: String,
    pub default_trackers_list: String,

    // 6. RSS
    pub rss_auto_refresh_enabled: bool,
    pub rss_refresh_interval_minutes: u32,
    pub rss_max_articles_per_feed: u32,
    pub rss_auto_downloader_enabled: bool,

    // 7. Web UI
    pub webui_enabled: bool,
    pub webui_address: String,
    pub webui_port: u16,
    pub webui_username: String,
    pub webui_password: String,
    pub webui_https_enabled: bool,
    pub webui_cert_path: String,
    pub webui_key_path: String,
    pub webui_bypass_localhost: bool,

    // 8. Advanced
    pub network_interface_binding: String,
    pub optional_ip_address_binding: String,
    pub disk_cache_size_mib: i32,
    pub disk_cache_ttl_seconds: u32,
    pub async_io_threads: u32,
    pub file_pool_size: u32,
    pub stop_tracker_timeout_seconds: u32,
    pub outgoing_ports_min: u16,
    pub outgoing_ports_max: u16,
    pub coalesce_reads_writes: bool,
    pub embedded_tracker_enabled: bool,
    pub embedded_tracker_port: u16,

    // 9. rTorrent Server (Nebulae Server bridge) — applies on app restart
    pub rtorrent_server_enabled: bool,
    pub rtorrent_server_url: String,
    pub rtorrent_server_token: String,

    // 10. Engine Selection ("transmission" | "librqbit")
    pub engine: String,

    // 11. Internal bookkeeping
    /// Version of Nebulae that last persisted these settings. When a new
    /// install takes over, settings are re-persisted with the new version
    /// and any newly applied defaults.
    pub app_version: Option<String>,

    // 12. Racing Mode & Super Seeding global presets
    /// When enabled, Transmission is configured with aggressive peer limits,
    /// 256 MiB disk cache, 14 unchoke slots, 2-minute queue stall threshold,
    /// and actively downloading torrents receive high bandwidth priority.
    #[serde(default)]
    pub racing_mode_enabled: bool,
    /// Stored preference for superseeding (initial seeding). The inspected
    /// adapter does not perform an engine operation for superseeding, so this
    /// value has no effect on seeding torrents. It is kept as saved so
    /// settings stay intact; real support is tracked separately (ASI-13).
    #[serde(default)]
    pub super_seeding_enabled: bool,
    /// When true, every newly added download (files, magnets, and adds that
    /// start paused) automatically receives the per-torrent Racing Mode
    /// preset (peer limit 150, high bandwidth priority) even when the global
    /// racing_mode_enabled preset is off. Defaults to true so the feature is
    /// on out of the box; an explicit false is preserved on existing
    /// installs. Toggling this setting never rewrites torrents that already
    /// exist, and an explicit per-torrent racing choice (persisted in the
    /// metadata DB) always wins over both globals.
    #[serde(default = "default_true")]
    pub auto_racing_new_downloads: bool,

    // 13. Engine Identification
    /// Selected engine identity profile: "transmission" (default) | "nebulae" | "custom"
    #[serde(default = "default_engine_identity_profile")]
    pub engine_identity_profile: String,
    /// Custom User-Agent string (used when engine_identity_profile == "custom")
    #[serde(default)]
    pub custom_user_agent: String,
    /// Custom Peer ID prefix (8 chars, e.g. "-NE0220-", used when profile == "custom")
    #[serde(default)]
    pub custom_peer_id_prefix: String,

    // 14. Media Mode (Optical Cinema)
    /// When enabled, the Media Center view is accessible. Defaults to true.
    #[serde(default = "default_true")]
    pub media_mode_enabled: bool,
    /// Indicates whether the user has explicitly answered the first-run
    /// Media Mode choice. When false, the prompt is presented on launch.
    #[serde(default)]
    pub media_mode_decision_made: bool,
    /// When true, non-playback displays are blacked out while player is in fullscreen.
    /// Defaults to true; explicit false is preserved.
    #[serde(default = "default_true")]
    pub blackout_other_displays_in_fullscreen: bool,
    // 14. Windows Taskbar Speed Overlay / macOS Menu Bar Speed Display
    /// When enabled, an upload/download transfer rate overlay band appears in the Windows taskbar or macOS menu bar.
    /// Defaults to false for new or unset configurations; explicit choices are preserved.
    #[serde(default)]
    pub show_taskbar_speed_overlay: bool,
}

fn default_true() -> bool {
    true
}

fn default_engine_identity_profile() -> String {
    "transmission".to_string()
}

impl Default for UserSettings {
    fn default() -> Self {
        let default_download = dirs::download_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .to_string_lossy()
            .to_string();

        Self {
            // 1. Behavior
            language: "en-US".to_string(),
            theme: "dark".to_string(),
            start_on_boot: false,
            start_minimized: false,
            minimize_to_tray: false,
            close_to_tray: true,
            notify_on_download_finished: true,
            notify_on_torrent_added: true,
            notify_on_inbox_message: true,
            notify_inbox_previews: false,
            inhibit_sleep_when_active: true,
            confirm_torrent_deletion: true,
            confirm_exit_when_active: true,
            save_log_to_disk: true,
            max_log_size_mib: 10,
            auto_update_enabled: true,
            enable_splash: true,
            splash_message: "Consider joining our community\nasiandvdclub.org".to_string(),
            splash_url: "https://asiandvdclub.org".to_string(),

            // 2. Downloads
            download_directory: default_download.clone(),
            recent_download_directories: vec![default_download],
            temp_incomplete_directory: "".to_string(),
            use_temp_incomplete_dir: false,
            copy_torrent_files_to: "".to_string(),
            copy_finished_torrents_to: "".to_string(),
            watched_folder_directory: "".to_string(),
            auto_management_mode: true,
            do_not_start_automatically: false,
            show_torrent_content_dialog: true,
            append_neb_extension: true,
            preallocate_disk_space: false,
            run_external_program_on_finished: false,
            external_program_command: "".to_string(),

            // 3. Connection
            peer_connection_protocol: "Both".to_string(),
            // Nebulae-specific default: avoids binding conflicts with a
            // standalone Transmission install (stock default 51413).
            listening_port: 41413,
            randomize_port_on_startup: false,
            enable_upnp: true,
            max_global_connections: 500,
            max_connections_per_torrent: 100,
            max_global_upload_slots: 8,
            max_upload_slots_per_torrent: 14,
            proxy_type: "None".to_string(),
            proxy_host: "".to_string(),
            proxy_port: 8080,
            proxy_auth_enabled: false,
            proxy_username: "".to_string(),
            proxy_password: "".to_string(),
            proxy_peer_connections: true,
            proxy_torrents: true,
            proxy_rss: true,
            proxy_disable_unsupported: false,
            ip_filtering_enabled: false,
            ip_filter_path: "".to_string(),
            ip_filter_apply_to_trackers: false,

            // 4. Speed
            max_download_speed_kib: 0,
            max_upload_speed_kib: 0,
            alt_download_speed_kib: 1024,
            alt_upload_speed_kib: 256,
            alt_rate_limits_enabled: false,
            alt_schedule_enabled: false,
            alt_schedule_from_time: "08:00".to_string(),
            alt_schedule_to_time: "20:00".to_string(),
            alt_schedule_days: "Every day".to_string(),
            rate_limit_utp: true,
            rate_limit_overhead: false,
            rate_limit_lan_peers: false,

            // 5. BitTorrent
            enable_dht: true,
            enable_pex: true,
            enable_lsd: true,
            encryption_mode: "Prefer".to_string(),
            anonymous_mode: false,
            max_active_downloads: 3,
            max_active_uploads: 3,
            max_active_torrents: 5,
            ignore_slow_torrents_in_queue: false,
            slow_torrent_dl_threshold_kib: 2,
            slow_torrent_ul_threshold_kib: 2,
            max_ratio_limit: -1.0,
            max_seeding_time_minutes: -1,
            seeding_limit_action: "Pause".to_string(),
            default_trackers_list: "".to_string(),

            // 6. RSS
            rss_auto_refresh_enabled: true,
            rss_refresh_interval_minutes: 30,
            rss_max_articles_per_feed: 50,
            rss_auto_downloader_enabled: false,

            // 7. Web UI
            webui_enabled: false,
            webui_address: "127.0.0.1".to_string(),
            webui_port: 8080,
            webui_username: "admin".to_string(),
            webui_password: "nebulae".to_string(),
            webui_https_enabled: false,
            webui_cert_path: "".to_string(),
            webui_key_path: "".to_string(),
            webui_bypass_localhost: true,

            // 8. Advanced
            network_interface_binding: "Any interface".to_string(),
            optional_ip_address_binding: "All IPv4 and IPv6 addresses".to_string(),
            disk_cache_size_mib: -1,
            disk_cache_ttl_seconds: 60,
            async_io_threads: 4,
            file_pool_size: 100,
            stop_tracker_timeout_seconds: 5,
            outgoing_ports_min: 0,
            outgoing_ports_max: 0,
            coalesce_reads_writes: true,
            embedded_tracker_enabled: false,
            embedded_tracker_port: 9000,

            // 9. rTorrent Server
            rtorrent_server_enabled: false,
            rtorrent_server_url: String::new(),
            rtorrent_server_token: String::new(),

            // 10. Engine Selection
            engine: "transmission".to_string(),

            // 11. Internal bookkeeping
            app_version: None,

            // 12. Racing Mode & Super Seeding global presets: false by default to prevent silent
            // activation on existing installs and keep upstream defaults.
            // auto_racing_new_downloads defaults to true (opt-out is explicit).
            racing_mode_enabled: false,
            super_seeding_enabled: false,
            auto_racing_new_downloads: true,

            // 13. Engine Identification
            engine_identity_profile: "transmission".to_string(),
            custom_user_agent: "".to_string(),
            custom_peer_id_prefix: "".to_string(),

            // 14. Media Mode
            media_mode_enabled: true,
            media_mode_decision_made: false,
            blackout_other_displays_in_fullscreen: true,
            // 14. Windows Taskbar Speed Overlay
            show_taskbar_speed_overlay: false,
        }
    }
}

/// Set once the stock-port migration has run (or the user has saved settings).
pub const LISTENING_PORT_STOCK_MIGRATED_KEY: &str = "listening_port_stock_migrated_v029";
/// Set when the user changed the incoming port in Settings. A user-chosen port
/// is never replaced by the automatic candidate search.
pub const LISTENING_PORT_USER_CHOSEN_KEY: &str = "listening_port_user_chosen";

/// Move a stored stock Transmission port (51413) to the Nebulae default
/// (41413) exactly once. After the flag is set, 51413 is an ordinary
/// user-chosen port. Returns true when the value was changed.
pub fn migrate_stock_listening_port_once(db: &Database, settings: &mut UserSettings) -> bool {
    if db
        .get_setting(LISTENING_PORT_STOCK_MIGRATED_KEY)
        .ok()
        .flatten()
        .is_some()
    {
        return false;
    }
    let _ = db.set_setting(LISTENING_PORT_STOCK_MIGRATED_KEY, "true");
    if settings.listening_port == 51413 {
        settings.listening_port = 41413;
        true
    } else {
        false
    }
}

/// Startup form of the migration: when the stored stock port is moved, the new
/// value is written back at once. The engine is started with the migrated value
/// in memory; leaving the stored settings on 51413 would make the daemon, the
/// connectivity doctor, the port test and the Settings screen disagree about
/// the port until some later save.
pub fn migrate_stock_listening_port_and_store(db: &Database, settings: &mut UserSettings) -> bool {
    if !migrate_stock_listening_port_once(db, settings) {
        return false;
    }
    if let Ok(json) = serde_json::to_string(settings) {
        let _ = db.set_setting("user_settings_json", &json);
    }
    true
}

/// After settings were saved: the user now owns the port (the stock-port
/// migration must not run again), and a changed port is remembered as
/// user-chosen and logged once with old, new and source.
pub fn record_listening_port_save(db: &Database, previous: u16, new: u16) {
    let _ = db.set_setting(LISTENING_PORT_STOCK_MIGRATED_KEY, "true");
    if new != previous {
        let _ = db.set_setting(LISTENING_PORT_USER_CHOSEN_KEY, "true");
        tracing::info!("[port] listening port changed {previous} -> {new} (source: settings)");
    }
}

/// The incoming port stored in the user settings: the single source every
/// reader (startup, connectivity doctor, port watch) uses. No mapping happens
/// here; the stock-port migration is applied at load time, once.
pub fn configured_listening_port(db: &Database) -> u16 {
    db.get_setting("user_settings_json")
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str::<UserSettings>(&s).ok())
        .map(|s| s.listening_port)
        .unwrap_or_else(|| UserSettings::default().listening_port)
}

pub fn listening_port_is_user_chosen(db: &Database) -> bool {
    db.get_setting(LISTENING_PORT_USER_CHOSEN_KEY)
        .ok()
        .flatten()
        .is_some()
}

pub fn load_user_settings_from_db(db: &Database) -> UserSettings {
    let mut settings = UserSettings::default();

    if let Ok(Some(val)) = db.get_setting("user_settings_json") {
        if let Ok(mut parsed) = serde_json::from_str::<UserSettings>(&val) {
            let mut migrated = false;
            if parsed.engine.trim() == "librqbit" {
                parsed.engine = "transmission".to_string();
                migrated = true;
            }
            // Migrate the stock Transmission default port to the Nebulae-
            // specific default so existing installs move off a port a
            // standalone Transmission client on the same machine may claim.
            // Once only: running it on every load discarded a user who chose
            // 51413 on purpose (ASI-40).
            if migrate_stock_listening_port_once(db, &mut parsed) {
                migrated = true;
            }

            // One-time migration for minimize_to_tray:
            // Prior to v0.2.8, minimize_to_tray defaulted to true, which caused
            // minimizing the window to remove the Windows taskbar icon.
            // If the user upgraded and hasn't explicitly set minimize_to_tray_migrated_v028,
            // migrate minimize_to_tray to false so the taskbar button is preserved.
            let migration_key = "minimize_to_tray_migrated_v028";
            let already_migrated = db.get_setting(migration_key).ok().flatten().is_some();
            if !already_migrated {
                if parsed.minimize_to_tray {
                    parsed.minimize_to_tray = false;
                    migrated = true;
                }
                let _ = db.set_setting(migration_key, "true");
            }

            // Persist the migration so every reader of the raw stored
            // settings (connectivity doctor, status bar) sees the same
            // values without each one re-deriving it.
            if migrated {
                if let Ok(json) = serde_json::to_string(&parsed) {
                    let _ = db.set_setting("user_settings_json", &json);
                }
            }
            settings = parsed;
        }
    }

    settings
}

#[tauri::command]
pub fn load_user_settings(db: State<Arc<Database>>) -> Result<UserSettings, String> {
    Ok(load_user_settings_from_db(&db))
}

/// Stores the settings after `os_step` (the autostart entry, which can fail on
/// the OS) succeeded. A save that reports an error makes the UI roll back, so
/// it must not leave the new incoming port stored and flagged as chosen.
fn store_settings_after(
    db: &Database,
    settings: &UserSettings,
    os_step: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let previous_port = configured_listening_port(db);
    let json = serde_json::to_string(settings)
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;
    os_step()?;
    db.set_setting("user_settings_json", &json)
        .map_err(|e| format!("Failed to save settings: {e}"))?;
    record_listening_port_save(db, previous_port, settings.listening_port);
    Ok(())
}

#[tauri::command]
pub fn save_user_settings(
    _app: tauri::AppHandle,
    mut settings: UserSettings,
    db: State<Arc<Database>>,
    engine: State<crate::engine::LocalEngine>,
) -> Result<Option<String>, String> {
    if settings.engine.trim() == "librqbit" {
        settings.engine = "transmission".to_string();
    }

    // Validate seeding_limit_action transition:
    // - Reject newly selecting Remove or RemoveAndFiles.
    // - Reject switching between Remove and RemoveAndFiles.
    // - Permit unrelated saves carrying the same unchanged legacy unsupported value.
    // - Permit changing a legacy unsupported value to Pause.
    let stored_action = db
        .get_setting("user_settings_json")
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
        .and_then(|v| {
            v.get("seeding_limit_action")
                .and_then(|a| a.as_str().map(String::from))
        });

    validate_seeding_limit_action_transition(
        stored_action.as_deref(),
        &settings.seeding_limit_action,
    )?;

    if settings.listening_port == 0 {
        return Err("The incoming port must be between 1 and 65535".to_string());
    }
    store_settings_after(&db, &settings, || {
        apply_autostart(settings.start_on_boot, settings.start_minimized)
    })?;

    // Mark minimize_to_tray as explicitly acknowledged/saved so future migrations do not override it
    let _ = db.set_setting("minimize_to_tray_migrated_v028", "true");

    // Grant runtime asset protocol access to the saved download directories
    // (never whole drive roots).
    crate::utils::asset_scope::allow_asset_dir(&_app, &settings.download_directory);
    for recent in &settings.recent_download_directories {
        crate::utils::asset_scope::allow_asset_dir(&_app, recent);
    }

    // Apply all session settings to the live engine immediately so the user
    // does not have to restart the daemon for changes to take effect.
    // The settings are stored, so a failure here does not fail the save (the next
    // start uses them); surface the warning back to the UI so the user sees it.
    let engine_warning = match engine.apply_global_settings(&settings) {
        Ok(()) => None,
        Err(e) => {
            tracing::warn!("[settings] saved, but the running engine did not take them: {e}");
            Some(format!(
                "Settings saved, but the running engine rejected some changes: {e}"
            ))
        }
    };

    #[cfg(target_os = "macos")]
    crate::player::embed_macos::update_blackout_state(&_app);

    #[cfg(target_os = "windows")]
    crate::taskbar_speed::set_taskbar_speed_enabled(&_app, settings.show_taskbar_speed_overlay);

    #[cfg(target_os = "macos")]
    crate::status_bar::set_speed_display_enabled(&_app, settings.show_taskbar_speed_overlay);

    Ok(engine_warning)
}

/// Make "Start Nebulae on OS startup" actually work (owner report: the
/// toggle did nothing — nothing consumed the flag).
/// - macOS: a LaunchAgent plist with RunAtLoad.
/// - Windows: the HKCU Run registry key (hidden console via `reg`).
/// - Linux: an XDG autostart .desktop entry.
///
/// `start_minimized` passes a `--minimized` flag the app honours at boot.
pub fn apply_autostart(enabled: bool, minimized: bool) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Cannot resolve the app executable: {e}"))?
        .to_string_lossy()
        .to_string();

    #[cfg(target_os = "macos")]
    {
        let dirs = dirs::home_dir().ok_or("no home dir")?;
        let dir = dirs.join("Library/LaunchAgents");
        std::fs::create_dir_all(&dir).map_err(|e| format!("LaunchAgents dir: {e}"))?;
        let plist = dir.join("com.asiandvdclub.nebulae.plist");
        if !enabled {
            let _ = std::fs::remove_file(&plist);
            return Ok(());
        }
        let minimized_arg = if minimized {
            "  <string>--minimized</string>\n"
        } else {
            ""
        };
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>com.asiandvdclub.nebulae</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>{exe}</string>{minimized_arg}  </array>\n  <key>RunAtLoad</key><true/>\n</dict>\n</plist>\n"
        );
        std::fs::write(&plist, xml).map_err(|e| format!("Write plist: {e}"))?;
        let _ = std::process::Command::new("launchctl")
            .args(["bootout", "gui/com.asiandvdclub.nebulae"])
            .output();
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let key = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run";
        if !enabled {
            let _ = std::process::Command::new("reg")
                .args(["delete", key, "/v", "Nebulae", "/f"])
                .creation_flags_hidden()
                .status();
            return Ok(());
        }
        let value = if minimized {
            format!("\"{exe}\" --minimized")
        } else {
            format!("\"{exe}\"")
        };
        let out = std::process::Command::new("reg")
            .args([
                "add", key, "/v", "Nebulae", "/t", "REG_SZ", "/d", &value, "/f",
            ])
            .creation_flags_hidden()
            .output()
            .map_err(|e| format!("reg add: {e}"))?;
        if !out.status.success() {
            return Err("Failed to write the Run registry key".into());
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let dirs = dirs::home_dir().ok_or("no home dir")?;
        let dir = dirs.join(".config/autostart");
        std::fs::create_dir_all(&dir).map_err(|e| format!("autostart dir: {e}"))?;
        let desktop = dir.join("nebulae.desktop");
        if !enabled {
            let _ = std::fs::remove_file(&desktop);
            return Ok(());
        }
        let minimized_env = if minimized { " --minimized" } else { "" };
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Nebulae\nExec={exe}{minimized_env}\nX-GNOME-Autostart-enabled=true\n"
        );
        std::fs::write(&desktop, content).map_err(|e| format!("Write desktop entry: {e}"))
    }
}

#[cfg(target_os = "windows")]
trait CreationFlagsHidden {
    fn creation_flags_hidden(&mut self) -> &mut Self;
}
#[cfg(target_os = "windows")]
impl CreationFlagsHidden for std::process::Command {
    fn creation_flags_hidden(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt;
        self.creation_flags(0x0800_0000)
    }
}

/// Active engine mode for this session, set once at startup and exposed to
/// the GUI so it can hide options the active engine cannot fulfill.
#[derive(Debug, Clone)]
pub struct EngineMode(pub String);

/// `"local"` (Transmission) or `"rtorrent_server"`.
#[tauri::command]
pub fn get_engine_mode(mode: State<EngineMode>) -> String {
    mode.0.clone()
}

/// Returns the host operating system platform: `"windows"`, `"macos"`, or `"linux"`.
/// Reliable backend-detected platform string for frontend UI branching without UA sniffing.
#[tauri::command]
pub fn get_app_platform() -> String {
    #[cfg(target_os = "windows")]
    {
        "windows".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "macos".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        "linux".to_string()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "unknown".to_string()
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ServerStatusResponse {
    pub name: String,
    pub version: String,
    pub engine: String,
    pub kill_switch_engaged: bool,
}

/// Probe a Nebulae Server instance from the settings screen. Returns the
/// server's status payload so the UI can show what it actually reached.
#[tauri::command]
pub fn test_rtorrent_server_connection(
    url: String,
    token: String,
) -> Result<ServerStatusResponse, String> {
    let base = url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("Server address is empty".to_string());
    }
    if !base.starts_with("http://") && !base.starts_with("https://") {
        return Err("Server address must start with http:// or https://".to_string());
    }
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let response = client
        .get(format!("{base}/api/v1/status"))
        .bearer_auth(token.trim())
        .send()
        .map_err(|e| format!("Connection failed: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err("Unauthorized: the API token does not match".to_string());
        }
        return Err(format!("Server returned HTTP {status}"));
    }
    response
        .json::<ServerStatusResponse>()
        .map_err(|e| format!("Unexpected server response: {e}"))
}

#[tauri::command]
pub fn get_engine_identity_info(
    db: State<Arc<Database>>,
    app: tauri::AppHandle,
    engine: State<crate::engine::LocalEngine>,
) -> Result<crate::engine::identity::EngineIdentityInfo, String> {
    use tauri::Manager;
    let settings = load_user_settings(db.clone())?;

    let app_version = crate::engine::identity::get_app_version();
    let nebulae_ua_res = crate::engine::identity::derive_nebulae_user_agent(app_version);
    let nebulae_prefix_res = crate::engine::identity::derive_nebulae_peer_id_prefix(app_version);

    let (nebulae_ua, nebulae_prefix, version_encoding_supported, version_encoding_limitation) =
        match (&nebulae_ua_res, &nebulae_prefix_res) {
            (Ok(ua), Ok(prefix)) => (ua.clone(), prefix.clone(), true, None),
            (Err(err), _) | (_, Err(err)) => (
                format!("Nebulae/{app_version}"),
                "-NE0000-".to_string(),
                false,
                Some(err.clone()),
            ),
        };

    // Obtain authoritative Transmission version from live daemon if running, or build-time pinned
    let tr_version = engine
        .engine_version()
        .unwrap_or_else(|| crate::engine::identity::get_bundled_transmission_version().to_string());
    let tr_ua = crate::engine::identity::derive_transmission_user_agent(&tr_version);
    let tr_prefix = crate::engine::identity::derive_transmission_peer_id_prefix(&tr_version);

    // Check daemon binary capabilities on disk
    let res_dir = app.path().resource_dir().ok();
    let daemon_path_res =
        crate::engine::transmission::find_transmission_daemon_binary(res_dir.as_deref());
    let (_daemon_found, supports_overrides) = match daemon_path_res {
        Ok(path) => (
            true,
            crate::engine::identity::check_daemon_identity_support(&path),
        ),
        Err(_) => (false, false),
    };

    let (configured_ua, configured_prefix) = match settings.engine_identity_profile.as_str() {
        "nebulae" => (nebulae_ua.clone(), nebulae_prefix.clone()),
        "custom" => (
            if settings.custom_user_agent.trim().is_empty() {
                nebulae_ua.clone()
            } else {
                settings.custom_user_agent.clone()
            },
            if settings.custom_peer_id_prefix.trim().is_empty() {
                nebulae_prefix.clone()
            } else {
                settings.custom_peer_id_prefix.clone()
            },
        ),
        _ => (tr_ua.clone(), tr_prefix.clone()),
    };

    // Report active identity from the running engine session's actual applied configuration
    let active_identity_info = db
        .get_setting("active_engine_identity")
        .ok()
        .flatten()
        .or_else(|| db.get_setting("spawned_engine_identity").ok().flatten())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());

    let (active_profile, active_ua, active_prefix, status_message) = if !supports_overrides {
        (
            "transmission".to_string(),
            tr_ua.clone(),
            tr_prefix.clone(),
            "Bundled transmission-daemon does not support runtime identity overrides. Upstream Transmission identity remains active.".to_string(),
        )
    } else if let Some(info) = active_identity_info {
        let p = info
            .get("profile")
            .and_then(|v| v.as_str())
            .unwrap_or("transmission")
            .to_string();
        let ua = info
            .get("user_agent")
            .and_then(|v| v.as_str())
            .unwrap_or(&tr_ua)
            .to_string();
        let prefix = info
            .get("peer_id_prefix")
            .and_then(|v| v.as_str())
            .unwrap_or(&tr_prefix)
            .to_string();

        let msg = match p.as_str() {
            "nebulae" => format!(
                "Native Nebulae v{} engine identity active in running daemon.",
                app_version
            ),
            "custom" => "Custom engine identity active in running daemon.".to_string(),
            _ => "Transmission upstream engine identity active in running daemon.".to_string(),
        };
        (p, ua, prefix, msg)
    } else {
        (
            "transmission".to_string(),
            tr_ua.clone(),
            tr_prefix.clone(),
            "Transmission upstream engine identity active.".to_string(),
        )
    };

    // Restart is required when configured profile or identity strings differ from the active running daemon
    let restart_required = supports_overrides
        && (settings.engine_identity_profile != active_profile
            || configured_ua != active_ua
            || configured_prefix != active_prefix);

    Ok(crate::engine::identity::EngineIdentityInfo {
        profile: settings.engine_identity_profile,
        configured_user_agent: configured_ua,
        configured_peer_id_prefix: configured_prefix,
        active_user_agent: active_ua,
        active_peer_id_prefix: active_prefix,
        bundled_transmission_version: tr_version,
        bundled_transmission_user_agent: tr_ua,
        bundled_transmission_peer_id_prefix: tr_prefix,
        nebulae_version: app_version.to_string(),
        nebulae_user_agent: nebulae_ua,
        nebulae_peer_id_prefix: nebulae_prefix,
        supports_runtime_overrides: supports_overrides,
        restart_required,
        status_message,
        version_encoding_supported,
        version_encoding_limitation,
    })
}

/// Validate transition for `seeding_limit_action`.
/// - Reject newly selecting Remove or RemoveAndFiles.
/// - Reject switching between Remove and RemoveAndFiles.
/// - Permit unrelated saves carrying the same unchanged legacy unsupported value.
/// - Permit changing a legacy unsupported value to Pause.
pub fn validate_seeding_limit_action_transition(
    stored_action: Option<&str>,
    new_action: &str,
) -> Result<(), String> {
    const UNSUPPORTED_SEEDING_ACTIONS: &[&str] = &["Remove", "RemoveAndFiles", "SuperSeeding"];
    if UNSUPPORTED_SEEDING_ACTIONS.contains(&new_action) {
        let is_unchanged_legacy = stored_action == Some(new_action);
        if !is_unchanged_legacy {
            return Err(format!(
                "seeding_limit_action '{}' is not supported by the current engine. \
                 Only 'Pause' can be selected. The engine's built-in seeding-limit \
                 stop behavior remains active regardless of this setting.",
                new_action
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port_db(port: u16) -> Database {
        let db = Database::new(std::path::Path::new(":memory:")).expect("test db");
        let s = UserSettings {
            listening_port: port,
            ..Default::default()
        };
        db.set_setting("user_settings_json", &serde_json::to_string(&s).unwrap())
            .unwrap();
        db
    }

    #[test]
    fn stock_port_is_migrated_once_and_then_belongs_to_the_user() {
        let db = port_db(51413);
        // First load after the upgrade: the stored stock default moves to 41413.
        assert_eq!(load_user_settings_from_db(&db).listening_port, 41413);
        assert_eq!(
            configured_listening_port(&db),
            41413,
            "migration is persisted"
        );

        // The user now picks 51413 on purpose; every later load keeps it.
        let chosen = UserSettings {
            listening_port: 51413,
            ..Default::default()
        };
        db.set_setting(
            "user_settings_json",
            &serde_json::to_string(&chosen).unwrap(),
        )
        .unwrap();
        assert_eq!(load_user_settings_from_db(&db).listening_port, 51413);
        assert_eq!(load_user_settings_from_db(&db).listening_port, 51413);
        assert_eq!(configured_listening_port(&db), 51413);
    }

    #[test]
    fn startup_migration_writes_the_moved_port_back_so_every_reader_agrees() {
        let db = port_db(51413);
        let mut s: UserSettings =
            serde_json::from_str(&db.get_setting("user_settings_json").unwrap().unwrap()).unwrap();
        assert!(migrate_stock_listening_port_and_store(&db, &mut s));
        assert_eq!(s.listening_port, 41413);
        assert_eq!(
            configured_listening_port(&db),
            41413,
            "the stored port is what the daemon was started with"
        );
        assert_eq!(load_user_settings_from_db(&db).listening_port, 41413);
        // Later starts leave a deliberate 51413 alone.
        let mut chosen = UserSettings {
            listening_port: 51413,
            ..Default::default()
        };
        assert!(!migrate_stock_listening_port_and_store(&db, &mut chosen));
        assert_eq!(chosen.listening_port, 51413);
    }

    #[test]
    fn a_failed_save_leaves_the_stored_port_and_its_flags_alone() {
        let db = port_db(41413);
        let wanted = UserSettings {
            listening_port: 52000,
            ..Default::default()
        };
        let err = store_settings_after(&db, &wanted, || Err("autostart refused".to_string()))
            .unwrap_err();
        assert_eq!(err, "autostart refused");
        assert_eq!(configured_listening_port(&db), 41413);
        assert!(!listening_port_is_user_chosen(&db));

        store_settings_after(&db, &wanted, || Ok(())).unwrap();
        assert_eq!(configured_listening_port(&db), 52000);
        assert!(listening_port_is_user_chosen(&db));
    }

    #[test]
    fn saving_a_changed_port_marks_it_user_chosen_and_stops_the_stock_migration() {
        let db = port_db(41413);
        assert!(!listening_port_is_user_chosen(&db));
        record_listening_port_save(&db, 41413, 41413);
        assert!(
            !listening_port_is_user_chosen(&db),
            "an unchanged port is not a choice"
        );

        record_listening_port_save(&db, 41413, 52000);
        assert!(listening_port_is_user_chosen(&db));
        // The flag from the save also protects a later 51413 from the migration.
        let mut s = UserSettings {
            listening_port: 51413,
            ..Default::default()
        };
        assert!(!migrate_stock_listening_port_once(&db, &mut s));
        assert_eq!(s.listening_port, 51413);
    }

    #[test]
    fn chosen_port_is_read_back_unchanged_by_every_reader() {
        for port in [1024u16, 41414, 52123, 65535] {
            let db = port_db(port);
            assert_eq!(load_user_settings_from_db(&db).listening_port, port);
            assert_eq!(configured_listening_port(&db), port);
        }
    }

    #[test]
    fn configured_port_defaults_to_41413_without_stored_settings() {
        let db = Database::new(std::path::Path::new(":memory:")).expect("test db");
        assert_eq!(configured_listening_port(&db), 41413);
    }

    #[test]
    fn test_user_settings_default_and_roundtrip() {
        let defaults = UserSettings::default();
        let serialized = serde_json::to_string(&defaults).expect("Serialization must succeed");
        let deserialized: UserSettings =
            serde_json::from_str(&serialized).expect("Deserialization must succeed");

        assert_eq!(defaults.language, deserialized.language);
        assert_eq!(defaults.listening_port, deserialized.listening_port);
        assert_eq!(
            defaults.max_global_connections,
            deserialized.max_global_connections
        );
        assert_eq!(defaults.encryption_mode, deserialized.encryption_mode);
        assert_eq!(defaults.webui_port, deserialized.webui_port);
        assert_eq!(defaults.engine, deserialized.engine);
        assert!(deserialized.auto_update_enabled);
    }

    #[test]
    fn test_backward_compatible_partial_json_deserialization() {
        // Minimal json with only 2 fields
        let minimal_json = r#"{"download_directory": "/tmp/custom", "listening_port": 6889}"#;
        let deserialized: UserSettings = serde_json::from_str(minimal_json)
            .expect("Should deserialize with defaults for missing fields");

        assert_eq!(deserialized.download_directory, "/tmp/custom");
        assert_eq!(deserialized.listening_port, 6889);
        assert_eq!(deserialized.encryption_mode, "Prefer");
        assert_eq!(deserialized.max_global_connections, 500);
        assert_eq!(deserialized.engine, "transmission");
        assert!(!deserialized.racing_mode_enabled);
        assert!(deserialized.auto_update_enabled);
    }

    #[test]
    fn test_old_settings_file_with_auto_update_field_still_loads() {
        // The Settings UI toggle was removed (nothing gates on the field since
        // 7ae6d95), but existing settings files still carry it. It must keep
        // deserializing — with its stored value preserved — and never be
        // rejected or dropped as an unknown field.
        let old_json = r#"{"download_directory": "/tmp/custom", "listening_port": 6889, "auto_update_enabled": false}"#;
        let deserialized: UserSettings = serde_json::from_str(old_json)
            .expect("An old settings file containing auto_update_enabled must still load");
        assert_eq!(deserialized.download_directory, "/tmp/custom");
        assert_eq!(deserialized.listening_port, 6889);
        assert!(
            !deserialized.auto_update_enabled,
            "The stored value is preserved (and ignored) after the toggle removal"
        );

        // Round-tripping keeps the field so nothing is lost on the next save.
        let reserialized = serde_json::to_string(&deserialized).unwrap();
        assert!(reserialized.contains("auto_update_enabled"));
    }

    #[test]
    fn test_racing_mode_migration_preserves_false_and_defaults_missing() {
        // Existing user settings without racing_mode_enabled must default to false
        let missing_json = r#"{"download_directory": "/tmp/custom"}"#;
        let deserialized: UserSettings = serde_json::from_str(missing_json).unwrap();
        assert!(
            !deserialized.racing_mode_enabled,
            "Missing racing_mode_enabled must default to false for existing users"
        );

        // Explicit false must be preserved
        let false_json = r#"{"racing_mode_enabled": false}"#;
        let deserialized_false: UserSettings = serde_json::from_str(false_json).unwrap();
        assert!(
            !deserialized_false.racing_mode_enabled,
            "Explicit false must be preserved"
        );

        // Explicit true must be preserved
        let true_json = r#"{"racing_mode_enabled": true}"#;
        let deserialized_true: UserSettings = serde_json::from_str(true_json).unwrap();
        assert!(
            deserialized_true.racing_mode_enabled,
            "Explicit true must be preserved"
        );
    }

    #[test]
    fn test_speed_overlay_defaults_false_and_preserves_explicit() {
        // Missing show_taskbar_speed_overlay defaults to false
        let missing_json = r#"{"download_directory": "/tmp/custom"}"#;
        let deserialized: UserSettings = serde_json::from_str(missing_json).unwrap();
        assert!(
            !deserialized.show_taskbar_speed_overlay,
            "Missing show_taskbar_speed_overlay must default to false"
        );

        // Explicit false is preserved
        let false_json = r#"{"show_taskbar_speed_overlay": false}"#;
        let deserialized_false: UserSettings = serde_json::from_str(false_json).unwrap();
        assert!(
            !deserialized_false.show_taskbar_speed_overlay,
            "Explicit false must be preserved"
        );

        // Explicit true is preserved
        let true_json = r#"{"show_taskbar_speed_overlay": true}"#;
        let deserialized_true: UserSettings = serde_json::from_str(true_json).unwrap();
        assert!(
            deserialized_true.show_taskbar_speed_overlay,
            "Explicit true must be preserved"
        );

        // Default struct has false
        assert!(
            !UserSettings::default().show_taskbar_speed_overlay,
            "UserSettings::default() must have show_taskbar_speed_overlay set to false"
        );
    }

    #[test]
    fn test_media_mode_migration_defaults_true_and_preserves_false() {
        // Missing media_mode_enabled defaults to true
        let missing_json = r#"{"download_directory": "/tmp/custom"}"#;
        let deserialized: UserSettings = serde_json::from_str(missing_json).unwrap();
        assert!(
            deserialized.media_mode_enabled,
            "Missing media_mode_enabled must default to true"
        );

        // Explicit false is preserved
        let false_json = r#"{"media_mode_enabled": false}"#;
        let deserialized_false: UserSettings = serde_json::from_str(false_json).unwrap();
        assert!(
            !deserialized_false.media_mode_enabled,
            "Explicit false must be preserved"
        );

        // Explicit true is preserved
        let true_json = r#"{"media_mode_enabled": true}"#;
        let deserialized_true: UserSettings = serde_json::from_str(true_json).unwrap();
        assert!(
            deserialized_true.media_mode_enabled,
            "Explicit true must be preserved"
        );
    }

    #[test]
    fn test_auto_racing_new_downloads_defaults_true_and_preserves_false() {
        // Missing field (settings saved before this option existed) defaults to
        // true, while the global racing preset stays independent and off.
        let missing_json = r#"{"download_directory": "/tmp/custom"}"#;
        let deserialized: UserSettings = serde_json::from_str(missing_json).unwrap();
        assert!(
            deserialized.auto_racing_new_downloads,
            "Missing auto_racing_new_downloads must default to true"
        );
        assert!(
            !deserialized.racing_mode_enabled,
            "The global racing preset must stay independent and default to false"
        );

        // No stored settings row at all (Default) also means enabled
        assert!(UserSettings::default().auto_racing_new_downloads);

        // Explicit false is preserved
        let false_json = r#"{"auto_racing_new_downloads": false}"#;
        let deserialized_false: UserSettings = serde_json::from_str(false_json).unwrap();
        assert!(
            !deserialized_false.auto_racing_new_downloads,
            "Explicit false must be preserved"
        );

        // Explicit true is preserved
        let true_json = r#"{"auto_racing_new_downloads": true}"#;
        let deserialized_true: UserSettings = serde_json::from_str(true_json).unwrap();
        assert!(
            deserialized_true.auto_racing_new_downloads,
            "Explicit true must be preserved"
        );
    }

    #[test]
    fn test_blackout_other_displays_in_fullscreen_defaults_true_and_preserves_false() {
        let missing_json = r#"{"download_directory": "/tmp/custom"}"#;
        let deserialized: UserSettings = serde_json::from_str(missing_json).unwrap();
        assert!(
            deserialized.blackout_other_displays_in_fullscreen,
            "Missing blackout_other_displays_in_fullscreen must default to true"
        );

        assert!(UserSettings::default().blackout_other_displays_in_fullscreen);

        let false_json = r#"{"blackout_other_displays_in_fullscreen": false}"#;
        let deserialized_false: UserSettings = serde_json::from_str(false_json).unwrap();
        assert!(
            !deserialized_false.blackout_other_displays_in_fullscreen,
            "Explicit false must be preserved"
        );

        let true_json = r#"{"blackout_other_displays_in_fullscreen": true}"#;
        let deserialized_true: UserSettings = serde_json::from_str(true_json).unwrap();
        assert!(
            deserialized_true.blackout_other_displays_in_fullscreen,
            "Explicit true must be preserved"
        );
    }

    // ─── Finding B: seeding_limit_action honesty tests ───────────────────────

    fn settings_with_seeding_action(action: &str) -> UserSettings {
        let json = format!(r#"{{"seeding_limit_action": "{}"}}"#, action);
        serde_json::from_str(&json).expect("settings JSON must deserialize")
    }

    #[test]
    fn test_seeding_limit_action_pause_to_remove_rejected() {
        let result = validate_seeding_limit_action_transition(Some("Pause"), "Remove");
        assert!(result.is_err(), "Pause -> Remove must be rejected");
        assert!(result.unwrap_err().contains("not supported"));
    }

    #[test]
    fn test_seeding_limit_action_pause_to_remove_and_files_rejected() {
        let result = validate_seeding_limit_action_transition(Some("Pause"), "RemoveAndFiles");
        assert!(result.is_err(), "Pause -> RemoveAndFiles must be rejected");
        assert!(result.unwrap_err().contains("not supported"));
    }

    #[test]
    fn test_seeding_limit_action_none_to_remove_rejected() {
        let result = validate_seeding_limit_action_transition(None, "Remove");
        assert!(result.is_err(), "None -> Remove must be rejected");
    }

    #[test]
    fn test_seeding_limit_action_legacy_remove_unchanged_succeeds() {
        let result = validate_seeding_limit_action_transition(Some("Remove"), "Remove");
        assert!(
            result.is_ok(),
            "Legacy Remove -> unchanged Remove must succeed for unrelated saves"
        );
    }

    #[test]
    fn test_seeding_limit_action_legacy_remove_and_files_unchanged_succeeds() {
        let result =
            validate_seeding_limit_action_transition(Some("RemoveAndFiles"), "RemoveAndFiles");
        assert!(
            result.is_ok(),
            "Legacy RemoveAndFiles -> unchanged RemoveAndFiles must succeed"
        );
    }

    #[test]
    fn test_seeding_limit_action_switch_between_unsupported_rejected() {
        let result1 = validate_seeding_limit_action_transition(Some("Remove"), "RemoveAndFiles");
        assert!(
            result1.is_err(),
            "Remove -> RemoveAndFiles must be rejected"
        );

        let result2 = validate_seeding_limit_action_transition(Some("RemoveAndFiles"), "Remove");
        assert!(
            result2.is_err(),
            "RemoveAndFiles -> Remove must be rejected"
        );
    }

    #[test]
    fn test_seeding_limit_action_legacy_unsupported_to_pause_succeeds() {
        let result1 = validate_seeding_limit_action_transition(Some("Remove"), "Pause");
        assert!(result1.is_ok(), "Remove -> Pause must succeed");

        let result2 = validate_seeding_limit_action_transition(Some("RemoveAndFiles"), "Pause");
        assert!(result2.is_ok(), "RemoveAndFiles -> Pause must succeed");
    }

    #[test]
    fn test_seeding_limit_action_legacy_remove_preserved_on_load() {
        let s = settings_with_seeding_action("Remove");
        assert_eq!(
            s.seeding_limit_action, "Remove",
            "Legacy 'Remove' stored in DB must load as 'Remove' without silent rewrite"
        );
    }

    #[test]
    fn test_minimize_to_tray_migration_resets_true_and_respects_explicit_override() {
        use std::path::Path;
        let db = Database::new(Path::new(":memory:")).expect("in-memory db");

        // Case 1: Existing pre-0.2.8 install with minimize_to_tray: true saved, no migration flag
        let old_settings = r#"{"minimize_to_tray": true, "engine": "transmission"}"#;
        db.set_setting("user_settings_json", old_settings)
            .expect("save old settings");

        let loaded = load_user_settings_from_db(&db);
        assert!(
            !loaded.minimize_to_tray,
            "Unmigrated minimize_to_tray: true must reset to false"
        );
        assert_eq!(
            db.get_setting("minimize_to_tray_migrated_v028")
                .unwrap()
                .as_deref(),
            Some("true"),
            "Migration flag must be set"
        );

        // Case 2: User explicitly turns minimize_to_tray back on after migration
        let mut user_choice = loaded.clone();
        user_choice.minimize_to_tray = true;
        let serialized = serde_json::to_string(&user_choice).unwrap();
        db.set_setting("user_settings_json", &serialized).unwrap();

        let reloaded = load_user_settings_from_db(&db);
        assert!(
            reloaded.minimize_to_tray,
            "Explicit user choice must be preserved after migration"
        );
    }
}
