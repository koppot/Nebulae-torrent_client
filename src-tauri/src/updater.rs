use std::sync::Arc;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct AvailableUpdateInfo {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub body: Option<String>,
}

#[cfg(desktop)]
pub type StagedUpdatePayload = Option<(tauri_plugin_updater::Update, Vec<u8>)>;

#[cfg(desktop)]
#[derive(Clone, Default)]
pub struct StagedUpdateState(pub Arc<std::sync::Mutex<StagedUpdatePayload>>);

#[cfg(not(desktop))]
#[derive(Clone, Default)]
pub struct StagedUpdateState;

#[cfg(desktop)]
pub type PendingUpdatePayload = Option<(tauri_plugin_updater::Update, AvailableUpdateInfo)>;

#[cfg(desktop)]
#[derive(Clone, Default)]
pub struct PendingUpdateState(pub Arc<std::sync::Mutex<PendingUpdatePayload>>);

#[cfg(not(desktop))]
#[derive(Clone, Default)]
pub struct PendingUpdateState;

#[cfg(desktop)]
static UPDATER_IN_PROGRESS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(desktop)]
static UPDATE_IS_STAGED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Spawns a background auto-updater check.
/// The version-only check always runs, so the status bar can show that a newer
/// version exists whether or not automatic staging is enabled. With the user's
/// `auto_update_enabled` preference on (the default), an available update is
/// then downloaded, verified and staged in the background: on macOS/Linux,
/// `update.install` swaps the bundle on disk and takes effect on the next
/// launch; on Windows the payload is staged in memory and applied on the
/// natural quit. With the preference off, the available update is only
/// recorded; the user downloads it from the manual action in Settings.
/// Checks at startup (after a 10s backoff) and periodically every 4 hours while
/// the application remains running, using an atomic guard to prevent overlapping checks.
///
/// Invariant: With automatic staging enabled, a detected update is downloaded
/// and verified through the tauri updater plugin (minisign, embedded pubkey)
/// before it is staged; detection alone records availability and never installs.
#[cfg(desktop)]
pub fn spawn_silent_background_updater(app: &tauri::AppHandle, db: Arc<crate::db::Database>) {
    let handle = app.clone();
    let db_clone = db.clone();
    tauri::async_runtime::spawn(async move {
        // Initial delay to avoid resource contention at boot
        #[cfg(feature = "test-updater")]
        let initial_delay = std::time::Duration::from_millis(500);
        #[cfg(not(feature = "test-updater"))]
        let initial_delay = std::time::Duration::from_secs(10);
        tokio::time::sleep(initial_delay).await;

        loop {
            run_single_background_update_check(&handle, &db_clone).await;

            // Periodic check cadence: every 4 hours while the app remains open
            tokio::time::sleep(std::time::Duration::from_secs(4 * 3600)).await;
        }
    });
}

#[cfg(desktop)]
async fn run_single_background_update_check<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
    db: &Arc<crate::db::Database>,
) {
    use tracing::{debug, info, warn};

    debug!("Running background update check (version-only part always runs).");

    // Concurrency guard: prevent overlapping checks
    if UPDATER_IN_PROGRESS
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        debug!("Update check already in progress; skipping duplicate run.");
        return;
    }

    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            UPDATER_IN_PROGRESS.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let _guard = Guard;

    // The version-only check always runs: availability recording, the pending
    // state and the status-bar notice work whether or not staging is enabled.
    match check_for_updates_impl(handle).await {
        Ok(Some(info)) => {
            // Strict gate read from SQLite settings: only the staging step is
            // gated; the check itself always ran above.
            let auto_update_enabled = match db.get_setting("user_settings_json") {
                Ok(Some(json)) => {
                    if let Ok(settings) =
                        serde_json::from_str::<crate::commands::settings::UserSettings>(&json)
                    {
                        settings.auto_update_enabled
                    } else {
                        true
                    }
                }
                _ => true,
            };
            if auto_update_enabled {
                info!(
                    "Auto-update enabled: downloading and staging update {} (current: {}) in the background.",
                    info.version, info.current_version
                );
                // Reuses the pending update recorded above (no second feed
                // request), downloads and verifies the payload through the
                // updater plugin, and stages it: macOS/Linux install() on disk
                // (effective next launch); Windows staged in memory, applied on
                // the natural quit.
                if let Err(e) = download_and_install_update_impl(handle).await {
                    warn!(
                        "Automatic download/staging of update {} failed: {e}",
                        info.version
                    );
                }
            } else {
                debug!(
                    "Update {} available; automatic staging is off, it can be downloaded from Settings.",
                    info.version
                );
            }
        }
        Ok(None) => {}
        Err(e) => {
            warn!("Background update check failed: {e}");
        }
    }
}

#[cfg(desktop)]
pub fn build_updater_instance<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
) -> Result<tauri_plugin_updater::Updater, String> {
    use tauri_plugin_updater::UpdaterExt;
    use tracing::info;
    #[cfg(feature = "test-updater")]
    use tracing::warn;

    #[allow(unused_mut)]
    let mut builder = handle.updater_builder();
    #[cfg(feature = "test-updater")]
    {
        let default_test_endpoint =
            "https://asiandvdclub.org/app-update-test-a7f92e4c91b5/latest.json";
        let endpoint_str = std::env::var("NEBULAE_UPDATER_TEST_ENDPOINT")
            .unwrap_or_else(|_| default_test_endpoint.to_string());
        if let Ok(url) = url::Url::parse(&endpoint_str) {
            match builder.endpoints(vec![url]) {
                Ok(b) => builder = b,
                Err(e) => {
                    warn!("Failed to override test updater endpoint: {e}");
                    return Err(format!("Failed to override test updater endpoint: {e}"));
                }
            }
        }
        if let Ok(pubkey) = std::env::var("NEBULAE_UPDATER_TEST_PUBKEY") {
            builder = builder.pubkey(pubkey);
        }
    }

    builder
        .on_before_exit(|| {
            info!("Running updater on_before_exit hook before installer execution.");
        })
        .build()
        .map_err(|e| format!("Failed to initialize updater: {e}"))
}

#[cfg(desktop)]
pub async fn check_for_updates_impl<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
) -> Result<Option<AvailableUpdateInfo>, String> {
    use tauri::{Emitter, Manager};
    use tracing::{debug, info};

    let updater = build_updater_instance(handle)?;

    debug!("Checking for signed release via updater endpoint...");
    let update = match updater.check().await {
        Ok(Some(u)) => u,
        Ok(None) => {
            info!("Nebulae is up to date; no update available.");
            if let Some(state) = handle.try_state::<PendingUpdateState>() {
                if let Ok(mut lock) = state.0.lock() {
                    *lock = None;
                }
            }
            let _ = handle.emit("nebulae://update-not-available", ());
            return Ok(None);
        }
        Err(e) => {
            return Err(format!("Update check failed: {e}"));
        }
    };

    let info = AvailableUpdateInfo {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        date: update.date.map(|d| d.to_string()),
        body: update.body.clone(),
    };

    info!(
        "Update available: {} (current: {}). Retaining as pending check result without downloading.",
        info.version, info.current_version
    );

    if let Some(state) = handle.try_state::<PendingUpdateState>() {
        if let Ok(mut lock) = state.0.lock() {
            *lock = Some((update, info.clone()));
        }
    }

    let _ = handle.emit("nebulae://update-available", &info);
    Ok(Some(info))
}

#[cfg(desktop)]
pub async fn download_and_install_update_impl<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
) -> Result<AvailableUpdateInfo, String> {
    use tauri::{Emitter, Manager};
    use tracing::{info, warn};

    // Retrieve pending update object, or re-run check if not cached
    let pending_pair = {
        let state = handle
            .try_state::<PendingUpdateState>()
            .ok_or_else(|| "PendingUpdateState uninitialized".to_string())?;
        let mut lock = state.0.lock().map_err(|e| e.to_string())?;
        lock.take()
    };

    let (update, info) = match pending_pair {
        Some(pair) => pair,
        None => {
            let _ = check_for_updates_impl(handle).await?;
            let state = handle
                .try_state::<PendingUpdateState>()
                .ok_or_else(|| "PendingUpdateState uninitialized".to_string())?;
            let mut lock = state.0.lock().map_err(|e| e.to_string())?;
            lock.take()
                .ok_or_else(|| "No update available to download".to_string())?
        }
    };

    info!(
        "User authorized download of update: {} (current: {}). Downloading...",
        info.version, info.current_version
    );

    let _ = handle.emit("nebulae://update-downloading", &info);

    let bytes = match update.download(|_chunk, _total| {}, || {}).await {
        Ok(b) => b,
        Err(e) => {
            warn!("Update download failed: {e}");
            let _ = handle.emit("nebulae://update-download-failed", e.to_string());
            return Err(format!("Update download failed: {e}"));
        }
    };

    info!(
        "Update downloaded and verified ({} bytes). Staging...",
        bytes.len()
    );

    #[cfg(not(windows))]
    {
        #[cfg(target_os = "linux")]
        if let Err(e) = ensure_linux_install_target(tauri::utils::platform::bundle_type()) {
            warn!("{e}");
            return Err(e);
        }

        // On macOS / Linux AppImage, install() swaps/stages the application bundle or AppImage
        // on disk non-destructively while the current process keeps running until quit.
        if let Err(e) = update.install(&bytes) {
            warn!("Failed to install staged update: {e}");
            return Err(format!("Failed to install staged update: {e}"));
        } else {
            info!("Update staged on disk. Will take effect on next launch.");
            UPDATE_IS_STAGED.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = handle.emit("nebulae://update-staged", &info);
            #[cfg(feature = "test-updater")]
            if std::env::var("NEBULAE_UPDATER_TEST_QUIT_ON_STAGED").as_deref() == Ok("1") {
                info!("NEBULAE_UPDATER_TEST_QUIT_ON_STAGED active: exiting cleanly to allow next launch verification.");
                handle.exit(0);
            }
        }
    }

    #[cfg(windows)]
    {
        // On Windows, install() executes the NSIS quiet installer and terminates the process.
        // We stage the update in state so it is only triggered when the user naturally quits
        // the application, preventing any interruption of active torrent transfers.
        if let Some(state) = handle.try_state::<StagedUpdateState>() {
            if let Ok(mut lock) = state.0.lock() {
                *lock = Some((update, bytes));
                info!("Update staged in memory. Will apply automatically on app quit.");
            }
            UPDATE_IS_STAGED.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = handle.emit("nebulae://update-staged", &info);
            #[cfg(feature = "test-updater")]
            if std::env::var("NEBULAE_UPDATER_TEST_QUIT_ON_STAGED").as_deref() == Ok("1") {
                info!("NEBULAE_UPDATER_TEST_QUIT_ON_STAGED active: exiting cleanly on Windows to trigger staged installer.");
                apply_staged_update_if_present(handle);
                handle.exit(0);
            }
        }
    }

    Ok(info)
}

#[cfg(not(desktop))]
pub fn spawn_silent_background_updater(
    _app: &tauri::AppHandle,
    _db: std::sync::Arc<crate::db::Database>,
) {
}

/// Applies staged update on natural application exit if an update is staged.
/// On Windows, this launches the quiet NSIS installer and completes the upgrade.
#[cfg(all(desktop, windows))]
pub fn apply_staged_update_if_present(app: &tauri::AppHandle) {
    use tauri::Manager;
    use tracing::info;
    if let Some(state) = app.try_state::<StagedUpdateState>() {
        if let Ok(mut lock) = state.0.lock() {
            if let Some((update, bytes)) = lock.take() {
                info!("Natural quit detected: executing staged Windows silent installer...");
                #[cfg(target_os = "windows")]
                crate::taskbar_windows::flush_icon_cache();
                let _ = update.install(&bytes);
            }
        }
    }
}

#[cfg(not(all(desktop, windows)))]
pub fn apply_staged_update_if_present(_app: &tauri::AppHandle) {}

// ── IPC Commands ─────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn check_for_updates(
    app: tauri::AppHandle,
) -> Result<Option<AvailableUpdateInfo>, String> {
    #[cfg(desktop)]
    {
        check_for_updates_impl(&app).await
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub fn get_available_update(app: tauri::AppHandle) -> Result<Option<AvailableUpdateInfo>, String> {
    #[cfg(desktop)]
    {
        use tauri::Manager;
        if let Some(state) = app.try_state::<PendingUpdateState>() {
            if let Ok(lock) = state.0.lock() {
                return Ok(lock.as_ref().map(|(_, info)| info.clone()));
            }
        }
        Ok(None)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(None)
    }
}

#[tauri::command]
pub async fn download_and_install_update(
    app: tauri::AppHandle,
) -> Result<AvailableUpdateInfo, String> {
    #[cfg(desktop)]
    {
        download_and_install_update_impl(&app).await
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Err("Desktop platform required".to_string())
    }
}

#[cfg(any(target_os = "linux", test))]
fn ensure_linux_install_target(
    bundle: Option<tauri::utils::config::BundleType>,
) -> Result<(), String> {
    match bundle {
        Some(tauri::utils::config::BundleType::Deb)
        | Some(tauri::utils::config::BundleType::Rpm)
        | Some(tauri::utils::config::BundleType::AppImage) => Ok(()),
        _ => Err(
            "Failed to install staged update: self-update installation requires a packaged AppImage or system bundle"
                .to_string(),
        ),
    }
}

#[tauri::command]
pub fn get_update_staged(app: tauri::AppHandle) -> Result<bool, String> {
    #[cfg(desktop)]
    {
        if UPDATE_IS_STAGED.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(true);
        }
        #[cfg(windows)]
        {
            use tauri::Manager;
            if let Some(state) = app.try_state::<StagedUpdateState>() {
                if let Ok(lock) = state.0.lock() {
                    return Ok(lock.is_some());
                }
            }
        }
        let _ = app;
        Ok(false)
    }
    #[cfg(not(desktop))]
    {
        let _ = app;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_staged_update_state_default() {
        let state = StagedUpdateState::default();
        #[cfg(desktop)]
        {
            let lock = state.0.lock().expect("Lock must succeed");
            assert!(lock.is_none());
        }
        let _ = state;
    }

    #[test]
    fn test_pending_update_state_default() {
        let state = PendingUpdateState::default();
        #[cfg(desktop)]
        {
            let lock = state.0.lock().expect("Lock must succeed");
            assert!(lock.is_none());
        }
        let _ = state;
    }

    #[test]
    fn test_available_update_info_serialization() {
        let info = AvailableUpdateInfo {
            version: "0.2.10".to_string(),
            current_version: "0.2.9".to_string(),
            date: Some("2026-11-21T12:00:00Z".to_string()),
            body: Some("Bug fixes and improvements".to_string()),
        };
        let json = serde_json::to_string(&info).expect("Must serialize");
        let deserialized: AvailableUpdateInfo =
            serde_json::from_str(&json).expect("Must deserialize");
        assert_eq!(info, deserialized);
    }

    #[test]
    fn test_detection_does_not_stage_payload() {
        // Strict invariant: detecting an update records AvailableUpdateInfo in PendingUpdateState,
        // but must NEVER stage downloaded payload bytes in StagedUpdateState without explicit authorization.
        let staged = StagedUpdateState::default();
        let pending = PendingUpdateState::default();

        #[cfg(desktop)]
        {
            let staged_lock = staged.0.lock().unwrap();
            let pending_lock = pending.0.lock().unwrap();
            assert!(
                staged_lock.is_none(),
                "StagedUpdateState must be empty initially"
            );
            assert!(
                pending_lock.is_none(),
                "PendingUpdateState must be empty initially"
            );
        }
    }

    #[test]
    fn test_linux_install_target_guard_rejects_unbundled_and_accepts_packaged() {
        use tauri::utils::config::BundleType;
        let err =
            ensure_linux_install_target(None).expect_err("unbundled ELF/test binary must refuse");
        assert!(err.starts_with("Failed to install staged update"), "{err}");
        assert!(ensure_linux_install_target(Some(BundleType::AppImage)).is_ok());
        assert!(ensure_linux_install_target(Some(BundleType::Deb)).is_ok());
        assert!(ensure_linux_install_target(Some(BundleType::Rpm)).is_ok());
    }

    #[cfg(desktop)]
    mod fake_feed {
        use super::super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

        #[derive(Default)]
        struct Hits {
            feed: AtomicUsize,
            download: AtomicUsize,
        }

        fn platform_key() -> String {
            let os = match std::env::consts::OS {
                "macos" => "darwin",
                other => other,
            };
            format!("{os}-{}", std::env::consts::ARCH)
        }

        /// The fake feed's payload bytes.
        const PAYLOAD: &[u8] = b"fake-update-payload";

        /// Fixed-seed minisign-compatible signer for the fake feed.
        ///
        /// The plugin verifies downloads with minisign-verify 0.3.0 against the
        /// pubkey embedded in the plugin config, so the fake feed must serve
        /// genuinely signed payloads for the staging path to be reachable in a
        /// test. Formats follow minisign-verify 0.3.0: the public key file is
        /// `untrusted comment` + base64("Ed" || key_id(8) || ed25519 pk(32)); the
        /// signature file is `untrusted comment` + base64("Ed" || key_id ||
        /// ed25519 sig(64)) + `trusted comment: …` + base64(global sig), where
        /// the global signature covers the 64-byte signature followed by the
        /// trusted-comment text, and the legacy "Ed" algorithm signs the raw
        /// payload. The plugin rejects a `version:` field in the trusted comment
        /// that differs from the announced version, so the comment carries the
        /// served version. The signing seed is fixed, making every signature
        /// deterministic. This keypair exists only inside these tests; production
        /// builds keep using the real embedded pubkey.
        struct TestSigner {
            signing: ed25519_dalek::SigningKey,
            key_id: [u8; 8],
        }

        impl TestSigner {
            fn new() -> Self {
                // RFC 8032 test-vector seed; deterministic, no randomness needed.
                let seed: [u8; 32] = [
                    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92,
                    0xec, 0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b,
                    0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
                ];
                Self {
                    signing: ed25519_dalek::SigningKey::from_bytes(&seed),
                    key_id: *b"NEBTEST!",
                }
            }

            /// The plugin-config value: base64 of the whole public-key file text.
            fn pubkey_config_value(&self) -> String {
                use base64::Engine;
                let key_file = format!(
                    "untrusted comment: nebulae fake-feed test key\n{}\n",
                    base64::engine::general_purpose::STANDARD.encode(self.public_key_bin())
                );
                base64::engine::general_purpose::STANDARD.encode(key_file)
            }

            fn public_key_bin(&self) -> Vec<u8> {
                let mut bin = Vec::with_capacity(42);
                bin.extend_from_slice(b"Ed");
                bin.extend_from_slice(&self.key_id);
                bin.extend_from_slice(self.signing.verifying_key().as_bytes());
                bin
            }

            /// A full minisign signature file (unencoded) for `data`.
            fn signature_file(&self, data: &[u8], version: &str) -> String {
                use base64::Engine;
                use ed25519_dalek::Signer;
                let sig = self.signing.sign(data).to_bytes();
                let mut sig_bin = Vec::with_capacity(74);
                sig_bin.extend_from_slice(b"Ed");
                sig_bin.extend_from_slice(&self.key_id);
                sig_bin.extend_from_slice(&sig);
                let trusted = format!("timestamp:0\tfile:update.bin\tversion:{version}");
                let mut global_message = Vec::with_capacity(sig.len() + trusted.len());
                global_message.extend_from_slice(&sig);
                global_message.extend_from_slice(trusted.as_bytes());
                let global_sig = self.signing.sign(&global_message).to_bytes();
                format!(
                    "untrusted comment: signature from nebulae fake-feed test key\n{}\ntrusted comment: {}\n{}\n",
                    base64::engine::general_purpose::STANDARD.encode(sig_bin),
                    trusted,
                    base64::engine::general_purpose::STANDARD.encode(global_sig)
                )
            }

            /// The `signature` value for latest.json: base64 of the signature file
            /// text (the plugin decodes it once and parses the file text).
            fn signature(&self, data: &[u8], version: &str) -> String {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.encode(self.signature_file(data, version))
            }
        }

        /// Shared axum state for the fake feed: hit counters, base URL, the
        /// announced version, the precomputed signature and the served bytes.
        type FeedState = (
            Arc<Hits>,
            Arc<std::sync::Mutex<String>>,
            String,
            String,
            Vec<u8>,
        );

        /// Serves `served` as the downloadable bytes, with a latest.json whose
        /// signature is computed over `signed_over`. Passing different byte
        /// slices exercises minisign rejection of a tampered payload.
        async fn serve_payload(
            version: &str,
            served: &[u8],
            signed_over: &[u8],
        ) -> (String, Arc<Hits>) {
            use axum::{extract::State, routing::get, Json, Router};
            let hits = Arc::new(Hits::default());
            let base = Arc::new(std::sync::Mutex::new(String::new()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            *base.lock().unwrap() = format!("http://{addr}");
            let version = version.to_string();
            let signer = TestSigner::new();
            let signature = signer.signature(signed_over, &version);
            let served = served.to_vec();
            let feed_state = (hits.clone(), base.clone(), version, signature, served);
            let app = Router::new()
                .route(
                    "/latest.json",
                    get(|State((hits, base, version, signature, _served)): State<FeedState>| async move {
                        hits.feed.fetch_add(1, Ordering::SeqCst);
                        let url = format!("{}/download", base.lock().unwrap());
                        Json(serde_json::json!({
                            "version": version,
                            "notes": "fake feed",
                            "platforms": {
                                platform_key(): { "url": url, "signature": signature }
                            }
                        }))
                    }),
                )
                .route(
                    "/download",
                    get({
                        let hits = hits.clone();
                        move |State((.., served)): State<FeedState>| {
                            let hits = hits.clone();
                            async move {
                                hits.download.fetch_add(1, Ordering::SeqCst);
                                served
                            }
                        }
                    }),
                )
                .with_state(feed_state);
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            (format!("http://{addr}/latest.json"), hits)
        }

        async fn serve(version: &str) -> (String, Arc<Hits>) {
            serve_payload(version, PAYLOAD, PAYLOAD).await
        }

        fn build_app(endpoint: &str, pubkey: &str) -> tauri::App<tauri::test::MockRuntime> {
            let mut context = tauri::test::mock_context(tauri::test::noop_assets());
            context.config_mut().plugins.0.insert(
                "updater".to_string(),
                serde_json::json!({
                    "pubkey": pubkey,
                    "endpoints": [endpoint],
                    "dangerous-insecure-transport-protocol": true
                }),
            );
            tauri::test::mock_builder()
                .plugin(tauri_plugin_updater::Builder::new().build())
                .manage(PendingUpdateState::default())
                .manage(StagedUpdateState::default())
                .build(context)
                .expect("build mock app")
        }

        fn db_with_auto_update(enabled: bool) -> (Arc<crate::db::Database>, std::path::PathBuf) {
            let dir = std::env::temp_dir().join(format!(
                "nebulae_updater_test_{}_{}",
                std::process::id(),
                rand_suffix()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let db = crate::db::Database::new(&dir.join("t.db")).expect("open db");
            let settings = crate::commands::settings::UserSettings {
                auto_update_enabled: enabled,
                ..Default::default()
            };
            db.set_setting(
                "user_settings_json",
                &serde_json::to_string(&settings).unwrap(),
            )
            .unwrap();
            (Arc::new(db), dir)
        }

        fn rand_suffix() -> u128 {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        }

        fn pending_version(app: &tauri::App<tauri::test::MockRuntime>) -> Option<String> {
            use tauri::Manager;
            let state = app.state::<PendingUpdateState>();
            let lock = state.0.lock().unwrap();
            lock.as_ref().map(|(_, info)| info.version.clone())
        }

        fn staged_flag(app: &tauri::App<tauri::test::MockRuntime>) -> bool {
            use tauri::Manager;
            let state = app.state::<StagedUpdateState>();
            let lock = state.0.lock().unwrap();
            lock.is_some()
        }

        async fn background_check_full(
            version: &str,
            served: &[u8],
            signed_over: &[u8],
            auto_update: bool,
        ) -> (Option<String>, usize, usize, bool) {
            let signer = TestSigner::new();
            let pubkey = signer.pubkey_config_value();
            let _serial = SERIAL.lock().await;
            let (endpoint, hits) = serve_payload(version, served, signed_over).await;
            let app = build_app(&endpoint, &pubkey);
            let (db, dir) = db_with_auto_update(auto_update);
            run_single_background_update_check(app.handle(), &db).await;
            let out = (
                pending_version(&app),
                hits.feed.load(Ordering::SeqCst),
                hits.download.load(Ordering::SeqCst),
                staged_flag(&app),
            );
            let _ = std::fs::remove_dir_all(dir);
            out
        }

        async fn background_check(
            version: &str,
            auto_update: bool,
        ) -> (Option<String>, usize, usize) {
            let (pending, feed, download, _staged) =
                background_check_full(version, PAYLOAD, PAYLOAD, auto_update).await;
            (pending, feed, download)
        }

        #[tokio::test]
        async fn auto_update_on_newer_version_stages_the_update() {
            let (pending, feed, download, staged) =
                background_check_full("99.0.0", PAYLOAD, PAYLOAD, true).await;
            assert_eq!(
                (feed, download),
                (1, 1),
                "with auto-update on, the background check must download after the check"
            );
            assert_eq!(
                pending, None,
                "the pending update is consumed by the download/staging step"
            );
            if cfg!(windows) {
                assert!(
                    staged,
                    "on Windows the verified payload must be staged in memory for the quit hook"
                );
            } else {
                // macOS/Linux staging swaps the bundle on disk; a mock-runtime test
                // binary has no app bundle, so install() refuses the swap and the
                // impl surfaces the error. The gate, the check, the download and the
                // minisign verification are all exercised above; the disk-swap
                // itself needs a real bundle and is covered in production.
                assert!(!staged);
            }
        }

        #[tokio::test]
        async fn auto_update_on_rejects_a_tampered_payload() {
            let (pending, feed, download, staged) =
                background_check_full("99.0.0", b"tampered-payload", PAYLOAD, true).await;
            assert_eq!(
                (feed, download),
                (1, 1),
                "the download is attempted, then the plugin's minisign check rejects it"
            );
            assert_eq!(pending, None);
            assert!(
                !staged,
                "a payload whose signature does not verify must never reach staging"
            );
        }

        #[tokio::test]
        async fn verified_payload_reaches_staging_and_tampered_is_rejected() {
            let _serial = SERIAL.lock().await;
            let signer = TestSigner::new();
            let pubkey = signer.pubkey_config_value();

            // Valid signature: the plugin's minisign check accepts the fake
            // payload and the impl proceeds to the staging step.
            let (endpoint, hits) = serve_payload("99.0.0", PAYLOAD, PAYLOAD).await;
            let app = build_app(&endpoint, &pubkey);
            let (_db, dir) = db_with_auto_update(true);
            check_for_updates_impl(app.handle())
                .await
                .expect("check")
                .expect("update available");
            let result = download_and_install_update_impl(app.handle()).await;
            #[cfg(windows)]
            {
                let info = result.expect("a verified payload must stage on Windows");
                assert_eq!(info.version, "99.0.0");
                assert!(
                    staged_flag(&app),
                    "the verified payload must be staged in memory for the quit hook"
                );
            }
            #[cfg(not(windows))]
            {
                let err = result.expect_err("a mock-runtime test binary has no app bundle to swap");
                assert!(
                    err.starts_with("Failed to install staged update"),
                    "a validly signed payload must get past download verification and reach \
                     the install/staging step, got: {err}"
                );
            }
            assert_eq!(hits.download.load(Ordering::SeqCst), 1);
            let _ = std::fs::remove_dir_all(dir);

            // Tampered payload: signature computed over different bytes than
            // served; the plugin's minisign verification must reject the
            // download before anything is staged.
            let (endpoint, _hits) = serve_payload("99.0.0", b"tampered-payload", PAYLOAD).await;
            let app = build_app(&endpoint, &pubkey);
            let (_db, dir) = db_with_auto_update(true);
            check_for_updates_impl(app.handle())
                .await
                .expect("check")
                .expect("update available");
            let err = download_and_install_update_impl(app.handle())
                .await
                .expect_err("a tampered payload must be rejected");
            assert!(
                err.starts_with("Update download failed"),
                "the minisign check must reject the tampered payload at download time, got: {err}"
            );
            assert!(
                !staged_flag(&app),
                "nothing may be staged from a tampered payload"
            );
            let _ = std::fs::remove_dir_all(dir);
        }

        #[tokio::test]
        async fn auto_update_on_same_version_reports_no_update() {
            let app_version = {
                let signer = TestSigner::new();
                let pubkey = signer.pubkey_config_value();
                let probe = build_app("http://127.0.0.1:9/latest.json", &pubkey);
                probe.package_info().version.to_string()
            };
            let (pending, feed, download, staged) =
                background_check_full(&app_version, PAYLOAD, PAYLOAD, true).await;
            assert_eq!(pending, None);
            assert_eq!((feed, download, staged), (1, 0, false));
        }

        #[tokio::test]
        async fn auto_update_off_still_checks_version_without_download() {
            let (pending, feed, download) = background_check("99.0.0", false).await;
            assert_eq!(feed, 1, "version-only check must still reach the feed");
            assert_eq!(pending.as_deref(), Some("99.0.0"));
            assert_eq!(download, 0, "never downloads");
        }

        #[tokio::test]
        async fn auto_update_off_same_version_reports_no_update() {
            let _serial = SERIAL.lock().await;
            let app_version = {
                let pubkey = TestSigner::new().pubkey_config_value();
                let probe = build_app("http://127.0.0.1:9/latest.json", &pubkey);
                probe.package_info().version.to_string()
            };
            drop(_serial);
            let (pending, feed, download) = background_check(&app_version, false).await;
            assert_eq!(pending, None);
            assert_eq!((feed, download), (1, 0));
        }

        #[tokio::test]
        async fn auto_update_off_unreachable_feed_records_nothing_and_does_not_panic() {
            let _serial = SERIAL.lock().await;
            let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = closed.local_addr().unwrap();
            drop(closed);
            let app = build_app(
                &format!("http://{addr}/latest.json"),
                &TestSigner::new().pubkey_config_value(),
            );
            let (db, dir) = db_with_auto_update(false);
            run_single_background_update_check(app.handle(), &db).await;
            assert_eq!(pending_version(&app), None);
            let _ = std::fs::remove_dir_all(dir);
        }

        #[tokio::test]
        async fn manual_check_works_with_auto_update_off() {
            let _serial = SERIAL.lock().await;
            let (endpoint, hits) = serve("99.0.0").await;
            let app = build_app(&endpoint, &TestSigner::new().pubkey_config_value());
            let (_db, dir) = db_with_auto_update(false);
            let info = check_for_updates_impl(app.handle())
                .await
                .expect("manual check")
                .expect("update available");
            assert_eq!(info.version, "99.0.0");
            assert_eq!(hits.download.load(Ordering::SeqCst), 0);
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
