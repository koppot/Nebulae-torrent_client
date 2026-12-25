//! Bounded, rotating VLC internal logger backed by `libvlc_log_set`.
//!
//! By default only `WARNING` and `ERROR` messages from libVLC, libbluray,
//! BD-J, dvdnav, spudec, blend, and Direct3D11 are written to
//! `<logs_dir>/nebulae_vlc.log` (rotated to `.1` at `MAX_VLC_LOG_BYTES`).
//! Setting `NEBULAE_VLC_VERBOSE=1` (or calling `set_verbose_override(Some(true))`)
//! enables `DEBUG` and `NOTICE` messages as well.
//!
//! No extra crates or external shim DLLs are required: on macOS/Linux we link
//! the platform C library's `vsnprintf`, and on Windows x64 we resolve
//! `vsnprintf` from `msvcrt.dll` (the same CRT linked by the bundled libVLC),
//! forwarding the opaque `va_list` pointer without assuming any CRT struct.

use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Local;
use regex::Regex;

use crate::player::engine::VlcLib;
use crate::utils::logger::SafeLogger;

pub const VLC_LOG_FILE_NAME: &str = "nebulae_vlc.log";
pub const MAX_VLC_LOG_BYTES: u64 = 5 * 1024 * 1024;
const FORMAT_BUF_LEN: usize = 4096;

pub const LIBVLC_DEBUG: c_int = 0;
pub const LIBVLC_NOTICE: c_int = 2;
pub const LIBVLC_WARNING: c_int = 3;
pub const LIBVLC_ERROR: c_int = 4;

pub type VlcLogGetContext =
    unsafe extern "C" fn(*const c_void, *mut *const c_char, *mut *const c_char, *mut c_uint);
pub type VlcLogCallback =
    unsafe extern "C" fn(*mut c_void, c_int, *const c_void, *const c_char, *mut c_void);

#[derive(Clone, Copy)]
struct LogContextState {
    get_context: Option<VlcLogGetContext>,
}

static VERBOSE_OVERRIDE: Mutex<Option<bool>> = Mutex::new(None);
static GLOBAL_WRITER: Mutex<Option<RotatingVlcLog>> = Mutex::new(None);
static INSTALLED_INSTANCES: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
static GET_CONTEXT_FN: OnceLock<LogContextState> = OnceLock::new();

pub fn level_name(level: c_int) -> &'static str {
    match level {
        LIBVLC_DEBUG => "DEBUG",
        LIBVLC_NOTICE => "NOTICE",
        LIBVLC_WARNING => "WARN",
        LIBVLC_ERROR => "ERROR",
        _ => "INFO",
    }
}

pub fn verbose_enabled_from_env() -> bool {
    match std::env::var("NEBULAE_VLC_VERBOSE") {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "debug" | "verbose" | "2"
        ),
        Err(_) => false,
    }
}

pub fn is_verbose_enabled() -> bool {
    if let Ok(guard) = VERBOSE_OVERRIDE.lock() {
        if let Some(val) = *guard {
            return val;
        }
    }
    verbose_enabled_from_env()
}

/// Optional runtime override (e.g. driven by a user setting).
pub fn set_verbose_override(enabled: Option<bool>) {
    if let Ok(mut guard) = VERBOSE_OVERRIDE.lock() {
        *guard = enabled;
    }
}

pub fn should_record_level(level: c_int, verbose: bool) -> bool {
    verbose || level >= LIBVLC_WARNING
}

/// Redact tracker secrets and local disc/user paths while preserving scheme
/// prefixes (`bluray:///`, `dvd:///`, `file://`) and diagnostic messages.
pub fn sanitize_vlc_message(msg: &str) -> String {
    static RE_SCHEME_PATH: OnceLock<Regex> = OnceLock::new();
    static RE_WIN_PATH: OnceLock<Regex> = OnceLock::new();
    static RE_UNIX_HOME: OnceLock<Regex> = OnceLock::new();

    let clean = SafeLogger::sanitize(msg);
    let clean = RE_SCHEME_PATH
        .get_or_init(|| {
            Regex::new(r"(?i)\b((?:bluray|dvd|file):///+)[^\s'\x22,;)]+").expect("valid regex")
        })
        .replace_all(&clean, "${1}[REDACTED_PATH]");
    let clean = RE_WIN_PATH
        .get_or_init(|| Regex::new(r"(?i)\b[a-z]:[\\/][^\s'\x22,;)]+").expect("valid regex"))
        .replace_all(&clean, "[REDACTED_PATH]");
    let clean = RE_UNIX_HOME
        .get_or_init(|| {
            Regex::new(r"(?:/Volumes|/Users|/home|/mnt|/media)/[^\s'\x22,;)]+")
                .expect("valid regex")
        })
        .replace_all(&clean, "[REDACTED_PATH]");
    clean.trim_end_matches(&['\r', '\n'][..]).to_string()
}

pub struct RotatingVlcLog {
    dir: PathBuf,
    file_name: String,
    max_bytes: u64,
    current_bytes: u64,
}

impl RotatingVlcLog {
    pub fn new(dir: PathBuf, max_bytes: u64) -> Self {
        Self::with_file_name(dir, VLC_LOG_FILE_NAME.to_string(), max_bytes)
    }

    pub fn with_file_name(dir: PathBuf, file_name: String, max_bytes: u64) -> Self {
        let _ = fs::create_dir_all(&dir);
        let current_bytes = fs::metadata(dir.join(&file_name))
            .map(|m| m.len())
            .unwrap_or(0);
        Self {
            dir,
            file_name,
            max_bytes: max_bytes.max(128),
            current_bytes,
        }
    }

    pub fn current_path(&self) -> PathBuf {
        self.dir.join(&self.file_name)
    }

    pub fn backup_path(&self) -> PathBuf {
        self.dir.join(format!("{}.1", self.file_name))
    }

    pub fn rotate_if_needed(&mut self, incoming_len: u64) {
        if self.current_bytes > 0
            && self.current_bytes.saturating_add(incoming_len) > self.max_bytes
        {
            let backup = self.backup_path();
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(self.current_path(), &backup);
            self.current_bytes = 0;
        }
    }

    pub fn write_entry(&mut self, level: c_int, module: &str, message: &str) {
        let sanitized = sanitize_vlc_message(message);
        if sanitized.is_empty() {
            return;
        }
        let ts = Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let line = format!(
            "[{ts}] [{}] [{}] {}\n",
            level_name(level),
            if module.is_empty() { "vlc" } else { module },
            sanitized
        );
        self.rotate_if_needed(line.len() as u64);
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.current_path())
        {
            if file.write_all(line.as_bytes()).is_ok() {
                self.current_bytes = self.current_bytes.saturating_add(line.len() as u64);
            }
        }
    }
}

/// Format `(fmt, va_list)` into a UTF-8 `String` using platform `vsnprintf`.
///
/// # Safety
/// `fmt` must be a valid NUL-terminated format string and `args` must be the
/// matching `va_list` passed by libVLC for this callback invocation.
#[cfg(any(target_os = "windows", target_arch = "x86_64", target_vendor = "apple"))]
unsafe fn format_vlc_va(fmt: *const c_char, args: *mut c_void) -> Option<String> {
    if fmt.is_null() {
        return None;
    }
    let mut buf = vec![0u8; FORMAT_BUF_LEN];
    let written = platform_vsnprintf(buf.as_mut_ptr() as *mut c_char, buf.len(), fmt, args);
    if written < 0 {
        return None;
    }
    let len = (written as usize).min(buf.len().saturating_sub(1));
    Some(String::from_utf8_lossy(&buf[..len]).into_owned())
}

#[cfg(not(any(target_os = "windows", target_arch = "x86_64", target_vendor = "apple")))]
unsafe fn format_vlc_va(fmt: *const c_char, _args: *mut c_void) -> Option<String> {
    if fmt.is_null() {
        return None;
    }
    Some(CStr::from_ptr(fmt).to_string_lossy().into_owned())
}

#[cfg(any(
    all(
        target_vendor = "apple",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ),
    all(target_os = "linux", target_arch = "x86_64")
))]
unsafe fn platform_vsnprintf(
    buf: *mut c_char,
    size: usize,
    fmt: *const c_char,
    args: *mut c_void,
) -> c_int {
    extern "C" {
        fn vsnprintf(s: *mut c_char, n: usize, format: *const c_char, arg: *mut c_void) -> c_int;
    }
    vsnprintf(buf, size, fmt, args)
}

#[cfg(target_os = "windows")]
unsafe fn platform_vsnprintf(
    buf: *mut c_char,
    size: usize,
    fmt: *const c_char,
    args: *mut c_void,
) -> c_int {
    type VsnprintfFn =
        unsafe extern "C" fn(*mut c_char, usize, *const c_char, *mut c_void) -> c_int;
    static VSNPRINTF: OnceLock<Option<VsnprintfFn>> = OnceLock::new();
    let f = VSNPRINTF.get_or_init(|| {
        let lib = libloading::Library::new("msvcrt.dll").ok()?;
        let sym: libloading::Symbol<VsnprintfFn> = lib
            .get(b"vsnprintf\0")
            .or_else(|_| lib.get(b"_vsnprintf\0"))
            .ok()?;
        let fp = *sym;
        std::mem::forget(lib);
        Some(fp)
    });
    match *f {
        Some(vsn) => vsn(buf, size, fmt, args),
        None => -1,
    }
}

/// Callback invoked by `libvlc_log_set`.
///
/// # Safety
/// Must only be passed to `libvlc_log_set`.
pub unsafe extern "C" fn vlc_log_callback(
    _data: *mut c_void,
    level: c_int,
    ctx: *const c_void,
    fmt: *const c_char,
    args: *mut c_void,
) {
    if !should_record_level(level, is_verbose_enabled()) {
        return;
    }
    let module = if !ctx.is_null() {
        if let Some(state) = GET_CONTEXT_FN.get() {
            if let Some(get_ctx) = state.get_context {
                let mut m: *const c_char = std::ptr::null();
                let mut f: *const c_char = std::ptr::null();
                let mut line: c_uint = 0;
                get_ctx(ctx, &mut m, &mut f, &mut line);
                if !m.is_null() {
                    CStr::from_ptr(m).to_string_lossy().into_owned()
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    if let Some(msg) = format_vlc_va(fmt, args) {
        if let Ok(mut guard) = GLOBAL_WRITER.lock() {
            if let Some(writer) = guard.as_mut() {
                writer.write_entry(level, &module, &msg);
            }
        }
    }
}

/// Record a pre-formatted message directly into the configured global writer
/// (used by tests and non-variadic callers).
pub fn record_message(level: c_int, module: &str, message: &str) {
    if !should_record_level(level, is_verbose_enabled()) {
        return;
    }
    if let Ok(mut guard) = GLOBAL_WRITER.lock() {
        if let Some(writer) = guard.as_mut() {
            writer.write_entry(level, module, message);
        }
    }
}

/// Attach the rotating logger to `instance` once per lifetime.
///
/// # Safety
/// `instance` must be a valid `libvlc_instance_t*` returned by `libvlc_new`.
pub unsafe fn install(lib: &VlcLib, instance: *mut c_void, logs_dir: &Path) -> bool {
    if instance.is_null() {
        return false;
    }
    let Some(set_cb) = lib.libvlc_log_set else {
        return false;
    };
    let mut installed = match INSTALLED_INSTANCES.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    let set = installed.get_or_insert_with(HashSet::new);
    if !set.insert(instance as usize) {
        return true;
    }
    drop(installed);

    let _ = GET_CONTEXT_FN.set(LogContextState {
        get_context: lib.libvlc_log_get_context,
    });
    if let Ok(mut guard) = GLOBAL_WRITER.lock() {
        if guard.is_none() {
            *guard = Some(RotatingVlcLog::new(
                logs_dir.to_path_buf(),
                MAX_VLC_LOG_BYTES,
            ));
        }
    }
    set_cb(instance, vlc_log_callback, std::ptr::null_mut());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_log_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("nebulae_vlc_log_test_{name}_{nanos}"));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn level_filter_records_warnings_and_errors_by_default() {
        assert!(!should_record_level(LIBVLC_DEBUG, false));
        assert!(!should_record_level(LIBVLC_NOTICE, false));
        assert!(should_record_level(LIBVLC_WARNING, false));
        assert!(should_record_level(LIBVLC_ERROR, false));

        assert!(should_record_level(LIBVLC_DEBUG, true));
        assert!(should_record_level(LIBVLC_NOTICE, true));
        assert!(should_record_level(LIBVLC_WARNING, true));
        assert!(should_record_level(LIBVLC_ERROR, true));
    }

    #[test]
    fn sanitizes_disc_and_user_paths_without_losing_module_error() {
        let raw = r"BD-J failed opening bluray:///D:/Movies/Outlanders/BDMV and D:\Video\Cover.png or /Volumes/Media/Disc1";
        let out = sanitize_vlc_message(raw);
        assert!(out.contains("BD-J failed opening"), "kept error: {out}");
        assert!(
            out.contains("bluray:///[REDACTED_PATH]"),
            "kept scheme: {out}"
        );
        assert!(!out.contains("Outlanders"), "redacted disc name: {out}");
        assert!(!out.contains("Cover.png"), "redacted file path: {out}");
        assert!(!out.contains("/Volumes/Media"), "redacted unix path: {out}");
    }

    #[test]
    fn rotates_log_file_when_max_bytes_exceeded() {
        let dir = temp_log_dir("rotate");
        let mut log = RotatingVlcLog::new(dir.clone(), 220);
        for i in 0..8 {
            log.write_entry(
                LIBVLC_WARNING,
                "bluray",
                &format!("bdj init message number {i} padding-text-1234567890"),
            );
        }
        assert!(log.current_path().is_file(), "current log exists");
        assert!(log.backup_path().is_file(), "rotated .1 backup exists");
        let cur_len = fs::metadata(log.current_path()).unwrap().len();
        let bak_len = fs::metadata(log.backup_path()).unwrap().len();
        assert!(cur_len <= 220, "current file stayed bounded: {cur_len}");
        assert!(bak_len <= 220, "backup file stayed bounded: {bak_len}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn callback_filters_by_level_and_writes_formatted_line() {
        // Test through the real extern "C" callback with a plain format string
        // (no varargs needed to validate callback dispatch, filtering, and write).
        let dir = temp_log_dir("cb");
        let _ = GET_CONTEXT_FN.set(LogContextState { get_context: None });
        {
            let mut guard = GLOBAL_WRITER.lock().unwrap();
            *guard = Some(RotatingVlcLog::new(dir.clone(), 4096));
        }
        set_verbose_override(Some(false));
        let dbg_fmt = std::ffi::CString::new("should be dropped debug line").unwrap();
        let warn_fmt = std::ffi::CString::new("libbluray-j2se-1.5.0.jar not found").unwrap();
        unsafe {
            vlc_log_callback(
                std::ptr::null_mut(),
                LIBVLC_DEBUG,
                std::ptr::null(),
                dbg_fmt.as_ptr(),
                std::ptr::null_mut(),
            );
            vlc_log_callback(
                std::ptr::null_mut(),
                LIBVLC_WARNING,
                std::ptr::null(),
                warn_fmt.as_ptr(),
                std::ptr::null_mut(),
            );
        }
        set_verbose_override(None);
        let contents = fs::read_to_string(dir.join(VLC_LOG_FILE_NAME)).unwrap();
        assert!(!contents.contains("should be dropped"));
        assert!(contents.contains("[WARN]"));
        assert!(contents.contains("libbluray-j2se-1.5.0.jar not found"));
        {
            let mut guard = GLOBAL_WRITER.lock().unwrap();
            *guard = None;
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
