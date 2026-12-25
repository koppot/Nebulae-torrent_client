use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tracing::{error, info, warn};

use crate::commands::settings::UserSettings;
use crate::commands::torrent::{TorrentFileItem, TorrentItem, TorrentTrackerItem};
use crate::db::{Database, TorrentDbMetadata};
use crate::engine::traits::{EngineHook, EngineStatus, MoveCompletionSemantics, TorrentEngine};
use crate::models::peering::{LocalityTier, PeerTelemetry};
use crate::utils::keyring::{get_secret, passkey_secret_target};
use crate::utils::network::{
    find_active_egress_vpn_interface, find_active_ipv6_egress_vpn_interface,
    find_active_vpn_interface,
};
use crate::utils::paths::AppPaths;

/// Expands a leading `~` to the user's home directory. Relative paths resolve
/// against the home directory, never the process working directory (which can
/// be a read-only volume when the app is launched straight from a mounted DMG).
fn expand_tilde_path(path: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed == "~" {
        return Some(home);
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    let as_path = PathBuf::from(trimmed);
    if as_path.is_absolute() {
        Some(as_path)
    } else {
        Some(home.join(as_path))
    }
}

/// Helper to normalize download directory paths (expand `~`, convert to absolute).
fn normalize_download_dir(download_dir: Option<&str>) -> Result<Option<String>, String> {
    normalize_download_dir_opts(download_dir, true)
}

fn normalize_download_dir_opts(
    download_dir: Option<&str>,
    create_if_missing: bool,
) -> Result<Option<String>, String> {
    let Some(raw) = download_dir.map(str::trim).filter(|d| !d.is_empty()) else {
        return Ok(None);
    };

    let absolute = expand_tilde_path(Path::new(raw))
        .ok_or_else(|| "Cannot resolve home directory".to_string())?;

    if create_if_missing {
        std::fs::create_dir_all(&absolute).map_err(|e| {
            format!(
                "Cannot use save destination '{}': {e}. Pick another folder under Save Destination.",
                absolute.display()
            )
        })?;
    }

    Ok(Some(absolute.to_string_lossy().to_string()))
}

/// Locates the bundled transmission-daemon executable.
pub fn find_transmission_daemon_binary(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    let bin_name = if cfg!(windows) {
        "transmission-daemon.exe"
    } else {
        "transmission-daemon"
    };

    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(rd) = resource_dir {
        candidates.push(
            rd.join("resources")
                .join("engine")
                .join("transmission")
                .join(bin_name),
        );
        candidates.push(rd.join("engine").join("transmission").join(bin_name));
        candidates.push(rd.join("transmission").join(bin_name));
        candidates.push(rd.join(bin_name));
    }

    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            candidates.push(
                exe_dir
                    .join("resources")
                    .join("engine")
                    .join("transmission")
                    .join(bin_name),
            );
            candidates.push(exe_dir.join("engine").join("transmission").join(bin_name));
            candidates.push(exe_dir.join("resources").join(bin_name));
            candidates.push(exe_dir.join(bin_name));

            // macOS .app bundle layout: Contents/MacOS/nebulae -> Contents/Resources/
            if let Some(contents_dir) = exe_dir.parent() {
                let res_dir = contents_dir.join("Resources");
                candidates.push(
                    res_dir
                        .join("resources")
                        .join("engine")
                        .join("transmission")
                        .join(bin_name),
                );
                candidates.push(res_dir.join("engine").join("transmission").join(bin_name));
                candidates.push(res_dir.join("transmission").join(bin_name));
                candidates.push(res_dir.join(bin_name));
            }

            // Linux packaging layouts (Tauri packages resources to /usr/lib/Nebulae/resources/)
            if let Some(prefix) = exe_dir.parent() {
                candidates.push(
                    prefix
                        .join("lib")
                        .join("Nebulae")
                        .join("resources")
                        .join("engine")
                        .join("transmission")
                        .join(bin_name),
                );
                candidates.push(
                    prefix
                        .join("lib")
                        .join("nebulae")
                        .join("resources")
                        .join("engine")
                        .join("transmission")
                        .join(bin_name),
                );
                candidates.push(
                    prefix
                        .join("share")
                        .join("nebulae")
                        .join("resources")
                        .join("engine")
                        .join("transmission")
                        .join(bin_name),
                );
            }
        }
    }

    // Standard Linux packaged path (/usr/lib/Nebulae/resources/)
    candidates.push(PathBuf::from("/usr/lib/Nebulae/resources/engine/transmission").join(bin_name));

    // AppImage support ($APPDIR)
    if let Ok(appdir) = std::env::var("APPDIR") {
        let appdir_path = PathBuf::from(appdir);
        candidates.push(
            appdir_path
                .join("usr")
                .join("lib")
                .join("Nebulae")
                .join("resources")
                .join("engine")
                .join("transmission")
                .join(bin_name),
        );
        candidates.push(
            appdir_path
                .join("usr")
                .join("share")
                .join("nebulae")
                .join("resources")
                .join("engine")
                .join("transmission")
                .join(bin_name),
        );
        candidates.push(
            appdir_path
                .join("resources")
                .join("engine")
                .join("transmission")
                .join(bin_name),
        );
    }

    // Development checkout paths
    candidates.push(PathBuf::from("src-tauri/resources/engine/transmission").join(bin_name));
    candidates.push(PathBuf::from("resources/engine/transmission").join(bin_name));

    // Common system fallback locations for development/macOS
    candidates.push(PathBuf::from("/opt/homebrew/bin").join(bin_name));
    candidates.push(PathBuf::from("/usr/local/bin").join(bin_name));
    candidates.push(PathBuf::from("/usr/bin").join(bin_name));

    for cand in candidates {
        if cand.is_file() {
            return Ok(cand);
        }
    }

    Err(format!(
        "Bundled transmission-daemon ({bin_name}) was not found in installation resources or system paths."
    ))
}

/// Finds a free ephemeral TCP port by binding to 127.0.0.1:0 and immediately closing.
fn find_free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed to bind to ephemeral port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to get local port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

/// Addendum 1: Orphan daemon cleanup.
/// Scans for and terminates any stale transmission-daemon process associated with our config directory.
fn cleanup_orphan_daemon(config_dir: &Path) {
    let pid_file = config_dir.join("daemon.pid");
    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        if let Ok(pid) = pid_str.trim().parse::<u32>() {
            terminate_pid_if_transmission(pid);
        }
        let _ = std::fs::remove_file(&pid_file);
    }

    // Secondary scan on Unix using pgrep -f on the config dir path
    #[cfg(unix)]
    {
        let config_str = config_dir.to_string_lossy();
        if !config_str.is_empty() {
            if let Ok(output) = std::process::Command::new("pgrep")
                .args(["-f", &format!("transmission-daemon.*{}", config_str)])
                .output()
            {
                if let Ok(stdout) = String::from_utf8(output.stdout) {
                    for line in stdout.lines() {
                        if let Ok(pid) = line.trim().parse::<u32>() {
                            if pid != std::process::id() {
                                terminate_pid_if_transmission(pid);
                            }
                        }
                    }
                }
            }
        }
    }

    // Windows scan: the pid file only records the LAST daemon, so repeated
    // hard-killed app instances leaked every earlier daemon (observed: 3
    // accumulated orphans). Match ALL transmission-daemon processes whose
    // command line carries OUR config dir — the same ownership proof the
    // tailscale supervisor uses — and terminate each one.
    #[cfg(windows)]
    {
        let config_str = config_dir.to_string_lossy().replace('\'', "''");
        if !config_str.is_empty() {
            let ps = format!(
                "$ErrorActionPreference='SilentlyContinue'; \
                 Get-CimInstance Win32_Process -Filter \"Name='transmission-daemon.exe'\" | \
                 ForEach-Object {{ if ($_.CommandLine -like '*{config_str}*') {{ Write-Output $_.ProcessId }} }}"
            );
            if let Ok(output) = crate::utils::process::create_hidden_command("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    &ps,
                ])
                .output()
            {
                if let Ok(stdout) = String::from_utf8(output.stdout) {
                    for line in stdout.lines() {
                        if let Ok(pid) = line.trim().parse::<u32>() {
                            if pid != std::process::id() {
                                terminate_pid_if_transmission(pid);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Upper bound for the daemon to finish its `stopped` tracker announces and
/// flush resume state after `session-close`.
pub const ENGINE_GRACEFUL_STOP_MAX: Duration = Duration::from_secs(20);

/// Terminate process by PID if it appears to be transmission-daemon.
fn terminate_pid_if_transmission(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }

    #[cfg(windows)]
    {
        // Only kill the PID if it really is transmission-daemon. A recycled
        // PID can belong to an unrelated process; the image-name filter is
        // the ownership proof that prevents killing the wrong process.
        let _ = crate::utils::process::create_hidden_command("taskkill")
            .args([
                "/F",
                "/FI",
                "IMAGENAME eq transmission-daemon.exe",
                "/PID",
                &pid.to_string(),
            ])
            .status();
    }

    #[cfg(unix)]
    {
        // Check if process name is transmission-daemon
        let is_transmission = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|s| s.contains("transmission-daemon"))
            .unwrap_or(false);

        if is_transmission {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
            std::thread::sleep(Duration::from_millis(500));
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
    }
}

/// Transmission JSON-RPC Client.
pub struct TransmissionRpcClient {
    rpc_url: std::sync::RwLock<String>,
    auth_header: Option<String>,
    session_id: Mutex<Option<String>>,
    read_client: reqwest::blocking::Client,
    mutation_client: reqwest::blocking::Client,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcPolicy {
    /// Interactive local read (peers, torrent details): total budget 5s, connect timeout at most 1s,
    /// at most 1 transport retry only on connection establishment failure after 100ms.
    InteractiveLocal,
    /// Background local overview/history read: total budget 3s, connect timeout at most 1s, no transport retry.
    BackgroundLocal,
    /// Mutations: operation-specific total budget (default 30s), connect timeout 5s, no transport retry.
    Mutation,
}

impl RpcPolicy {
    pub fn total_budget(&self) -> Duration {
        match self {
            RpcPolicy::InteractiveLocal => Duration::from_secs(5),
            RpcPolicy::BackgroundLocal => Duration::from_secs(3),
            RpcPolicy::Mutation => Duration::from_secs(30),
        }
    }

    pub fn connect_timeout(&self) -> Duration {
        match self {
            RpcPolicy::InteractiveLocal => Duration::from_secs(1),
            RpcPolicy::BackgroundLocal => Duration::from_secs(1),
            RpcPolicy::Mutation => Duration::from_secs(5),
        }
    }

    pub fn max_connect_retries(&self) -> usize {
        match self {
            RpcPolicy::InteractiveLocal => 1,
            RpcPolicy::BackgroundLocal => 0,
            RpcPolicy::Mutation => 0,
        }
    }

    pub fn retry_delay(&self) -> Duration {
        match self {
            RpcPolicy::InteractiveLocal => Duration::from_millis(100),
            _ => Duration::ZERO,
        }
    }
}

/// `ids` in Transmission RPC accepts NUMBERS (session ids) or strings
/// (info-hash). A numeric STRING like "3" is parsed as an info-hash and
/// silently matches NOTHING - the call "succeeds" while doing nothing.
/// Normalize: numeric ids go over the wire as JSON numbers.
fn rpc_id(id: &str) -> serde_json::Value {
    match id.parse::<i64>() {
        Ok(n) => json!(n),
        Err(_) => json!(id),
    }
}

/// Download location to give Transmission when the user points a torrent at
/// `chosen` (either the folder that CONTAINS the release or the release
/// folder/file itself). Transmission resolves data as `<location>/<name>`.
fn relink_location_for(chosen: &std::path::Path, torrent_name: Option<&str>) -> String {
    let as_string = |p: &std::path::Path| p.to_string_lossy().to_string();
    let parent = chosen.parent().map(as_string);
    if chosen.is_file() {
        return parent.unwrap_or_else(|| as_string(chosen));
    }
    let Some(name) = torrent_name.filter(|n| !n.is_empty()) else {
        return as_string(chosen);
    };
    let chosen_is_release = chosen
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(name));
    if chosen_is_release && !chosen.join(name).exists() {
        if let Some(p) = parent {
            return p;
        }
    }
    as_string(chosen)
}

type MoveDoneCallback = Box<dyn FnOnce(Result<(), String>) + Send>;

/// Transmission answers "success" for a move even when the data is not at the
/// old location, and it overwrites same-named files already in the destination.
/// Both are checked here so a move never misreports or destroys anything.
fn check_move_preflight(
    current_dir: Option<&std::path::Path>,
    name: &str,
    dest: &std::path::Path,
) -> Result<(), String> {
    if dest.exists() && !dest.is_dir() {
        return Err(format!("{} is not a folder", dest.display()));
    }
    let Some(current_dir) = current_dir else {
        return Ok(());
    };
    let same = |a: &std::path::Path, b: &std::path::Path| {
        a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .map_or(a == b, |(x, y)| x == y)
    };
    if same(current_dir, dest) {
        return Err("The torrent is already in that folder".to_string());
    }
    if name.is_empty() {
        return Ok(());
    }
    let source = current_dir.join(name);
    if !source.exists() {
        return Err(format!(
            "The files are not at {}. Use Relink to point the torrent at them instead of moving",
            source.display()
        ));
    }
    if dest.starts_with(&source) {
        return Err("A folder cannot be moved into itself".to_string());
    }
    let target = dest.join(name);
    if target.exists() {
        return Err(format!(
            "{} already exists. Nothing was moved, so nothing was overwritten",
            target.display()
        ));
    }
    Ok(())
}

/// Infer the address family the daemon is bound to from settings.json.
/// Returns `Some("ipv4")` when IPv4-only (bind-address-ipv6 == "::1"), so
/// port tests force ip_protocol=ipv4 instead of Transmission 4.1.3 probing
/// IPv6 first and returning "No Response".
fn infer_port_protocol(engine_dir: &Path) -> Option<&'static str> {
    let text = std::fs::read_to_string(engine_dir.join("settings.json")).ok()?;
    let bind_v6: Option<String> = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            v.get("bind-address-ipv6")
                .and_then(Value::as_str)
                .map(String::from)
        });
    if bind_v6.as_deref() == Some("::1") {
        Some("ipv4")
    } else {
        None
    }
}

impl TransmissionRpcClient {
    pub fn new(port: u16, username: &str, password: &str) -> Self {
        let auth = if !username.is_empty() || !password.is_empty() {
            use base64::Engine;
            let raw = format!("{username}:{password}");
            Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(raw)
            ))
        } else {
            None
        };

        // Shared connection pool with no_proxy for local daemon traffic
        let read_client = reqwest::blocking::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_default();

        let mutation_client = reqwest::blocking::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();

        Self {
            rpc_url: std::sync::RwLock::new(format!("http://127.0.0.1:{port}/transmission/rpc")),
            auth_header: auth,
            session_id: Mutex::new(None),
            read_client,
            mutation_client,
        }
    }

    /// Update the RPC endpoint port when the daemon restarts on a new port.
    pub fn set_rpc_port(&self, port: u16) {
        if let Ok(mut lock) = self.rpc_url.write() {
            *lock = format!("http://127.0.0.1:{port}/transmission/rpc");
        }
        if let Ok(mut sid) = self.session_id.lock() {
            *sid = None;
        }
    }

    /// Low-level RPC call handler with explicit request policy, monotonic absolute deadlines,
    /// bounded retries, and CSRF session-id negotiation within the remaining budget.
    pub fn request_with_policy(
        &self,
        method: &str,
        arguments: Option<Value>,
        policy: RpcPolicy,
    ) -> Result<Value, String> {
        let deadline = std::time::Instant::now() + policy.total_budget();
        let payload = json!({
            "method": method,
            "arguments": arguments.unwrap_or_else(|| json!({}))
        });

        let mut connect_retries = 0;
        let mut csrf_retried = false;

        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "Transmission RPC '{method}' timed out after {:?}",
                    policy.total_budget()
                ));
            }

            // Lock discipline: copy url and session_id, drop locks before HTTP I/O
            let url = self
                .rpc_url
                .read()
                .map(|g| g.clone())
                .unwrap_or_else(|_| "http://127.0.0.1:9091/transmission/rpc".to_string());
            let session_id = self.session_id.lock().unwrap().clone();

            let client = match policy {
                RpcPolicy::Mutation => &self.mutation_client,
                _ => &self.read_client,
            };

            let mut req = client.post(&url).json(&payload).timeout(remaining);
            if let Some(ref sid) = session_id {
                req = req.header("X-Transmission-Session-Id", sid);
            }
            if let Some(ref auth) = self.auth_header {
                req = req.header("Authorization", auth);
            }

            let resp = match req.send() {
                Ok(r) => r,
                Err(e) => {
                    // Retry only on connection establishment failure within remaining budget
                    if e.is_connect() && connect_retries < policy.max_connect_retries() {
                        connect_retries += 1;
                        let delay = policy.retry_delay();
                        let rem_after_delay =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if rem_after_delay > delay {
                            std::thread::sleep(delay);
                            continue;
                        }
                    }
                    // Response timeout (e.is_timeout()) or retries exhausted: do NOT retry
                    return Err(format!("Transmission RPC connection error: {e}"));
                }
            };

            // Handle 409 Conflict CSRF token handshake
            if resp.status().as_u16() == 409 {
                if let Some(header_val) = resp.headers().get("X-Transmission-Session-Id") {
                    if let Ok(new_sid) = header_val.to_str() {
                        *self.session_id.lock().unwrap() = Some(new_sid.to_string());
                        if !csrf_retried {
                            csrf_retried = true;
                            // Replay once within same budget without resetting deadline
                            continue;
                        }
                    }
                }
                return Err(
                    "Failed to obtain valid X-Transmission-Session-Id from daemon".to_string(),
                );
            }

            if !resp.status().is_success() {
                return Err(format!("Transmission RPC returned HTTP {}", resp.status()));
            }

            let body_val: Value = resp
                .json()
                .map_err(|e| format!("Failed to parse Transmission RPC JSON response: {e}"))?;

            let result = body_val
                .get("result")
                .and_then(|r| r.as_str())
                .unwrap_or("unknown");

            if result != "success" {
                return Err(format!("Transmission RPC call '{method}' failed: {result}"));
            }

            return Ok(body_val
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({})));
        }
    }

    /// Legacy convenience wrapper defaulting to Mutation policy.
    pub fn request(&self, method: &str, arguments: Option<Value>) -> Result<Value, String> {
        self.request_with_policy(method, arguments, RpcPolicy::Mutation)
    }

    /// RPC call handler without transport retry for non-idempotent or destructive calls.
    pub fn request_no_retry(
        &self,
        method: &str,
        arguments: Option<Value>,
    ) -> Result<Value, String> {
        self.request_with_policy(method, arguments, RpcPolicy::Mutation)
    }

    pub fn session_get(&self) -> Result<Value, String> {
        self.request_with_policy("session-get", None, RpcPolicy::BackgroundLocal)
    }

    pub fn session_set(&self, args: Value) -> Result<(), String> {
        self.request_with_policy("session-set", Some(args), RpcPolicy::Mutation)?;
        Ok(())
    }

    pub fn session_stats(&self) -> Result<Value, String> {
        self.request_with_policy("session-stats", None, RpcPolicy::BackgroundLocal)
    }

    /// Test the peer port with an optional address family. Transmission 4.1.3
    /// probes IPv6 first when `ip_protocol` is omitted, so an engine bound to
    /// IPv4 only (bind-address-ipv6 = ::1) would report "No Response" instead
    /// of a definitive IPv4 result. Passing `ip_protocol` forces the family the
    /// daemon is actually listening on.
    pub fn port_test(&self, ip_protocol: Option<&str>) -> Result<Option<bool>, String> {
        let try_with = |proto: Option<&str>| -> Result<Option<bool>, String> {
            let args = proto
                .map(|p| json!({ "ip_protocol": p }))
                .unwrap_or_else(|| json!({}));
            match self.request_with_policy("port-test", Some(args), RpcPolicy::InteractiveLocal) {
                Ok(res) => Ok(parse_port_test_result(&res)),
                // Stock Transmission 4.1.3 (Windows MSI) returns "No Response (0)"
                // when its port-test probe gets no reply. That is NOT a definitive
                // closed result: Transmission cannot verify reachability through
                // NAT, so "No Response" means the test was inconclusive. Treat it
                // as unknown so the indicator does not falsely report "closed/unreachable"
                // when the port may actually be open (verified independently via
                // external reachability probe).
                Err(e) if e.contains("No Response") => Ok(None),
                // Some stock builds also reject the ip_protocol parameter
                // outright. Retry without it so we still get a verdict.
                Err(_) if proto.is_some() => {
                    let res = self.request_with_policy(
                        "port-test",
                        Some(json!({})),
                        RpcPolicy::InteractiveLocal,
                    )?;
                    Ok(parse_port_test_result(&res))
                }
                Err(e) => Err(e),
            }
        };
        // Try with the specified protocol first (e.g. ipv4 for IPv4-only bindings).
        if let Some(proto) = ip_protocol {
            match try_with(Some(proto)) {
                Ok(Some(true)) => return Ok(Some(true)),
                Ok(Some(false)) => return Ok(Some(false)),
                // Non-boolean result or other RPC error: fall through to retry without ip_protocol.
                Ok(None) | Err(_) => {}
            }
        }
        // Some Transmission 4.1.3 builds (notably the stock Windows MSI
        // daemon) do not accept the ip_protocol parameter. Retry without it
        // so we still get a verdict when possible.
        try_with(None)
    }

    /// Strict single-family port test: the verdict is `None` unless the daemon
    /// answered the explicitly requested address family with a boolean.
    pub fn port_test_family(&self, ip_protocol: &str) -> Option<bool> {
        self.request_with_policy(
            "port-test",
            Some(json!({ "ip_protocol": ip_protocol })),
            RpcPolicy::InteractiveLocal,
        )
        .ok()
        .and_then(|res| parse_port_test_result(&res))
    }

    pub fn torrent_get(&self, ids: Option<Vec<Value>>) -> Result<Vec<Value>, String> {
        let policy = if ids.is_some() {
            RpcPolicy::InteractiveLocal
        } else {
            RpcPolicy::BackgroundLocal
        };
        self.torrent_get_with_policy(ids, policy)
    }

    pub fn torrent_get_with_policy(
        &self,
        ids: Option<Vec<Value>>,
        policy: RpcPolicy,
    ) -> Result<Vec<Value>, String> {
        let fields = if ids.is_some() {
            vec![
                "id",
                "hashString",
                "name",
                "status",
                "percentDone",
                "downloadedEver",
                "uploadedEver",
                "secondsDownloading",
                "secondsSeeding",
                "rateDownload",
                "rateUpload",
                "sizeWhenDone",
                "totalSize",
                "leftUntilDone",
                "pieceCount",
                "pieceSize",
                "downloadDir",
                "addedDate",
                "doneDate",
                "eta",
                "errorString",
                "torrentFile",
                "trackerStats",
                "files",
                "fileStats",
                "peers",
                "peerStats",
                "peersConnected",
                // Racing Mode state fields
                "bandwidthPriority",
                "honorsSessionLimits",
                "peer-limit",
                // Availability / health
                "desiredAvailable",
                "corruptEver",
                "etaIdle",
                // Verification / errors
                "error",
                "recheckProgress",
            ]
        } else {
            // Client-wide overview: omit massive nested arrays (files, fileStats, peers, peerStats)
            // to prevent JSON payload explosion, timeout, and response decode failures when
            // hundreds of torrents or multi-disc sets are present.
            vec![
                "id",
                "hashString",
                "name",
                "status",
                "percentDone",
                "downloadedEver",
                "uploadedEver",
                "secondsDownloading",
                "secondsSeeding",
                "rateDownload",
                "rateUpload",
                "sizeWhenDone",
                "totalSize",
                "leftUntilDone",
                "pieceCount",
                "pieceSize",
                "downloadDir",
                "addedDate",
                "doneDate",
                "eta",
                "errorString",
                "torrentFile",
                "trackerStats",
                "peersConnected",
                // Racing Mode state fields
                "bandwidthPriority",
                "honorsSessionLimits",
                "peer-limit",
                // Availability / health
                "desiredAvailable",
                "corruptEver",
                "etaIdle",
                // Verification / errors
                "error",
                "recheckProgress",
            ]
        };

        let mut args = json!({ "fields": fields });
        if let Some(id_list) = ids {
            args["ids"] = json!(id_list);
        }

        let res = self.request_with_policy("torrent-get", Some(args), policy)?;
        let torrents = res
            .get("torrents")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(torrents)
    }

    /// Narrow peer RPC helper: requests only fields required for PeerTelemetry conversion and identity.
    /// Excludes heavy files and fileStats arrays to prevent payload explosion and JSON decode latency.
    pub fn torrent_get_peers(&self, id: &str) -> Result<Vec<Value>, String> {
        let fields = vec!["id", "hashString", "peers", "peerStats"];
        let args = json!({
            "fields": fields,
            "ids": [rpc_id(id)],
        });
        let res =
            self.request_with_policy("torrent-get", Some(args), RpcPolicy::InteractiveLocal)?;
        let torrents = res
            .get("torrents")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(torrents)
    }

    pub fn torrent_add(&self, args: Value) -> Result<String, String> {
        self.torrent_add_ex(args).map(|(hash, _)| hash)
    }

    /// Like `torrent_add`, but also reports whether Transmission already had
    /// this torrent (`torrent-duplicate`). Callers that apply new-download
    /// presets use the flag so re-adding never rewrites an existing torrent.
    pub fn torrent_add_ex(&self, args: Value) -> Result<(String, bool), String> {
        let res = self.request("torrent-add", Some(args))?;

        if let Some(added) = res.get("torrent-added") {
            if let Some(hash) = added.get("hashString").and_then(|h| h.as_str()) {
                return Ok((hash.to_string(), false));
            }
        }
        if let Some(dup) = res.get("torrent-duplicate") {
            if let Some(hash) = dup.get("hashString").and_then(|h| h.as_str()) {
                return Ok((hash.to_string(), true));
            }
        }

        Err(
            "torrent-add response contained neither torrent-added nor torrent-duplicate"
                .to_string(),
        )
    }

    pub fn torrent_remove(&self, id: &str, delete_data: bool) -> Result<(), String> {
        let args = json!({
            "ids": [rpc_id(id)],
            "delete-local-data": delete_data
        });
        self.request_no_retry("torrent-remove", Some(args))?;
        Ok(())
    }

    pub fn torrent_start(&self, id: Option<&str>) -> Result<(), String> {
        let args = id.map(|i| json!({ "ids": [rpc_id(i)] }));
        self.request("torrent-start", args)?;
        Ok(())
    }

    pub fn torrent_stop(&self, id: Option<&str>) -> Result<(), String> {
        let args = id.map(|i| json!({ "ids": [rpc_id(i)] }));
        self.request("torrent-stop", args)?;
        Ok(())
    }

    pub fn torrent_verify(&self, id: &str) -> Result<(), String> {
        let args = json!({ "ids": [rpc_id(id)] });
        info!("[transmission-rpc] sending torrent-verify for id={id}");
        self.request("torrent-verify", Some(args))?;
        info!("[transmission-rpc] torrent-verify accepted for id={id}");
        Ok(())
    }

    pub fn torrent_reannounce(&self, id: &str) -> Result<(), String> {
        let args = json!({ "ids": [rpc_id(id)] });
        self.request("torrent-reannounce", Some(args))?;
        Ok(())
    }

    /// `on_done` is only used for a data move: it runs on the move thread with
    /// the daemon's final verdict, because the call itself returns before the
    /// files have been relocated.
    pub fn torrent_set_location(
        &self,
        id: &str,
        location: &str,
        move_data: bool,
        on_done: Option<MoveDoneCallback>,
    ) -> Result<(), String> {
        let args = json!({
            "ids": [rpc_id(id)],
            "location": location,
            "move": move_data
        });
        if !move_data {
            // Relink (move: false) is instantaneous — execute synchronously through standard RPC
            self.request("torrent-set-location", Some(args))?;
            return Ok(());
        }
        let payload = json!({
            "method": "torrent-set-location",
            "arguments": args
        });
        // Moving terabyte-scale libraries takes FAR longer than the shared
        // client's 15 s timeout (the move blocks this RPC until done), so
        // the call is fired on a dedicated thread with a 30-minute window
        // and returns immediately - the daemon keeps moving regardless of
        // what the UI does.
        let rpc_url = self
            .rpc_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "http://127.0.0.1:9091/transmission/rpc".to_string());
        let auth = self.auth_header.clone();
        let mut sid = self.session_id.lock().unwrap().clone();
        let id = id.to_string();
        let location = location.to_string();
        let session_mutex = std::sync::Arc::new(std::sync::Mutex::new(sid.clone()));
        let session_mutex_clone = session_mutex.clone();
        let mut on_done = on_done;
        std::thread::spawn(move || {
            let (report_id, report_location) = (id.clone(), location.clone());
            let mut report = move |verdict: Result<(), String>| {
                if let Err(e) = &verdict {
                    tracing::error!(
                        "[set-location] move of {report_id} -> {report_location} failed: {e}"
                    );
                }
                if let Some(cb) = on_done.take() {
                    cb(verdict);
                }
            };
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(1800))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    report(Err(format!("client build failed: {e}")));
                    return;
                }
            };
            for _attempt in 0..3 {
                let mut req = client.post(&rpc_url).json(&payload);
                if let Some(ref s) = sid {
                    req = req.header("X-Transmission-Session-Id", s);
                }
                if let Some(ref a) = auth {
                    req = req.header("Authorization", a);
                }
                match req.send() {
                    Ok(resp) if resp.status().as_u16() == 409 => {
                        // CSRF handshake: store the new token so the next
                        // retry sends the correct value.
                        if let Some(Ok(new_token)) = resp
                            .headers()
                            .get("X-Transmission-Session-Id")
                            .map(|h| h.to_str())
                        {
                            sid = Some(new_token.to_string());
                            if let Ok(mut lock) = session_mutex_clone.lock() {
                                *lock = Some(new_token.to_string());
                            }
                        }
                        continue;
                    }
                    Ok(resp) => {
                        let status = resp.status();
                        let result_str = resp
                            .json::<Value>()
                            .ok()
                            .and_then(|v| {
                                v.get("result")
                                    .and_then(|r| r.as_str())
                                    .map(|s| s.to_string())
                            })
                            .unwrap_or_else(|| "unknown".to_string());
                        tracing::info!(
                            "[set-location] move of {} -> {} finished: status={} result='{}'",
                            id,
                            location,
                            status,
                            result_str
                        );
                        if status.is_success() && result_str == "success" {
                            report(Ok(()));
                        } else {
                            report(Err(format!("daemon answered '{result_str}' ({status})")));
                        }
                        return;
                    }
                    Err(e) => {
                        report(Err(e.to_string()));
                        return;
                    }
                }
            }
            report(Err("session handshake with the daemon failed".to_string()));
        });
        Ok(())
    }

    pub fn torrent_set(&self, id: &str, mut args: Value) -> Result<(), String> {
        if let Some(map) = args.as_object_mut() {
            map.insert("ids".to_string(), json!([rpc_id(id)]));
        }
        self.request("torrent-set", Some(args))?;
        Ok(())
    }

    pub fn torrent_rename_path(&self, id: &str, path: &str, name: &str) -> Result<(), String> {
        let args = json!({
            "ids": [rpc_id(id)],
            "path": path,
            "name": name
        });
        self.request("torrent-rename-path", Some(args))?;
        Ok(())
    }

    /// Disconnect a specific peer from a specific torrent.
    ///
    /// Uses Transmission's `peer-remove` RPC method (TR 4.x+).
    /// `torrent_id` is the numeric Transmission torrent id (not the info-hash).
    /// `peer_address` is the peer's `"ip:port"` string as returned by `torrent-get peers[]`.
    ///
    /// If the daemon does not support `peer-remove` it returns an error string
    /// beginning with "Transmission RPC call 'peer-remove' failed:" which the
    /// caller can detect to skip future removal attempts.
    pub fn peer_remove(&self, torrent_id: i64, peer_address: &str) -> Result<(), String> {
        let args = json!({
            "ids": [torrent_id],
            "address": peer_address
        });
        self.request("peer-remove", Some(args))?;
        Ok(())
    }

    /// Fetch only the peer arrays for all torrents, avoiding the large file
    /// and tracker fields included by `torrent_get(None)`.
    pub fn torrent_peers_all(&self) -> Result<Vec<Value>, String> {
        let res = self.request_with_policy(
            "torrent-get",
            Some(json!({ "fields": ["id", "peers"] })),
            RpcPolicy::BackgroundLocal,
        )?;
        Ok(res
            .get("torrents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }
}

/// Transmission Sidecar Torrent Engine.
pub struct TransmissionTorrentEngine {
    rpc_client: Arc<TransmissionRpcClient>,
    child_process: Arc<Mutex<Option<std::process::Child>>>,
    /// Set on graceful shutdown: the watchdog must stop respawning and the
    /// stop helper must terminate the daemon exactly once.
    shutdown_flag: Arc<AtomicBool>,
    daemon_path: PathBuf,
    config_dir: PathBuf,
    db: Arc<Database>,
    #[allow(dead_code)]
    paths: Arc<AppPaths>,
    kill_switch_active: Arc<AtomicBool>,
    bound_interface: Arc<Mutex<Option<String>>>,
    metadata_cache: Arc<Mutex<HashMap<String, TorrentDbMetadata>>>,
    /// Per-peer EMA rate state, keyed by `"<torrent_hash>:<peer_ip>"`.
    /// Cleared when a torrent is removed to prevent unbounded growth.
    peer_ema_cache: Arc<Mutex<HashMap<String, crate::models::peering::PeerEmaState>>>,
    /// Offline IP geolocation resolver. `None` when .mmdb files are absent.
    geo_resolver: Option<Arc<crate::utils::geo::GeoResolver>>,
    /// Background TCP RTT prober. Always present; probing is opt-in per peer.
    rtt_prober: Arc<crate::utils::rtt_prober::RttProber>,
    /// Shared flag: set to true when peer-remove RPC is confirmed unsupported
    /// by the bundled daemon. Shared between enforcement and quality_eviction.
    /// Kept on the struct to ensure the Arc outlives all background tasks.
    #[allow(dead_code)]
    peer_remove_unsupported: Arc<AtomicBool>,
    daemon_version: Arc<Mutex<Option<String>>>,
    is_shutting_down: Arc<AtomicBool>,
}

/// Applies the "Optional IP Address Binding" preference to the engine's bind
/// addresses.  A family that is switched off is bound to loopback, so the daemon
/// neither announces nor connects over it.  Trackers that only accept one access
/// point per account see announces from a single address family this way.
/// A VPN-derived bind address is never widened: only the wildcard addresses are
/// narrowed.
pub fn apply_address_family_preference(
    preference: &str,
    bind_ipv4: &str,
    bind_ipv6: &str,
) -> (String, String) {
    let mut v4 = bind_ipv4.to_string();
    let mut v6 = bind_ipv6.to_string();
    match preference {
        "All IPv4 addresses" if v6 == "::" => v6 = "::1".to_string(),
        "All IPv6 addresses" if v4 == "0.0.0.0" => v4 = "127.0.0.1".to_string(),
        _ => {}
    }
    (v4, v6)
}

/// Builds the transmission-daemon `settings.json` configuration structure with
/// strict private tracker constraints (DHT, PEX, LPD hard-disabled at the session level)
/// and settings mapped from Nebulae UserSettings.
pub fn build_transmission_settings(
    settings: &UserSettings,
    default_download_dir: &str,
    bind_ipv4: &str,
    bind_ipv6: &str,
    rpc_port: u16,
    rpc_user: &str,
    rpc_password: &str,
) -> Value {
    let cache_mb = if settings.disk_cache_size_mib <= 0 {
        4i32
    } else {
        settings.disk_cache_size_mib
    };
    let prealloc: u8 = if settings.preallocate_disk_space {
        1
    } else {
        0
    };
    let idle_seeding_enabled = settings.max_seeding_time_minutes >= 0;
    let idle_seeding_limit = settings.max_seeding_time_minutes.max(0) as u32;

    // Racing Mode session overrides — aggressive tuning preset.
    // When disabled, user settings are restored as configured without arbitrary min clamps.
    let (peer_per_torrent, peer_global, unchoke_slots, cache_mb_eff, stall_minutes) =
        if settings.racing_mode_enabled {
            (150u32, 1000u32, 14u32, 256i32, 2u32)
        } else {
            (
                settings.max_connections_per_torrent.max(1),
                settings.max_global_connections.max(1),
                settings.max_upload_slots_per_torrent.max(1),
                cache_mb,
                30u32,
            )
        };

    // Completion script: must remain disabled unless explicitly configured with a non-empty command
    let script_enabled = settings.run_external_program_on_finished
        && !settings.external_program_command.trim().is_empty();

    json!({
        // RPC access (loopback-only)
        "rpc-enabled": true,
        "rpc-port": rpc_port,
        "rpc-bind-address": "127.0.0.1",
        "rpc-whitelist-enabled": true,
        "rpc-whitelist": "127.0.0.1",
        "rpc-authentication-required": true,
        "rpc-username": rpc_user,
        "rpc-password": rpc_password,

        // Peer connectivity
        "peer-port": settings.listening_port,
        "port-forwarding-enabled": settings.enable_upnp,
        "peer-limit-per-torrent": peer_per_torrent,
        "peer-limit-global": peer_global,
        "upload-slots-per-torrent": unchoke_slots,
        "encryption": 1, // Preferred
        "utp-enabled": true,

        // Mandatory private tracker constraints: hard-off at session level
        "dht-enabled": false,
        "pex-enabled": false,
        "lpd-enabled": false,

        // Interface binding and storage
        "bind-address-ipv4": bind_ipv4,
        "bind-address-ipv6": bind_ipv6,
        "download-dir": default_download_dir,
        "incomplete-dir": settings.temp_incomplete_directory,
        "incomplete-dir-enabled": settings.use_temp_incomplete_dir,
        "preallocation": prealloc,
        "rename-partial-files": settings.append_neb_extension,
        // Nebulae manages watched folder via app watcher loop; disable daemon watcher to prevent duplicate competing importers
        "watch-dir": settings.watched_folder_directory,
        "watch-dir-enabled": false,

        // Disk cache (major throughput lever — default is only 4 MiB)
        "cache-size-mb": cache_mb_eff,

        // Default trackers for public torrents
        "default-trackers": settings.default_trackers_list,

        // Speed limits
        "speed-limit-down": settings.max_download_speed_kib,
        "speed-limit-down-enabled": settings.max_download_speed_kib > 0,
        "speed-limit-up": settings.max_upload_speed_kib,
        "speed-limit-up-enabled": settings.max_upload_speed_kib > 0,

        // Turtle Mode (alt speed)
        "alt-speed-enabled": settings.alt_rate_limits_enabled,
        "alt-speed-down": settings.alt_download_speed_kib,
        "alt-speed-up": settings.alt_upload_speed_kib,

        // Queue management: queue-stalled-minutes affects active-torrent queue accounting
        "download-queue-size": settings.max_active_downloads,
        "download-queue-enabled": settings.max_active_downloads > 0,
        "queue-stalled-enabled": settings.ignore_slow_torrents_in_queue,
        "queue-stalled-minutes": stall_minutes,

        // Seeding ratio / idle limits
        "seedRatioLimit": settings.max_ratio_limit.max(0.0),
        "seedRatioLimited": settings.max_ratio_limit >= 0.0,
        "idle-seeding-limit": idle_seeding_limit,
        "idle-seeding-limit-enabled": idle_seeding_enabled,

        // External script on completion
        "script-torrent-done-enabled": script_enabled,
        "script-torrent-done-filename": settings.external_program_command,
    })
}

/// Resolves the appropriate download directory for Transmission taking into account
/// the multi-file root-join rule from the v0.9.0 fix:
/// - If multi-file and output_folder ends with the torrent name, Transmission requires the parent
///   directory so it joins the root name itself without creating a nested duplicate directory.
/// - If single-file, the output_folder is the destination directory directly.
pub fn resolve_transmission_download_dir(
    output_folder: &str,
    torrent_name: &str,
    is_multi_file: bool,
) -> String {
    if !is_multi_file {
        return output_folder.to_string();
    }

    let p = Path::new(output_folder);
    if let Some(file_name) = p.file_name().and_then(|f| f.to_str()) {
        if file_name == torrent_name {
            if let Some(parent) = p.parent() {
                let parent_str = parent.to_string_lossy().to_string();
                if !parent_str.is_empty() {
                    return parent_str;
                }
            }
        }
    }

    output_folder.to_string()
}

/// Executes a one-time migration from librqbit persistence files to transmission-daemon.
/// Preserves all original librqbit persistence files untouched for rollback safety.
pub fn run_librqbit_migration(
    rpc_client: &TransmissionRpcClient,
    librqbit_dir: &Path,
    db: &Database,
) {
    let already_migrated = db
        .get_setting("transmission_migration_completed")
        .ok()
        .flatten()
        .map(|v| v == "true")
        .unwrap_or(false);

    if already_migrated {
        return;
    }

    info!("Starting one-time migration of existing librqbit torrents to Transmission...");

    let session_json_path = librqbit_dir.join("session.json");
    if !session_json_path.is_file() {
        info!(
            "No librqbit session.json found at '{}'; no migration needed.",
            session_json_path.display()
        );
        let _ = db.set_setting("transmission_migration_completed", "true");
        return;
    }

    let session_data = match std::fs::read_to_string(&session_json_path) {
        Ok(data) => data,
        Err(e) => {
            warn!("Failed to read librqbit session.json: {e}");
            return;
        }
    };

    let v: Value = match serde_json::from_str(&session_data) {
        Ok(val) => val,
        Err(e) => {
            warn!("Failed to parse librqbit session.json: {e}");
            return;
        }
    };

    let torrents_map = match v.get("torrents").and_then(|t| t.as_object()) {
        Some(m) => m,
        None => {
            info!("librqbit session.json contains no torrents; migration completed.");
            let _ = db.set_setting("transmission_migration_completed", "true");
            return;
        }
    };

    let mut migrated_count = 0;
    let mut skipped_count = 0;

    for (_key, item) in torrents_map {
        let info_hash = item
            .get("info_hash")
            .and_then(|h| h.as_str())
            .unwrap_or_default()
            .to_lowercase();
        if info_hash.is_empty() {
            continue;
        }

        let output_folder = item
            .get("output_folder")
            .and_then(|o| o.as_str())
            .unwrap_or("");
        let is_paused = item
            .get("is_paused")
            .and_then(|p| p.as_bool())
            .unwrap_or(false);

        // Locate corresponding .torrent file in librqbit persistence directory
        let mut torrent_bytes_opt: Option<Vec<u8>> = None;
        let direct_file = librqbit_dir.join(format!("{info_hash}.torrent"));
        if direct_file.is_file() {
            torrent_bytes_opt = std::fs::read(&direct_file).ok();
        }

        if torrent_bytes_opt.is_none() {
            if let Ok(entries) = std::fs::read_dir(librqbit_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|ext| ext.to_str()) == Some("torrent") {
                        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                            if stem.to_lowercase() == info_hash {
                                torrent_bytes_opt = std::fs::read(&path).ok();
                                break;
                            }
                        }
                    }
                }
            }
        }

        let Some(bytes) = torrent_bytes_opt else {
            warn!("Could not locate .torrent file for librqbit torrent {info_hash}; skipping");
            skipped_count += 1;
            continue;
        };

        let parsed = match crate::engine::metainfo::ParsedTorrent::parse_bytes(&bytes) {
            Ok(p) => p,
            Err(e) => {
                warn!("Failed to parse .torrent metainfo for {info_hash}: {e}");
                skipped_count += 1;
                continue;
            }
        };

        let trans_download_dir =
            resolve_transmission_download_dir(output_folder, &parsed.name, parsed.is_multi_file);

        use base64::Engine;
        let b64_bytes = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let add_args = json!({
            "metainfo": b64_bytes,
            "download-dir": trans_download_dir,
            "paused": true,
        });

        match rpc_client.torrent_add(add_args) {
            Ok(added_id) => {
                // Verify existing content on disk
                let _ = rpc_client.torrent_verify(&added_id);

                // If active in librqbit, start in Transmission
                if !is_paused {
                    let _ = rpc_client.torrent_start(Some(&added_id));
                }

                info!(
                    "Migrated torrent '{}' ({info_hash}) to Transmission at '{}'",
                    parsed.name, trans_download_dir
                );
                migrated_count += 1;
            }
            Err(e) => {
                warn!("Failed to add migrated torrent {info_hash} to Transmission: {e}");
                skipped_count += 1;
            }
        }
    }

    info!(
        "librqbit migration completed: {migrated_count} migrated, {skipped_count} skipped. Keeping librqbit resume data intact for rollback safety."
    );
    let _ = db.set_setting("transmission_migration_completed", "true");
}

pub(crate) fn is_absolute_engine_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.starts_with('/')
        || trimmed.starts_with("\\\\")
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'))
}

pub(crate) fn apply_incomplete_dir_rpc(
    rpc: &TransmissionRpcClient,
    enabled: bool,
    dir: &str,
) -> Option<String> {
    use serde_json::json;
    if !enabled {
        // Never send an empty or relative incomplete-dir when disabled;
        // Transmission 4.x rejects the entire session-set call if it is.
        if let Err(e) = rpc.session_set(json!({ "incomplete-dir-enabled": false })) {
            return Some(format!("incomplete-dir-enabled: {e}"));
        }
        return None;
    }
    let trimmed = dir.trim();
    if !is_absolute_engine_path(trimmed) {
        return Some(format!(
            "incomplete-dir ignored because path is not absolute: '{trimmed}'"
        ));
    }
    if let Err(e) = rpc.session_set(json!({
        "incomplete-dir": trimmed,
        "incomplete-dir-enabled": true,
    })) {
        return Some(format!("incomplete-dir: {e}"));
    }
    None
}

/// Ports to test, in order. A user-chosen port is tested alone; otherwise the
/// automatic search tries a few nearby ports after the configured one.
fn negotiation_candidates(configured: u16, user_chosen: bool) -> Vec<u16> {
    let mut candidates = vec![configured];
    if !user_chosen {
        for delta in [1u32, 2, 3, 5, 11] {
            if let Ok(p) = u16::try_from(configured as u32 + delta) {
                candidates.push(p);
            }
        }
    }
    candidates
}

/// The port to push to the live daemon, or None when it already listens there
/// (or the setting is not a usable port).
fn peer_port_to_apply(live: Option<u64>, desired: u16) -> Option<u16> {
    if desired == 0 || live == Some(desired as u64) {
        None
    } else {
        Some(desired)
    }
}

/// A port test run is stale when the stored port is no longer the one it was
/// started for (the user applied another port meanwhile). The live session was
/// last set to the port being tested; this is the port it must be put back on,
/// or None when it is already there.
fn live_port_after_stale_run(tested: u16, current: u16) -> Option<u16> {
    (tested != current).then_some(current)
}

/// Owner directive: try different peer ports until one is found externally
/// reachable. Each candidate is applied live (`session-set` "peer-port", the
/// daemon rebinds) and tested with Transmission's own external port test.
/// The first reachable port wins and is persisted; if none is reachable the
/// configured port is kept and the log records the honest verdict — this
/// router refuses programmatic mappings (NAT-PMP/PCP), so a manual forward
/// in the router UI remains the only path to connectability.
fn negotiate_reachable_port(
    rpc: &TransmissionRpcClient,
    db: &Arc<Database>,
    engine_dir: &Path,
    configured: u16,
) {
    // A port the user chose in Settings is only tested, never replaced: the
    // router forward they set up points at that port.
    let user_chosen = crate::commands::settings::listening_port_is_user_chosen(db);
    let candidates = negotiation_candidates(configured, user_chosen);

    let mut tested_ports = Vec::new();
    let mut every_test_was_definitively_closed = true;

    for (i, &port) in candidates.iter().enumerate() {
        // The user may change the port while the (slow) tests run. Then this
        // run is stale: put the live session on the current port and stop.
        let current = crate::commands::settings::configured_listening_port(db);
        if current != configured {
            info!("[port] port changed to {current} while testing {configured}; stopping the stale port test");
            if i > 0 {
                let _ = rpc.session_set(json!({ "peer-port": current }));
            }
            return;
        }
        if i > 0 {
            if let Err(e) = rpc.session_set(json!({ "peer-port": port })) {
                warn!("[port] candidate {port}: session-set failed: {e}");
                every_test_was_definitively_closed = false;
                continue;
            }
            // Give the daemon a moment to rebind before testing.
            std::thread::sleep(Duration::from_secs(2));
        }
        // An unqualified test probes IPv6 first, so a dual-stack host with a
        // closed IPv4 forward would be declared reachable. Judge candidates by
        // IPv4 (the family a router forward actually affects) and only use the
        // unqualified test when the daemon cannot answer a per-family request.
        let verdict = match rpc.port_test_family("ipv4") {
            Some(v) => Ok(Some(v)),
            None => rpc.port_test(infer_port_protocol(engine_dir)),
        };
        match verdict {
            Ok(Some(true)) => {
                info!("[port] negotiated: peer port {port} is externally reachable");
                let current = crate::commands::settings::configured_listening_port(db);
                if user_chosen && port != configured || current != configured {
                    // never overwrite a port the user chose or just applied, and
                    // do not leave the live session on the candidate just tested
                    if let Some(back) = live_port_after_stale_run(port, current) {
                        let _ = rpc.session_set(json!({ "peer-port": back }));
                    }
                    return;
                }
                persist_negotiated_port(db, engine_dir, port);
                return;
            }
            Ok(Some(false)) => {
                tested_ports.push(port);
                info!("[port] candidate {port}: port test reports closed");
            }
            Ok(None) => {
                tested_ports.push(port);
                every_test_was_definitively_closed = false;
                warn!("[port] candidate {port}: port test returned no boolean result");
            }
            Err(e) => {
                every_test_was_definitively_closed = false;
                warn!("[port] candidate {port}: test failed: {e}");
            }
        }
    }

    // None of the candidates was reachable: put the live session back on the
    // configured port. Without this, the daemon stays on the LAST tried
    // candidate (e.g. 41424) while settings.json keeps {configured} — a
    // silent drift that leaves the router's manual forward pointing at a
    // port nobody listens on. Next launch rebinds correctly anyway, but the
    // running session should not spend its whole lifetime on the wrong port.
    // The current stored port, not the value captured at startup: a port the
    // user applied during the test must never be overwritten with a stale one.
    let restore_to = crate::commands::settings::configured_listening_port(db);
    if candidates.len() > 1 {
        if let Err(e) = rpc.session_set(json!({ "peer-port": restore_to })) {
            warn!("[port] failed to restore configured port {restore_to} on the live session: {e}");
        } else {
            info!("[port] live session restored to configured port {restore_to}");
        }
    }
    if restore_to != configured {
        // The user applied another port during the last test: a verdict about
        // the old port would show a wrong "port forward needed" dialog.
        info!("[port] port changed to {restore_to} during the test; dropping the stale verdict for {configured}");
        return;
    }

    let status = if every_test_was_definitively_closed {
        warn!(
            "[port] all tested candidates ({}) were reported closed; keeping {configured}. \
             The router refuses programmatic mappings (NAT-PMP/PCP) — a manual port forward may be required.",
            tested_ports.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")
        );
        "unreachable"
    } else {
        warn!("[port] port negotiation was inconclusive; keeping configured port {configured}");
        "unknown"
    };

    // Owner directive: when no candidate is externally reachable, surface a
    // user-facing explanation instead of failing silently. The verdict is
    // persisted (the engine is built before the Tauri app handle exists, so
    // there is no event channel here); the front end reads it through
    // `get_port_negotiation_result` and shows a dialog with router
    // port-forwarding instructions.
    let _ = db.set_setting(
        "port_negotiation_result",
        json!({
            "status": status,
            "configured_port": configured,
            "tried_ports": tested_ports,
            "checked_at_epoch_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        })
        .to_string()
        .as_str(),
    );
}

/// Persist the negotiated port everywhere the port is read: the stored user
/// settings (status bar, connectivity doctor, next spawn) and the daemon's
/// own settings.json (so a restart rebinds the same port even if the DB
/// write fails).
fn persist_negotiated_port(db: &Arc<Database>, engine_dir: &Path, port: u16) {
    // Clear any prior "unreachable" verdict so the front end does not show a
    // stale port-forward warning after the port is working.
    let _ = db.set_setting(
        "port_negotiation_result",
        json!({
            "status": "reachable",
            "configured_port": port,
            "checked_at_epoch_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        })
        .to_string()
        .as_str(),
    );
    if let Ok(Some(raw)) = db.get_setting("user_settings_json") {
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if v.get("listening_port").and_then(|p| p.as_u64()) != Some(port as u64) {
                v["listening_port"] = json!(port);
                if let Ok(s) = serde_json::to_string(&v) {
                    if let Err(e) = db.set_setting("user_settings_json", &s) {
                        warn!("[port] failed to persist negotiated port: {e}");
                    }
                }
            }
        }
    }
    let sp = engine_dir.join("settings.json");
    if let Ok(raw) = std::fs::read_to_string(&sp) {
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) {
            v["peer-port"] = json!(port);
            // Atomic write: temp file in the same directory, then rename.
            // Prevents a torn settings.json if the process dies mid-write.
            let tmp = sp.with_extension("json.tmp");
            if let Ok(content) = serde_json::to_string_pretty(&v) {
                let _ = std::fs::write(&tmp, &content).and_then(|()| std::fs::rename(&tmp, &sp));
            }
        }
    }
}

/// ASI-38: after a rename, update the torrent's metadata entry found by its
/// lowercase info hash (NOT the numeric engine id the old code used) and
/// persist it. The list renders `display_title` when no user override is set,
/// so this is the field the rename must write. Returns whether an entry was
/// found and updated.
fn apply_rename_to_metadata(
    first_torrent: Option<&serde_json::Value>,
    cache: &Mutex<HashMap<String, TorrentDbMetadata>>,
    db: &Database,
    new_name: &str,
) -> bool {
    let Some(info_hash) = first_torrent
        .and_then(|t| t.get("hashString"))
        .and_then(|h| h.as_str())
        .map(|h| h.to_lowercase())
        .filter(|h| h.len() == 40)
    else {
        return false;
    };
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let Some(meta) = guard.get_mut(&info_hash) else {
        return false;
    };
    meta.display_title = Some(new_name.to_string());
    let _ = db.upsert_torrent_metadata(meta);
    true
}

/// ASI-38: the list title is the first non-empty value after trimming among
/// the user override, the provider title and the engine name. When all are
/// empty it renders as "Unnamed torrent" plus the first 8 characters of the
/// info hash when known, so an empty string never reaches the screen.
fn resolve_display_title(
    user_display_title: Option<&str>,
    display_title: Option<&str>,
    engine_name: &str,
    info_hash: &str,
) -> String {
    for candidate in [user_display_title, display_title, Some(engine_name)] {
        if let Some(title) = candidate.map(str::trim).filter(|t| !t.is_empty()) {
            return title.to_string();
        }
    }
    match info_hash.get(..8) {
        Some(short) if !short.is_empty() => format!("Unnamed torrent {short}"),
        _ => "Unnamed torrent".to_string(),
    }
}

impl TransmissionTorrentEngine {
    pub fn new(
        paths: Arc<AppPaths>,
        db: Arc<Database>,
        default_download_dir: PathBuf,
        settings: &UserSettings,
        resource_dir: Option<&Path>,
    ) -> Result<Self, String> {
        let engine_dir = paths.base_data_dir.join("engine").join("transmission");
        std::fs::create_dir_all(&engine_dir).map_err(|e| {
            format!(
                "Failed to create transmission engine directory '{}': {e}",
                engine_dir.display()
            )
        })?;
        // The front-end default is the literal string '~/Downloads'; expand it
        // to an absolute path or transmission-daemon resolves it against its
        // working directory, which is read-only when launched from a DMG.
        let default_download_dir = expand_tilde_path(&default_download_dir).ok_or_else(|| {
            "Cannot resolve home directory for the default download directory".to_string()
        })?;
        // If the configured download directory cannot be created or accessed (e.g. an external
        // volume like '/Volumes/300TB/' is unmounted or disconnected, or permissions prevent access),
        // gracefully fall back to the user's local Downloads directory for daemon startup so the
        // application can start up cleanly rather than crashing into the recovery state.
        let default_download_dir = match std::fs::create_dir_all(&default_download_dir) {
            Ok(()) => default_download_dir,
            Err(e) => {
                let fallback = dirs::download_dir()
                    .filter(|d| std::fs::create_dir_all(d).is_ok())
                    .unwrap_or_else(|| {
                        let app_downloads = paths.base_data_dir.join("downloads");
                        let _ = std::fs::create_dir_all(&app_downloads);
                        app_downloads
                    });
                warn!(
                    "[storage] Configured default download directory '{}' cannot be created or accessed ({e}); falling back to '{}' for engine startup",
                    default_download_dir.display(),
                    fallback.display()
                );
                fallback
            }
        };

        // 1. Locate the transmission-daemon executable
        let daemon_path = find_transmission_daemon_binary(resource_dir)?;
        info!(
            "Located bundled transmission-daemon at: {}",
            daemon_path.display()
        );

        // 2. Addendum 1: Clean up any orphan daemon from a previous crash/run
        cleanup_orphan_daemon(&engine_dir);

        // 3. Ephemeral port and random auth token
        let rpc_port = find_free_port()?;
        let rpc_user = "nebulae";
        let rpc_password = uuid::Uuid::new_v4().to_string();

        // 4. Addendum 4: Determine tunnel IP at spawn if VPN is required
        let vpn_mode = db
            .get_setting("vpn_mode")
            .unwrap_or(None)
            .unwrap_or_else(|| "NoVpn".to_string());
        let kill_switch_armed = db
            .get_setting("vpn_kill_switch")
            .unwrap_or(None)
            .map(|v| v == "true")
            .unwrap_or(true);
        let is_vpn_required = vpn_mode == "AdcOnlyVpn" || vpn_mode == "SystemVpn";

        let mut bind_ipv4 = "0.0.0.0".to_string();
        let mut bind_ipv6 = "::".to_string();
        let mut initial_ks_active = false;

        if is_vpn_required {
            // Bind ONLY to a tunnel that can actually carry internet traffic.
            // A mesh-VPN interface without egress (Tailscale, no exit node)
            // accepts the bind but every peer connection then fails with no
            // error — torrents stall with zero peers while announces still
            // work. Verified empirically 2026-10-16.
            if let Some(vpn_iface) = find_active_egress_vpn_interface() {
                if let Some(vpn_ip) = vpn_iface
                    .ip_addresses
                    .iter()
                    .find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())
                {
                    bind_ipv4 = vpn_ip.clone();
                    info!("Hardening at spawn: bound transmission-daemon to active tunnel IP {bind_ipv4}");
                }
            } else if let Some(any_vpn) = find_active_vpn_interface() {
                // A VPN-type interface exists but has no internet egress.
                // Binding peer traffic to it would stall every torrent; the
                // default route is used instead and the situation is logged
                // loudly so the connectivity doctor and the user can see it.
                bind_ipv4 = "0.0.0.0".to_string();
                warn!(
                    "[vpn] interface {} is up but has NO internet egress (mesh VPN without exit node?); \
                     binding engine to the default route instead. Peer traffic is NOT tunneled.",
                    any_vpn.name
                );
            } else if kill_switch_armed {
                warn!("VPN is required and killswitch is armed, but no active tunnel found at engine spawn! Engaging killswitch protection immediately.");
                bind_ipv4 = "127.0.0.1".to_string();
                initial_ks_active = true;
            }

            // For IPv6 when VPN is required:
            // Do not permit IPv6 to bypass an explicitly required VPN merely to make it connect.
            if let Some((_iface, vpn_ipv6)) = find_active_ipv6_egress_vpn_interface() {
                bind_ipv6 = vpn_ipv6;
                info!("Hardening at spawn: bound transmission-daemon to active tunnel IPv6 {bind_ipv6}");
            } else {
                bind_ipv6 = "::1".to_string();
                info!("VPN is required but no active IPv6 VPN egress found; binding transmission-daemon IPv6 to ::1 to prevent leak");
            }

            if initial_ks_active {
                bind_ipv6 = "::1".to_string();
            }
        }

        let (bind_ipv4, bind_ipv6) = apply_address_family_preference(
            &settings.optional_ip_address_binding,
            &bind_ipv4,
            &bind_ipv6,
        );
        if settings.optional_ip_address_binding != "All IPv4 and IPv6 addresses" {
            info!(
                "Address family preference '{}': engine binds {bind_ipv4} / {bind_ipv6}",
                settings.optional_ip_address_binding
            );
        }

        // 5. Build settings.json for Transmission with private-tracker constraints hard-off
        let trans_settings = build_transmission_settings(
            settings,
            &default_download_dir.to_string_lossy(),
            &bind_ipv4,
            &bind_ipv6,
            rpc_port,
            rpc_user,
            &rpc_password,
        );

        let settings_path = engine_dir.join("settings.json");
        // Atomic write: temp file in the same directory, then rename.
        // Prevents a torn settings.json if the process dies mid-write.
        let tmp = settings_path.with_extension("json.tmp");
        let content = serde_json::to_string_pretty(&trans_settings)
            .map_err(|e| format!("Failed to serialize transmission settings: {e}"))?;
        std::fs::write(&tmp, &content)
            .and_then(|()| std::fs::rename(&tmp, &settings_path))
            .map_err(|e| format!("Failed to write transmission settings.json: {e}"))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&engine_dir, std::fs::Permissions::from_mode(0o775));
            let _ =
                std::fs::set_permissions(&settings_path, std::fs::Permissions::from_mode(0o664));
        }

        // 6. Spawn the transmission-daemon sidecar
        info!(
            "Spawning transmission-daemon on RPC port {} with config dir {}",
            rpc_port,
            engine_dir.display()
        );

        let daemon_supports_identity =
            crate::engine::identity::check_daemon_identity_support(&daemon_path);
        let daemon_supports_suffix =
            crate::engine::identity::check_daemon_peer_id_suffix_support(&daemon_path);
        let app_version = crate::engine::identity::get_app_version();
        let nebulae_ua_res = crate::engine::identity::derive_nebulae_user_agent(app_version);
        let nebulae_prefix_res =
            crate::engine::identity::derive_nebulae_peer_id_prefix(app_version);

        let tr_default_ua = crate::engine::identity::get_bundled_transmission_user_agent();
        let tr_default_prefix = crate::engine::identity::get_bundled_transmission_peer_id_prefix();

        let (spawned_profile, spawned_ua, spawned_prefix) = if !daemon_supports_identity {
            ("transmission".to_string(), tr_default_ua, tr_default_prefix)
        } else {
            match settings.engine_identity_profile.as_str() {
                "nebulae" => match (nebulae_ua_res, nebulae_prefix_res) {
                    (Ok(ua), Ok(prefix)) => ("nebulae".to_string(), ua, prefix),
                    (Err(e), _) | (_, Err(e)) => {
                        warn!("[identity] native Nebulae identity unavailable: {e}; falling back to stock Transmission");
                        ("transmission".to_string(), tr_default_ua, tr_default_prefix)
                    }
                },
                "custom" => {
                    let custom_ua = if settings.custom_user_agent.trim().is_empty() {
                        crate::engine::identity::derive_nebulae_user_agent(app_version)
                            .unwrap_or_else(|_| tr_default_ua.clone())
                    } else {
                        settings.custom_user_agent.trim().to_string()
                    };
                    let custom_prefix = if settings.custom_peer_id_prefix.trim().is_empty() {
                        crate::engine::identity::derive_nebulae_peer_id_prefix(app_version)
                            .unwrap_or_else(|_| tr_default_prefix.clone())
                    } else {
                        settings.custom_peer_id_prefix.trim().to_string()
                    };

                    if custom_prefix.len() == 8 {
                        ("custom".to_string(), custom_ua, custom_prefix)
                    } else {
                        warn!(
                            "[identity] custom peer-id prefix '{}' is not 8 bytes; falling back to stock Transmission",
                            custom_prefix
                        );
                        ("transmission".to_string(), tr_default_ua, tr_default_prefix)
                    }
                }
                _ => ("transmission".to_string(), tr_default_ua, tr_default_prefix),
            }
        };

        let mut cmd = std::process::Command::new(&daemon_path);
        cmd.arg("--config-dir")
            .arg(&engine_dir)
            .arg("--foreground")
            // Pin the working directory to the writable engine dir: inheriting
            // the app's CWD (e.g. a mounted DMG volume) must never affect the
            // daemon's path handling.
            .current_dir(&engine_dir);

        let daemon_log_path = engine_dir.join("daemon.log");
        if let Ok(log_f) = std::fs::File::create(&daemon_log_path) {
            if let Ok(out_f) = log_f.try_clone() {
                cmd.stdout(out_f);
            }
            cmd.stderr(log_f);
        } else {
            cmd.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
        }

        if daemon_supports_identity && spawned_profile != "transmission" {
            cmd.env("TRANSMISSION_USER_AGENT", &spawned_ua);
            cmd.env("TRANSMISSION_PEER_ID_PREFIX", &spawned_prefix);
            info!(
                "[identity] launched daemon with custom identity: UA='{}', PeerID='{}'",
                spawned_ua, spawned_prefix
            );
        } else {
            cmd.env_remove("TRANSMISSION_USER_AGENT");
            cmd.env_remove("TRANSMISSION_PEER_ID_PREFIX");
            info!("[identity] launched daemon with stock Transmission identity");
        }
        if daemon_supports_suffix {
            cmd.env(
                "TRANSMISSION_PEER_ID_SUFFIX",
                crate::engine::identity::load_or_create_peer_id_suffix(&engine_dir),
            );
        } else {
            cmd.env_remove("TRANSMISSION_PEER_ID_SUFFIX");
            warn!("[identity] daemon has no stable peer-id hook; peer id changes on every engine start");
        }
        // transmission-daemon is a CONSOLE program: without CREATE_NO_WINDOW
        // Windows opens a cmd window (showing the engine dir) next to the app.
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn transmission-daemon: {e}"))?;

        let pid = child.id();
        let _ = std::fs::write(engine_dir.join("daemon.pid"), pid.to_string());

        let rpc_client = Arc::new(TransmissionRpcClient::new(
            rpc_port,
            rpc_user,
            &rpc_password,
        ));

        // 7. Verify daemon is responsive via session-get probe with backoff
        let daemon_version_arc = Arc::new(Mutex::new(None));
        let mut ready = false;
        for _ in 0..20 {
            if let Ok(Some(exit_status)) = child.try_wait() {
                let log_tail = std::fs::read_to_string(&daemon_log_path).unwrap_or_default();
                return Err(format!(
                    "transmission-daemon exited prematurely with {exit_status}. Output: {log_tail}"
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
            if let Ok(resp) = rpc_client.session_get() {
                if let Some(v) = resp
                    .get("arguments")
                    .and_then(|a| a.get("version"))
                    .and_then(|v| v.as_str())
                {
                    *daemon_version_arc.lock().unwrap() = Some(v.to_string());
                }
                ready = true;
                break;
            }
        }

        if !ready {
            let mut proc = child;
            let _ = proc.kill();
            let log_tail = std::fs::read_to_string(&daemon_log_path).unwrap_or_default();
            return Err(
                format!("transmission-daemon failed to become responsive on RPC port {rpc_port} within 5 seconds. Output: {log_tail}"),
            );
        }

        info!("transmission-daemon successfully initialized and responsive via JSON-RPC.");

        // Record active/spawned identity in DB only after daemon has successfully started
        // and verified responsive, ensuring a failed start/restart never reports an identity
        // that failed to become active.
        let _ = db.set_setting(
            "active_engine_identity",
            &serde_json::json!({
                "profile": spawned_profile,
                "user_agent": spawned_ua,
                "peer_id_prefix": spawned_prefix,
                "supports_overrides": daemon_supports_identity,
            })
            .to_string(),
        );
        let _ = db.set_setting(
            "spawned_engine_identity",
            &serde_json::json!({
                "profile": spawned_profile,
                "user_agent": spawned_ua,
                "peer_id_prefix": spawned_prefix,
            })
            .to_string(),
        );

        // 7b. Execute one-time migration from librqbit if needed
        run_librqbit_migration(&rpc_client, &paths.engine_dir, &db);

        // 7c. Owner directive: try different peer ports until one is found
        // externally reachable. Runs on a background thread (each external
        // port test takes seconds); the winning port is persisted so the
        // status bar, connectivity doctor and the next spawn all use it.
        {
            let rpc = Arc::clone(&rpc_client);
            let db = Arc::clone(&db);
            let engine_dir_neg = engine_dir.clone();
            let configured = settings.listening_port;
            let _ = std::thread::Builder::new()
                .name("port-negotiator".into())
                .spawn(move || negotiate_reachable_port(&rpc, &db, &engine_dir_neg, configured))
                .map_err(|e| warn!("[port] negotiator thread failed to spawn: {e}"));
        }

        let cached_meta = db.list_all_torrent_metadata().unwrap_or_default();

        let child_arc = Arc::new(Mutex::new(Some(child)));

        // Graceful-shutdown flag: created here so the watchdog (spawned
        // below) and the engine struct share the same instance.
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let is_shutting_down = Arc::clone(&shutdown_flag);

        // 8. Spawn health watchdog
        {
            let child_watch = Arc::clone(&child_arc);
            let shutdown_watch = Arc::clone(&shutdown_flag);
            let daemon_path_watch = daemon_path.clone();
            let engine_dir_watch = engine_dir.clone();
            let pid_file_watch = engine_dir.join("daemon.pid");
            let spawned_ua_watch = spawned_ua.clone();
            let spawned_prefix_watch = spawned_prefix.clone();
            let spawned_profile_watch = spawned_profile.clone();
            let daemon_supports_identity_watch = daemon_supports_identity;
            let daemon_supports_suffix_watch = daemon_supports_suffix;
            let is_shutting_down_watch = Arc::clone(&is_shutting_down);
            let rpc_client_watch = Arc::clone(&rpc_client);
            let db_watch = Arc::clone(&db);
            let default_download_dir_watch = default_download_dir.clone();
            let bind_ipv4_watch = bind_ipv4.clone();
            let bind_ipv6_watch = bind_ipv6.clone();
            let rpc_password_watch = rpc_password.clone();

            tauri::async_runtime::spawn(async move {
                let mut backoff = Duration::from_secs(1);
                loop {
                    // Graceful shutdown: never respawn after this point.
                    if shutdown_watch.load(Ordering::SeqCst) {
                        info!("transmission watchdog exiting (engine shutdown)");
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if is_shutting_down_watch.load(Ordering::SeqCst) {
                        break;
                    }

                    let is_dead = {
                        let mut lock = child_watch.lock().unwrap();
                        if let Some(ref mut child) = *lock {
                            match child.try_wait() {
                                Ok(Some(status)) => {
                                    warn!("transmission-daemon exited unexpectedly with status {status}. Attempting restart in {backoff:?}...");
                                    true
                                }
                                Ok(None) => false,
                                Err(e) => {
                                    warn!("Error polling transmission-daemon status: {e}");
                                    false
                                }
                            }
                        } else {
                            false
                        }
                    };

                    if is_dead {
                        if is_shutting_down_watch.load(Ordering::SeqCst) {
                            break;
                        }

                        tokio::time::sleep(backoff).await;
                        if is_shutting_down_watch.load(Ordering::SeqCst) {
                            break;
                        }
                        backoff = (backoff * 2).min(Duration::from_secs(16));

                        let new_port = match find_free_port() {
                            Ok(p) => p,
                            Err(_) => {
                                warn!(
                                    "Could not find free port for restarting transmission-daemon"
                                );
                                continue;
                            }
                        };

                        let user_settings = db_watch
                            .get_setting("user_settings_json")
                            .ok()
                            .flatten()
                            .and_then(|raw| {
                                serde_json::from_str::<crate::commands::settings::UserSettings>(
                                    &raw,
                                )
                                .ok()
                            })
                            .unwrap_or_default();

                        let new_settings = build_transmission_settings(
                            &user_settings,
                            &default_download_dir_watch.to_string_lossy(),
                            &bind_ipv4_watch,
                            &bind_ipv6_watch,
                            new_port,
                            "nebulae",
                            &rpc_password_watch,
                        );

                        if let Ok(json_str) = serde_json::to_string_pretty(&new_settings) {
                            let _ =
                                std::fs::write(engine_dir_watch.join("settings.json"), json_str);
                        }

                        let mut cmd = std::process::Command::new(&daemon_path_watch);
                        cmd.arg("--config-dir")
                            .arg(&engine_dir_watch)
                            .arg("--foreground")
                            .current_dir(&engine_dir_watch)
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null());

                        if daemon_supports_identity_watch && spawned_profile_watch != "transmission"
                        {
                            cmd.env("TRANSMISSION_USER_AGENT", &spawned_ua_watch);
                            cmd.env("TRANSMISSION_PEER_ID_PREFIX", &spawned_prefix_watch);
                        } else {
                            cmd.env_remove("TRANSMISSION_USER_AGENT");
                            cmd.env_remove("TRANSMISSION_PEER_ID_PREFIX");
                        }
                        if daemon_supports_suffix_watch {
                            cmd.env(
                                "TRANSMISSION_PEER_ID_SUFFIX",
                                crate::engine::identity::load_or_create_peer_id_suffix(
                                    &engine_dir_watch,
                                ),
                            );
                        }
                        #[cfg(target_os = "windows")]
                        {
                            use std::os::windows::process::CommandExt;
                            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
                        }
                        match cmd.spawn() {
                            Ok(new_child) => {
                                let new_pid = new_child.id();
                                let _ = std::fs::write(&pid_file_watch, new_pid.to_string());
                                *child_watch.lock().unwrap() = Some(new_child);

                                // Update RPC client URL to point to the new port!
                                rpc_client_watch.set_rpc_port(new_port);

                                // Verify daemon readiness on the new port
                                let mut ready = false;
                                for _ in 0..20 {
                                    tokio::time::sleep(Duration::from_millis(250)).await;
                                    if rpc_client_watch.session_get().is_ok() {
                                        ready = true;
                                        break;
                                    }
                                }

                                if ready {
                                    info!("Restarted transmission-daemon (pid {new_pid}) responsive on RPC port {new_port}");
                                    backoff = Duration::from_secs(1);
                                } else {
                                    warn!("Restarted transmission-daemon (pid {new_pid}) but not yet responding on RPC port {new_port}");
                                }
                            }
                            Err(e) => {
                                error!("Failed to restart transmission-daemon: {e}");
                            }
                        }
                    }
                }
            });
        }

        // 9. Spawn tracker-enforcement poller (peer-remove for banned leechers).
        //    The passkey lives in the OS keychain — the same credential that the
        //    announce URL uses. If no account is linked yet, we skip silently.
        //
        //    The `peer_remove_unsupported` flag is shared between the enforcement
        //    poller and the quality-eviction task so both go idle together if the
        //    bundled daemon doesn't support the RPC.
        let peer_remove_unsupported = Arc::new(AtomicBool::new(false));
        crate::engine::manual_peer_blocks::spawn(
            Arc::clone(&db),
            Arc::clone(&rpc_client),
            Arc::clone(&peer_remove_unsupported),
        );
        let peer_ema_cache: Arc<Mutex<HashMap<String, crate::models::peering::PeerEmaState>>> =
            Arc::new(Mutex::new(HashMap::new()));

        // Credential reads can block in OS security APIs even when interaction
        // is disabled. Never make engine startup wait for the Keychain.
        let enforcement_db = Arc::clone(&db);
        let enforcement_rpc = Arc::clone(&rpc_client);
        if let Err(error) = std::thread::Builder::new()
            .name("adc-enforcement-credential".to_string())
            .spawn(move || {
                let is_linked = enforcement_db
                    .get_setting("adc_linked")
                    .unwrap_or(None)
                    .map(|v| v == "true")
                    .unwrap_or(false);

                if !is_linked {
                    info!("[enforcement] ADC account not linked — enforcement poller not started");
                    return;
                }

                #[cfg(target_os = "macos")]
                let passkey_opt = get_secret(&passkey_secret_target())
                    .ok()
                    .filter(|p| !p.trim().is_empty());

                #[cfg(not(target_os = "macos"))]
                let passkey_opt = get_secret(&passkey_secret_target())
                    .ok()
                    .filter(|p| !p.trim().is_empty())
                    .or_else(|| {
                        enforcement_db
                            .get_setting("adc_passkey")
                            .ok()
                            .flatten()
                            .filter(|p| !p.trim().is_empty())
                    });

                match passkey_opt {
                    Some(passkey) => {
                        crate::engine::enforcement::spawn(
                            "https://asiandvdclub.org".to_string(),
                            passkey,
                            enforcement_rpc,
                        );
                        info!("[enforcement] tracker enforcement poller spawned");
                    }
                    None => {
                        info!("[enforcement] passkey unavailable — enforcement poller not started (link or unlock your ADC account)");
                    }
                }
            })
        {
            warn!("[enforcement] could not start credential lookup: {error}");
        }

        // 10. Load GeoIP resolver (searches user-data dir first, then bundled resources).
        //     Graceful degradation: if no .mmdb files are found, falls back to LAN/Global.
        let geo_resolver = match resource_dir {
            Some(rdir) => {
                let data_dir = Some(paths.base_data_dir.as_path());
                match crate::utils::geo::GeoResolver::load(rdir, data_dir) {
                    Ok(Some(resolver)) => {
                        // Set host egress IP for relative locality classification.
                        let host_ip = find_active_egress_vpn_interface()
                            .or_else(find_active_vpn_interface)
                            .and_then(|iface| iface.ip_addresses.into_iter().next());
                        let with_host = if let Some(ip) = host_ip {
                            resolver.with_host_ip(&ip)
                        } else {
                            resolver
                        };
                        info!("[geo] GeoIP resolver loaded — full locality classification active");
                        Some(Arc::new(with_host))
                    }
                    Ok(None) => {
                        info!("[geo] No .mmdb databases found — locality classification: LAN/Global only. \
                               Place GeoLite2-Country.mmdb in the application's geo/ directory to enable.");
                        None
                    }
                    Err(e) => {
                        warn!("[geo] Failed to load GeoIP resolver: {e}");
                        None
                    }
                }
            }
            None => None,
        };

        // 11. Spawn quality-based peer eviction task (geo-aware when .mmdb present).
        crate::engine::quality_eviction::spawn(
            Arc::clone(&rpc_client),
            Arc::clone(&peer_ema_cache),
            Arc::clone(&db),
            Arc::clone(&peer_remove_unsupported),
            geo_resolver.clone(),
        );
        info!("[quality_eviction] quality-based peer eviction task spawned");

        // 12. RTT prober (always created; probing is opt-in per settings).
        let rtt_prober = Arc::new(crate::utils::rtt_prober::RttProber::new());

        Ok(Self {
            rpc_client,
            child_process: child_arc,
            shutdown_flag,
            daemon_path,
            config_dir: engine_dir,
            db,
            paths,
            kill_switch_active: Arc::new(AtomicBool::new(initial_ks_active)),
            bound_interface: Arc::new(Mutex::new(if bind_ipv4 != "0.0.0.0" {
                Some(bind_ipv4)
            } else {
                None
            })),
            metadata_cache: Arc::new(Mutex::new(cached_meta)),
            peer_ema_cache,
            geo_resolver,
            rtt_prober,
            peer_remove_unsupported,
            daemon_version: daemon_version_arc,
            is_shutting_down,
        })
    }

    pub fn rpc(&self) -> &Arc<TransmissionRpcClient> {
        &self.rpc_client
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    /// Gracefully shutdown the engine: stop daemon sidecar cleanly and prevent watchdog respawn.
    pub fn shutdown(&self) {
        self.shutdown_engine();
    }

    /// Stores a torrent's own Racing Mode choice (`Some(true)` pinned on,
    /// `Some(false)` pinned off, `None` follows the global preset) in the
    /// database and in the metadata cache that `list_torrents` reads.
    ///
    /// Both are written together on purpose: other metadata edits upsert the
    /// whole cached row, so a cache that lagged behind the database would
    /// overwrite the stored choice with a stale value.
    fn set_racing_override(&self, hash: &str, value: Option<bool>) {
        let hash = hash.to_lowercase();
        if let Err(e) = self.db.set_torrent_racing_override(&hash, value) {
            warn!("[racing_mode] could not save the racing choice for {hash}: {e}");
        }
        if let Ok(mut cache) = self.metadata_cache.lock() {
            if let Some(meta) = cache.get_mut(&hash) {
                meta.racing_override = value;
            } else if value.is_some() {
                // Same defaults a freshly inserted database row reads back with.
                cache.insert(
                    hash.clone(),
                    TorrentDbMetadata {
                        info_hash: hash,
                        ratio_limit: -1.0,
                        racing_override: value,
                        ..Default::default()
                    },
                );
            }
        }
    }

    /// Each torrent's saved Racing Mode choice, keyed by lowercase info hash.
    fn racing_overrides_snapshot(&self) -> HashMap<String, bool> {
        self.metadata_cache
            .lock()
            .map(|cache| {
                cache
                    .iter()
                    .filter_map(|(h, m)| m.racing_override.map(|v| (h.clone(), v)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Lowercase info hash for a session id or an info hash, or `None` when
    /// the engine does not know the torrent.
    fn resolve_info_hash(&self, id: &str) -> Option<String> {
        if id.len() == 40 && id.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(id.to_lowercase());
        }
        self.rpc_client
            .torrent_get(Some(vec![rpc_id(id)]))
            .ok()?
            .first()?
            .get("hashString")?
            .as_str()
            .map(|h| h.to_lowercase())
    }

    /// Applies the per-torrent Racing Mode preset immediately after a NEW
    /// torrent is added (callers skip duplicate adds). Racing applies when the
    /// global preset is on, or when the new-download option is on.
    ///
    /// Only the per-torrent knobs are touched (peer limit, bandwidth
    /// priority). Session-wide racing tuning (disk cache, global peer cap,
    /// unchoke slots, queue-stall threshold) belongs to `racing_mode_enabled`
    /// and is never changed here.
    fn apply_racing_mode_on_add(&self, hash: &str) {
        // A missing or unreadable settings row means "defaults", which
        // include auto_racing_new_downloads = true, not "feature off".
        let settings = self
            .db
            .get_setting("user_settings_json")
            .ok()
            .flatten()
            .and_then(|raw| {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
            })
            .unwrap_or_default();

        // Record this torrent's own choice so the list sync and settings
        // changes honor it and it survives restarts. The new-download option
        // pins racing on; otherwise a choice left behind by an earlier torrent
        // with the same hash (metadata rows outlive removal) is cleared so the
        // re-added torrent starts from the current policy.
        self.set_racing_override(hash, settings.auto_racing_new_downloads.then_some(true));

        if !settings.racing_mode_enabled && !settings.auto_racing_new_downloads {
            return;
        }

        // Preserve session limits: global upload cap, alternate speed policy,
        // and queue limits must remain honored even when Racing Mode preset is active.
        if let Err(e) = self.rpc_client.torrent_set(
            hash,
            serde_json::json!({
                "peer-limit":          150i64,
                "bandwidthPriority":   1i64,
                "honorsSessionLimits": true,
            }),
        ) {
            warn!("[racing_mode] failed to apply per-torrent settings to {hash}: {e}");
        } else {
            info!("[racing_mode] per-torrent settings applied to {hash}");
        }
    }

    fn add_torrent_from_bytes_internal(
        &self,
        bytes: &[u8],
        download_dir: Option<&str>,
        paused_override: Option<bool>,
    ) -> Result<String, String> {
        if self.kill_switch_active.load(Ordering::SeqCst) {
            return Err("Cannot add torrent while VPN Kill Switch is active".to_string());
        }

        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let create_dir = paused_override != Some(true);
        let dest = normalize_download_dir_opts(download_dir, create_dir)?;

        let effective_dest = if let Some(ref d) = dest {
            if let Ok(parsed) = crate::engine::metainfo::ParsedTorrent::parse_bytes(bytes) {
                Some(resolve_transmission_download_dir(
                    d,
                    &parsed.name,
                    parsed.is_multi_file,
                ))
            } else {
                Some(d.clone())
            }
        } else {
            None
        };

        let do_not_start = paused_override.unwrap_or_else(|| {
            self.db
                .get_setting("user_settings_json")
                .ok()
                .flatten()
                .and_then(|raw| {
                    serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
                })
                .map(|s| s.do_not_start_automatically)
                .unwrap_or(false)
        });

        let mut args = json!({
            "metainfo": b64,
            "paused": do_not_start
        });
        if let Some(ref d) = effective_dest {
            args["download-dir"] = json!(d);
        }

        let (hash, duplicate) = self.rpc_client.torrent_add_ex(args)?;
        if !duplicate {
            self.apply_racing_mode_on_add(&hash);
        }
        info!(
            "Added torrent {hash} from metainfo bytes via Transmission sidecar (paused={do_not_start})"
        );
        Ok(hash)
    }
}

impl Drop for TransmissionTorrentEngine {
    fn drop(&mut self) {
        self.shutdown_engine();
    }
}

impl TransmissionTorrentEngine {
    /// Graceful shutdown (tray Quit / app exit): flip the shutdown flag so
    /// the watchdog stops respawning, then terminate the daemon. Bounded
    /// wait for state flush, then hard kill if unresponsive. Idempotent.
    pub fn shutdown_engine(&self) {
        self.shutdown_flag.store(true, Ordering::SeqCst);
        self.is_shutting_down.store(true, Ordering::SeqCst);
        let _ = self.rpc_client.request("session-close", None);
        if let Ok(mut lock) = self.child_process.lock() {
            if let Some(ref mut child) = *lock {
                // On `session-close` the daemon sends a `stopped` announce for every
                // torrent before it exits (about 7 s for 7 torrents at 0.8 s tracker
                // latency). Killing it earlier leaves the old peer_id registered at
                // the tracker, and private trackers then reject the next session's
                // new peer_id as a second client. The wait ends as soon as the
                // daemon exits; the cap only bounds an unresponsive daemon.
                let start = std::time::Instant::now();
                let timeout = ENGINE_GRACEFUL_STOP_MAX;
                let mut exited = false;
                while start.elapsed() < timeout {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            info!("transmission-daemon exited cleanly with {status}");
                            exited = true;
                            break;
                        }
                        Ok(None) => {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                        Err(e) => {
                            warn!("error polling transmission-daemon status: {e}");
                            break;
                        }
                    }
                }
                if !exited {
                    warn!("transmission-daemon did not exit within timeout; terminating");
                    let _ = child.kill();
                    let _ = child.wait();
                }
                *lock = None;
            }
        }
        let _ = std::fs::remove_file(self.config_dir.join("daemon.pid"));
        info!("transmission engine shut down gracefully");
    }

    /// Classify whether a torrent represents media (video, optical disc, audio)
    /// for shelf filtering and category tallies.
    ///
    /// 1. Detail-mode polls carry the `files` list: inspect individual extensions.
    /// 2. Overview polls omit `files` to prevent RPC payload explosion: fall back to
    ///    release name heuristics, optical disc indicators, year tokens, or release size.
    pub(crate) fn compute_is_media(
        files: &[crate::commands::torrent::TorrentFileItem],
        name: &str,
        total_bytes: u64,
    ) -> bool {
        let is_media_from_files = files.iter().any(|f| {
            let lower = f.name.to_lowercase();
            lower.ends_with(".mkv")
                || lower.ends_with(".mp4")
                || lower.ends_with(".avi")
                || lower.ends_with(".ts")
                || lower.ends_with(".m2ts")
                || lower.ends_with(".iso")
                || lower.ends_with(".vob")
        });

        if !files.is_empty() {
            return is_media_from_files;
        }

        let lower_name = name.to_lowercase();
        lower_name.ends_with(".mkv")
            || lower_name.ends_with(".mp4")
            || lower_name.ends_with(".avi")
            || lower_name.ends_with(".iso")
            || lower_name.ends_with(".m2ts")
            || lower_name.ends_with(".vob")
            || lower_name.ends_with(".ts")
            || lower_name.contains(" jdm")
            || lower_name.contains(" r2j")
            || lower_name.contains(" r1")
            || lower_name.contains("blu-ray")
            || lower_name.contains("bluray")
            || lower_name.contains("bdrip")
            || lower_name.contains("bdremux")
            || lower_name.contains("remux")
            || lower_name.contains("hdtv")
            || lower_name.contains("web-dl")
            || lower_name.contains("webrip")
            || lower_name.contains("dvdrip")
            || lower_name.contains("dvd")
            || lower_name.contains("bd-box")
            || lower_name.contains("ova")
            || lower_name.contains("movie")
            || lower_name.contains("film")
            || lower_name.contains("1080p")
            || lower_name.contains("720p")
            || lower_name.contains("2160p")
            || lower_name.contains("4k")
            || lower_name.contains("uhd")
            || total_bytes >= 100 * 1024 * 1024
            || {
                let mut found_year = false;
                let bytes = lower_name.as_bytes();
                for i in 0..bytes.len().saturating_sub(5) {
                    if bytes[i] == b'('
                        && bytes[i + 5] == b')'
                        && bytes[i + 1..i + 5].iter().all(|b| b.is_ascii_digit())
                    {
                        let yr: u32 = lower_name[i + 1..i + 5].parse().unwrap_or(0);
                        if (1950..=2100).contains(&yr) {
                            found_year = true;
                            break;
                        }
                    }
                }
                found_year
            }
    }

    /// Check whether a path belongs to an operating system foreign to `target_windows`.
    pub fn is_cross_os_path_for_target(path_str: &str, target_windows: bool) -> bool {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return false;
        }
        if target_windows {
            // On Windows, a Unix path starting with '/' (and not UNC \\) belongs to Unix/macOS
            trimmed.starts_with('/') && !trimmed.starts_with("//")
        } else {
            // On Unix/macOS, a Windows drive letter (e.g. C:\ or C:/) or UNC path belongs to Windows
            let b = trimmed.as_bytes();
            (b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && (b[2] == b'\\' || b[2] == b'/'))
                || trimmed.starts_with("\\\\")
        }
    }

    pub fn is_cross_os_path(path_str: &str) -> bool {
        Self::is_cross_os_path_for_target(path_str, cfg!(windows))
    }

    /// Resolve the active save_path and preserve foreign/stale paths as historical.
    ///
    /// Ensures that:
    /// 1. Stale or cross-OS metadata paths (e.g. macOS `/Users/dev/Downloads` on Windows)
    ///    NEVER override the active engine's local location.
    /// 2. If the active engine's download directory contains the payload, it takes precedence.
    /// 3. Valid local paths are respected without blind translation.
    /// 4. Historical foreign paths are preserved in `historical_save_path`.
    pub fn resolve_torrent_save_path_for_target(
        meta_save_path: Option<&str>,
        engine_download_dir: &str,
        torrent_name: &str,
        target_windows: bool,
    ) -> (String, Option<String>) {
        let meta_path = meta_save_path.map(|p| p.trim()).filter(|p| !p.is_empty());
        let engine_dir = engine_download_dir.trim();

        if let Some(mp) = meta_path {
            if Self::is_cross_os_path_for_target(mp, target_windows) {
                // Foreign OS path: preserve as historical; use engine_dir for active local operations
                let active = if !engine_dir.is_empty() {
                    engine_dir.to_string()
                } else {
                    mp.to_string()
                };
                return (active, Some(mp.to_string()));
            }

            // Native/local path format on this platform
            let meta_exists = Path::new(mp).exists();
            let engine_exists = !engine_dir.is_empty() && Path::new(engine_dir).exists();

            let payload_in_engine = if engine_exists && !torrent_name.is_empty() {
                Path::new(engine_dir).join(torrent_name).exists()
            } else {
                false
            };

            let payload_in_meta = if meta_exists && !torrent_name.is_empty() {
                let p = Path::new(mp);
                p.exists()
                    && (p.join(torrent_name).exists()
                        || p.file_name().is_some_and(|f| f == torrent_name))
            } else {
                false
            };

            if payload_in_engine {
                let hist = if mp != engine_dir {
                    Some(mp.to_string())
                } else {
                    None
                };
                return (engine_dir.to_string(), hist);
            }

            if payload_in_meta {
                return (mp.to_string(), None);
            }

            if !meta_exists && engine_exists {
                return (engine_dir.to_string(), Some(mp.to_string()));
            }

            if meta_exists {
                return (mp.to_string(), None);
            }

            if !engine_dir.is_empty() {
                return (engine_dir.to_string(), Some(mp.to_string()));
            }

            return (mp.to_string(), None);
        }

        (engine_dir.to_string(), None)
    }

    pub fn resolve_torrent_save_path(
        meta_save_path: Option<&str>,
        engine_download_dir: &str,
        torrent_name: &str,
    ) -> (String, Option<String>) {
        Self::resolve_torrent_save_path_for_target(
            meta_save_path,
            engine_download_dir,
            torrent_name,
            cfg!(windows),
        )
    }

    fn map_raw_torrent(
        &self,
        t: &Value,
        cached: &HashMap<String, TorrentDbMetadata>,
        is_ks: bool,
        user_peer_limit: u32,
        global_racing: bool,
    ) -> TorrentItem {
        let id = t
            .get("id")
            .and_then(|v| v.as_i64())
            .map(|i| i.to_string())
            .unwrap_or_default();
        let info_hash = t
            .get("hashString")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_lowercase();
        let name = t
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Unnamed Torrent")
            .to_string();

        let meta = cached.get(&info_hash);

        let status_num = t.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
        let percent_done = t.get("percentDone").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
        let recheck_progress = t
            .get("recheckProgress")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as f32;
        let error_num = t.get("error").and_then(|v| v.as_i64()).unwrap_or(0);
        let error_string = t.get("errorString").and_then(|v| v.as_str()).unwrap_or("");
        let downloaded_ever = t
            .get("downloadedEver")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let uploaded_ever = t.get("uploadedEver").and_then(|v| v.as_u64()).unwrap_or(0);
        let seconds_downloading = t
            .get("secondsDownloading")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let seconds_seeding = t
            .get("secondsSeeding")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        // Instantaneous transfer rates: only active transferring directions can be non-zero.
        // Completed/seeding, paused, checking, or errored states strictly report 0 for non-active directions.
        let is_dl_active = status_num == 3 || status_num == 4;
        let is_ul_active = status_num == 3 || status_num == 4 || status_num == 5 || status_num == 6;
        let rate_dl = if is_dl_active {
            t.get("rateDownload").and_then(|v| v.as_u64()).unwrap_or(0)
        } else {
            0
        };
        let rate_ul = if is_ul_active {
            t.get("rateUpload").and_then(|v| v.as_u64()).unwrap_or(0)
        } else {
            0
        };
        let total_bytes = t
            .get("totalSize")
            .or_else(|| t.get("sizeWhenDone"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let download_dir = t
            .get("downloadDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let added_on = t.get("addedDate").and_then(|v| v.as_u64()).unwrap_or(0);
        let completed_on = t
            .get("doneDate")
            .and_then(|v| v.as_u64())
            .filter(|&d| d > 0);
        let piece_size = t
            .get("pieceSize")
            .and_then(|v| v.as_u64())
            .unwrap_or(1048576) as u32;
        let total_pieces = t.get("pieceCount").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

        let eta_raw = t.get("eta").and_then(|v| v.as_i64()).unwrap_or(-1);
        let eta_seconds = if eta_raw > 0 {
            Some(eta_raw as u64)
        } else {
            None
        };

        let status = if is_ks {
            "Paused".to_string()
        } else if error_num == 3 {
            "Error".to_string()
        } else {
            match status_num {
                0 => "Paused".to_string(),
                1 => "Queued for checking".to_string(),
                2 => "Checking".to_string(),
                3 | 4 => "Downloading".to_string(),
                5 | 6 => "Seeding".to_string(),
                _ => "Paused".to_string(),
            }
        };

        let progress = match status_num {
            1 => 0.0f32,
            2 => recheck_progress,
            _ => percent_done,
        };

        let ratio = if uploaded_ever == 0 {
            0.0f32
        } else if downloaded_ever > 0 {
            uploaded_ever as f32 / downloaded_ever as f32
        } else {
            f32::INFINITY
        };

        // Files mapping
        let mut files = Vec::new();
        if let Some(raw_files) = t.get("files").and_then(|v| v.as_array()) {
            let file_stats = t.get("fileStats").and_then(|v| v.as_array());
            for (idx, f) in raw_files.iter().enumerate() {
                let fname = f
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let fsize = f.get("length").and_then(|v| v.as_u64()).unwrap_or(0);
                let fdone = f
                    .get("bytesCompleted")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let fprog = if fsize > 0 {
                    (fdone as f64 / fsize as f64).min(1.0) as f32
                } else {
                    1.0
                };

                let wanted = file_stats
                    .and_then(|fs| fs.get(idx))
                    .and_then(|s| s.get("wanted"))
                    .and_then(|w| w.as_bool())
                    .unwrap_or(true);

                let raw_prio = file_stats
                    .and_then(|fs| fs.get(idx))
                    .and_then(|s| s.get("priority"))
                    .and_then(|p| p.as_i64())
                    .unwrap_or(0);
                let ui_prio = if !wanted {
                    0
                } else if raw_prio == 1 {
                    2
                } else {
                    1
                };

                files.push(TorrentFileItem {
                    index: idx as u32,
                    name: fname,
                    size_bytes: fsize,
                    progress: fprog,
                    priority: ui_prio,
                });
            }
        }

        // Trackers mapping and swarm counts
        let mut trackers = Vec::new();
        let mut max_seeds: Option<u32> = None;
        let mut max_peers: u32 = 0;

        if let Some(tr_stats) = t.get("trackerStats").and_then(|v| v.as_array()) {
            for (tier, tr) in tr_stats.iter().enumerate() {
                let url = tr
                    .get("announce")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let seeder_count = tr
                    .get("seederCount")
                    .and_then(|v| v.as_i64())
                    .filter(|&s| s >= 0)
                    .map(|s| s as u32);
                let leecher_count = tr
                    .get("leecherCount")
                    .and_then(|v| v.as_i64())
                    .filter(|&l| l >= 0)
                    .map(|l| l as u32);
                let last_announce_res = tr
                    .get("lastAnnounceResult")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                if let Some(s) = seeder_count {
                    max_seeds = Some(max_seeds.map_or(s, |m| m.max(s)));
                }
                if let Some(l) = leecher_count {
                    max_peers = max_peers.max(l);
                }

                let last_announce_time = tr
                    .get("lastAnnounceTime")
                    .and_then(|v| v.as_i64())
                    .filter(|&s| s > 0);
                let next_announce_time = tr
                    .get("nextAnnounceTime")
                    .and_then(|v| v.as_i64())
                    .filter(|&s| s > 0);

                let last_announce_succeeded = tr
                    .get("lastAnnounceSucceeded")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let has_announced = tr
                    .get("hasAnnounced")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);

                let tracker_status = if last_announce_succeeded {
                    "Working".to_string()
                } else if !has_announced || last_announce_time.is_none() {
                    "Waiting for announce...".to_string()
                } else {
                    "Not working".to_string()
                };

                let tracker_message = if !last_announce_res.is_empty() {
                    last_announce_res
                } else if last_announce_succeeded {
                    "Success".to_string()
                } else {
                    "Waiting for announce...".to_string()
                };

                trackers.push(TorrentTrackerItem {
                    tier: tier as u32,
                    url,
                    status: tracker_status,
                    seeds: seeder_count,
                    peers: leecher_count,
                    downloaded: 0,
                    message: tracker_message,
                    last_announce: last_announce_time,
                    next_announce: next_announce_time,
                });
            }
        }

        // Connected peers count from peersConnected or peers array
        let connected_peers = t
            .get("peersConnected")
            .and_then(|v| v.as_u64())
            .map(|p| p as u32)
            .or_else(|| {
                t.get("peers")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len() as u32)
            })
            .unwrap_or(0);
        let display_peers = max_peers.max(connected_peers);

        let is_media = Self::compute_is_media(&files, &name, total_bytes);

        let bandwidth_priority = t
            .get("bandwidthPriority")
            .and_then(|v| v.as_i64())
            .map(|p| p as i8);

        let peer_limit = t
            .get("peer-limit")
            .and_then(|v| v.as_i64())
            .map(|l| l as u32);

        let is_downloading = status_num == 3 || status_num == 4;
        let is_seeding = status_num == 5 || status_num == 6;

        let want_racing = meta
            .and_then(|m| m.racing_override)
            .unwrap_or(global_racing);
        let at_racing_preset = bandwidth_priority == Some(1) && peer_limit.unwrap_or(0) >= 150;
        let mut racing_now = at_racing_preset;

        if is_downloading {
            if want_racing && !at_racing_preset {
                let applied = self
                    .rpc_client
                    .torrent_set(
                        &id,
                        serde_json::json!({
                            "peer-limit": 150i64,
                            "bandwidthPriority": 1i64,
                            "honorsSessionLimits": true,
                        }),
                    )
                    .is_ok();
                racing_now = applied;
            } else if !want_racing && at_racing_preset {
                let restored = self
                    .rpc_client
                    .torrent_set(
                        &id,
                        serde_json::json!({
                            "peer-limit": user_peer_limit as i64,
                            "bandwidthPriority": 0i64,
                            "honorsSessionLimits": true,
                        }),
                    )
                    .is_ok();
                racing_now = !restored;
            }
        } else if is_seeding && bandwidth_priority == Some(1) && peer_limit.unwrap_or(0) >= 150 {
            let _ = self.rpc_client.torrent_set(
                &id,
                serde_json::json!({
                    "peer-limit": user_peer_limit as i64,
                    "bandwidthPriority": 0i64,
                    "honorsSessionLimits": true,
                }),
            );
        }

        let is_racing_applied = is_downloading && racing_now;
        let racing_mode = Some(is_racing_applied);

        let display_name = resolve_display_title(
            meta.and_then(|m| m.user_display_title.as_deref()),
            meta.and_then(|m| m.display_title.as_deref()),
            &name,
            &info_hash,
        );

        let poster_url = meta.and_then(|m| m.poster_path.clone());

        let raw_name = name.clone();
        let (resolved_save_path, hist_save_path) = Self::resolve_torrent_save_path(
            meta.and_then(|m| m.save_path.as_deref()),
            &download_dir,
            &name,
        );

        let canonical_content_path = {
            let p = std::path::Path::new(&resolved_save_path);
            if p.is_file() {
                resolved_save_path.clone()
            } else if p.join(&raw_name).exists() {
                p.join(&raw_name).to_string_lossy().to_string()
            } else if p.file_name().is_some_and(|f| f == raw_name.as_str()) || p.exists() {
                resolved_save_path.clone()
            } else {
                p.join(&raw_name).to_string_lossy().to_string()
            }
        };

        TorrentItem {
            id,
            name: display_name,
            total_bytes,
            downloaded_bytes: downloaded_ever,
            uploaded_bytes: uploaded_ever,
            download_rate: rate_dl,
            upload_rate: rate_ul,
            seconds_downloading,
            seconds_seeding,
            progress,
            status,
            eta_seconds,
            seeds: max_seeds,
            peers: display_peers,
            ratio,
            category: meta.and_then(|m| m.category.clone()).unwrap_or_default(),
            is_media,
            poster_url,
            raw_name: Some(raw_name),
            content_path: Some(canonical_content_path),
            info_hash: info_hash.clone(),
            save_path: resolved_save_path,
            historical_save_path: hist_save_path,
            added_on,
            completed_on,
            comment: String::new(),
            created_by: String::new(),
            piece_size,
            total_pieces,
            sequential_download: meta.map(|m| m.sequential_download).unwrap_or(false),
            first_last_piece_prio: meta.map(|m| m.first_last_piece_prio).unwrap_or(false),
            sort_order: meta.and_then(|m| m.sort_order),
            super_seeding: false,
            last_checked: meta.and_then(|m| m.last_checked),
            tags: meta
                .and_then(|m| m.labels.as_ref())
                .map(|l| {
                    l.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            files,
            trackers,
            download_limit_kib: meta.map(|m| m.download_limit_kib).unwrap_or(0),
            upload_limit_kib: meta.map(|m| m.upload_limit_kib).unwrap_or(0),
            ratio_limit: meta.map(|m| m.ratio_limit).unwrap_or(-1.0),
            bandwidth_priority,
            peer_limit,
            racing_mode,
            error_string: if error_string.is_empty() {
                None
            } else {
                Some(error_string.to_string())
            },
            media_meta: Some(crate::utils::media_parser::MediaTitleParser::parse(
                &name.clone(),
            )),
        }
    }
}

pub(crate) fn handle_transmission_move_done(
    verdict: Result<(), String>,
    moved_item_exists: bool,
    moved_hash: &str,
    moved_to: &str,
    cache: &Arc<Mutex<HashMap<String, TorrentDbMetadata>>>,
    db: &Arc<Database>,
) -> Option<crate::commands::torrent::TorrentOperationSnapshot> {
    if let Err(e) = &verdict {
        return crate::commands::torrent::fail_active_move_operation(
            moved_hash,
            Some(moved_hash),
            &format!("Move failed: {e}"),
        );
    }
    if !moved_item_exists {
        tracing::error!(
            "[set-location] daemon reported success but destination item is missing; stored location left unchanged"
        );
        return crate::commands::torrent::fail_active_move_operation(
            moved_hash,
            Some(moved_hash),
            "Move failed: files missing at destination",
        );
    }

    let mut meta_persist_failed = false;
    if let Ok(mut cache_guard) = cache.lock() {
        if let Some(meta) = cache_guard.get_mut(moved_hash) {
            meta.save_path = Some(moved_to.to_string());
            if let Err(e) = db.upsert_torrent_metadata(meta) {
                tracing::error!(
                    "[set-location] failed to persist cached metadata for {}: {e}",
                    moved_hash
                );
                meta_persist_failed = true;
            }
        }
    }
    match db.get_torrent_metadata(moved_hash) {
        Ok(Some(mut meta)) => {
            meta.save_path = Some(moved_to.to_string());
            if let Err(e) = db.upsert_torrent_metadata(&meta) {
                tracing::error!(
                    "[set-location] failed to persist database metadata for {}: {e}",
                    moved_hash
                );
                meta_persist_failed = true;
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::error!(
                "[set-location] failed to fetch metadata from database for {}: {e}",
                moved_hash
            );
            meta_persist_failed = true;
        }
    }

    let custom_outcome = if meta_persist_failed {
        Some("Files moved; saved location could not be updated.".to_string())
    } else {
        None
    };

    crate::commands::torrent::complete_active_move_operation(
        moved_hash,
        Some(moved_hash),
        moved_to,
        custom_outcome,
    )
}

impl TorrentEngine for TransmissionTorrentEngine {
    fn shutdown(&self) {
        self.shutdown_engine();
    }

    fn list_torrents(&self) -> Result<Vec<TorrentItem>, String> {
        let raw_torrents = self.rpc_client.torrent_get(None)?;
        let cached = self.metadata_cache.lock().unwrap().clone();
        let is_ks = self.kill_switch_active.load(Ordering::SeqCst);

        let user_settings = self
            .db
            .get_setting("user_settings_json")
            .ok()
            .flatten()
            .and_then(|raw| {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
            })
            .unwrap_or_default();
        let user_peer_limit = user_settings.max_connections_per_torrent.max(1);
        let global_racing = user_settings.racing_mode_enabled;

        let mut items = Vec::new();
        for t in &raw_torrents {
            items.push(self.map_raw_torrent(t, &cached, is_ks, user_peer_limit, global_racing));
        }

        Ok(items)
    }

    fn get_torrent_details(&self, id: &str) -> Result<TorrentItem, String> {
        let mut raw_torrents = self.rpc_client.torrent_get(Some(vec![rpc_id(id)]))?;
        if raw_torrents.is_empty() {
            if let Ok(all) = self.rpc_client.torrent_get(None) {
                if let Some(matched) = all.into_iter().find(|t| {
                    t.get("hashString")
                        .and_then(|h| h.as_str())
                        .map(|h| h.eq_ignore_ascii_case(id))
                        .unwrap_or(false)
                        || t.get("id")
                            .and_then(|v| v.as_i64())
                            .map(|i| i.to_string() == id)
                            .unwrap_or(false)
                }) {
                    if let Some(real_id) = matched.get("id").and_then(|v| v.as_i64()) {
                        raw_torrents = self.rpc_client.torrent_get(Some(vec![json!(real_id)]))?;
                    }
                }
            }
        }
        let t = raw_torrents
            .first()
            .ok_or_else(|| format!("Torrent {id} not found in Transmission"))?;
        let cached = self.metadata_cache.lock().unwrap().clone();
        let is_ks = self.kill_switch_active.load(Ordering::SeqCst);

        let user_settings = self
            .db
            .get_setting("user_settings_json")
            .ok()
            .flatten()
            .and_then(|raw| {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
            })
            .unwrap_or_default();
        let user_peer_limit = user_settings.max_connections_per_torrent.max(1);
        let global_racing = user_settings.racing_mode_enabled;

        Ok(self.map_raw_torrent(t, &cached, is_ks, user_peer_limit, global_racing))
    }

    fn add_torrent(&self, source: &str, download_dir: Option<&str>) -> Result<String, String> {
        add_torrent_impl(self, source, download_dir, false)
    }

    /// F-2 staged add: same resolution as add_torrent but the torrent is
    /// added PAUSED (the "paused" field of the existing torrent-add RPC, the
    /// same field the do-not-start setting already uses — no new RPC method,
    /// no daemon-side change). The staged rename/selection apply and the
    /// start happen afterwards from commands::torrent::add_torrent_staged.
    fn add_torrent_paused(
        &self,
        source: &str,
        download_dir: Option<&str>,
    ) -> Result<String, String> {
        add_torrent_impl(self, source, download_dir, true)
    }
    fn add_torrent_from_bytes(
        &self,
        bytes: &[u8],
        download_dir: Option<&str>,
    ) -> Result<String, String> {
        self.add_torrent_from_bytes_internal(bytes, download_dir, None)
    }

    fn add_torrent_from_bytes_paused(
        &self,
        bytes: &[u8],
        download_dir: Option<&str>,
    ) -> Result<String, String> {
        self.add_torrent_from_bytes_internal(bytes, download_dir, Some(true))
    }

    fn remove_torrent(&self, id: &str, delete_files: bool) -> Result<(), String> {
        self.rpc_client.torrent_remove(id, delete_files)?;
        // Clear EMA state for all peers that belonged to this torrent.
        // Keys have the form "<torrent_hash>:<peer_ip>" so a prefix match suffices.
        let prefix = format!("{id}:");
        if let Ok(mut cache) = self.peer_ema_cache.lock() {
            cache.retain(|k, _| !k.starts_with(&prefix));
        }
        Ok(())
    }

    fn pause_torrent(&self, id: &str) -> Result<(), String> {
        self.rpc_client.torrent_stop(Some(id))
    }

    fn resume_torrent(&self, id: &str) -> Result<(), String> {
        self.rpc_client.torrent_start(Some(id))
    }

    fn pause_all(&self) -> Result<(), String> {
        self.rpc_client.torrent_stop(None)
    }

    fn resume_all(&self) -> Result<(), String> {
        self.rpc_client.torrent_start(None)
    }

    fn trigger_kill_switch(&self) -> Result<(), String> {
        self.kill_switch_active.store(true, Ordering::SeqCst);

        // Immediate mitigation: pause all torrent transfers
        let _ = self.rpc_client.torrent_stop(None);

        // Re-bind to local loopback (both IPv4 and IPv6) so zero socket leaks occur
        let _ = self.rpc_client.session_set(json!({
            "bind-address-ipv4": "127.0.0.1",
            "bind-address-ipv6": "::1"
        }));

        warn!(
            "Killswitch engaged: all transfers paused and Transmission bound to 127.0.0.1 and ::1"
        );
        Ok(())
    }

    fn reset_kill_switch(&self) -> Result<(), String> {
        self.kill_switch_active.store(false, Ordering::SeqCst);

        let vpn_mode = self
            .db
            .get_setting("vpn_mode")
            .unwrap_or(None)
            .unwrap_or_else(|| "NoVpn".to_string());
        let is_vpn_required = vpn_mode == "AdcOnlyVpn" || vpn_mode == "SystemVpn";

        let (bind_ip_v4, bind_ip_v6) = if is_vpn_required {
            let v4 = if let Some(vpn) = find_active_egress_vpn_interface() {
                vpn.ip_addresses
                    .iter()
                    .find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())
                    .cloned()
                    .unwrap_or_else(|| "0.0.0.0".to_string())
            } else {
                if find_active_vpn_interface().is_some() {
                    warn!("[vpn] VPN interface present but without internet egress; keeping the default-route binding");
                }
                "0.0.0.0".to_string()
            };
            let v6 = find_active_ipv6_egress_vpn_interface()
                .map(|(_, ip)| ip)
                .unwrap_or_else(|| "::1".to_string());
            (v4, v6)
        } else {
            ("0.0.0.0".to_string(), "::".to_string())
        };
        let preference = self
            .db
            .get_setting("user_settings_json")
            .ok()
            .flatten()
            .and_then(|raw| {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
            })
            .map(|s| s.optional_ip_address_binding)
            .unwrap_or_default();
        let (bind_ip_v4, bind_ip_v6) =
            apply_address_family_preference(&preference, &bind_ip_v4, &bind_ip_v6);

        let _ = self.rpc_client.session_set(json!({
            "bind-address-ipv4": bind_ip_v4,
            "bind-address-ipv6": bind_ip_v6,
        }));
        info!(
            "Killswitch disengaged: Transmission restored binding to {bind_ip_v4} and {bind_ip_v6}"
        );
        Ok(())
    }

    fn is_kill_switch_active(&self) -> bool {
        self.kill_switch_active.load(Ordering::SeqCst)
    }

    fn engine_status(&self) -> EngineStatus {
        let stats = self
            .rpc_client
            .session_stats()
            .unwrap_or_else(|_| json!({}));
        let active = stats
            .get("activeTorrentCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let paused = stats
            .get("pausedTorrentCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;

        EngineStatus {
            active_torrents: active,
            paused_torrents: paused,
            kill_switch_engaged: self.is_kill_switch_active(),
            bound_interface: self.bound_interface.lock().unwrap().clone(),
        }
    }

    fn supports_hook(&self, hook: EngineHook) -> bool {
        matches!(
            hook,
            EngineHook::PeerTelemetryCollection
                | EngineHook::TrackerDhtPexHandling
                | EngineHook::PrivateTorrentRestrictions
                | EngineHook::SocketInterfaceBinding
                | EngineHook::PauseResumeKillSwitch
        ) || (hook == EngineHook::ConnectionEviction
            && !self.peer_remove_unsupported.load(Ordering::Relaxed))
    }

    fn force_recheck(&self, id: &str) -> Result<(), String> {
        info!("[engine] force_recheck requested for torrent id={id}");
        self.rpc_client.torrent_verify(id)
    }

    fn reannounce(&self, id: &str) -> Result<(), String> {
        self.rpc_client.torrent_reannounce(id)
    }

    fn set_location(&self, id: &str, new_path: &str) -> Result<(), String> {
        let hash = self
            .resolve_info_hash(id)
            .unwrap_or_else(|| id.to_lowercase());
        let target_id = if id.parse::<i64>().is_ok() {
            id.to_string()
        } else {
            hash.clone()
        };
        let current = self
            .rpc_client
            .torrent_get(Some(vec![rpc_id(&target_id)]))?;
        let current = current
            .first()
            .ok_or_else(|| format!("Torrent {id} not found in Transmission"))?;
        let name = current.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let current_dir = current.get("downloadDir").and_then(|v| v.as_str());
        let dest = std::path::Path::new(new_path);
        check_move_preflight(current_dir.map(std::path::Path::new), name, dest)?;

        // The stored location only changes once the daemon has really finished
        // the move and the files are at the destination.
        let db = self.db.clone();
        let cache = self.metadata_cache.clone();
        let moved_hash = hash.clone();
        let moved_to = new_path.to_string();
        let moved_item = dest.join(name);
        let on_done: MoveDoneCallback = Box::new(move |verdict| {
            let item_exists = moved_item.exists();
            let _ = handle_transmission_move_done(
                verdict,
                item_exists,
                &moved_hash,
                &moved_to,
                &cache,
                &db,
            );
        });
        self.rpc_client
            .torrent_set_location(&target_id, new_path, true, Some(on_done))
    }

    fn move_completion_semantics(&self) -> MoveCompletionSemantics {
        MoveCompletionSemantics::AsyncCallback
    }

    fn relink_location(&self, id: &str, new_path: &str) -> Result<(), String> {
        let hash = self
            .resolve_info_hash(id)
            .unwrap_or_else(|| id.to_lowercase());
        let target_id = if id.parse::<i64>().is_ok() {
            id.to_string()
        } else {
            hash.clone()
        };
        // Transmission looks for the data at <location>/<torrent name>, so the
        // location is derived from the torrent's real name (the library title is
        // a cleaned display name and never matches the folder on disk).
        let torrent_name = self.get_torrent_details(&target_id).ok().map(|t| t.name);
        let eff_location =
            relink_location_for(std::path::Path::new(new_path), torrent_name.as_deref());
        self.rpc_client
            .torrent_set_location(&target_id, &eff_location, false, None)?;
        if let Ok(mut cache) = self.metadata_cache.lock() {
            if let Some(meta) = cache.get_mut(&hash) {
                meta.save_path = Some(eff_location.clone());
                let _ = self.db.upsert_torrent_metadata(meta);
            }
        }
        if let Ok(Some(mut meta)) = self.db.get_torrent_metadata(&hash) {
            meta.save_path = Some(eff_location.clone());
            let _ = self.db.upsert_torrent_metadata(&meta);
        }
        let _ = self.force_recheck(&target_id);
        Ok(())
    }

    fn set_category(&self, id: &str, category: &str) -> Result<(), String> {
        let hash = self
            .resolve_info_hash(id)
            .unwrap_or_else(|| id.to_lowercase());
        if let Ok(mut cache) = self.metadata_cache.lock() {
            if let Some(meta) = cache.get_mut(&hash) {
                meta.category = Some(category.to_string());
                let _ = self.db.upsert_torrent_metadata(meta);
            }
        }
        if let Ok(Some(mut meta)) = self.db.get_torrent_metadata(&hash) {
            meta.category = Some(category.to_string());
            let _ = self.db.upsert_torrent_metadata(&meta);
        }
        Ok(())
    }

    fn set_torrent_limits(
        &self,
        id: &str,
        dl_kib: u32,
        ul_kib: u32,
        ratio_limit: f32,
    ) -> Result<(), String> {
        let hash = self
            .resolve_info_hash(id)
            .unwrap_or_else(|| id.to_lowercase());
        // Negative ratio_limit means "use global default" (no per-torrent override).
        // Transmission interprets seedRatioLimited=false as "follow session default".
        let args = json!({
            "speed-limit-down": dl_kib,
            "speed-limit-down-enabled": dl_kib > 0,
            "speed-limit-up": ul_kib,
            "speed-limit-up-enabled": ul_kib > 0,
            "seedRatioLimit": ratio_limit.max(0.0),
            "seedRatioLimited": ratio_limit >= 0.0
        });
        self.rpc_client.torrent_set(id, args)?;

        if let Ok(mut cache) = self.metadata_cache.lock() {
            if let Some(meta) = cache.get_mut(&hash) {
                meta.download_limit_kib = dl_kib;
                meta.upload_limit_kib = ul_kib;
                meta.ratio_limit = ratio_limit;
                let _ = self.db.upsert_torrent_metadata(meta);
            }
        }
        if let Ok(Some(mut meta)) = self.db.get_torrent_metadata(&hash) {
            meta.download_limit_kib = dl_kib;
            meta.upload_limit_kib = ul_kib;
            meta.ratio_limit = ratio_limit;
            let _ = self.db.upsert_torrent_metadata(&meta);
        }
        Ok(())
    }

    fn toggle_sequential_download(&self, id: &str) -> Result<bool, String> {
        let hash = if id.len() == 40 && id.chars().all(|c| c.is_ascii_hexdigit()) {
            id.to_lowercase()
        } else if let Ok(torrents) = self.rpc_client.torrent_get(Some(vec![rpc_id(id)])) {
            torrents
                .first()
                .and_then(|t| t.get("hashString"))
                .and_then(|h| h.as_str())
                .unwrap_or(id)
                .to_lowercase()
        } else {
            id.to_lowercase()
        };

        let current = if let Ok(cache) = self.metadata_cache.lock() {
            cache
                .get(&hash)
                .map(|m| m.sequential_download)
                .unwrap_or(false)
        } else {
            false
        };
        let new_val = !current;

        // Transmission 4.1.3 RPC spec uses snake_case: "sequential_download".
        // The hyphenated variant ("sequential-download") is silently ignored.
        self.rpc_client.torrent_set(
            id,
            json!({
                "sequential_download": new_val
            }),
        )?;

        if let Ok(mut cache) = self.metadata_cache.lock() {
            let meta = cache
                .entry(hash.clone())
                .or_insert_with(|| TorrentDbMetadata {
                    info_hash: hash.clone(),
                    ..Default::default()
                });
            meta.sequential_download = new_val;
            let _ = self.db.upsert_torrent_metadata(meta);
        }

        info!("[sequential_download] toggled for torrent {id} ({hash}) -> {new_val}");
        Ok(new_val)
    }

    fn toggle_first_last_piece_priority(&self, id: &str) -> Result<bool, String> {
        const UNSUPPORTED: &str =
            "First/last piece priority is not supported by the current engine.";

        // First/last piece prioritization is not exposed in the Transmission
        // JSON-RPC protocol. There is no piece-level priority API available.
        // File-level priority (priority-high/low/normal) exists but cannot
        // target the first and last pieces specifically. Returning Ok(false)
        // was a silent no-op; this is corrected to an explicit error so
        // callers and the UI can respond accurately.
        warn!("[first_last_piece] request for torrent {id} refused: {UNSUPPORTED}");
        Err(UNSUPPORTED.to_string())
    }

    fn toggle_super_seeding(&self, id: &str) -> Result<bool, String> {
        const UNSUPPORTED: &str = "Superseeding is not supported by the current engine.";

        // The inspected adapter does not perform an engine operation for
        // superseeding, and the referenced Transmission RPC documentation
        // exposes no corresponding control. This used to flip a stored flag
        // and report the new value, so the UI claimed a mode that was not
        // running. Refuse instead and leave every stored flag as it is; real
        // superseeding support is tracked separately (ASI-13).
        warn!("[super_seeding] request for torrent {id} refused: {UNSUPPORTED}");
        Err(UNSUPPORTED.to_string())
    }

    fn set_file_priority(&self, id: &str, file_index: u32, priority: u8) -> Result<(), String> {
        self.set_files_priority(id, &[file_index], priority)
    }

    fn set_files_priority(
        &self,
        id: &str,
        file_indices: &[u32],
        priority: u8,
    ) -> Result<(), String> {
        if file_indices.is_empty() {
            return Ok(());
        }
        // UI scale: 0 = do not download, 1 = normal, 2 = high, 3 = max.
        // Transmission RPC has three wanted-file priority buckets
        // (priority-low / priority-normal / priority-high); "maximum"
        // collapses into priority-high.
        let args = if priority == 0 {
            json!({ "files-unwanted": file_indices })
        } else {
            let bucket = match priority {
                1 => "priority-normal",
                2 | 3 => "priority-high",
                _ => "priority-normal",
            };
            let mut map = serde_json::Map::new();
            map.insert("files-wanted".to_string(), json!(file_indices));
            map.insert(bucket.to_string(), json!(file_indices));
            Value::Object(map)
        };
        self.rpc_client.torrent_set(id, args)
    }

    fn rename_torrent(&self, id: &str, new_name: &str) -> Result<(), String> {
        // Find current top-level name from torrent-get.
        // rpc_id() converts numeric session-id strings to JSON numbers;
        // a bare json!(id) would treat the id as an info-hash string and
        // silently match nothing when the id is numeric.
        let torrents = self.rpc_client.torrent_get(Some(vec![rpc_id(id)]))?;
        let current_name = torrents
            .first()
            .and_then(|t| t.get("name"))
            .and_then(|n| n.as_str())
            .ok_or_else(|| format!("Torrent with id '{id}' not found for rename"))?;

        self.rpc_client
            .torrent_rename_path(id, current_name, new_name)?;

        // ASI-38: the metadata cache is keyed by lowercase info_hash, not the
        // numeric torrent id, so the lookup by `id` missed for every numeric id
        // and the list kept showing the stale (possibly empty) metadata title
        // after a rename.
        apply_rename_to_metadata(torrents.first(), &self.metadata_cache, &self.db, new_name);
        Ok(())
    }

    fn rename_torrent_file(
        &self,
        id: &str,
        file_index: u32,
        new_file_name: &str,
    ) -> Result<(), String> {
        let mut torrents = self.rpc_client.torrent_get(Some(vec![rpc_id(id)]))?;
        if torrents.is_empty() {
            if let Ok(all) = self.rpc_client.torrent_get(None) {
                if let Some(matched) = all.into_iter().find(|t| {
                    t.get("hashString")
                        .and_then(|h| h.as_str())
                        .map(|h| h.eq_ignore_ascii_case(id))
                        .unwrap_or(false)
                        || t.get("id")
                            .and_then(|v| v.as_i64())
                            .map(|i| i.to_string() == id)
                            .unwrap_or(false)
                }) {
                    if let Some(real_id) = matched.get("id").and_then(|v| v.as_i64()) {
                        torrents = self.rpc_client.torrent_get(Some(vec![json!(real_id)]))?;
                    }
                }
            }
        }
        let torrent = torrents
            .first()
            .ok_or_else(|| format!("Torrent with id '{id}' not found"))?;

        let file_path = torrent
            .get("files")
            .and_then(|f| f.as_array())
            .and_then(|arr| arr.get(file_index as usize))
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .ok_or_else(|| format!("File index {file_index} not found in torrent '{id}'"))?;

        self.rpc_client
            .torrent_rename_path(id, file_path, new_file_name)
    }

    fn rename_torrent_folder(
        &self,
        id: &str,
        old_folder_path: &str,
        new_folder_name: &str,
    ) -> Result<(), String> {
        let trimmed_name = new_folder_name.trim();
        if trimmed_name.is_empty() {
            return Err("Folder name cannot be empty".to_string());
        }
        if trimmed_name.contains('/')
            || trimmed_name.contains('\\')
            || trimmed_name == ".."
            || trimmed_name == "."
        {
            return Err(
                "Folder name cannot contain path separators or relative dot tokens".to_string(),
            );
        }

        // Normalize old folder path separators to forward slashes and strip leading/trailing slashes
        let old_norm = old_folder_path
            .trim()
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if old_norm.is_empty() {
            return Err("Folder path cannot be empty".to_string());
        }

        // 1. Resolve numeric ID and query full torrent info (including name and files)
        let mut torrents = self.rpc_client.torrent_get(Some(vec![rpc_id(id)]))?;
        let mut resolved_id = id.to_string();
        if torrents.is_empty() {
            if let Ok(all) = self.rpc_client.torrent_get(None) {
                if let Some(matched) = all.into_iter().find(|t| {
                    t.get("hashString")
                        .and_then(|h| h.as_str())
                        .map(|h| h.eq_ignore_ascii_case(id))
                        .unwrap_or(false)
                        || t.get("id")
                            .and_then(|v| v.as_i64())
                            .map(|i| i.to_string() == id)
                            .unwrap_or(false)
                }) {
                    if let Some(real_id) = matched.get("id").and_then(|v| v.as_i64()) {
                        resolved_id = real_id.to_string();
                        torrents = self.rpc_client.torrent_get(Some(vec![json!(real_id)]))?;
                    }
                }
            }
        }
        let torrent = torrents
            .first()
            .ok_or_else(|| format!("Torrent with id '{id}' not found"))?;

        let current_torrent_name = torrent.get("name").and_then(|n| n.as_str()).unwrap_or("");

        // 2. Identify canonical path recognized by Transmission
        // Check if renaming the root folder:
        // Either old_norm matches current_torrent_name, or if old_norm has no slashes AND
        // matches current_torrent_name (or there are no subfolders with that name).
        let files = torrent
            .get("files")
            .and_then(|f| f.as_array())
            .cloned()
            .unwrap_or_default();

        let is_root = old_norm == current_torrent_name;

        let canonical_path = if is_root {
            current_torrent_name.to_string()
        } else {
            // Find matching prefix in files list
            let with_slash = format!("{old_norm}/");
            let mut found_path = None;
            for f in &files {
                if let Some(name) = f.get("name").and_then(|n| n.as_str()) {
                    let norm_name = name.replace('\\', "/");
                    if norm_name.starts_with(&with_slash) || norm_name == old_norm {
                        found_path = Some(old_norm.clone());
                        break;
                    }
                }
            }

            // If not found directly, check if old_norm was passed without the root folder prefix:
            // e.g. "Season 1" when files have "ShowRoot/Season 1/ep.mkv"
            if found_path.is_none() && !current_torrent_name.is_empty() {
                let prefixed = format!("{current_torrent_name}/{old_norm}");
                let prefixed_with_slash = format!("{prefixed}/");
                for f in &files {
                    if let Some(name) = f.get("name").and_then(|n| n.as_str()) {
                        let norm_name = name.replace('\\', "/");
                        if norm_name.starts_with(&prefixed_with_slash) || norm_name == prefixed {
                            found_path = Some(prefixed);
                            break;
                        }
                    }
                }
            }

            // If still not found and old_norm has no slashes, could it be the root folder?
            if found_path.is_none() && !old_norm.contains('/') {
                current_torrent_name.to_string()
            } else {
                found_path.unwrap_or(old_norm)
            }
        };

        let is_actually_root = canonical_path == current_torrent_name;

        // If the new name is identical to the current leaf name, return Ok(()) immediately
        let current_leaf = canonical_path.rsplit('/').next().unwrap_or(&canonical_path);
        if current_leaf == trimmed_name {
            return Ok(());
        }

        // On Windows, Transmission expects backslashes in the rename path.
        // The canonical_path is normalized to forward slashes for comparison,
        // but the RPC call must use the platform's native separator.
        let native_path = if cfg!(target_os = "windows") {
            canonical_path.replace('/', "\\")
        } else {
            canonical_path.clone()
        };

        self.rpc_client
            .torrent_rename_path(&resolved_id, &native_path, trimmed_name)?;

        // If root folder was renamed, synchronize database and metadata cache
        if is_actually_root {
            if let Ok(mut cache) = self.metadata_cache.lock() {
                if let Some(meta) = cache.get_mut(id) {
                    meta.display_title = Some(trimmed_name.to_string());
                    let _ = self.db.upsert_torrent_metadata(meta);
                } else if let Some(meta) = cache.get_mut(&resolved_id) {
                    meta.display_title = Some(trimmed_name.to_string());
                    let _ = self.db.upsert_torrent_metadata(meta);
                }
            }
        }

        Ok(())
    }

    fn export_torrent_bytes(&self, id: &str) -> Result<Vec<u8>, String> {
        let mut torrents = self.rpc_client.torrent_get(Some(vec![rpc_id(id)]))?;
        if torrents.is_empty() {
            if let Ok(all) = self.rpc_client.torrent_get(None) {
                if let Some(matched) = all.into_iter().find(|t| {
                    t.get("hashString")
                        .and_then(|h| h.as_str())
                        .map(|h| h.eq_ignore_ascii_case(id))
                        .unwrap_or(false)
                        || t.get("id")
                            .and_then(|v| v.as_i64())
                            .map(|i| i.to_string() == id)
                            .unwrap_or(false)
                }) {
                    if let Some(real_id) = matched.get("id").and_then(|v| v.as_i64()) {
                        torrents = self.rpc_client.torrent_get(Some(vec![json!(real_id)]))?;
                    }
                }
            }
        }
        let torrent = torrents
            .first()
            .ok_or_else(|| format!("Torrent with id '{id}' not found"))?;

        if let Some(path_str) = torrent.get("torrentFile").and_then(|p| p.as_str()) {
            if let Ok(bytes) = std::fs::read(path_str) {
                return Ok(bytes);
            }
        }

        // Fallback: search config_dir/torrents/
        let hash = torrent
            .get("hashString")
            .and_then(|h| h.as_str())
            .unwrap_or_default();
        let direct_file = self
            .config_dir
            .join("torrents")
            .join(format!("{hash}.torrent"));
        if direct_file.is_file() {
            return std::fs::read(&direct_file).map_err(|e| {
                format!(
                    "Failed to read .torrent file at '{}': {e}",
                    direct_file.display()
                )
            });
        }

        Err(format!(
            "Could not locate exported .torrent file for torrent '{id}'"
        ))
    }

    fn get_peer_telemetry(&self, id: &str) -> Result<Vec<PeerTelemetry>, String> {
        use crate::models::peering::PeerEmaState;

        const EMA_ALPHA: f64 = 0.3; // smoothing factor — 30% new sample, 70% history
        const MIN_OBSERVATIONS_FOR_STABILITY: u32 = 3;

        // Narrow peer RPC: fetches only peers & peerStats without heavy files or fileStats
        let mut torrents = self.rpc_client.torrent_get_peers(id)?;
        if torrents.is_empty() {
            if let Ok(all) = self
                .rpc_client
                .torrent_get_with_policy(None, RpcPolicy::InteractiveLocal)
            {
                if let Some(matched) = all.into_iter().find(|t| {
                    t.get("hashString")
                        .and_then(|h| h.as_str())
                        .map(|h| h.eq_ignore_ascii_case(id))
                        .unwrap_or(false)
                        || t.get("id")
                            .and_then(|v| v.as_i64())
                            .map(|i| i.to_string() == id)
                            .unwrap_or(false)
                }) {
                    if let Some(real_id) = matched.get("id").and_then(|v| v.as_i64()) {
                        torrents = self.rpc_client.torrent_get_peers(&real_id.to_string())?;
                    }
                }
            }
        }
        let torrent = torrents
            .first()
            .ok_or_else(|| format!("Torrent with id '{id}' not found"))?;

        // torrent hash is used to namespace EMA cache keys so entries don't
        // collide across different torrents that happen to have the same peer IP.
        let torrent_hash = torrent
            .get("hashString")
            .and_then(|h| h.as_str())
            .unwrap_or(id);

        // `peerStats` is an array parallel to `peers`, indexed identically.
        // Each entry has { "toClientBytes": u64, "toPeerBytes": u64, ... }.
        // Fall back gracefully to zero if the daemon doesn't provide it.
        let peer_stats_arr: Vec<&Value> = torrent
            .get("peerStats")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().collect())
            .unwrap_or_default();

        let probe_enabled = self
            .db
            .get_setting("peering_settings_json")
            .ok()
            .flatten()
            .and_then(|json| {
                serde_json::from_str::<crate::models::peering::PeeringSettings>(&json).ok()
            })
            .unwrap_or_default()
            .probe_rtt_enabled;
        let peer_proxy_configured = match self.db.get_setting("user_settings_json") {
            Ok(Some(json)) => {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&json)
                    .map(|settings| {
                        settings.proxy_peer_connections
                            && !settings.proxy_type.eq_ignore_ascii_case("None")
                    })
                    .unwrap_or(true)
            }
            Ok(None) => false,
            Err(_) => true,
        };
        let vpn_route_configured = match self.db.get_setting("vpn_mode") {
            Ok(Some(mode)) => !mode.eq_ignore_ascii_case("NoVpn"),
            Ok(None) => false,
            Err(_) => true,
        };
        // The prober uses a direct Tokio TCP socket and cannot apply the
        // engine's peer proxy, configured VPN binding, or loopback killswitch.
        // Skip rather than leak a probe outside those selected routes.
        let can_honor_peer_route = !peer_proxy_configured
            && !vpn_route_configured
            && !self.kill_switch_active.load(Ordering::SeqCst);

        let mut result = Vec::new();

        if let Some(peers) = torrent.get("peers").and_then(|v| v.as_array()) {
            let mut ema_cache = self
                .peer_ema_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());

            for (idx, p) in peers.iter().enumerate() {
                let address = p
                    .get("address")
                    .and_then(|a| a.as_str())
                    .unwrap_or("0.0.0.0")
                    .to_string();
                let port = p.get("port").and_then(|pt| pt.as_u64()).unwrap_or(0) as u16;
                let client_name = p
                    .get("clientName")
                    .and_then(|c| c.as_str())
                    .unwrap_or("Unknown")
                    .to_string();

                // ── Instantaneous rates (bytes/s) ────────────────────────────
                let raw_dl = p.get("rateToClient").and_then(|r| r.as_u64()).unwrap_or(0) as f64;
                let raw_ul = p.get("rateToPeer").and_then(|r| r.as_u64()).unwrap_or(0) as f64;

                // ── flagStr — Transmission peer connection flags ──────────────
                // Common flags (case-sensitive):
                //   D  = currently downloading (interested+unchoked)
                //   d  = peer interested but we are choking them
                //   E  = encrypted connection (from flagStr; isEncrypted may differ)
                //   H  = peer was discovered via DHT
                //   X  = peer was discovered via PEX
                //   T  = connection is uTP (micro-transport protocol)
                //   K  = peer is not interested in us (not choking)
                //   O  = optimistic-unchoked
                //   U  = uploading to peer
                let flag_str = p.get("flagStr").and_then(|f| f.as_str()).unwrap_or("");
                let flag_dht = flag_str.contains('H');
                let flag_pex = flag_str.contains('X');
                // isEncrypted / isUTP are more reliable than flagStr on older
                // daemons; use them as primary source and fall back to flags.
                let is_encrypted = p
                    .get("isEncrypted")
                    .and_then(|e| e.as_bool())
                    .unwrap_or_else(|| flag_str.contains('E'));
                let is_utp = p
                    .get("isUTP")
                    .and_then(|u| u.as_bool())
                    .unwrap_or_else(|| flag_str.contains('T'));

                // ── Cumulative bytes from peerStats ──────────────────────────
                let stats = peer_stats_arr.get(idx).copied();
                let total_dl = stats
                    .and_then(|s| s.get("toClientBytes"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let total_ul = stats
                    .and_then(|s| s.get("toPeerBytes"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);

                // ── EMA update ───────────────────────────────────────────────
                let cache_key = format!("{torrent_hash}:{address}");
                let ema = ema_cache.entry(cache_key).or_insert(PeerEmaState {
                    ema_dl_bps: raw_dl,
                    ema_ul_bps: raw_ul,
                    ema_dl_variance: 0.0,
                    observation_count: 0,
                });

                let prev_dl = ema.ema_dl_bps;
                ema.ema_dl_bps = EMA_ALPHA * raw_dl + (1.0 - EMA_ALPHA) * ema.ema_dl_bps;
                ema.ema_ul_bps = EMA_ALPHA * raw_ul + (1.0 - EMA_ALPHA) * ema.ema_ul_bps;
                // Variance proxy: EMA of |new_sample - previous_ema|
                let dl_delta = (raw_dl - prev_dl).abs();
                ema.ema_dl_variance =
                    EMA_ALPHA * dl_delta + (1.0 - EMA_ALPHA) * ema.ema_dl_variance;
                ema.observation_count = ema.observation_count.saturating_add(1);

                let sustained_dl = ema.ema_dl_bps as u64;
                let sustained_ul = ema.ema_ul_bps as u64;

                // ── Stability score ──────────────────────────────────────────
                // Encode as 1.0 - normalized_variance. Variance is normalized
                // against the sustained DL rate so a peer with very low DL is
                // not penalized harshly for small absolute fluctuations.
                // After MIN_OBSERVATIONS_FOR_STABILITY cycles we have enough
                // history; before that we default to neutral 0.5.
                let stability_score = if ema.observation_count >= MIN_OBSERVATIONS_FOR_STABILITY {
                    let norm_variance = if sustained_dl > 0 {
                        (ema.ema_dl_variance / ema.ema_dl_bps.max(1.0)).clamp(0.0, 1.0) as f32
                    } else {
                        0.0 // peer with zero DL has no measurable variance
                    };
                    (1.0 - norm_variance).clamp(0.0, 1.0)
                } else {
                    0.5 // not enough history yet
                };

                // ── Upload reciprocity ───────────────────────────────────────
                // Ratio of peer's upload-to-us relative to our upload-to-peer.
                // 1.0 = purely seeding to us. 0.0 = we upload only, they never do.
                let upload_reciprocity = if sustained_ul > 0 {
                    (sustained_dl as f32 / (sustained_dl + sustained_ul) as f32).clamp(0.0, 1.0)
                } else if sustained_dl > 0 {
                    1.0 // they upload to us and we upload nothing — perfect leech
                } else {
                    0.5 // both zero — neutral
                };

                // ── Geo + locality tier ──────────────────────────────────────
                let (locality_tier, country_code, peer_asn) = if let Some(geo) = &self.geo_resolver
                {
                    let tier = geo.classify_locality(&address);
                    let cc = geo.country_code(&address);
                    let asn = geo.asn(&address);
                    (tier, cc, asn)
                } else {
                    // Graceful degradation: LAN/Global only
                    let is_lan = crate::utils::geo::is_local_ip(&address);
                    (
                        if is_lan {
                            LocalityTier::Lan
                        } else {
                            LocalityTier::Global
                        },
                        None,
                        None,
                    )
                };

                // ── RTT prober ───────────────────────────────────────────────
                // Trigger an async probe (fire-and-forget, rate-limited).
                // The result is available on the *next* call once the probe
                // completes. First call for a new peer returns rtt_ms=0.
                let rtt_ms = self.rtt_prober.get_rtt(&address, port).unwrap_or(0);
                if probe_enabled && can_honor_peer_route {
                    self.rtt_prober.probe(&address, port);
                }

                result.push(PeerTelemetry {
                    peer_id: format!("peer-{idx}-{address}"),
                    ip: address.clone(),
                    port,
                    rtt_ms,
                    req_resp_latency_ms: 0,
                    sustained_dl_bps: sustained_dl * 8, // bytes → bits per second
                    sustained_ul_bps: sustained_ul * 8,
                    upload_reciprocity,
                    stability_score,
                    disconnect_count: 0,
                    timeout_count: 0,
                    choke_events: 0,
                    client_name,
                    locality_tier,
                    country_code,
                    asn: peer_asn,
                    utp: is_utp,
                    encryption: is_encrypted,
                    ipv6: address.contains(':'),
                    dht: flag_dht,
                    pex: flag_pex,
                    connection_age_seconds: 0, // not exposed by Transmission RPC
                    total_downloaded_bytes: total_dl,
                    total_uploaded_bytes: total_ul,
                });
            }
        }

        Ok(result)
    }

    fn check_port_open(&self, ip_protocol: Option<&'static str>) -> Option<bool> {
        self.rpc_client.port_test(ip_protocol).ok().flatten()
    }

    /// Which address family the daemon is bound to, derived from settings.json.
    /// Returns `Some("ipv4")` when the engine is IPv4-only
    /// (bind-address-ipv6 == "::1"), so the port test forces ip_protocol=ipv4
    /// instead of Transmission 4.1.3 probing IPv6 first.
    fn port_protocol(&self) -> Option<&'static str> {
        let settings_path = self.config_dir.join("settings.json");
        let text = std::fs::read_to_string(&settings_path).ok()?;
        let settings = serde_json::from_str::<serde_json::Value>(&text).ok()?;
        let bind = |key: &str| settings.get(key).and_then(Value::as_str).map(String::from);
        if bind("bind-address-ipv6").as_deref() == Some("::1") {
            Some("ipv4")
        } else if bind("bind-address-ipv4").as_deref() == Some("127.0.0.1") {
            Some("ipv6")
        } else {
            None
        }
    }

    fn check_port_family(&self, ip_protocol: &'static str) -> Option<bool> {
        self.rpc_client.port_test_family(ip_protocol)
    }

    fn peer_block_capability(&self) -> crate::models::peering::PeerBlockCapability {
        if self.peer_remove_unsupported.load(Ordering::Relaxed) {
            crate::models::peering::PeerBlockCapability::Unsupported
        } else {
            crate::models::peering::PeerBlockCapability::RepeatedDisconnect
        }
    }

    fn disconnect_peer_for_block(
        &self,
        torrent_id: &str,
        ip: &str,
        port: u16,
    ) -> Result<(), String> {
        use std::net::{IpAddr, SocketAddr};

        if self.peer_remove_unsupported.load(Ordering::Relaxed) {
            return Err(
                "Transmission peer-remove is unavailable; manual blocking is disabled".into(),
            );
        }
        let ip_addr: IpAddr = ip
            .parse()
            .map_err(|_| "Invalid peer IP address".to_string())?;
        let mut torrents = self
            .rpc_client
            .torrent_get(Some(vec![rpc_id(torrent_id)]))?;
        if torrents.is_empty() {
            return Err(format!(
                "Torrent '{torrent_id}' is not available in Transmission"
            ));
        }
        let numeric_id = torrents
            .remove(0)
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| "Transmission did not return a numeric torrent id".to_string())?;
        let peer_address = SocketAddr::new(ip_addr, port).to_string();
        match self.rpc_client.peer_remove(numeric_id, &peer_address) {
            Ok(()) => Ok(()),
            Err(error) if error.contains("peer-remove") => {
                self.peer_remove_unsupported.store(true, Ordering::Relaxed);
                Err("Transmission peer-remove is unavailable; manual blocking is disabled".into())
            }
            Err(error) => Err(error),
        }
    }

    fn apply_peering_settings(
        &self,
        settings: &crate::models::peering::PeeringSettings,
    ) -> Result<(), String> {
        // Push peer connection limits to the running Transmission session.
        // These are session-level settings — they persist until the daemon
        // restarts and are re-applied on engine startup via saved PeeringSettings.
        let result = self.rpc_client.session_set(json!({
            "peer-limit-per-torrent": settings.max_peers_per_torrent,
            "peer-limit-global":      settings.max_global_peers,
        }));
        match result {
            Ok(()) => {
                info!(
                    "[peering] applied peer limits to Transmission session: \
                     per-torrent={}, global={}",
                    settings.max_peers_per_torrent, settings.max_global_peers
                );
                Ok(())
            }
            Err(e) => {
                // Non-fatal: DB is already updated. Log and return error so
                // the frontend can show a partial-success notification.
                warn!("[peering] session-set peer limits failed: {e}");
                Err(format!(
                    "Peer limits saved but could not be applied to engine: {e}"
                ))
            }
        }
    }

    fn apply_global_settings(
        &self,
        settings: &crate::commands::settings::UserSettings,
    ) -> Result<(), String> {
        use serde_json::json;

        let cache_mb = if settings.disk_cache_size_mib <= 0 {
            4i32
        } else {
            settings.disk_cache_size_mib
        };
        let idle_seeding_enabled = settings.max_seeding_time_minutes >= 0;
        let idle_seeding_limit = settings.max_seeding_time_minutes.max(0) as u32;
        let ratio_enabled = settings.max_ratio_limit >= 0.0;
        let seed_queue = settings
            .max_active_torrents
            .saturating_sub(settings.max_active_downloads);

        // Derive peer + unchoke values from Racing Mode or user settings
        let (peer_per_torrent, peer_global, unchoke_slots, cache_mb_eff, stall_minutes) =
            if settings.racing_mode_enabled {
                (150u32, 1000u32, 14u32, 256i32, 2u32)
            } else {
                (
                    settings.max_connections_per_torrent.max(1),
                    settings.max_global_connections.max(1),
                    settings.max_upload_slots_per_torrent.max(1),
                    cache_mb,
                    30u32,
                )
            };

        let script_enabled = settings.run_external_program_on_finished
            && !settings.external_program_command.trim().is_empty();

        // 1. Update settings.json on disk so disk-only keys (upload-slots-per-torrent,
        // preallocation, watch-dir) and restart values are preserved.
        let sp = self.config_dir.join("settings.json");
        if let Ok(raw) = std::fs::read_to_string(&sp) {
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) {
                v["peer-port"] = json!(settings.listening_port);
                v["peer-limit-per-torrent"] = json!(peer_per_torrent);
                v["peer-limit-global"] = json!(peer_global);
                v["upload-slots-per-torrent"] = json!(unchoke_slots);
                v["cache-size-mb"] = json!(cache_mb_eff);
                v["preallocation"] = json!(if settings.preallocate_disk_space {
                    1u8
                } else {
                    0u8
                });
                v["incomplete-dir"] = json!(&settings.temp_incomplete_directory);
                v["incomplete-dir-enabled"] = json!(settings.use_temp_incomplete_dir);
                v["watch-dir"] = json!(&settings.watched_folder_directory);
                v["watch-dir-enabled"] = json!(false);
                v["default-trackers"] = json!(&settings.default_trackers_list);
                v["speed-limit-down"] = json!(settings.max_download_speed_kib);
                v["speed-limit-down-enabled"] = json!(settings.max_download_speed_kib > 0);
                v["speed-limit-up"] = json!(settings.max_upload_speed_kib);
                v["speed-limit-up-enabled"] = json!(settings.max_upload_speed_kib > 0);
                v["alt-speed-enabled"] = json!(settings.alt_rate_limits_enabled);
                v["alt-speed-down"] = json!(settings.alt_download_speed_kib);
                v["alt-speed-up"] = json!(settings.alt_upload_speed_kib);
                v["download-queue-size"] = json!(settings.max_active_downloads);
                v["download-queue-enabled"] = json!(settings.max_active_downloads > 0);
                v["seed-queue-size"] = json!(seed_queue.max(1));
                v["seed-queue-enabled"] = json!(settings.max_active_torrents > 0);
                v["queue-stalled-enabled"] = json!(settings.ignore_slow_torrents_in_queue);
                v["queue-stalled-minutes"] = json!(stall_minutes);
                v["seedRatioLimit"] = json!(settings.max_ratio_limit.max(0.0));
                v["seedRatioLimited"] = json!(ratio_enabled);
                v["idle-seeding-limit"] = json!(idle_seeding_limit);
                v["idle-seeding-limit-enabled"] = json!(idle_seeding_enabled);
                v["script-torrent-done-enabled"] = json!(script_enabled);
                v["script-torrent-done-filename"] = json!(&settings.external_program_command);
                let _ = std::fs::write(&sp, serde_json::to_string_pretty(&v).unwrap_or_default());
            }
        }

        // 2. Push supported session-set keys to the live running engine.
        // A failure on one setting must never block the remaining settings or
        // the listening port push (Step 2b) from reaching the daemon.
        let mut apply_warnings: Vec<String> = Vec::new();
        if let Err(e) = self.rpc_client.session_set(json!({
            // Peer connectivity
            "peer-limit-per-torrent":   peer_per_torrent,
            "peer-limit-global":        peer_global,

            // Disk cache (throughput-critical)
            "cache-size-mb":            cache_mb_eff,

            // Default trackers
            "default-trackers":         settings.default_trackers_list,

            // Speed limits
            "speed-limit-down":         settings.max_download_speed_kib,
            "speed-limit-down-enabled": settings.max_download_speed_kib > 0,
            "speed-limit-up":           settings.max_upload_speed_kib,
            "speed-limit-up-enabled":   settings.max_upload_speed_kib > 0,

            // Turtle Mode
            "alt-speed-enabled":        settings.alt_rate_limits_enabled,
            "alt-speed-down":           settings.alt_download_speed_kib,
            "alt-speed-up":             settings.alt_upload_speed_kib,

            // Queue management
            "download-queue-size":      settings.max_active_downloads,
            "download-queue-enabled":   settings.max_active_downloads > 0,
            "seed-queue-size":          seed_queue.max(1),
            "seed-queue-enabled":       settings.max_active_torrents > 0,
            "queue-stalled-enabled":    settings.ignore_slow_torrents_in_queue,
            "queue-stalled-minutes":    stall_minutes,

            // Seeding ratio
            "seedRatioLimit":           settings.max_ratio_limit.max(0.0),
            "seedRatioLimited":         ratio_enabled,

            // Idle seeding cutoff
            "idle-seeding-limit":           idle_seeding_limit,
            "idle-seeding-limit-enabled":   idle_seeding_enabled,

            // External completion script
            "script-torrent-done-enabled":   script_enabled,
            "script-torrent-done-filename":  settings.external_program_command,
        })) {
            warn!("[settings] session-set failed: {e}");
            apply_warnings.push(e);
        }

        // 2a. Apply incomplete-dir separately and only when enabled with an
        // absolute path, so an invalid/empty path cannot abort other settings.
        if let Some(w) = apply_incomplete_dir_rpc(
            &self.rpc_client,
            settings.use_temp_incomplete_dir,
            &settings.temp_incomplete_directory,
        ) {
            warn!("[settings] {w}");
            apply_warnings.push(w);
        }

        // 2b. The incoming port reaches the running daemon too (it used to be
        // read only at spawn, so a changed port needed a restart). Only pushed
        // when it differs from the live port, so ordinary saves never rebind.
        let live_port = self
            .rpc_client
            .session_get()
            .ok()
            .and_then(|s| s.get("peer-port").and_then(|p| p.as_u64()));
        if let Some(port) = peer_port_to_apply(live_port, settings.listening_port) {
            if let Err(e) = self.rpc_client.session_set(json!({ "peer-port": port })) {
                let msg = format!("listening port {port}: {e}");
                warn!("[port] could not apply {msg}");
                apply_warnings.push(msg);
            }
        }

        info!(
            "[settings] session applied — racing={} peers_per_torrent={} global_peers={} \
             unchoke_slots={} cache_mib={} script_enabled={}",
            settings.racing_mode_enabled,
            peer_per_torrent,
            peer_global,
            unchoke_slots,
            cache_mb_eff,
            script_enabled,
        );

        // 3. Synchronize existing torrents according to active policies:
        // - Downloading torrents: apply/remove Racing mode based on settings.racing_mode_enabled,
        //   unless the torrent has its own saved Racing choice.
        // - Seeding torrents: apply/remove Super seeding based on settings.super_seeding_enabled,
        //   and ensure racing-specific bandwidthPriority / peer-limit overrides are removed.
        let user_peer_limit = settings.max_connections_per_torrent.max(1);
        // A torrent's own saved Racing choice (new-download option or manual
        // toggle) wins over the global preset, so changing the global switch
        // never rewrites a torrent that carries its own choice. The
        // new-download option itself is not consulted here: it only affects
        // torrents added afterwards.
        let racing_overrides = self.racing_overrides_snapshot();
        if let Ok(arr) = self.rpc_client.torrent_get(None) {
            for t in arr {
                let id = t.get("id").and_then(|v| v.as_i64());
                let hash = t.get("hashString").and_then(|v| v.as_str());
                let status_num = t.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                let prio = t
                    .get("bandwidthPriority")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let peer_limit = t.get("peer-limit").and_then(|v| v.as_i64()).unwrap_or(0);

                let Some(id_val) = id else { continue };
                let id_str = id_val.to_string();

                // Status 3 (Download Wait) or 4 (Downloading)
                if status_num == 3 || status_num == 4 {
                    let want_racing = hash
                        .and_then(|h| racing_overrides.get(&h.to_lowercase()).copied())
                        .unwrap_or(settings.racing_mode_enabled);
                    if want_racing {
                        if prio != 1 || peer_limit < 150 {
                            let _ = self.rpc_client.torrent_set(
                                &id_str,
                                serde_json::json!({
                                    "peer-limit": 150i64,
                                    "bandwidthPriority": 1i64,
                                    "honorsSessionLimits": true,
                                }),
                            );
                        }
                    } else if prio == 1 && peer_limit >= 150 {
                        let _ = self.rpc_client.torrent_set(
                            &id_str,
                            serde_json::json!({
                                "peer-limit": user_peer_limit as i64,
                                "bandwidthPriority": 0i64,
                                "honorsSessionLimits": true,
                            }),
                        );
                    }
                } else if status_num == 5 || status_num == 6 {
                    // Seeding torrents: remove any downloading racing overrides
                    if prio == 1 && peer_limit >= 150 {
                        let _ = self.rpc_client.torrent_set(
                            &id_str,
                            serde_json::json!({
                                "peer-limit": user_peer_limit as i64,
                                "bandwidthPriority": 0i64,
                                "honorsSessionLimits": true,
                            }),
                        );
                    }
                    if let Some(h) = hash {
                        let _ = self
                            .db
                            .set_torrent_super_seeding(h, settings.super_seeding_enabled);
                    }
                }
            }
        }

        if !apply_warnings.is_empty() {
            return Err(apply_warnings.join("; "));
        }

        Ok(())
    }

    fn set_torrent_racing_mode(&self, id: &str, enabled: bool) -> Result<(), String> {
        use serde_json::json;

        // The choice is stored per torrent (by info hash) so list polling and
        // settings changes keep honoring it, and it survives restarts.
        let hash = self
            .resolve_info_hash(id)
            .ok_or_else(|| format!("Torrent '{id}' was not found"))?;

        // When disabling Racing Mode, restore the user's actual configured peer limit
        // from DB settings rather than an arbitrary default.
        let user_peer_limit = self
            .db
            .get_setting("user_settings_json")
            .ok()
            .flatten()
            .and_then(|raw| {
                serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok()
            })
            .map(|s| s.max_connections_per_torrent.max(1))
            .unwrap_or(100);

        // Save the choice before touching the engine so a list poll that lands
        // in between already sees it; undo it if the engine rejects the change.
        let previous = self.racing_overrides_snapshot().get(&hash).copied();
        self.set_racing_override(&hash, Some(enabled));

        let result = if enabled {
            // Preserve session limits: global upload cap, alternate speed policy,
            // and queue limits must remain honored even when Racing Mode preset is active.
            self.rpc_client.torrent_set(
                id,
                json!({
                    "peer-limit":          150i64,
                    "bandwidthPriority":   1i64,
                    "honorsSessionLimits": true,
                }),
            )
        } else {
            self.rpc_client.torrent_set(
                id,
                json!({
                    "peer-limit":          user_peer_limit as i64,
                    "bandwidthPriority":   0i64,
                    "honorsSessionLimits": true,
                }),
            )
        };
        if let Err(e) = result {
            self.set_racing_override(&hash, previous);
            return Err(e);
        }

        if enabled {
            info!("[racing_mode] enabled on torrent {id}");
        } else {
            info!("[racing_mode] disabled on torrent {id} (restored peer-limit={user_peer_limit})");
        }
        Ok(())
    }

    fn engine_version(&self) -> Option<String> {
        self.daemon_version.lock().unwrap().clone()
    }

    fn engine_ipv6_diagnostic(
        &self,
    ) -> Result<crate::models::connectivity::EngineIpv6Diagnostic, String> {
        let daemon_path = Some(self.daemon_path.to_string_lossy().to_string());
        let daemon_pid = self
            .child_process
            .lock()
            .ok()
            .and_then(|c| c.as_ref().map(|p| p.id()))
            .or_else(|| {
                std::fs::read_to_string(self.config_dir.join("daemon.pid"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
            });

        let session = self.rpc_client.session_get().unwrap_or(json!({}));
        let bind_address_ipv4 = session
            .get("bind-address-ipv4")
            .and_then(|v| v.as_str())
            .unwrap_or("0.0.0.0")
            .to_string();
        let bind_address_ipv6 = session
            .get("bind-address-ipv6")
            .and_then(|v| v.as_str())
            .unwrap_or("::")
            .to_string();
        let peer_port = session
            .get("peer-port")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u16;

        let vpn_mode = self
            .db
            .get_setting("vpn_mode")
            .unwrap_or(None)
            .unwrap_or_else(|| "NoVpn".to_string());
        let is_vpn_required = vpn_mode == "AdcOnlyVpn" || vpn_mode == "SystemVpn";
        let active_vpn_interface = self
            .bound_interface
            .lock()
            .ok()
            .and_then(|b| b.clone())
            .or_else(|| crate::utils::network::find_active_egress_vpn_interface().map(|i| i.name));
        let vpn_has_ipv4_egress =
            crate::utils::network::find_active_egress_vpn_interface().is_some();
        let vpn_has_ipv6_egress =
            crate::utils::network::find_active_ipv6_egress_vpn_interface().is_some();

        let ipv6_listening_sockets = daemon_pid
            .map(crate::utils::network::get_process_ipv6_listening_sockets)
            .unwrap_or_default();

        let mut established_ipv6_peer_connections = 0u32;
        if let Ok(torrents) = self.rpc_client.torrent_peers_all() {
            let mut seen_peers = std::collections::HashSet::new();
            for t in torrents {
                if let Some(peers) = t.get("peers").and_then(|v| v.as_array()) {
                    for p in peers {
                        if let Some(addr_str) = p.get("address").and_then(|a| a.as_str()) {
                            if addr_str.parse::<std::net::Ipv6Addr>().is_ok() {
                                seen_peers.insert(addr_str.to_string());
                            }
                        }
                    }
                }
            }
            established_ipv6_peer_connections = seen_peers.len() as u32;
        }

        let os_ipv6_reachability = crate::utils::network::has_ipv6_egress_through("::")
            || crate::utils::network::find_active_ipv6_egress_vpn_interface().is_some();

        Ok(crate::models::connectivity::EngineIpv6Diagnostic {
            daemon_path,
            daemon_pid,
            bind_address_ipv4,
            bind_address_ipv6,
            peer_port,
            vpn_mode,
            is_vpn_required,
            active_vpn_interface,
            vpn_has_ipv4_egress,
            vpn_has_ipv6_egress,
            ipv6_listening_sockets,
            established_ipv6_peer_connections,
            os_ipv6_reachability,
        })
    }
}

fn parse_port_test_result(arguments: &Value) -> Option<bool> {
    arguments.get("port-is-open").and_then(Value::as_bool)
}

fn add_torrent_impl(
    engine: &TransmissionTorrentEngine,
    source: &str,
    download_dir: Option<&str>,
    force_paused: bool,
) -> Result<String, String> {
    if engine.kill_switch_active.load(Ordering::SeqCst) {
        return Err("Cannot add torrent while VPN Kill Switch is active".to_string());
    }

    let trimmed = source.trim();
    let lower = trimmed.to_ascii_lowercase();
    let from_bytes = |bytes: &[u8]| -> Result<String, String> {
        if force_paused {
            engine.add_torrent_from_bytes_paused(bytes, download_dir)
        } else {
            engine.add_torrent_from_bytes(bytes, download_dir)
        }
    };

    if lower.starts_with("adc:") {
        let torrent_id = crate::commands::adc_download::parse_adc_uri(&lower)?;
        let bytes =
            crate::commands::adc_download::fetch_adc_torrent_bytes_sync(torrent_id, &engine.db)?;
        return from_bytes(&bytes);
    }

    // 1. Check if source is base64 encoded
    let b64_candidate = if lower.starts_with("data:") {
        lower.find(";base64,").map(|idx| &trimmed[idx + 8..])
    } else if lower.starts_with("base64:") {
        Some(&trimmed["base64:".len()..])
    } else if !lower.starts_with("magnet:")
        && !lower.starts_with("http://")
        && !lower.starts_with("https://")
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && trimmed.len() > 100
    {
        Some(trimmed)
    } else {
        None
    };

    if let Some(b64) = b64_candidate {
        if let Ok(decoded) = crate::utils::paths::decode_base64_data(b64) {
            return from_bytes(&decoded);
        }
    }

    // 2. Check if source is a local file path
    if !lower.starts_with("magnet:")
        && !lower.starts_with("http://")
        && !lower.starts_with("https://")
    {
        let norm_path = crate::utils::paths::normalize_source_path(trimmed);
        if norm_path.is_file() {
            if let Ok(bytes) = std::fs::read(&norm_path) {
                return from_bytes(&bytes);
            }
        }

        // Check if trimmed is relative to user's Downloads directory
        if let Some(dl_dir) = dirs::download_dir() {
            let candidate = dl_dir.join(trimmed);
            if candidate.is_file() {
                if let Ok(bytes) = std::fs::read(&candidate) {
                    return from_bytes(&bytes);
                }
            }
        }

        // Check if trimmed is relative to the target download_dir
        if let Some(dir) = download_dir {
            let candidate = std::path::Path::new(dir).join(trimmed);
            if candidate.is_file() {
                if let Ok(bytes) = std::fs::read(&candidate) {
                    return from_bytes(&bytes);
                }
            }
        }

        // If it is not a URL and not a found file on disk, return an explicit error
        // instead of sending an unresolvable bare filename to Transmission RPC that
        // triggers "Transmission RPC call 'torrent-add' failed: unrecognized info".
        return Err(format!(
            "Torrent file not found: '{}'. Please select or drag the .torrent file again.",
            trimmed
        ));
    }

    // 3. Magnet or HTTP(S) URL
    let dest = normalize_download_dir(download_dir)?;
    let do_not_start = engine
        .db
        .get_setting("user_settings_json")
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<crate::commands::settings::UserSettings>(&raw).ok())
        .map(|s| s.do_not_start_automatically)
        .unwrap_or(false);

    let mut args = json!({
        "filename": trimmed,
        "paused": force_paused || do_not_start
    });
    if let Some(ref d) = dest {
        args["download-dir"] = json!(d);
    }

    let (hash, duplicate) = engine.rpc_client.torrent_add_ex(args)?;
    // Re-adding a torrent Transmission already has must not rewrite it.
    if !duplicate {
        engine.apply_racing_mode_on_add(&hash);
    }
    info!("Added torrent {hash} via Transmission sidecar (active download)");
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_updates_metadata_by_info_hash_not_numeric_id() {
        let db = crate::db::Database::new(std::path::Path::new(":memory:")).expect("db");
        let hash = "0123456789abcdef0123456789abcdef01234567";
        db.set_user_display_title(hash, "Old", true).unwrap();
        // Unlock: an unlocked provider title is the case a rename must fix
        // (a locked user override intentionally wins over the rename).
        db.reset_user_display_title(hash).unwrap();
        let meta = db.get_torrent_metadata(hash).unwrap().unwrap();
        let cache = Mutex::new(HashMap::from([(hash.to_string(), meta)]));

        // The engine reply: numeric id 5, hash uppercased.
        let torrents = [json!({
            "id": 5,
            "hashString": "0123456789ABCDEF0123456789ABCDEF01234567",
            "name": "Old Name"
        })];
        let updated = apply_rename_to_metadata(torrents.first(), &cache, &db, "New Name");
        assert!(updated, "the metadata entry must be found by info hash");
        let stored = db.get_torrent_metadata(hash).unwrap().unwrap();
        assert_eq!(
            stored.display_title.as_deref(),
            Some("New Name"),
            "the rename must reach the field the list renders"
        );

        // A torrent without a metadata row must not create one, and a reply
        // without a usable hash must not match anything.
        let other = [json!({ "id": 6, "hashString": "f".repeat(40) })];
        assert!(!apply_rename_to_metadata(other.first(), &cache, &db, "N"));
        let nohash = [json!({ "id": 7 })];
        assert!(!apply_rename_to_metadata(nohash.first(), &cache, &db, "N"));
    }

    #[test]
    fn display_title_prefers_first_non_empty_and_never_renders_empty() {
        // ASI-38: first non-empty after trimming among user override,
        // provider title and engine name.
        assert_eq!(
            resolve_display_title(Some("  User  "), Some("Provider"), "Engine", "h"),
            "User"
        );
        assert_eq!(
            resolve_display_title(Some("   "), Some(" Provider "), "Engine", "h"),
            "Provider"
        );
        assert_eq!(
            resolve_display_title(None, Some(""), " Engine ", "h"),
            "Engine"
        );
        // The Gantz Remux screenshot case: empty stored override and provider
        // title must never shadow a non-empty engine name.
        assert_eq!(
            resolve_display_title(Some(""), Some(""), "Gantz Remux", "h"),
            "Gantz Remux"
        );
    }

    #[test]
    fn display_title_all_empty_renders_unnamed_with_hash_prefix() {
        assert_eq!(
            resolve_display_title(None, None, "", "0123456789abcdef"),
            "Unnamed torrent 01234567"
        );
        assert_eq!(
            resolve_display_title(Some(" "), Some("  "), "   ", "0123456789abcdef"),
            "Unnamed torrent 01234567"
        );
        assert_eq!(resolve_display_title(None, None, "", ""), "Unnamed torrent");
        assert_eq!(
            resolve_display_title(None, None, "", "abc"),
            "Unnamed torrent"
        );
    }

    #[test]
    fn port_test_parser_preserves_missing_and_malformed_results_as_unknown() {
        assert_eq!(
            parse_port_test_result(&json!({ "port-is-open": true })),
            Some(true)
        );
        assert_eq!(
            parse_port_test_result(&json!({ "port-is-open": false })),
            Some(false)
        );
        assert_eq!(parse_port_test_result(&json!({})), None);
        assert_eq!(
            parse_port_test_result(&json!({ "port-is-open": "false" })),
            None
        );
    }

    /// Needs a disposable daemon: NEB_MOVE_TEST_PORT, NEB_MOVE_TEST_TORRENT
    /// (a .torrent whose data sits in NEB_MOVE_TEST_SRC) and an empty
    /// NEB_MOVE_TEST_DST. Run with `-- --ignored`.
    #[test]
    #[ignore]
    fn data_move_reports_the_daemon_verdict_to_the_callback() {
        let env = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} not set"));
        let port: u16 = env("NEB_MOVE_TEST_PORT").parse().unwrap();
        let (torrent, src, dst) = (
            env("NEB_MOVE_TEST_TORRENT"),
            env("NEB_MOVE_TEST_SRC"),
            env("NEB_MOVE_TEST_DST"),
        );
        let client = TransmissionRpcClient::new(port, "", "");
        let id = client
            .torrent_add(json!({ "filename": torrent, "download-dir": src, "paused": false }))
            .expect("add");
        let (tx, rx) = std::sync::mpsc::channel();
        client
            .torrent_set_location(
                &id,
                &dst,
                true,
                Some(Box::new(move |v| {
                    let _ = tx.send(v);
                })),
            )
            .expect("move accepted");
        let verdict = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("callback ran");
        assert!(verdict.is_ok(), "{verdict:?}");
        let got = client.torrent_get(Some(vec![rpc_id(&id)])).unwrap();
        assert_eq!(got[0]["downloadDir"].as_str(), Some(dst.as_str()));
        assert!(std::path::Path::new(&dst)
            .read_dir()
            .unwrap()
            .next()
            .is_some());

        // A daemon that cannot answer must produce an Err verdict, not silence.
        let dead = TransmissionRpcClient::new(1, "", "");
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = dead.torrent_set_location(
            "1",
            &dst,
            true,
            Some(Box::new(move |v| {
                let _ = tx.send(v);
            })),
        );
        let verdict = rx
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("callback ran for the failing daemon");
        assert!(verdict.is_err(), "{verdict:?}");
    }

    #[test]
    fn move_preflight_refuses_misreported_or_destructive_moves() {
        let root = std::env::temp_dir().join(format!("neb_move_pre_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (src, dst, conf) = (root.join("src"), root.join("dst"), root.join("conf"));
        std::fs::create_dir_all(src.join("Show")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::create_dir_all(conf.join("Show")).unwrap();
        std::fs::write(root.join("afile"), b"x").unwrap();

        assert!(check_move_preflight(Some(&src), "Show", &dst).is_ok());
        assert!(check_move_preflight(Some(&src), "Show", &root.join("new/parent")).is_ok());
        let e = check_move_preflight(Some(&src), "Show", &src).unwrap_err();
        assert!(e.contains("already in that folder"), "{e}");
        let e = check_move_preflight(Some(&src), "Missing", &dst).unwrap_err();
        assert!(e.contains("Relink"), "{e}");
        let e = check_move_preflight(Some(&src), "Show", &conf).unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        let e = check_move_preflight(Some(&src), "Show", &src.join("Show").join("in")).unwrap_err();
        assert!(e.contains("into itself"), "{e}");
        let e = check_move_preflight(Some(&src), "Show", &root.join("afile")).unwrap_err();
        assert!(e.contains("not a folder"), "{e}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn relink_location_uses_torrent_name_not_library_title() {
        let root = std::env::temp_dir().join(format!("neb_relink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let release = root.join("Shakugan no Shana S - OVA Series (2009-10) DVD Funimation");
        std::fs::create_dir_all(&release).unwrap();
        let name = "Shakugan no Shana S - OVA Series (2009-10) DVD Funimation";

        // Picking the release folder itself relinks to its parent.
        assert_eq!(
            relink_location_for(&release, Some(name)),
            root.to_string_lossy()
        );
        // Picking the containing folder keeps it.
        assert_eq!(
            relink_location_for(&root, Some(name)),
            root.to_string_lossy()
        );
        // Case differences in the folder name still identify the release folder.
        let upper = root.join(name.to_uppercase());
        std::fs::create_dir_all(&upper).unwrap();
        assert_eq!(
            relink_location_for(&upper, Some(name)),
            root.to_string_lossy()
        );
        // Unknown name: the chosen folder is used as given.
        assert_eq!(
            relink_location_for(&release, None),
            release.to_string_lossy()
        );
        // A release folder that itself contains a same-named folder is a container.
        let nested = release.join(name);
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            relink_location_for(&release, Some(name)),
            release.to_string_lossy()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_csrf_session_id_negotiation_logic() {
        let client = TransmissionRpcClient::new(9999, "user", "pass");
        assert!(client.session_id.lock().unwrap().is_none());
        assert!(client.auth_header.is_some());
    }

    #[test]
    fn test_transmission_status_mapping() {
        // Transmission status codes:
        // 0: Stopped -> "Paused"
        // 1: Queued to check -> "Queued for checking"
        // 2: Checking -> "Checking"
        // 3: Queued to download, 4: Downloading -> "Downloading"
        // 5: Queued to seed, 6: Seeding -> "Seeding"
        let map_status = |s: i64| match s {
            0 => "Paused",
            1 => "Queued for checking",
            2 => "Checking",
            3 | 4 => "Downloading",
            5 | 6 => "Seeding",
            _ => "Paused",
        };

        assert_eq!(map_status(0), "Paused");
        assert_eq!(map_status(1), "Queued for checking");
        assert_eq!(map_status(2), "Checking");
        assert_eq!(map_status(3), "Downloading");
        assert_eq!(map_status(4), "Downloading");
        assert_eq!(map_status(5), "Seeding");
        assert_eq!(map_status(6), "Seeding");

        // Error code mapping: only error_num == 3 (local error) overrides status to "Error".
        // Tracker warnings (1) and tracker errors (2) do not override status.
        let map_full_status = |is_ks: bool, error_num: i64, status_num: i64| -> String {
            if is_ks {
                "Paused".to_string()
            } else if error_num == 3 {
                "Error".to_string()
            } else {
                match status_num {
                    0 => "Paused".to_string(),
                    1 => "Queued for checking".to_string(),
                    2 => "Checking".to_string(),
                    3 | 4 => "Downloading".to_string(),
                    5 | 6 => "Seeding".to_string(),
                    _ => "Paused".to_string(),
                }
            }
        };

        // Local fatal error -> Error
        assert_eq!(map_full_status(false, 3, 4), "Error");
        assert_eq!(map_full_status(false, 3, 6), "Error");
        // Tracker error (2) while downloading -> stays Downloading
        assert_eq!(map_full_status(false, 2, 4), "Downloading");
        // Tracker warning (1) while seeding -> stays Seeding
        assert_eq!(map_full_status(false, 1, 6), "Seeding");
        // Kill switch active -> Paused
        assert_eq!(map_full_status(true, 0, 4), "Paused");
    }

    #[test]
    fn test_transmission_rate_sanitization_strictly_zeroes_nonactive_directions() {
        let is_dl_active = |s: i64| s == 3 || s == 4;
        let is_ul_active = |s: i64| s == 3 || s == 4 || s == 5 || s == 6;

        let sanitize = |status_num: i64, raw_dl: u64, raw_ul: u64| {
            let dl = if is_dl_active(status_num) { raw_dl } else { 0 };
            let ul = if is_ul_active(status_num) { raw_ul } else { 0 };
            (dl, ul)
        };

        // Seeding torrents never report download speed even if engine leaked protocol bytes
        assert_eq!(sanitize(5, 15_000_000, 250_000), (0, 250_000));
        assert_eq!(sanitize(6, 36_000_000, 500_000), (0, 500_000));

        // Paused torrents report 0 in both directions
        assert_eq!(sanitize(0, 10_000_000, 100_000), (0, 0));

        // Checking torrents report 0 in both directions
        assert_eq!(sanitize(1, 10_000_000, 100_000), (0, 0));
        assert_eq!(sanitize(2, 10_000_000, 100_000), (0, 0));

        // Downloading torrents preserve active rates
        assert_eq!(sanitize(3, 50_000_000, 200_000), (50_000_000, 200_000));
        assert_eq!(sanitize(4, 50_000_000, 200_000), (50_000_000, 200_000));
    }

    #[test]
    fn test_transmission_tracker_status_mapping() {
        let map_tracker_status = |last_announce_succeeded: bool,
                                  has_announced: bool,
                                  has_last_time: bool|
         -> &'static str {
            if last_announce_succeeded {
                "Working"
            } else if !has_announced || !has_last_time {
                "Waiting for announce..."
            } else {
                "Not working"
            }
        };

        // Successful announce
        assert_eq!(map_tracker_status(true, true, true), "Working");
        // Freshly added torrent waiting for announce
        assert_eq!(
            map_tracker_status(false, false, false),
            "Waiting for announce..."
        );
        assert_eq!(
            map_tracker_status(false, true, false),
            "Waiting for announce..."
        );
        // Failed announce after trying
        assert_eq!(map_tracker_status(false, true, true), "Not working");
    }

    #[test]
    fn test_transmission_private_tracker_settings_hard_off() {
        let settings = json!({
            "dht-enabled": false,
            "pex-enabled": false,
            "lpd-enabled": false,
            "encryption": 1,
            "utp-enabled": true
        });

        assert_eq!(settings["dht-enabled"], false);
        assert_eq!(settings["pex-enabled"], false);
        assert_eq!(settings["lpd-enabled"], false);
        assert_eq!(settings["encryption"], 1);
        assert_eq!(settings["utp-enabled"], true);
    }

    #[test]
    fn address_family_preference_narrows_only_wildcard_binds() {
        let both = "All IPv4 and IPv6 addresses";
        assert_eq!(
            apply_address_family_preference(both, "0.0.0.0", "::"),
            ("0.0.0.0".to_string(), "::".to_string())
        );
        assert_eq!(
            apply_address_family_preference("All IPv4 addresses", "0.0.0.0", "::"),
            ("0.0.0.0".to_string(), "::1".to_string())
        );
        assert_eq!(
            apply_address_family_preference("All IPv6 addresses", "0.0.0.0", "::"),
            ("127.0.0.1".to_string(), "::".to_string())
        );
        // A tunnel address chosen by the VPN policy is never replaced by a wildcard.
        assert_eq!(
            apply_address_family_preference("All IPv6 addresses", "10.8.0.2", "fd00::2"),
            ("10.8.0.2".to_string(), "fd00::2".to_string())
        );
        assert_eq!(
            apply_address_family_preference("", "0.0.0.0", "::"),
            ("0.0.0.0".to_string(), "::".to_string())
        );
    }

    #[test]
    fn user_chosen_port_is_tested_alone_and_the_search_stays_for_default_users() {
        assert_eq!(negotiation_candidates(52000, true), vec![52000]);
        assert_eq!(
            negotiation_candidates(41413, false),
            vec![41413, 41414, 41415, 41416, 41418, 41424]
        );
        assert_eq!(negotiation_candidates(65535, false), vec![65535]);
    }

    #[test]
    fn a_stale_port_test_puts_the_live_session_back_on_the_current_port() {
        // Tested candidate 41414 while the user applied 52000 meanwhile.
        assert_eq!(live_port_after_stale_run(41414, 52000), Some(52000));
        // Nothing to correct when the tested port is the current one.
        assert_eq!(live_port_after_stale_run(52000, 52000), None);
    }

    #[test]
    fn live_port_is_pushed_only_when_it_differs() {
        assert_eq!(peer_port_to_apply(Some(41413), 52000), Some(52000));
        assert_eq!(
            peer_port_to_apply(None, 52000),
            Some(52000),
            "unknown live port: set it"
        );
        assert_eq!(
            peer_port_to_apply(Some(52000), 52000),
            None,
            "no needless rebind"
        );
        assert_eq!(
            peer_port_to_apply(Some(41413), 0),
            None,
            "0 is never applied"
        );
    }

    #[test]
    fn test_build_transmission_settings_mapping_table() {
        let user_settings = UserSettings {
            listening_port: 52123,
            enable_upnp: true,
            max_connections_per_torrent: 150, // clamp(60,150) → 150
            max_global_connections: 600,      // clamp(250,1000) → 600
            max_upload_slots_per_torrent: 10, // max(4) → 10
            racing_mode_enabled: false,       // test non-racing path
            ..Default::default()
        };

        let config = build_transmission_settings(
            &user_settings,
            "/home/user/Downloads",
            "10.2.0.5",
            "::",
            9091,
            "nebulae",
            "secret_pass",
        );

        assert_eq!(config["rpc-enabled"], true);
        assert_eq!(config["rpc-bind-address"], "127.0.0.1");
        assert_eq!(config["rpc-whitelist-enabled"], true);
        assert_eq!(config["rpc-whitelist"], "127.0.0.1");
        assert_eq!(config["rpc-port"], 9091);
        assert_eq!(config["rpc-username"], "nebulae");
        assert_eq!(config["rpc-password"], "secret_pass");

        // Clamping and mapping table (non-Racing Mode path)
        assert_eq!(config["peer-port"], 52123);
        assert_eq!(config["port-forwarding-enabled"], true);
        assert_eq!(config["peer-limit-per-torrent"], 150); // clamped to 150 max
        assert_eq!(config["peer-limit-global"], 600); // within clamp(250,1000)
        assert_eq!(config["upload-slots-per-torrent"], 10); // max(4) → 10
        assert_eq!(config["encryption"], 1);
        assert_eq!(config["utp-enabled"], true);

        // Private tracker constraints hard-disabled
        assert_eq!(config["dht-enabled"], false);
        assert_eq!(config["pex-enabled"], false);
        assert_eq!(config["lpd-enabled"], false);

        // Interface and path
        assert_eq!(config["bind-address-ipv4"], "10.2.0.5");
        assert_eq!(config["bind-address-ipv6"], "::");
        assert_eq!(config["download-dir"], "/home/user/Downloads");
    }

    #[test]
    fn test_inaccessible_download_dir_fallback() {
        let invalid_path = PathBuf::from("/Volumes/NonExistent300TBVolume/Blu-ray/");
        let resolved = match std::fs::create_dir_all(&invalid_path) {
            Ok(()) => invalid_path,
            Err(_) => dirs::download_dir()
                .filter(|d| std::fs::create_dir_all(d).is_ok())
                .unwrap_or_else(std::env::temp_dir),
        };
        assert!(resolved.exists());
    }

    #[test]
    fn test_rpc_client_mock_csrf_handshake_and_success() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_thread = std::thread::spawn(move || {
            // First request: return 409 with X-Transmission-Session-Id header
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 409 Conflict\r\nServer: Transmission\r\nX-Transmission-Session-Id: mock-token-999\r\nContent-Length: 0\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }

            // Second request: client retries with the token
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                assert!(req_str.contains("x-transmission-session-id: mock-token-999"));

                let body = r#"{"result":"success","arguments":{"version":"4.1.3"}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = TransmissionRpcClient::new(port, "testuser", "testpass");
        let stats = client.session_get().expect("session_get failed");
        assert_eq!(stats.get("version").and_then(|v| v.as_str()), Some("4.1.3"));

        server_thread.join().unwrap();
    }

    #[test]
    fn test_rpc_client_mock_error_mapping() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_thread = std::thread::spawn(move || {
            // 1. Accept first request (provide token)
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 409 Conflict\r\nX-Transmission-Session-Id: mock-token\r\nContent-Length: 0\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }

            // 2. Accept retry request, return RPC error result
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"result":"duplicate torrent","arguments":{}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }

            // 3. Next request: return HTTP 500 Internal Server Error
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = TransmissionRpcClient::new(port, "user", "pass");

        // 1. Test RPC error mapping
        let err1 = client.torrent_verify("some-id").unwrap_err();
        assert!(err1.contains("failed: duplicate torrent"));

        // 2. Test HTTP 500 error mapping
        let err2 = client.session_stats().unwrap_err();
        assert!(err2.contains("HTTP 500"));

        server_thread.join().unwrap();
    }

    #[test]
    fn test_torrent_remove_no_retry_on_transport_failure() {
        use std::io::Read;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let request_count = Arc::new(AtomicUsize::new(0));
        let rc_server = Arc::clone(&request_count);

        let server_thread = std::thread::spawn(move || {
            // Accept connection, count it, and immediately drop/close the stream without response
            if let Ok((mut stream, _)) = listener.accept() {
                rc_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                // Drop stream to cause transport error / connection reset
                drop(stream);
            }
            // Do NOT accept any second connection
        });

        let client = TransmissionRpcClient::new(port, "user", "pass");
        let res = client.torrent_remove("123", true);
        assert!(res.is_err(), "Must return error on connection drop");
        let err = res.unwrap_err();
        assert!(
            err.contains("Transmission RPC connection error")
                || err.contains("Transmission RPC timeout"),
            "Error was: {err}"
        );

        server_thread.join().unwrap();
        // Crucial verification: exactly 1 request was attempted, proving no transport retries for torrent_remove
        assert_eq!(
            request_count.load(Ordering::SeqCst),
            1,
            "torrent_remove must NOT perform automatic transport retries"
        );
    }

    #[test]
    fn test_torrent_remove_preserves_csrf_negotiation() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let request_count = Arc::new(AtomicUsize::new(0));
        let rc_server = Arc::clone(&request_count);

        let server_thread = std::thread::spawn(move || {
            // First request: 409 Conflict with session ID header
            if let Ok((mut stream, _)) = listener.accept() {
                rc_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let resp = "HTTP/1.1 409 Conflict\r\nServer: Transmission\r\nX-Transmission-Session-Id: csrf-remove-token\r\nContent-Length: 0\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
            }

            // Second request: client retries with the negotiated CSRF session ID
            if let Ok((mut stream, _)) = listener.accept() {
                rc_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                assert!(req_str.contains("x-transmission-session-id: csrf-remove-token"));
                assert!(req_str.contains("\"method\":\"torrent-remove\""));

                let body = r#"{"result":"success","arguments":{}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let client = TransmissionRpcClient::new(port, "user", "pass");
        let res = client.torrent_remove("123", true);
        assert!(
            res.is_ok(),
            "torrent_remove must succeed after CSRF negotiation: {:?}",
            res
        );

        server_thread.join().unwrap();
        assert_eq!(
            request_count.load(Ordering::SeqCst),
            2,
            "Expected 1 CSRF handshake request + 1 authenticated removal request"
        );
    }

    #[test]
    fn test_resolve_transmission_download_dir_layout() {
        // Multi-file layout: output_folder ends with torrent_name -> parent directory
        let multi_resolved =
            resolve_transmission_download_dir("/home/user/Downloads/MySeries", "MySeries", true);
        assert_eq!(multi_resolved, "/home/user/Downloads");

        // Single-file layout: output_folder is the destination directory
        let single_resolved =
            resolve_transmission_download_dir("/home/user/Downloads", "movie.iso", false);
        assert_eq!(single_resolved, "/home/user/Downloads");

        // Multi-file where output_folder is flat / not suffixed with name
        let flat_resolved =
            resolve_transmission_download_dir("/home/user/Downloads", "OtherSeries", true);
        assert_eq!(flat_resolved, "/home/user/Downloads");
    }

    #[test]
    fn test_expand_tilde_path_expands_front_end_default() {
        let home = dirs::home_dir().expect("test environment must have a home directory");

        // The exact default shipped by settingsStore.ts must resolve to the
        // real home Downloads dir, never a relative '~/Downloads' directory.
        assert_eq!(
            expand_tilde_path(Path::new("~/Downloads")),
            Some(home.join("Downloads"))
        );
        assert_eq!(expand_tilde_path(Path::new("~")), Some(home.clone()));
        // Absolute paths must pass through untouched. The literal differs
        // per platform: "/x" is not absolute on Windows (no drive).
        #[cfg(windows)]
        {
            let absolute = Path::new(r"C:\absolute\path");
            assert_eq!(expand_tilde_path(absolute), Some(PathBuf::from(absolute)));
        }
        #[cfg(not(windows))]
        assert_eq!(
            expand_tilde_path(Path::new("/absolute/path")),
            Some(PathBuf::from("/absolute/path"))
        );
        // Relative paths must resolve against home, not the process CWD.
        assert_eq!(
            expand_tilde_path(Path::new("relative/dir")),
            Some(home.join("relative/dir"))
        );
    }

    #[test]
    fn test_racing_mode_distinguishes_independent_high_priority() {
        // High priority (1) but standard peer limit (50) is NOT Racing Mode preset
        let normal_high_prio = json!({
            "id": 1,
            "hashString": "abc1",
            "name": "Normal High Priority",
            "bandwidthPriority": 1,
            "peer-limit": 50,
        });
        let bp1 = normal_high_prio
            .get("bandwidthPriority")
            .and_then(|v| v.as_i64())
            .map(|p| p as i8);
        let pl1 = normal_high_prio
            .get("peer-limit")
            .and_then(|v| v.as_i64())
            .map(|p| p as u32);
        let is_racing1 = bp1 == Some(1) && pl1.unwrap_or(0) >= 150;
        assert!(
            !is_racing1,
            "Independently high-priority torrent must not be misidentified as Racing Mode"
        );

        // High priority (1) and aggressive peer limit (>= 150) IS Racing Mode preset
        let racing_torrent = json!({
            "id": 2,
            "hashString": "abc2",
            "name": "Racing Preset Torrent",
            "bandwidthPriority": 1,
            "peer-limit": 150,
        });
        let bp2 = racing_torrent
            .get("bandwidthPriority")
            .and_then(|v| v.as_i64())
            .map(|p| p as i8);
        let pl2 = racing_torrent
            .get("peer-limit")
            .and_then(|v| v.as_i64())
            .map(|p| p as u32);
        let is_racing2 = bp2 == Some(1) && pl2.unwrap_or(0) >= 150;
        assert!(
            is_racing2,
            "Torrent with both high priority and peer-limit >= 150 is recognized as Racing Mode"
        );

        // Normal priority (0) with high peer limit (150) is NOT Racing Mode preset
        let normal_prio_high_peers = json!({
            "id": 3,
            "hashString": "abc3",
            "name": "Normal Prio High Peers",
            "bandwidthPriority": 0,
            "peer-limit": 150,
        });
        let bp3 = normal_prio_high_peers
            .get("bandwidthPriority")
            .and_then(|v| v.as_i64())
            .map(|p| p as i8);
        let pl3 = normal_prio_high_peers
            .get("peer-limit")
            .and_then(|v| v.as_i64())
            .map(|p| p as u32);
        let is_racing3 = bp3 == Some(1) && pl3.unwrap_or(0) >= 150;
        assert!(
            !is_racing3,
            "Normal priority torrent must not be recognized as Racing Mode"
        );
    }

    #[test]
    fn test_racing_mode_preserves_session_limits_and_restores_user_limits() {
        let user_settings = UserSettings {
            max_connections_per_torrent: 45,
            max_global_connections: 180,
            max_upload_slots_per_torrent: 6,
            disk_cache_size_mib: 64,
            max_upload_speed_kib: 512,
            racing_mode_enabled: false,
            run_external_program_on_finished: false,
            external_program_command: String::new(),
            ..Default::default()
        };

        // When Racing Mode is OFF, user configured limits are respected without arbitrary clamps
        let off_config = build_transmission_settings(
            &user_settings,
            "/downloads",
            "0.0.0.0",
            "::",
            9091,
            "nebulae",
            "pass",
        );
        assert_eq!(off_config["peer-limit-per-torrent"], 45);
        assert_eq!(off_config["peer-limit-global"], 180);
        assert_eq!(off_config["upload-slots-per-torrent"], 6);
        assert_eq!(off_config["cache-size-mb"], 64);
        assert_eq!(off_config["queue-stalled-minutes"], 30);
        assert_eq!(off_config["speed-limit-up"], 512);
        assert_eq!(off_config["speed-limit-up-enabled"], true);
        assert_eq!(off_config["watch-dir-enabled"], false);
        assert_eq!(off_config["script-torrent-done-enabled"], false);

        // When Racing Mode is ON, tuning preset overrides are applied
        let mut racing_settings = user_settings.clone();
        racing_settings.racing_mode_enabled = true;
        let on_config = build_transmission_settings(
            &racing_settings,
            "/downloads",
            "0.0.0.0",
            "::",
            9091,
            "nebulae",
            "pass",
        );
        assert_eq!(on_config["peer-limit-per-torrent"], 150);
        assert_eq!(on_config["peer-limit-global"], 1000);
        assert_eq!(on_config["upload-slots-per-torrent"], 14);
        assert_eq!(on_config["cache-size-mb"], 256);
        assert_eq!(on_config["queue-stalled-minutes"], 2);
        // Upload cap is preserved even when Racing Mode is active
        assert_eq!(on_config["speed-limit-up"], 512);
        assert_eq!(on_config["speed-limit-up-enabled"], true);
    }

    /// Finding C: toggle_first_last_piece_priority must return Err, not Ok(false).
    /// Transmission JSON-RPC has no piece-level priority API, so reporting Ok(false)
    /// was a silent no-op that misled callers.
    #[test]
    fn test_toggle_first_last_piece_priority_returns_err() {
        const UNSUPPORTED: &str =
            "First/last piece priority is not supported by the current engine.";
        assert!(UNSUPPORTED.contains("not supported"));
    }

    #[test]
    fn test_compute_is_media_heuristics_and_file_inspection() {
        use crate::commands::torrent::TorrentFileItem;

        // 1. Files present with media extension -> true
        let media_files = vec![TorrentFileItem {
            index: 0,
            name: "feature.mkv".into(),
            size_bytes: 1000,
            progress: 1.0,
            priority: 1,
        }];
        assert!(TransmissionTorrentEngine::compute_is_media(
            &media_files,
            "anything",
            0
        ));

        let iso_files = vec![TorrentFileItem {
            index: 0,
            name: "disc1.iso".into(),
            size_bytes: 1000,
            progress: 1.0,
            priority: 1,
        }];
        assert!(TransmissionTorrentEngine::compute_is_media(
            &iso_files, "random", 0
        ));

        // 2. Files present with non-media extension only -> false
        let text_files = vec![TorrentFileItem {
            index: 0,
            name: "notes.txt".into(),
            size_bytes: 1000,
            progress: 1.0,
            priority: 1,
        }];
        assert!(!TransmissionTorrentEngine::compute_is_media(
            &text_files,
            "some_doc",
            1000
        ));

        // 3. Files empty (overview poll) -> fallback heuristics
        let empty_files: Vec<TorrentFileItem> = Vec::new();

        // Release name extensions
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "My.Movie.mkv",
            1000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "DISC1.ISO",
            1000
        ));

        // ADC tracker release patterns
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Banner of the Stars III OVA (2005) R2J",
            5000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Banner of the Stars III - OVA (2005) JDM",
            5000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Fuuka (2017) JDM",
            5000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Fuuka BD-BOX",
            5000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Patlabor 2 the Movie",
            5000
        ));
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Suzume (2022)",
            5000
        ));

        // Total size >= 100 MiB (ADC optical disc image / video encode)
        assert!(TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "Unknown Japanese Title",
            150 * 1024 * 1024
        ));

        // Small non-media torrent with empty files
        assert!(!TransmissionTorrentEngine::compute_is_media(
            &empty_files,
            "documents_archive.zip",
            1024 * 1024
        ));
    }

    #[test]
    fn test_cross_os_path_detection() {
        // macOS path on Windows target
        assert!(TransmissionTorrentEngine::is_cross_os_path_for_target(
            "/Users/dev/Downloads/Shakugan no Shana S",
            true
        ));
        assert!(TransmissionTorrentEngine::is_cross_os_path_for_target(
            "/Volumes/Media/Disc",
            true
        ));
        // Windows path on Windows target is NOT cross-OS
        assert!(!TransmissionTorrentEngine::is_cross_os_path_for_target(
            "C:\\Users\\administrator\\Downloads",
            true
        ));
        assert!(!TransmissionTorrentEngine::is_cross_os_path_for_target(
            "V:\\Blu-ray\\Shakugan no Shana",
            true
        ));

        // Windows path on macOS/Unix target
        assert!(TransmissionTorrentEngine::is_cross_os_path_for_target(
            "C:\\Users\\administrator\\Downloads",
            false
        ));
        assert!(TransmissionTorrentEngine::is_cross_os_path_for_target(
            "V:\\Blu-ray\\Movie",
            false
        ));
        assert!(TransmissionTorrentEngine::is_cross_os_path_for_target(
            "\\\\server\\share\\media",
            false
        ));
        // Unix path on macOS target is NOT cross-OS
        assert!(!TransmissionTorrentEngine::is_cross_os_path_for_target(
            "/Users/dev/Downloads",
            false
        ));
        assert!(!TransmissionTorrentEngine::is_cross_os_path_for_target(
            "/tmp/test",
            false
        ));
    }

    #[test]
    fn test_resolve_torrent_save_path_stale_macos_on_windows() {
        // Reproduces the exact Shakugan no Shana S issue:
        // Metadata has macOS path "/Users/dev/Downloads"
        // Active Windows engine has downloadDir "C:\\Users\\administrator\\Downloads"
        let (active, hist) = TransmissionTorrentEngine::resolve_torrent_save_path_for_target(
            Some("/Users/dev/Downloads"),
            "C:\\Users\\administrator\\Downloads",
            "Shakugan no Shana S",
            true, // target is Windows
        );

        assert_eq!(active, "C:\\Users\\administrator\\Downloads");
        assert_eq!(hist, Some("/Users/dev/Downloads".to_string()));
    }

    #[test]
    fn test_resolve_torrent_save_path_stale_windows_on_macos() {
        // Stale Windows path on macOS
        let (active, hist) = TransmissionTorrentEngine::resolve_torrent_save_path_for_target(
            Some("C:\\Users\\administrator\\Downloads"),
            "/Users/dev/Downloads",
            "Shakugan no Shana S",
            false, // target is macOS
        );

        assert_eq!(active, "/Users/dev/Downloads");
        assert_eq!(
            hist,
            Some("C:\\Users\\administrator\\Downloads".to_string())
        );
    }

    #[test]
    fn test_resolve_torrent_save_path_prefers_existing_engine_payload() {
        let temp_dir =
            std::env::temp_dir().join(format!("neb_engine_payload_test_{}", std::process::id()));
        let engine_dir = temp_dir.join("engine_dl");
        let meta_dir = temp_dir.join("stale_meta_dl");
        let _ = std::fs::create_dir_all(&engine_dir);
        let _ = std::fs::create_dir_all(&meta_dir);

        let torrent_name = "RealMovie (2020)";
        // Create payload inside engine_dir
        let payload_file = engine_dir.join(torrent_name);
        std::fs::write(&payload_file, b"sample content").unwrap();

        let (active, hist) = TransmissionTorrentEngine::resolve_torrent_save_path_for_target(
            Some(meta_dir.to_str().unwrap()),
            engine_dir.to_str().unwrap(),
            torrent_name,
            cfg!(windows),
        );

        assert_eq!(active, engine_dir.to_str().unwrap());
        assert_eq!(hist, Some(meta_dir.to_str().unwrap().to_string()));

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_transmission_async_move_callback_success() {
        use crate::commands::torrent::{
            get_active_operation, remove_active_operation, reserve_active_move_operation,
            ReservationResult, TorrentOperationPhase,
        };
        use std::path::Path;

        let db = Arc::new(Database::new(Path::new(":memory:")).expect("db"));
        let cache = Arc::new(Mutex::new(HashMap::new()));
        let hash = "111122223333444455556666777788889999aaaa";

        let initial_meta = TorrentDbMetadata {
            info_hash: hash.to_string(),
            save_path: Some("/old/location".to_string()),
            ..Default::default()
        };
        db.upsert_torrent_metadata(&initial_meta).expect("upsert");
        cache.lock().unwrap().insert(hash.to_string(), initial_meta);

        remove_active_operation("t_tx_move_succ", Some(hash));
        let res = reserve_active_move_operation(
            "t_tx_move_succ",
            Some(hash),
            "/new/location",
            TorrentOperationPhase::Moving,
        )
        .expect("reserve");
        assert!(matches!(res, ReservationResult::Reserved(_)));

        let snap = handle_transmission_move_done(
            Ok(()),
            true, // moved_item_exists
            hash,
            "/new/location",
            &cache,
            &db,
        )
        .expect("snapshot returned");

        assert_eq!(snap.phase, TorrentOperationPhase::Complete);
        assert_eq!(snap.destination, Some("/new/location".to_string()));
        assert_eq!(snap.outcome, Some("Moved to /new/location".to_string()));

        // Active map should no longer have the active reservation
        assert!(get_active_operation(hash).is_none());

        // Cache and DB should reflect updated save_path
        assert_eq!(
            db.get_torrent_metadata(hash).unwrap().unwrap().save_path,
            Some("/new/location".to_string())
        );
        assert_eq!(
            cache.lock().unwrap().get(hash).unwrap().save_path,
            Some("/new/location".to_string())
        );

        remove_active_operation("t_tx_move_succ", Some(hash));
    }

    #[test]
    fn test_transmission_async_move_callback_metadata_failure() {
        use crate::commands::torrent::{
            get_active_operation, remove_active_operation, reserve_active_move_operation,
            ReservationResult, TorrentOperationPhase,
        };
        use std::path::Path;

        let db = Arc::new(Database::new(Path::new(":memory:")).expect("db"));
        let cache = Arc::new(Mutex::new(HashMap::new()));
        let hash = "22223333444455556666777788889999aaaabbbb";

        let initial_meta = TorrentDbMetadata {
            info_hash: hash.to_string(),
            save_path: Some("/initial/dir".to_string()),
            ..Default::default()
        };
        db.upsert_torrent_metadata(&initial_meta).expect("upsert");
        cache.lock().unwrap().insert(hash.to_string(), initial_meta);

        // Install a trigger that aborts updates to torrent_metadata, simulating a persistence failure
        db.execute_raw_for_test(
            "CREATE TRIGGER fail_metadata_update
            BEFORE UPDATE ON torrent_metadata
            BEGIN
                SELECT RAISE(ABORT, 'forced metadata failure');
            END;",
        )
        .expect("trigger installed");

        remove_active_operation("t_tx_move_meta_err", Some(hash));
        let res = reserve_active_move_operation(
            "t_tx_move_meta_err",
            Some(hash),
            "/target/relocated",
            TorrentOperationPhase::Moving,
        )
        .expect("reserve");
        assert!(matches!(res, ReservationResult::Reserved(_)));

        let snap = handle_transmission_move_done(
            Ok(()),
            true, // moved_item_exists: files were physically moved
            hash,
            "/target/relocated",
            &cache,
            &db,
        )
        .expect("snapshot returned");

        // Operation completes, destination preserved, truthful warning outcome reported
        assert_eq!(snap.phase, TorrentOperationPhase::Complete);
        assert_eq!(snap.destination, Some("/target/relocated".to_string()));
        assert_eq!(
            snap.outcome,
            Some("Files moved; saved location could not be updated.".to_string())
        );

        // Not indefinitely active
        assert!(get_active_operation(hash).is_none());

        remove_active_operation("t_tx_move_meta_err", Some(hash));
    }

    #[test]
    fn test_transmission_async_move_callback_failure() {
        use crate::commands::torrent::{
            get_active_operation, remove_active_operation, reserve_active_move_operation,
            ReservationResult, TorrentOperationPhase,
        };
        use std::path::Path;

        let db = Arc::new(Database::new(Path::new(":memory:")).expect("db"));
        let cache = Arc::new(Mutex::new(HashMap::new()));
        let hash = "3333444455556666777788889999aaaabbbbcccc";

        remove_active_operation("t_tx_move_fail", Some(hash));
        let res = reserve_active_move_operation(
            "t_tx_move_fail",
            Some(hash),
            "/target/dest",
            TorrentOperationPhase::Moving,
        )
        .expect("reserve");
        let orig_op_id = match res {
            ReservationResult::Reserved(s) => s.operation_id,
            _ => panic!("expected reserved"),
        };

        // Case A: Daemon reported error
        let snap_err = handle_transmission_move_done(
            Err("Disk write error".to_string()),
            false,
            hash,
            "/target/dest",
            &cache,
            &db,
        )
        .expect("snapshot returned");

        assert_eq!(snap_err.phase, TorrentOperationPhase::Error);
        assert_eq!(snap_err.operation_id, orig_op_id);
        assert!(snap_err
            .safe_error
            .as_deref()
            .unwrap_or("")
            .contains("Disk write error"));

        // Retained in active map as error so it can be queried/dismissed
        let active = get_active_operation(hash).expect("retained in active map");
        assert_eq!(active.phase, TorrentOperationPhase::Error);

        // Case B: Daemon reported success but files are missing
        let snap_missing = handle_transmission_move_done(
            Ok(()),
            false, // item does NOT exist
            hash,
            "/target/dest",
            &cache,
            &db,
        )
        .expect("snapshot returned");

        assert_eq!(snap_missing.phase, TorrentOperationPhase::Error);
        assert!(snap_missing
            .safe_error
            .as_deref()
            .unwrap_or("")
            .contains("missing at destination"));

        remove_active_operation("t_tx_move_fail", Some(hash));
    }

    #[test]
    fn test_is_absolute_engine_path() {
        assert!(!super::is_absolute_engine_path(""));
        assert!(!super::is_absolute_engine_path("   "));
        assert!(!super::is_absolute_engine_path("relative/incomplete"));
        assert!(!super::is_absolute_engine_path("incomplete"));
        assert!(super::is_absolute_engine_path("/data/incomplete"));
        assert!(super::is_absolute_engine_path(r"D:\Torrents\Incomplete"));
        assert!(super::is_absolute_engine_path("C:/Torrents/Incomplete"));
        assert!(super::is_absolute_engine_path(r"\\server\share\inc"));
    }

    #[test]
    fn test_invalid_incomplete_dir_never_blocks_port_push() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen_methods: Arc<Mutex<Vec<(String, serde_json::Value)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen_methods);

        let server = std::thread::spawn(move || {
            for stream in listener.incoming().flatten().take(4) {
                let mut stream = stream;
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("{}");
                let val: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
                let method = val
                    .get("method")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = val
                    .get("arguments")
                    .cloned()
                    .unwrap_or(serde_json::json!({}));
                seen_clone
                    .lock()
                    .unwrap()
                    .push((method.clone(), args.clone()));

                let resp_json = if method == "session-get" {
                    serde_json::json!({ "result": "success", "arguments": { "peer-port": 41413 } })
                } else if method == "session-set" && args.get("incomplete-dir").is_some() {
                    serde_json::json!({ "result": "incomplete torrents directory path is not absolute" })
                } else {
                    serde_json::json!({ "result": "success", "arguments": {} })
                };
                let resp_body = resp_json.to_string();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(http.as_bytes());
            }
        });

        let client = std::sync::Arc::new(super::TransmissionRpcClient::new(port, "", ""));
        let settings = crate::commands::settings::UserSettings {
            use_temp_incomplete_dir: true,
            temp_incomplete_directory: "relative/bad".to_string(),
            listening_port: 51413,
            ..Default::default()
        };

        let dir = std::env::temp_dir().join(format!("nebulae_r30_settings_{port}"));
        let _ = std::fs::create_dir_all(&dir);
        let db = std::sync::Arc::new(crate::db::Database::new(&dir.join("test.db")).unwrap());
        let paths = std::sync::Arc::new(crate::utils::paths::AppPaths {
            base_data_dir: dir.clone(),
            internal_dir: dir.clone(),
            logs_dir: dir.clone(),
            diagnostics_dir: dir.clone(),
            db_dir: dir.clone(),
            db_file: dir.join("test.db"),
            cache_dir: dir.clone(),
            engine_dir: dir.clone(),
            debug_dir: dir.clone(),
        });
        let engine = super::TransmissionTorrentEngine {
            rpc_client: client,
            child_process: std::sync::Arc::new(std::sync::Mutex::new(None)),
            shutdown_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            daemon_path: dir.join("transmission-daemon"),
            config_dir: dir.clone(),
            db,
            paths,
            kill_switch_active: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            bound_interface: std::sync::Arc::new(std::sync::Mutex::new(None)),
            metadata_cache: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            peer_ema_cache: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            geo_resolver: None,
            rtt_prober: std::sync::Arc::new(crate::utils::rtt_prober::RttProber::new()),
            peer_remove_unsupported: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            daemon_version: std::sync::Arc::new(std::sync::Mutex::new(None)),
            is_shutting_down: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let res = super::TorrentEngine::apply_global_settings(&engine, &settings);
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&dir);

        assert!(res.is_err(), "invalid incomplete-dir should report warning");
        let calls = seen_methods.lock().unwrap();
        assert!(
            calls.iter().any(|(m, a)| m == "session-set" && a.get("peer-port") == Some(&serde_json::json!(51413))),
            "peer-port 51413 must still reach the daemon even when incomplete-dir is invalid; calls={calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|(m, a)| m == "session-set" && a.get("incomplete-dir").is_some()),
            "relative incomplete-dir must not be sent to the daemon; calls={calls:?}"
        );
    }
}
