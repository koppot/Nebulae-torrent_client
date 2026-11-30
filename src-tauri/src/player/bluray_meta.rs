//! Disc stream metadata via libbluray (bundled dylib or Homebrew install).
//!
//! VLC's Blu-ray demuxer labels audio/subtitle tracks from the CLIPINFO
//! files, which some discs author incorrectly (every stream "English"). The
//! playlist (MPLS) language entries are correct, and libbluray exposes them
//! — so the player bar uses libbluray to name tracks and to auto-pick the
//! owner's preferred languages.

use libloading::{Library, Symbol};
use std::os::raw::{c_char, c_int, c_uchar, c_uint, c_ulonglong, c_void};
use std::path::{Path, PathBuf};

// Raw libbluray structures (ABI of libbluray 1.x / dylib version 4). Fields
// mirror bluray.h; see the ctypes probe that validated this layout.
#[repr(C)]
struct BdStreamInfo {
    coding_type: c_uchar,
    format: c_uchar,
    rate: c_uchar,
    char_code: c_uchar,
    lang: [c_char; 4],
    pid: u16,
    aspect: c_uchar,
    subpath_id: c_uchar,
    dynamic_range_type: c_uchar,
    color_space: c_uchar,
    cr_flag: c_uchar,
    hdr_plus_flag: c_uchar,
}

#[repr(C)]
struct BdClipInfo {
    pkt_count: c_uint,
    still_mode: c_uchar,
    still_time: u16,
    video_stream_count: c_uchar,
    audio_stream_count: c_uchar,
    pg_stream_count: c_uchar,
    ig_stream_count: c_uchar,
    sec_audio_stream_count: c_uchar,
    sec_video_stream_count: c_uchar,
    dv_stream_count: c_uchar,
    video_streams: *mut BdStreamInfo,
    audio_streams: *mut BdStreamInfo,
    pg_streams: *mut BdStreamInfo,
    ig_streams: *mut BdStreamInfo,
    sec_audio_streams: *mut BdStreamInfo,
    sec_video_streams: *mut BdStreamInfo,
    dv_streams: *mut BdStreamInfo,
    start_time: c_ulonglong,
    in_time: c_ulonglong,
    out_time: c_ulonglong,
    clip_id: [c_char; 6],
}

#[repr(C)]
struct BdTitleInfo {
    idx: c_uint,
    playlist: c_uint,
    duration: c_ulonglong,
    clip_count: c_uint,
    angle_count: c_uchar,
    chapter_count: c_uint,
    mark_count: c_uint,
    clips: *mut BdClipInfo,
    // chapters/marks not needed; keep the pointers for ABI layout.
    chapters: *mut c_void,
    marks: *mut c_void,
    mvc_base_view_r_flag: c_uchar,
    sdr_conversion_notification_flag: c_uchar,
}

/// libbluray's BLURAY_TITLE_CHAPTER: one chapter of a playlist.
/// In libbluray C header (bluray.h lines 289-298):
///   uint32_t idx (offset 0)
///   [4 bytes padding for uint64_t alignment]
///   uint64_t start (offset 8, 90 kHz ticks)
///   uint64_t duration (offset 16)
///   uint64_t offset (offset 24, bytes from title start)
///   unsigned clip_ref (offset 32)
///   [4 bytes padding for pointer alignment]
///   const char *chapter_name (offset 40)
/// Total size = 48 bytes on 64-bit systems.
#[repr(C)]
struct BdTitleChap {
    idx: u32,
    _pad: u32,
    start: u64,
    duration: u64,
    offset: u64,
    clip_ref: c_uint,
    _pad2: u32,
    chapter_name: *const c_char,
}

static BLURAY_LIB: std::sync::OnceLock<Result<Library, String>> = std::sync::OnceLock::new();
static BD_PROBE_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Locate and open the libbluray dylib (bundled first, then system fallback).
/// Candidates are checked in priority order: bundled resources ship inside
/// the app on all platforms; system paths are the last resort only (and on
/// macOS exist in development builds only).
/// Cached in a OnceLock so the dylib and its dependencies (fontconfig, freetype)
/// are NEVER dlclosed while worker threads or VLC playback are active.
unsafe fn open_bluray_lib() -> Result<&'static Library, String> {
    BLURAY_LIB
        .get_or_init(|| {
            let mut candidates: Vec<PathBuf> = Vec::new();

            // Env override — allows integration tests to point at a specific copy.
            if let Ok(p) = std::env::var("NEBULAE_LIBBLURAY_PATH") {
                candidates.push(PathBuf::from(p));
            }

            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    #[cfg(target_os = "macos")]
                    {
                        candidates.push(dir.join("../Frameworks/libbluray.4.dylib"));
                        candidates.push(dir.join("libbluray.4.dylib"));
                        // Bundled inside the app's VLC resource directory.
                        candidates.push(dir.join("vlc/lib/libbluray.4.dylib"));
                        if let Some(res) = dir.parent().map(|p| p.join("Resources")) {
                            candidates.push(res.join("resources/vlc/lib/libbluray.4.dylib"));
                        }
                    }
                    #[cfg(target_os = "windows")]
                    {
                        candidates.push(dir.join("resources/vlc/libbluray-4.dll"));
                        candidates.push(dir.join("resources/vlc/libbluray.dll"));
                        candidates.push(dir.join("vlc/libbluray-4.dll"));
                        candidates.push(dir.join("vlc/libbluray.dll"));
                        candidates.push(dir.join("libbluray-4.dll"));
                        candidates.push(dir.join("libbluray.dll"));
                    }
                    #[cfg(target_os = "linux")]
                    {
                        candidates.push(dir.join("resources/vlc/lib/libbluray.so.2"));
                        candidates.push(dir.join("vlc/lib/libbluray.so.2"));
                    }
                }
            }

            // System fallback paths (last resort — a missing bundled copy is
            // reported clearly by the empty bundled candidates failing first).
            //
            // On macOS this is for development checkouts only. The bundled
            // libbluray is built together with the BD-J jars and the VLC Blu-ray
            // plugin, which load the same copy; a Homebrew libbluray is a
            // different build with no jars, and a release build must report the
            // missing bundled library instead of loading it next to the plugin's.
            #[cfg(all(target_os = "macos", debug_assertions))]
            {
                candidates.push(PathBuf::from("/opt/homebrew/lib/libbluray.4.dylib"));
                candidates.push(PathBuf::from("/usr/local/lib/libbluray.4.dylib"));
            }
            #[cfg(target_os = "linux")]
            {
                candidates.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libbluray.so.2"));
                candidates.push(PathBuf::from("/usr/lib/aarch64-linux-gnu/libbluray.so.2"));
                candidates.push(PathBuf::from("/usr/lib/libbluray.so.2"));
                candidates.push(PathBuf::from("/usr/lib/libbluray.so"));
            }

            for path in &candidates {
                if path.exists() {
                    if let Ok(lib) = Library::new(path) {
                        return Ok(lib);
                    }
                }
            }
            Err(format!(
                "libbluray not found. Checked: {}",
                candidates
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
        .as_ref()
        .map_err(|e| e.clone())
}

fn lang_name_str(s: &str) -> String {
    let s_clean = s.trim().to_ascii_lowercase();
    match s_clean.as_str() {
        "eng" | "en" => "English",
        "jpn" | "ja" => "Japanese",
        "und" => "Unknown",
        "fre" | "fra" | "fr" => "French",
        "spa" | "es" => "Spanish",
        "deu" | "ger" | "de" => "German",
        "ita" | "it" => "Italian",
        "kor" | "ko" => "Korean",
        "chi" | "zho" | "zh" => "Chinese",
        "rus" | "ru" => "Russian",
        "por" | "pt" => "Portuguese",
        "dut" | "nld" | "nl" => "Dutch",
        "swe" | "sv" => "Swedish",
        "nor" | "no" => "Norwegian",
        "dan" | "da" => "Danish",
        "fin" | "fi" => "Finnish",
        "th" | "tha" => "Thai",
        "pol" | "pl" => "Polish",
        "hun" | "hu" => "Hungarian",
        "ces" | "cze" | "cs" => "Czech",
        "tur" | "tr" => "Turkish",
        "heb" | "he" => "Hebrew",
        "hin" | "hi" => "Hindi",
        "ara" | "ar" => "Arabic",
        "ell" | "gre" | "el" => "Greek",
        _ => {
            return if s.is_empty() {
                "Unknown".to_string()
            } else {
                s.to_string()
            }
        }
    }
    .to_string()
}

fn lang_name(code: &[c_char]) -> String {
    let s: String = code
        .iter()
        .filter(|c| **c != 0)
        .map(|c| *c as u8 as char)
        .collect();
    lang_name_str(&s)
}

#[derive(Debug, Clone)]
struct NativeMplsInfo {
    filename: String,
    duration_ms: i64,
    audio: Vec<String>,
    subs: Vec<String>,
    chapters_ms: Vec<i64>,
    is_uhd: bool,
    /// True only when every play item's STN table was read completely and every
    /// primary video stream is MPEG-2, AVC or VC-1 at 1080 or lower.
    legacy_hd_only: bool,
}

/// STN video coding types (libbluray `bd_stream_type_e`) that cannot carry UHD.
const CODING_MPEG2: u8 = 0x02;
const CODING_AVC: u8 = 0x1B;
const CODING_VC1: u8 = 0xEA;

/// Proves a video stream is a legacy codec at 1080 or lower. `format` is the
/// high nibble of the STN attribute byte (libbluray `bd_video_format_e`):
/// 1..=6 are 480i, 576i, 480p, 1080i, 720p, 1080p. 7 (576p per libbluray) and
/// 8 (2160p) are deliberately not proven, so they take the full probe.
fn is_legacy_hd_video(coding_type: u8, format: u8) -> bool {
    matches!(coding_type, CODING_MPEG2 | CODING_AVC | CODING_VC1) && (1..=6).contains(&format)
}

fn parse_mpls_file(path: &Path) -> Option<NativeMplsInfo> {
    let d = std::fs::read(path).ok()?;
    if d.len() < 40 {
        return None;
    }
    let is_uhd_header = d.starts_with(b"MPLS0300");
    if !d.starts_with(b"MPLS")
        && !d.starts_with(b"1000")
        && !d.starts_with(b"2000")
        && !d.starts_with(b"3000")
    {
        return None;
    }

    let pl_start = u32::from_be_bytes([d[8], d[9], d[10], d[11]]) as usize;
    let mk_start = u32::from_be_bytes([d[12], d[13], d[14], d[15]]) as usize;

    if pl_start + 6 > d.len() {
        return None;
    }

    let p = pl_start + 6;
    if p + 4 > d.len() {
        return None;
    }
    let nitems = u16::from_be_bytes([d[p], d[p + 1]]) as usize;
    let mut pos = p + 4;

    let mut total_ticks: u64 = 0;
    let mut all_audio: Vec<String> = Vec::new();
    let mut all_subs: Vec<String> = Vec::new();
    let mut is_uhd = is_uhd_header;
    let mut legacy_hd_only = !is_uhd_header && nitems > 0;
    let mut items_seen = 0usize;

    struct PlayItemTiming {
        tin: u64,
        cum_start_ticks: u64,
    }
    let mut play_items: Vec<PlayItemTiming> = Vec::new();

    for _ in 0..nitems {
        if pos + 2 > d.len() {
            break;
        }
        let item_len = u16::from_be_bytes([d[pos], d[pos + 1]]) as usize;
        if pos + 2 + item_len > d.len() {
            break;
        }
        let item_data = &d[pos + 2..pos + 2 + item_len];
        items_seen += 1;
        if item_data.len() < 34 {
            legacy_hd_only = false;
        }
        if item_data.len() >= 20 {
            let tin =
                u32::from_be_bytes([item_data[12], item_data[13], item_data[14], item_data[15]])
                    as u64;
            let tout =
                u32::from_be_bytes([item_data[16], item_data[17], item_data[18], item_data[19]])
                    as u64;
            play_items.push(PlayItemTiming {
                tin,
                cum_start_ticks: total_ticks,
            });
            if tout > tin {
                total_ticks += tout - tin;
            }
        }
        if item_data.len() >= 34 {
            let stn_len = u16::from_be_bytes([item_data[32], item_data[33]]) as usize;
            if 34 + stn_len > item_data.len() || stn_len < 14 {
                legacy_hd_only = false;
            }
            if 34 + stn_len <= item_data.len() {
                let stn = &item_data[34..34 + stn_len];
                if stn.len() >= 14 {
                    let num_video = stn[2] as usize;
                    if num_video == 0 {
                        legacy_hd_only = false;
                    }
                    let num_audio = stn[3] as usize;
                    let num_pg = stn[4] as usize;

                    let mut sp = 14;
                    for _ in 0..num_video {
                        if sp >= stn.len() {
                            legacy_hd_only = false;
                            break;
                        }
                        let elen = stn[sp] as usize;
                        sp += 1 + elen;
                        if sp >= stn.len() {
                            legacy_hd_only = false;
                            break;
                        }
                        let alen = stn[sp] as usize;
                        if sp + 1 + alen <= stn.len() {
                            let attr = &stn[sp + 1..sp + 1 + alen];
                            if attr.len() >= 2 {
                                let fmt = (attr[1] >> 4) & 0x0F;
                                if fmt == 7 {
                                    is_uhd = true;
                                }
                                if !is_legacy_hd_video(attr[0], fmt) {
                                    legacy_hd_only = false;
                                }
                            } else {
                                legacy_hd_only = false;
                            }
                        } else {
                            legacy_hd_only = false;
                        }
                        sp += 1 + alen;
                    }

                    let mut item_audio = Vec::new();
                    for _ in 0..num_audio {
                        if sp >= stn.len() {
                            break;
                        }
                        let elen = stn[sp] as usize;
                        sp += 1 + elen;
                        if sp >= stn.len() {
                            break;
                        }
                        let alen = stn[sp] as usize;
                        if sp + 1 + alen <= stn.len() {
                            let attr = &stn[sp + 1..sp + 1 + alen];
                            if attr.len() >= 5 {
                                if let Ok(lang) = std::str::from_utf8(&attr[2..5]) {
                                    item_audio.push(lang_name_str(lang));
                                }
                            }
                        }
                        sp += 1 + alen;
                    }
                    if item_audio.len() > all_audio.len() {
                        all_audio = item_audio;
                    }

                    let mut item_subs = Vec::new();
                    for _ in 0..num_pg {
                        if sp >= stn.len() {
                            break;
                        }
                        let elen = stn[sp] as usize;
                        sp += 1 + elen;
                        if sp >= stn.len() {
                            break;
                        }
                        let alen = stn[sp] as usize;
                        if sp + 1 + alen <= stn.len() {
                            let attr = &stn[sp + 1..sp + 1 + alen];
                            if attr.len() >= 4 {
                                if let Ok(lang) = std::str::from_utf8(&attr[1..4]) {
                                    item_subs.push(lang_name_str(lang));
                                }
                            }
                        }
                        sp += 1 + alen;
                    }
                    if item_subs.len() > all_subs.len() {
                        all_subs = item_subs;
                    }
                } else {
                    legacy_hd_only = false;
                }
            }
        }
        pos += 2 + item_len;
    }
    if items_seen != nitems {
        legacy_hd_only = false;
    }

    let duration_ms = (total_ticks / 45) as i64;
    let mut chapters_ms = Vec::new();
    if mk_start > 0 && mk_start + 6 <= d.len() {
        let nmarks = u16::from_be_bytes([d[mk_start + 4], d[mk_start + 5]]) as usize;
        let mut mp = mk_start + 6;
        for _ in 0..nmarks {
            if mp + 14 > d.len() {
                break;
            }
            let mark_type = d[mp + 1];
            if mark_type == 1 {
                let pi_ref = u16::from_be_bytes([d[mp + 2], d[mp + 3]]) as usize;
                let ts = u32::from_be_bytes([d[mp + 4], d[mp + 5], d[mp + 6], d[mp + 7]]) as u64;
                if let Some(pi) = play_items.get(pi_ref) {
                    let offset_ticks = if ts >= pi.tin {
                        pi.cum_start_ticks + (ts - pi.tin)
                    } else {
                        pi.cum_start_ticks + ts
                    };
                    chapters_ms.push((offset_ticks / 45) as i64);
                } else {
                    chapters_ms.push((ts / 45) as i64);
                }
            }
            mp += 14;
        }
    }

    Some(NativeMplsInfo {
        filename: path.file_name()?.to_string_lossy().into_owned(),
        duration_ms,
        audio: all_audio,
        subs: all_subs,
        chapters_ms,
        is_uhd,
        legacy_hd_only,
    })
}

struct DiscPlaylistScan {
    /// Playlists with audio or subtitle streams (what the player uses).
    playlists: Vec<NativeMplsInfo>,
    /// True only when every `.mpls` file on the disc was read and proven to hold
    /// nothing but MPEG-2/AVC/VC-1 video at 1080 or lower.
    proves_legacy_hd_only: bool,
}

fn scan_disc_playlists(disc_path: &str) -> DiscPlaylistScan {
    let mut scan = DiscPlaylistScan {
        playlists: Vec::new(),
        proves_legacy_hd_only: false,
    };
    let root = Path::new(disc_path);
    let playlist_dir = if root.join("BDMV").join("PLAYLIST").is_dir() {
        root.join("BDMV").join("PLAYLIST")
    } else if root.join("PLAYLIST").is_dir() {
        root.join("PLAYLIST")
    } else {
        return scan;
    };

    if let Ok(entries) = std::fs::read_dir(playlist_dir) {
        let mut unreadable_entry = false;
        let mut paths: Vec<_> = entries
            .filter_map(|e| match e {
                Ok(e) => Some(e.path()),
                Err(_) => {
                    unreadable_entry = true;
                    None
                }
            })
            .filter(|p| {
                p.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("mpls"))
                    .unwrap_or(false)
            })
            .collect();
        paths.sort();
        let mut all_legacy = !unreadable_entry && !paths.is_empty();
        for p in paths {
            match parse_mpls_file(&p) {
                Some(info) => {
                    all_legacy &= info.legacy_hd_only;
                    if !info.audio.is_empty() || !info.subs.is_empty() {
                        scan.playlists.push(info);
                    }
                }
                None => all_legacy = false,
            }
        }
        scan.proves_legacy_hd_only = all_legacy;
    }
    scan
}

fn parse_disc_playlists(disc_path: &str) -> Vec<NativeMplsInfo> {
    scan_disc_playlists(disc_path).playlists
}

/// Clip names (e.g. "00005") that a playlist's play items reference.
fn mpls_clip_names(d: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if d.len() < 40 || !d.starts_with(b"MPLS") {
        return out;
    }
    let pl_start = u32::from_be_bytes([d[8], d[9], d[10], d[11]]) as usize;
    let p = pl_start + 6;
    if p + 4 > d.len() {
        return out;
    }
    let nitems = u16::from_be_bytes([d[p], d[p + 1]]) as usize;
    let mut pos = p + 4;
    for _ in 0..nitems {
        if pos + 2 > d.len() {
            break;
        }
        let len = u16::from_be_bytes([d[pos], d[pos + 1]]) as usize;
        if pos + 2 + len > d.len() {
            break;
        }
        let item = &d[pos + 2..pos + 2 + len];
        if item.len() >= 9 && &item[5..9] == b"M2TS" && item[..5].iter().all(u8::is_ascii_digit) {
            out.push(String::from_utf8_lossy(&item[..5]).into_owned());
        }
        pos += 2 + len;
    }
    out
}

/// Stream files that the disc's playlists reference but the folder lacks
/// (an incomplete rip or copy). libbluray ends playback with a fatal error
/// the moment it reaches such a clip, which the user sees as a menu that
/// plays briefly and then goes black.
pub fn missing_playlist_clips(disc_path: &str) -> Vec<String> {
    let root = Path::new(disc_path);
    let bdmv = if root.join("BDMV").is_dir() {
        root.join("BDMV")
    } else if root.join("PLAYLIST").is_dir() {
        root.to_path_buf()
    } else {
        return Vec::new();
    };
    let present: std::collections::HashSet<String> = std::fs::read_dir(bdmv.join("STREAM"))
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    if present.is_empty() {
        return Vec::new();
    }
    let mut missing = std::collections::BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(bdmv.join("PLAYLIST")) {
        for e in entries.filter_map(|e| e.ok()) {
            let is_mpls = e
                .path()
                .extension()
                .map(|x| x.eq_ignore_ascii_case("mpls"))
                .unwrap_or(false);
            if !is_mpls {
                continue;
            }
            if let Ok(d) = std::fs::read(e.path()) {
                for clip in mpls_clip_names(&d) {
                    if !present.contains(&format!("{clip}.m2ts")) {
                        missing.insert(format!("{clip}.m2ts"));
                    }
                }
            }
        }
    }
    missing.into_iter().collect()
}

/// Inspect disc playlists and identify the main feature playlist.
/// Returns Some((playlist_number, duration_ms)), or None if no feature playlist found.
pub fn find_main_feature_mpls(disc_path: &str) -> Option<(u32, i64)> {
    let playlists = parse_disc_playlists(disc_path);
    if playlists.is_empty() {
        return None;
    }
    // Filter candidate feature playlists:
    // 1. Duration at least 10 minutes (600_000 ms)
    // 2. Not an obfuscated playlist with excessive chapters (> 60 chapters for standard feature)
    let mut candidates: Vec<(u32, i64, usize)> = Vec::new();
    for pl in &playlists {
        let pl_num: u32 = pl
            .filename
            .strip_suffix(".mpls")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if pl_num == 0 {
            continue;
        }
        let ch_count = pl.chapters_ms.len();
        if pl.duration_ms >= 600_000 && ch_count <= 60 {
            candidates.push((pl_num, pl.duration_ms, ch_count));
        }
    }
    if candidates.is_empty() {
        // Fallback: relax chapter constraint but still require >= 10 minutes
        for pl in &playlists {
            let pl_num: u32 = pl
                .filename
                .strip_suffix(".mpls")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            if pl_num > 0 && pl.duration_ms >= 600_000 {
                candidates.push((pl_num, pl.duration_ms, pl.chapters_ms.len()));
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }

    // If 00001.mpls is among candidates, it is the standard primary feature playlist.
    // Otherwise, pick the longest candidate duration.
    if let Some(&(num, dur, _)) = candidates.iter().find(|(n, _, _)| *n == 1) {
        Some((num, dur))
    } else {
        candidates.sort_by_key(|(_, dur, _)| -*dur);
        candidates.first().map(|&(num, dur, _)| (num, dur))
    }
}

/// Audio and subtitle language names for the title whose duration matches
/// `duration_ms` (the current libvlc title). Returns empty vectors when the
/// library is unavailable or no title matches within tolerance.
pub fn disc_stream_languages(
    disc_path: &str,
    duration_ms: i64,
) -> Result<(Vec<String>, Vec<String>), String> {
    // 1. Pure-Rust native MPLS parsing (instant, zero external C library dependency,
    // works on all platforms including Windows where libbluray.dll is absent).
    let playlists = parse_disc_playlists(disc_path);
    if !playlists.is_empty() {
        let mut best_match: Option<(i64, &NativeMplsInfo)> = None;
        let mut most_distinct: Option<((usize, usize, i64), &NativeMplsInfo)> = None;

        for pl in &playlists {
            let diff = (pl.duration_ms - duration_ms).abs();
            if best_match.as_ref().map(|(b, _)| diff < *b).unwrap_or(true) {
                best_match = Some((diff, pl));
            }

            let mut distinct_set = pl.audio.clone();
            distinct_set.sort();
            distinct_set.dedup();
            let distinct_count = distinct_set.len();
            let score = (distinct_count, pl.audio.len(), pl.duration_ms);
            if most_distinct
                .as_ref()
                .map(|(m, _)| score > *m)
                .unwrap_or(true)
            {
                most_distinct = Some((score, pl));
            }
        }

        let chosen = if duration_ms > 0 {
            best_match
                .filter(|(diff, _)| *diff <= 30_000 || *diff <= (duration_ms / 50).max(5000))
                .map(|(_, pl)| pl)
                .or_else(|| most_distinct.map(|(_, pl)| pl))
        } else {
            most_distinct.map(|(_, pl)| pl)
        };

        if let Some(pl) = chosen {
            tracing::info!(
                "[player] native MPLS stream languages for dur {duration_ms} (playlist {}): audio={:?}, subs={:?}",
                pl.filename, pl.audio, pl.subs
            );
            return Ok((pl.audio.clone(), pl.subs.clone()));
        }
    }

    // 2. Fall back to C libbluray if native parsing yielded no playlists.
    let _probe_guard = BD_PROBE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let lib = open_bluray_lib()?;
        let bd_open: Symbol<unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void> =
            lib.get(b"bd_open").map_err(|e| e.to_string())?;
        let bd_get_titles: Symbol<unsafe extern "C" fn(*mut c_void, c_uchar, c_uint) -> c_int> =
            lib.get(b"bd_get_titles").map_err(|e| e.to_string())?;
        let bd_get_title_info: Symbol<
            unsafe extern "C" fn(*mut c_void, c_uint, c_uint) -> *mut BdTitleInfo,
        > = lib.get(b"bd_get_title_info").map_err(|e| e.to_string())?;
        let bd_free_title_info: Symbol<unsafe extern "C" fn(*mut BdTitleInfo)> =
            lib.get(b"bd_free_title_info").map_err(|e| e.to_string())?;
        let bd_close: Symbol<unsafe extern "C" fn(*mut c_void)> =
            lib.get(b"bd_close").map_err(|e| e.to_string())?;

        let cpath = std::ffi::CString::new(disc_path).map_err(|e| e.to_string())?;
        let bd = bd_open(cpath.as_ptr(), std::ptr::null());
        if bd.is_null() {
            return Err("bd_open failed".into());
        }
        let count = bd_get_titles(bd, 0, 999);
        let mut audio: Vec<String> = Vec::new();
        let mut subs: Vec<String> = Vec::new();
        // Candidates: the title whose duration matches the playback
        // (duration_ms); for menu titles — which report a bogus/zero
        // duration — the title with the MOST audio streams (the feature;
        // menu and duplicate-audio playlists carry fewer or wrong ones).
        //
        // OWNERSHIP: every non-null pointer from bd_get_title_info must be
        // freed exactly once. We collect all allocated pointers and free
        // non-chosen ones after selection.
        let mut all_infos: Vec<*mut BdTitleInfo> = Vec::new();
        let mut best_match_idx: Option<(i64, usize)> = None; // (diff, index in all_infos)
        let mut most_audio_idx: Option<(u8, usize)> = None; // (distinct, index in all_infos)
        for i in 0..count {
            let info = bd_get_title_info(bd, i as c_uint, 0);
            if info.is_null() {
                continue;
            }
            let idx = all_infos.len();
            all_infos.push(info);
            let ti = &*info;
            // Playlist duration is 90 kHz ticks → ms.
            let dur_ms = (ti.duration / 90) as i64;
            let diff = (dur_ms - duration_ms).abs();
            if best_match_idx.map(|(b, _)| diff < b).unwrap_or(true) {
                best_match_idx = Some((diff, idx));
            }
            if !ti.clips.is_null() && ti.clip_count > 0 {
                // Score = distinct audio languages on the best clip: the
                // feature carries en+ja, while duplicate-audio and menu
                // playlists repeat one language.
                let mut best_clip = (0u8, 0usize); // (distinct, streams)
                for k in 0..ti.clip_count {
                    let c = &*ti.clips.add(k as usize);
                    let mut codes: Vec<String> = Vec::new();
                    for j in 0..c.audio_stream_count as usize {
                        let st = &*c.audio_streams.add(j);
                        codes.push(lang_name(&st.lang));
                    }
                    codes.sort();
                    codes.dedup();
                    let distinct = codes.len() as u32;
                    if distinct as u64 > best_clip.0 as u64
                        || (distinct as u64 == best_clip.0 as u64
                            && c.audio_stream_count as usize > best_clip.1)
                    {
                        best_clip = (distinct as u8, c.audio_stream_count as usize);
                    }
                }
                if most_audio_idx
                    .map(|(m, _)| best_clip.0 > m || (best_clip.0 == m && best_clip.1 > 0))
                    .unwrap_or(true)
                {
                    most_audio_idx = Some((best_clip.0, idx));
                }
            }
        }
        let chosen_idx: Option<usize> = if duration_ms > 0 {
            best_match_idx
                .filter(|(diff, _)| *diff <= 30_000 || *diff <= (duration_ms / 50).max(5000))
                .map(|(_, i)| i)
                .or_else(|| most_audio_idx.map(|(_, i)| i))
        } else {
            most_audio_idx.map(|(_, i)| i)
        };
        if let Some(ci) = chosen_idx {
            let info = all_infos[ci];
            let ti = &*info;
            if !ti.clips.is_null() && ti.clip_count > 0 {
                // Use the clip with the MOST audio streams (menus carry
                // one; features carry all tracks).
                let mut pick = &*ti.clips;
                for k in 1..ti.clip_count {
                    let c = &*ti.clips.add(k as usize);
                    if c.audio_stream_count > pick.audio_stream_count {
                        pick = c;
                    }
                }
                for k in 0..pick.audio_stream_count as usize {
                    let s = &*pick.audio_streams.add(k);
                    audio.push(lang_name(&s.lang));
                }
                for k in 0..pick.pg_stream_count as usize {
                    let s = &*pick.pg_streams.add(k);
                    subs.push(lang_name(&s.lang));
                }
            }
        }
        // Free all allocated title infos. chosen_idx was used for reading
        // only; free it along with every other pointer.
        for info in all_infos {
            bd_free_title_info(info);
        }
        bd_close(bd);
        Ok((audio, subs))
    }
}

/// libbluray BLURAY_TITLE_CHAPTER element size in bytes.
/// libbluray >= 1.5.0 has `const char *chapter_name` at offset 40 (48 bytes total).
/// Older libbluray 1.x (< 1.5.0) omitted chapter_name (40 bytes total).
unsafe fn bluray_chapter_stride(lib: &Library, chapters_ptr: *const c_void, count: usize) -> usize {
    let mut stride = std::mem::size_of::<BdTitleChap>(); // 48 bytes
    if let Ok(sym) = lib
        .get::<Symbol<unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int)>>(b"bd_get_version")
    {
        let mut major: c_int = 0;
        let mut minor: c_int = 0;
        let mut micro: c_int = 0;
        sym(&mut major, &mut minor, &mut micro);
        if major == 1 && minor < 5 {
            stride = 40;
        }
    }
    // Verify against chapter index of chapter 1 if at least 2 chapters exist
    if count >= 2 && !chapters_ptr.is_null() {
        let ptr_u8 = chapters_ptr as *const u8;
        let idx_at_48 = std::ptr::read_unaligned(ptr_u8.add(48) as *const u32);
        let idx_at_40 = std::ptr::read_unaligned(ptr_u8.add(40) as *const u32);
        if idx_at_48 == 1 && idx_at_40 != 1 {
            stride = 48;
        } else if idx_at_40 == 1 && idx_at_48 != 1 {
            stride = 40;
        }
    }
    stride
}

/// Chapter start offsets (ms from title start) and the matched playlist's
/// duration (ms) for the title whose duration matches `duration_ms` — same title
/// selection as `disc_stream_languages`. VLC's own chapter API reports nothing for
/// Blu-ray titles, so the seek bar's chapter ticks come from here.
pub fn disc_chapter_offsets(disc_path: &str, duration_ms: i64) -> Result<(Vec<i64>, i64), String> {
    // 1. Pure-Rust native MPLS parsing (instant, zero external C library dependency).
    let playlists = parse_disc_playlists(disc_path);
    if !playlists.is_empty() {
        let mut best_match: Option<(i64, &NativeMplsInfo)> = None;
        let mut longest: Option<(i64, usize, &NativeMplsInfo)> = None;
        let mut most_distinct: Option<((usize, usize, i64), &NativeMplsInfo)> = None;

        for pl in &playlists {
            let diff = (pl.duration_ms - duration_ms).abs();
            if best_match.as_ref().map(|(b, _)| diff < *b).unwrap_or(true) {
                best_match = Some((diff, pl));
            }
            if longest
                .as_ref()
                .map(|(d, c, _)| {
                    pl.duration_ms > *d || (pl.duration_ms == *d && pl.chapters_ms.len() > *c)
                })
                .unwrap_or(true)
            {
                longest = Some((pl.duration_ms, pl.chapters_ms.len(), pl));
            }
            let mut distinct_set = pl.audio.clone();
            distinct_set.sort();
            distinct_set.dedup();
            let score = (distinct_set.len(), pl.audio.len(), pl.duration_ms);
            if most_distinct
                .as_ref()
                .map(|(m, _)| score > *m)
                .unwrap_or(true)
            {
                most_distinct = Some((score, pl));
            }
        }

        let chosen = if duration_ms > 0 {
            best_match
                .filter(|(diff, _)| *diff <= 30_000 || *diff <= (duration_ms / 50).max(5000))
                .map(|(_, pl)| pl)
                .or_else(|| longest.map(|(_, _, pl)| pl))
        } else {
            most_distinct
                .map(|(_, pl)| pl)
                .or_else(|| longest.map(|(_, _, pl)| pl))
        };

        if let Some(pl) = chosen {
            if !pl.chapters_ms.is_empty() {
                return Ok((pl.chapters_ms.clone(), pl.duration_ms));
            }
        }
    }

    // 2. Fall back to C libbluray if native parsing yielded no chapters.
    let _probe_guard = BD_PROBE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let lib = open_bluray_lib()?;
        let bd_open: Symbol<unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void> =
            lib.get(b"bd_open").map_err(|e| e.to_string())?;
        let bd_get_titles: Symbol<unsafe extern "C" fn(*mut c_void, c_uchar, c_uint) -> c_int> =
            lib.get(b"bd_get_titles").map_err(|e| e.to_string())?;
        let bd_get_title_info: Symbol<
            unsafe extern "C" fn(*mut c_void, c_uint, c_uint) -> *mut BdTitleInfo,
        > = lib.get(b"bd_get_title_info").map_err(|e| e.to_string())?;
        let bd_free_title_info: Symbol<unsafe extern "C" fn(*mut BdTitleInfo)> =
            lib.get(b"bd_free_title_info").map_err(|e| e.to_string())?;
        let bd_close: Symbol<unsafe extern "C" fn(*mut c_void)> =
            lib.get(b"bd_close").map_err(|e| e.to_string())?;

        let cpath = std::ffi::CString::new(disc_path).map_err(|e| e.to_string())?;
        let bd = bd_open(cpath.as_ptr(), std::ptr::null());
        if bd.is_null() {
            return Err("bd_open failed".into());
        }
        let count = bd_get_titles(bd, 0, 999);
        // OWNERSHIP: every non-null pointer from bd_get_title_info must be
        // freed exactly once. Use index-based tracking; free all pointers
        // at the end, after reading from the chosen one.
        let mut all_infos: Vec<*mut BdTitleInfo> = Vec::new();
        let mut best_match_idx: Option<(i64, usize)> = None;
        let mut most_audio_idx: Option<(u8, usize)> = None;
        let mut longest_idx: Option<(i64, usize, usize)> = None; // (dur_ms, chapters, index)
        for i in 0..count {
            let info = bd_get_title_info(bd, i as c_uint, 0);
            if info.is_null() {
                continue;
            }
            let idx = all_infos.len();
            all_infos.push(info);
            let ti = &*info;
            // Playlist duration is 90 kHz ticks → ms.
            let dur_ms = (ti.duration / 90) as i64;
            let diff = (dur_ms - duration_ms).abs();
            if best_match_idx.map(|(b, _)| diff < b).unwrap_or(true) {
                best_match_idx = Some((diff, idx));
            }
            {
                let chapters = if ti.chapters.is_null() {
                    0usize
                } else {
                    ti.chapter_count as usize
                };
                if longest_idx
                    .map(|(d, c, _)| dur_ms > d || (dur_ms == d && chapters > c))
                    .unwrap_or(true)
                {
                    longest_idx = Some((dur_ms, chapters, idx));
                }
            }
            if !ti.clips.is_null() && ti.clip_count > 0 {
                // Same feature-identification scoring as the language
                // probe: distinct audio languages on the best clip.
                let mut best_clip = (0u8, 0usize);
                for k in 0..ti.clip_count {
                    let c = &*ti.clips.add(k as usize);
                    let mut codes: Vec<String> = Vec::new();
                    for j in 0..c.audio_stream_count as usize {
                        let st = &*c.audio_streams.add(j);
                        codes.push(lang_name(&st.lang));
                    }
                    codes.sort();
                    codes.dedup();
                    let distinct = codes.len() as u32;
                    if distinct as u64 > best_clip.0 as u64
                        || (distinct as u64 == best_clip.0 as u64
                            && c.audio_stream_count as usize > best_clip.1)
                    {
                        best_clip = (distinct as u8, c.audio_stream_count as usize);
                    }
                }
                if most_audio_idx
                    .map(|(m, _)| best_clip.0 > m || (best_clip.0 == m && best_clip.1 > 0))
                    .unwrap_or(true)
                {
                    most_audio_idx = Some((best_clip.0, idx));
                }
            }
        }
        let chosen_idx: Option<usize> = if duration_ms > 0 {
            best_match_idx
                .filter(|(diff, _)| *diff <= 30_000 || *diff <= (duration_ms / 50).max(5000))
                .map(|(_, i)| i)
        } else {
            most_audio_idx
                .map(|(_, i)| i)
                .or_else(|| longest_idx.map(|(_, _, i)| i))
        };
        let mut offsets: Vec<i64> = Vec::new();
        let mut matched_dur_ms: i64 = 0;
        if let Some(ci) = chosen_idx {
            let info = all_infos[ci];
            let ti = &*info;
            matched_dur_ms = (ti.duration / 90) as i64;
            if !ti.chapters.is_null() && ti.chapter_count > 0 {
                let stride = bluray_chapter_stride(lib, ti.chapters, ti.chapter_count as usize);
                let base_ptr = ti.chapters as *const u8;
                for k in 0..ti.chapter_count as usize {
                    let chap_ptr = base_ptr.add(k * stride);
                    let start_ticks = std::ptr::read_unaligned(chap_ptr.add(8) as *const u64);
                    // 90 kHz ticks → ms.
                    offsets.push((start_ticks / 90) as i64);
                }
                offsets.sort_unstable();
                offsets.dedup();
            }
        }
        // Free all allocated title infos (read phase complete).
        for info in all_infos {
            bd_free_title_info(info);
        }
        bd_close(bd);
        Ok((offsets, matched_dur_ms))
    }
}

/// Debug variant used by the chap_probe example: prints the matched
/// title's playlist duration vs the chapter spread.
pub fn disc_chapter_offsets_debug(disc_path: &str, duration_ms: i64) -> Result<String, String> {
    let (offsets, matched_dur) = disc_chapter_offsets(disc_path, duration_ms)?;
    let last = offsets.last().copied().unwrap_or(0);
    Ok(format!(
        "matched dur={duration_ms} (playlist dur={matched_dur}) chapters={} first={} last={} spread={:.1}%",
        offsets.len(),
        offsets.first().copied().unwrap_or(0),
        last,
        if matched_dur > 0 {
            (last as f64 / matched_dur as f64) * 100.0
        } else if duration_ms > 0 {
            (last as f64 / duration_ms as f64) * 100.0
        } else {
            0.0
        }
    ))
}

/// Debug dump: every playlist with duration (ms), clip and chapter counts.
pub fn disc_title_dump(disc_path: &str) -> Result<String, String> {
    let _probe_guard = BD_PROBE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let lib = open_bluray_lib()?;
        let bd_open: Symbol<unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void> =
            lib.get(b"bd_open").map_err(|e| e.to_string())?;
        let bd_get_titles: Symbol<unsafe extern "C" fn(*mut c_void, c_uchar, c_uint) -> c_int> =
            lib.get(b"bd_get_titles").map_err(|e| e.to_string())?;
        let bd_get_title_info: Symbol<
            unsafe extern "C" fn(*mut c_void, c_uint, c_uint) -> *mut BdTitleInfo,
        > = lib.get(b"bd_get_title_info").map_err(|e| e.to_string())?;
        let bd_free_title_info: Symbol<unsafe extern "C" fn(*mut BdTitleInfo)> =
            lib.get(b"bd_free_title_info").map_err(|e| e.to_string())?;
        let bd_close: Symbol<unsafe extern "C" fn(*mut c_void)> =
            lib.get(b"bd_close").map_err(|e| e.to_string())?;
        let cpath = std::ffi::CString::new(disc_path).map_err(|e| e.to_string())?;
        let bd = bd_open(cpath.as_ptr(), std::ptr::null());
        if bd.is_null() {
            return Err("bd_open failed".into());
        }
        let count = bd_get_titles(bd, 0, 999);
        let mut out = String::new();
        for i in 0..count {
            let info = bd_get_title_info(bd, i as c_uint, 0);
            if info.is_null() {
                continue;
            }
            let ti = &*info;
            let dur_ms = (ti.duration / 90) as i64;
            out.push_str(&format!(
                "title {} dur_ms={} clips={} chapters={}\n",
                ti.idx, dur_ms, ti.clip_count, ti.chapter_count
            ));
            bd_free_title_info(info);
        }
        bd_close(bd);
        Ok(out)
    }
}

/// Inspect the disc's titles and clips via libbluray to determine whether
/// the disc is an Ultra HD Blu-ray or contains HDR10 / BT.2020 streams.
/// Returns true if any clip has format == 7 (2160p UHD), color_space == 2 (BT.2020),
/// or dynamic_range_type > 0 (HDR10/Dolby Vision/Philips HDR).
pub fn is_disc_uhd_or_hdr(disc_path: &str) -> bool {
    is_disc_uhd_or_hdr_with(disc_path, probe_disc_with_libbluray)
}

/// Decision logic of [`is_disc_uhd_or_hdr`] with the libbluray probe injected so
/// tests can observe whether it ran. Results match rev2 (v0.2.8 build 7557ccc):
/// an `.mpls` UHD flag returns true, anything else runs the full probe. The one
/// exception is a disc whose `.mpls` files provably hold only MPEG-2/AVC/VC-1
/// video at 1080 or lower, which skips the slow `bd_open` title scan. HEVC, any
/// 2160 or unknown format, and any unreadable or unparseable playlist run the
/// full probe.
fn is_disc_uhd_or_hdr_with(disc_path: &str, probe: impl FnOnce(&str) -> bool) -> bool {
    let t_start = std::time::Instant::now();
    let scan = scan_disc_playlists(disc_path);
    let mpls_scan_ms = t_start.elapsed().as_millis();

    if scan.playlists.iter().any(|pl| pl.is_uhd) {
        tracing::info!(
            "[disc-diag] is_disc_uhd_or_hdr: path='{}' playlists={} is_uhd=true (mpls_scan_ms={}ms)",
            disc_path,
            scan.playlists.len(),
            mpls_scan_ms
        );
        return true;
    }

    if scan.proves_legacy_hd_only {
        tracing::info!(
            "[disc-diag] is_disc_uhd_or_hdr: path='{}' every playlist is MPEG-2/AVC/VC-1 at <=1080; skipped bd_open probe (mpls_scan_ms={}ms)",
            disc_path,
            mpls_scan_ms
        );
        return false;
    }

    tracing::info!(
        "[disc-diag] is_disc_uhd_or_hdr: path='{}' playlists={} not proven SD/HD legacy; running bd_open probe (mpls_scan_ms={}ms)",
        disc_path,
        scan.playlists.len(),
        mpls_scan_ms
    );
    probe(disc_path)
}

/// Full detection through libbluray titles and clips: format 7, BT.2020 color
/// space, or any HDR dynamic range type.
fn probe_disc_with_libbluray(disc_path: &str) -> bool {
    let t_start = std::time::Instant::now();
    let t_fallback = std::time::Instant::now();
    let _probe_guard = BD_PROBE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    let is_uhd = unsafe {
        let Ok(lib) = open_bluray_lib() else {
            return false;
        };
        let Ok(bd_open): Result<
            Symbol<unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void>,
            _,
        > = lib.get(b"bd_open") else {
            return false;
        };
        let Ok(bd_get_titles): Result<
            Symbol<unsafe extern "C" fn(*mut c_void, c_uchar, c_uint) -> c_int>,
            _,
        > = lib.get(b"bd_get_titles") else {
            return false;
        };
        let Ok(bd_get_title_info): Result<
            Symbol<unsafe extern "C" fn(*mut c_void, c_uint, c_uint) -> *mut BdTitleInfo>,
            _,
        > = lib.get(b"bd_get_title_info") else {
            return false;
        };
        let Ok(bd_free_title_info): Result<Symbol<unsafe extern "C" fn(*mut BdTitleInfo)>, _> =
            lib.get(b"bd_free_title_info")
        else {
            return false;
        };
        let Ok(bd_close): Result<Symbol<unsafe extern "C" fn(*mut c_void)>, _> =
            lib.get(b"bd_close")
        else {
            return false;
        };

        let Ok(cpath) = std::ffi::CString::new(disc_path) else {
            return false;
        };
        let bd = bd_open(cpath.as_ptr(), std::ptr::null());
        if bd.is_null() {
            return false;
        }
        let count = bd_get_titles(bd, 0, 999);
        let mut is_uhd = false;
        for i in 0..count.min(25) as c_uint {
            let info = bd_get_title_info(bd, i, 0);
            if info.is_null() {
                continue;
            }
            let ti = &*info;
            if !ti.clips.is_null() && ti.clip_count > 0 {
                for k in 0..ti.clip_count as usize {
                    let c = &*ti.clips.add(k);
                    for v in 0..c.video_stream_count as usize {
                        let vs = &*c.video_streams.add(v);
                        if vs.format == 7 || vs.color_space == 2 || vs.dynamic_range_type > 0 {
                            is_uhd = true;
                            break;
                        }
                    }
                    if is_uhd {
                        break;
                    }
                }
            }
            bd_free_title_info(info);
            if is_uhd {
                break;
            }
        }
        bd_close(bd);
        is_uhd
    };

    tracing::info!(
        "[disc-diag] is_disc_uhd_or_hdr: path='{}' fallback_is_uhd={} (bd_open_ms={}ms, total_ms={}ms)",
        disc_path,
        is_uhd,
        t_fallback.elapsed().as_millis(),
        t_start.elapsed().as_millis()
    );
    is_uhd
}

/// Resolve a Blu-ray disc root directory from either `<disc_root>` or
/// `<disc_root>/BDMV` (or a file inside `BDMV/`). Returns `None` if no
/// `BDMV` directory can be located.
fn resolve_bdmv_dir(disc_path: &str) -> Option<PathBuf> {
    let p = Path::new(disc_path);
    if p.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("BDMV"))
        && p.is_dir()
    {
        return Some(p.to_path_buf());
    }
    let child_bdmv = p.join("BDMV");
    if child_bdmv.is_dir() {
        return Some(child_bdmv);
    }
    let child_lower = p.join("bdmv");
    if child_lower.is_dir() {
        return Some(child_lower);
    }
    for anc in p.ancestors().skip(1) {
        if anc
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("BDMV"))
            && anc.is_dir()
        {
            return Some(anc.to_path_buf());
        }
    }
    None
}

/// Inspect `BDMV/index.bdmv` in pure Rust to determine whether the Blu-ray disc
/// actually defines an authored Top Menu (`disc_info.top_menu_supported` in
/// `libbluray/src/libbluray/bluray.c:1149-1155`).
///
/// VLC's `blurayInitTitles` (`modules/access/bluray.c:2124-2126`) unconditionally
/// creates `title[0]` named `"Top Menu"` with `INPUT_TITLE_MENU` whenever
/// `--bluray-menu` is active, even when `index.bdmv` marks Top Menu absent
/// (`object_type == HDMV` and `id_ref == 0xFFFF`). Reading `index.bdmv` directly
/// allows the engine and startup watcher to distinguish Top-Menu-less / popup-only
/// Blu-rays from discs with a real Top Menu without depending on custom libVLC exports.
///
/// Returns:
/// - `Some(true)` if `BDMV/index.bdmv` declares a supported HDMV or BD-J Top Menu;
/// - `Some(false)` if `BDMV/index.bdmv` exists and declares no usable Top Menu;
/// - `None` if `disc_path` is not a Blu-ray folder (e.g. DVD `VIDEO_TS`, ISO, or plain file)
///   or `index.bdmv` cannot be parsed.
pub fn is_disc_top_menu_supported(disc_path: &str) -> Option<bool> {
    let bdmv_dir = resolve_bdmv_dir(disc_path)?;
    let index_path = ["index.bdmv", "INDEX.BDMV"]
        .into_iter()
        .map(|name| bdmv_dir.join(name))
        .find(|cand| cand.is_file())?;
    let bytes = std::fs::read(&index_path).ok()?;
    parse_index_bdmv_top_menu_supported(&bytes, Some(&bdmv_dir))
}

/// Whether the MPLS playlist `playlist_id` under `disc_path` declares an
/// Interactive Graphics stream in any PlayItem's STN table. Feature playlists
/// carry an IG stream only when the disc authored a pop-up menu for them, so
/// this is the per-playlist signal for "the Pop-up Menu button does something".
///
/// Returns `None` when the playlist cannot be located or parsed.
pub fn playlist_has_ig_stream(disc_path: &str, playlist_id: i32) -> Option<bool> {
    if playlist_id < 0 {
        return None;
    }
    let bdmv_dir = resolve_bdmv_dir(disc_path)?;
    let name = format!("{playlist_id:05}.mpls");
    let bytes = ["PLAYLIST", "playlist"]
        .into_iter()
        .flat_map(|dir| {
            [name.clone(), name.to_ascii_uppercase()].map(|n| bdmv_dir.join(dir).join(n))
        })
        .find(|p| p.is_file())
        .and_then(|p| std::fs::read(p).ok())?;
    mpls_has_ig_stream(&bytes)
}

fn mpls_has_ig_stream(d: &[u8]) -> Option<bool> {
    if d.len() < 40
        || !(d.starts_with(b"MPLS")
            || d.starts_with(b"1000")
            || d.starts_with(b"2000")
            || d.starts_with(b"3000"))
    {
        return None;
    }
    let pl_start = u32::from_be_bytes([d[8], d[9], d[10], d[11]]) as usize;
    let p = pl_start.checked_add(6)?;
    if p + 4 > d.len() {
        return None;
    }
    let nitems = u16::from_be_bytes([d[p], d[p + 1]]) as usize;
    let mut pos = p + 4;
    let mut parsed_any = false;
    for _ in 0..nitems {
        if pos + 2 > d.len() {
            break;
        }
        let item_len = u16::from_be_bytes([d[pos], d[pos + 1]]) as usize;
        if pos + 2 + item_len > d.len() {
            break;
        }
        let item = &d[pos + 2..pos + 2 + item_len];
        pos += 2 + item_len;
        if item.len() < 34 {
            continue;
        }
        let stn_len = u16::from_be_bytes([item[32], item[33]]) as usize;
        if 34 + stn_len > item.len() || stn_len < 14 {
            continue;
        }
        parsed_any = true;
        // STN: length(2, stripped above) reserved(2) video audio pg ig ...
        if item[34 + 5] > 0 {
            return Some(true);
        }
    }
    parsed_any.then_some(false)
}

fn parse_index_bdmv_top_menu_supported(bytes: &[u8], bdmv_dir: Option<&Path>) -> Option<bool> {
    // Header (index_parse.c:_parse_header):
    //   0..4:  "INDX"
    //   4..8:  version ("0100", "0200", "0300", ...)
    //   8..12: index_start (u32 BE)
    //  12..16: extension_data_start (u32 BE)
    if bytes.len() < 16 || &bytes[0..4] != b"INDX" {
        return None;
    }
    let index_start = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    // Index section (index_parse.c:_parse_index):
    //   +0..+4:   index_len (u32 BE)
    //   +4..+16:  first_play (12 bytes)
    //  +16..+28:  top_menu (12 bytes)
    if index_start.checked_add(28)? > bytes.len() {
        return None;
    }
    let index_len = u32::from_be_bytes([
        bytes[index_start],
        bytes[index_start + 1],
        bytes[index_start + 2],
        bytes[index_start + 3],
    ]) as usize;
    if index_len < 24 || index_start.checked_add(4)?.checked_add(index_len)? > bytes.len() {
        return None;
    }

    let top_menu = &bytes[index_start + 16..index_start + 28];
    let object_type = top_menu[0] >> 6;
    match object_type {
        // indx_object_type_hdmv (1): top_menu[6..8] is u16 id_ref; 0xFFFF = not present.
        1 => {
            let id_ref = u16::from_be_bytes([top_menu[6], top_menu[7]]);
            Some(id_ref != 0xFFFF)
        }
        // indx_object_type_bdj (2): top_menu[6..11] is 5-char ASCII BDJO name.
        2 => {
            let name_bytes = &top_menu[6..11];
            if name_bytes.iter().all(|&b| b == 0)
                || name_bytes.eq_ignore_ascii_case(b"FFFFF")
                || !name_bytes.iter().all(|b| b.is_ascii_alphanumeric())
            {
                return Some(false);
            }
            if let Some(bdmv) = bdmv_dir {
                let name = std::str::from_utf8(name_bytes).ok()?;
                let bdjo_dirs = ["BDJO", "bdjo"];
                let has_bdjo = bdjo_dirs.iter().any(|d| {
                    let dir = bdmv.join(d);
                    dir.join(format!("{name}.bdjo")).is_file()
                        || dir.join(format!("{name}.BDJO")).is_file()
                });
                return Some(has_bdjo);
            }
            Some(true)
        }
        _ => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_ig_mpls(num_ig_per_item: &[u8]) -> Vec<u8> {
        let mut items = Vec::new();
        for ig in num_ig_per_item {
            let mut item = vec![0u8; 34 + 14];
            item[32..34].copy_from_slice(&14u16.to_be_bytes());
            item[34 + 2] = 1; // one video entry is declared but absent; the ig byte is what matters
            item[34 + 5] = *ig;
            items.extend_from_slice(&(item.len() as u16).to_be_bytes());
            items.extend_from_slice(&item);
        }
        let mut d = vec![0u8; 40];
        d[0..8].copy_from_slice(b"MPLS0200");
        d[8..12].copy_from_slice(&40u32.to_be_bytes());
        let mut pl = vec![0u8; 6];
        pl.extend_from_slice(&(num_ig_per_item.len() as u16).to_be_bytes());
        pl.extend_from_slice(&[0, 0]);
        d.extend_from_slice(&pl);
        d.extend_from_slice(&items);
        d
    }

    #[test]
    fn mpls_ig_stream_detection() {
        assert_eq!(mpls_has_ig_stream(&synthetic_ig_mpls(&[0])), Some(false));
        assert_eq!(mpls_has_ig_stream(&synthetic_ig_mpls(&[0, 1])), Some(true));
        assert_eq!(mpls_has_ig_stream(&synthetic_ig_mpls(&[2])), Some(true));
        assert_eq!(mpls_has_ig_stream(b"not a playlist"), None);
        assert_eq!(mpls_has_ig_stream(&synthetic_ig_mpls(&[])), None);
    }

    #[test]
    fn playlist_ig_stream_reads_playlist_file() {
        let dir = std::env::temp_dir().join(format!("nebulae-mpls-{}", std::process::id()));
        let pl = dir.join("BDMV").join("PLAYLIST");
        std::fs::create_dir_all(&pl).unwrap();
        std::fs::write(pl.join("00002.mpls"), synthetic_ig_mpls(&[0])).unwrap();
        std::fs::write(pl.join("00003.mpls"), synthetic_ig_mpls(&[1])).unwrap();
        let disc = dir.to_str().unwrap();
        assert_eq!(playlist_has_ig_stream(disc, 2), Some(false));
        assert_eq!(playlist_has_ig_stream(disc, 3), Some(true));
        assert_eq!(playlist_has_ig_stream(disc, 9), None);
        assert_eq!(playlist_has_ig_stream(disc, -1), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_bluray_91_days_metadata_probe() {
        let disc = "/Volumes/300TB/Blu-ray/91 DAYS US/91 DAYS D1";
        if !std::path::Path::new(disc).exists() {
            println!("Disc not mounted, skipping");
            return;
        }

        for i in 0..5 {
            let (audio, subs) =
                disc_stream_languages(disc, 1454000).expect("stream languages probe");
            assert!(!audio.is_empty(), "Audio tracks must be discovered");

            let (chapters, dur) =
                disc_chapter_offsets(disc, 1454000).expect("chapter offsets probe");
            assert!(!chapters.is_empty(), "Chapters must be discovered");
            assert!(
                chapters.len() >= 5,
                "Episode must have at least 5 chapters, found {}",
                chapters.len()
            );
            let last = chapters.last().copied().unwrap_or(0);
            assert!(
                last > 1_400_000,
                "Last chapter must start near episode end, found {last} ms for {dur} ms"
            );
            println!(
                "Iteration {i}: audio={audio:?} subs={subs:?} chapters={} dur={dur} last_chap={last}",
                chapters.len()
            );
        }
    }

    /// One-play-item MPLS with an English audio track so the playlist is kept.
    fn probe_mpls(header: &[u8; 8], video_attr: &[u8]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(header);
        data.extend_from_slice(&40u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&[0u8; 24]);
        data.extend_from_slice(&[0u8; 4]);
        data.extend_from_slice(&[0u8; 2]);
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());

        let mut item = Vec::new();
        item.extend_from_slice(b"00001M2TS");
        item.extend_from_slice(&[0u8; 3]);
        item.extend_from_slice(&0u32.to_be_bytes());
        item.extend_from_slice(&(45000u32 * 100).to_be_bytes());
        item.extend_from_slice(&[0u8; 12]);

        let mut stn = Vec::new();
        stn.extend_from_slice(&[0u8; 2]);
        stn.push(1);
        stn.push(1);
        stn.push(0);
        stn.extend_from_slice(&[0u8; 9]);
        stn.push(1);
        stn.push(0);
        stn.push(video_attr.len() as u8);
        stn.extend_from_slice(video_attr);
        stn.push(1);
        stn.push(0);
        stn.push(5);
        stn.extend_from_slice(&[0x81, 0x31, b'e', b'n', b'g']);

        item.extend_from_slice(&(stn.len() as u16).to_be_bytes());
        item.extend_from_slice(&stn);
        data.extend_from_slice(&(item.len() as u16).to_be_bytes());
        data.extend_from_slice(&item);
        data
    }

    fn probe_disc(name: &str, playlists: &[Vec<u8>]) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "nebulae_probe_{}_{}_{}",
            name,
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace("::", "_")
        ));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("BDMV").join("PLAYLIST");
        std::fs::create_dir_all(&dir).unwrap();
        for (i, pl) in playlists.iter().enumerate() {
            std::fs::write(dir.join(format!("{:05}.mpls", i)), pl).unwrap();
        }
        root
    }

    /// rev2 (build 7557ccc): any `.mpls` UHD flag is true, otherwise always probe.
    fn rev2_result(disc: &str, probe: impl FnOnce(&str) -> bool) -> bool {
        if parse_disc_playlists(disc).iter().any(|pl| pl.is_uhd) {
            return true;
        }
        probe(disc)
    }

    /// Returns (result, probe_ran) for the current implementation.
    fn run_probe(disc: &str, probe_value: bool) -> (bool, bool) {
        let ran = std::cell::Cell::new(false);
        let result = is_disc_uhd_or_hdr_with(disc, |_| {
            ran.set(true);
            probe_value
        });
        (result, ran.get())
    }

    const AVC_1080P: [u8; 2] = [0x1b, 0x61];
    const AVC_1080I: [u8; 2] = [0x1b, 0x41];
    const MPEG2_480I: [u8; 2] = [0x02, 0x11];
    const VC1_720P: [u8; 2] = [0xea, 0x51];
    const HEVC_2160P: [u8; 2] = [0x24, 0x81];
    const HEVC_1080P: [u8; 2] = [0x24, 0x61];

    #[test]
    fn probe_skips_fallback_for_1080p_avc_disc() {
        let disc = probe_disc("avc1080", &[probe_mpls(b"MPLS0200", &AVC_1080P)]);
        let d = disc.to_str().unwrap();
        assert_eq!(run_probe(d, false), (false, false), "probe must be skipped");
        assert_eq!(run_probe(d, false).0, rev2_result(d, |_| false));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_skips_fallback_for_every_legacy_codec_at_or_below_1080() {
        for (name, attr) in [
            ("avc1080i", AVC_1080I),
            ("mpeg2", MPEG2_480I),
            ("vc1", VC1_720P),
        ] {
            let disc = probe_disc(name, &[probe_mpls(b"MPLS0200", &attr)]);
            let d = disc.to_str().unwrap();
            assert_eq!(run_probe(d, false), (false, false), "{name} must skip");
            let _ = std::fs::remove_dir_all(&disc);
        }
    }

    #[test]
    fn probe_hevc_2160_disc_with_uhd_header_is_uhd_as_in_rev2() {
        let disc = probe_disc("hevc2160hdr", &[probe_mpls(b"MPLS0300", &HEVC_2160P)]);
        let d = disc.to_str().unwrap();
        assert_eq!(run_probe(d, false), (true, false));
        assert_eq!(run_probe(d, false).0, rev2_result(d, |_| false));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_runs_fallback_for_hevc_2160_disc_without_uhd_header() {
        let disc = probe_disc("hevc2160", &[probe_mpls(b"MPLS0200", &HEVC_2160P)]);
        let d = disc.to_str().unwrap();
        assert_eq!(run_probe(d, true), (true, true));
        assert_eq!(run_probe(d, false), (false, true));
        assert_eq!(run_probe(d, true).0, rev2_result(d, |_| true));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_runs_fallback_for_2160_format_in_legacy_header() {
        // Format nibble 8 (2160p per libbluray) with an AVC coding type and a
        // non-UHD header: .mpls does not flag it, so the full probe decides.
        let disc = probe_disc("fmt8", &[probe_mpls(b"MPLS0200", &[0x1b, 0x81])]);
        let d = disc.to_str().unwrap();
        assert_eq!(run_probe(d, true), (true, true));
        assert_eq!(run_probe(d, false), (false, true));
        assert_eq!(run_probe(d, true).0, rev2_result(d, |_| true));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_runs_fallback_for_1080p_hevc_hdr_disc() {
        let disc = probe_disc("hevc1080", &[probe_mpls(b"MPLS0200", &HEVC_1080P)]);
        let d = disc.to_str().unwrap();
        // HDR is only visible to the libbluray probe; its answer must be returned.
        assert_eq!(run_probe(d, true), (true, true));
        assert_eq!(run_probe(d, false), (false, true));
        assert_eq!(run_probe(d, true).0, rev2_result(d, |_| true));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_runs_fallback_for_unparseable_or_unknown_playlists() {
        let good = probe_mpls(b"MPLS0200", &AVC_1080P);
        let mut truncated = good.clone();
        truncated.truncate(60);
        let cases: Vec<(&str, Vec<Vec<u8>>)> = vec![
            (
                "garbage",
                vec![
                    good.clone(),
                    b"not a playlist at all, but long enough to pass the size gate".to_vec(),
                ],
            ),
            ("truncated", vec![good.clone(), truncated]),
            (
                "unknown_coding",
                vec![probe_mpls(b"MPLS0200", &[0x77, 0x61])],
            ),
            (
                "unknown_format",
                vec![probe_mpls(b"MPLS0200", &[0x1b, 0x01 & 0x0f])],
            ),
            ("empty", vec![]),
        ];
        for (name, playlists) in cases {
            let disc = probe_disc(name, &playlists);
            let d = disc.to_str().unwrap();
            assert_eq!(
                run_probe(d, true),
                (true, true),
                "{name} must run the probe"
            );
            assert_eq!(run_probe(d, true).0, rev2_result(d, |_| true), "{name}");
            let _ = std::fs::remove_dir_all(&disc);
        }
    }

    #[test]
    fn probe_one_uhd_playlist_among_avc_playlists_stays_uhd() {
        let disc = probe_disc(
            "mixed",
            &[
                probe_mpls(b"MPLS0200", &AVC_1080P),
                probe_mpls(b"MPLS0200", &[0x1b, 0x71]),
            ],
        );
        let d = disc.to_str().unwrap();
        assert_eq!(run_probe(d, false), (true, false));
        assert_eq!(run_probe(d, false).0, rev2_result(d, |_| false));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn probe_skip_requires_every_playlist_including_those_without_audio() {
        // A HEVC playlist with no audio or subs is dropped from the player list
        // but must still stop the skip.
        let mut hevc_silent = probe_mpls(b"MPLS0200", &HEVC_1080P);
        // Turn the audio count in the STN table to zero by blanking the audio entry.
        let pos = hevc_silent.len() - 8; // entry len, 0, alen, 5 bytes of attr
        hevc_silent.truncate(pos);
        let item_len_pos = 40 + 4 + 2 + 2 + 2;
        let old_item_len =
            u16::from_be_bytes([hevc_silent[item_len_pos], hevc_silent[item_len_pos + 1]]);
        let new_item_len = old_item_len - 8;
        hevc_silent[item_len_pos..item_len_pos + 2].copy_from_slice(&new_item_len.to_be_bytes());
        let stn_len_pos = item_len_pos + 2 + 32;
        let old_stn = u16::from_be_bytes([hevc_silent[stn_len_pos], hevc_silent[stn_len_pos + 1]]);
        hevc_silent[stn_len_pos..stn_len_pos + 2].copy_from_slice(&(old_stn - 8).to_be_bytes());
        hevc_silent[stn_len_pos + 2 + 3] = 0; // audio count
        let disc = probe_disc(
            "silent_hevc",
            &[probe_mpls(b"MPLS0200", &AVC_1080P), hevc_silent],
        );
        let d = disc.to_str().unwrap();
        assert_eq!(
            parse_disc_playlists(d).len(),
            1,
            "silent playlist is not listed"
        );
        assert_eq!(run_probe(d, true), (true, true));
        let _ = std::fs::remove_dir_all(&disc);
    }

    #[test]
    fn test_lang_name_str() {
        assert_eq!(lang_name_str("eng"), "English");
        assert_eq!(lang_name_str("jpn"), "Japanese");
        assert_eq!(lang_name_str("fre"), "French");
        assert_eq!(lang_name_str("ger"), "German");
        assert_eq!(lang_name_str("spa"), "Spanish");
        assert_eq!(lang_name_str("und"), "Unknown");
    }

    #[test]
    fn test_native_mpls_synthetic() {
        let mut data = Vec::new();
        data.extend_from_slice(b"MPLS0200");
        let pl_start: u32 = 40;
        let mk_start: u32 = 0;
        data.extend_from_slice(&pl_start.to_be_bytes());
        data.extend_from_slice(&mk_start.to_be_bytes());
        data.extend_from_slice(&[0u8; 24]); // pad to 40 bytes

        // Playlist section:
        data.extend_from_slice(&[0u8; 4]); // length
        data.extend_from_slice(&[0u8; 2]); // reserved
        data.extend_from_slice(&1u16.to_be_bytes()); // nitems = 1
        data.extend_from_slice(&0u16.to_be_bytes()); // nsubpaths = 0

        // PlayItem:
        let mut item = Vec::new();
        item.extend_from_slice(b"00001M2TS"); // 0..9
        item.extend_from_slice(&[0u8; 3]); // 9..12
        item.extend_from_slice(&0u32.to_be_bytes()); // in_time = 0
        item.extend_from_slice(&(45000u32 * 100).to_be_bytes()); // out_time = 100s
        item.extend_from_slice(&[0u8; 12]); // 20..32

        // STN table:
        let mut stn = Vec::new();
        stn.extend_from_slice(&[0u8; 2]); // reserved
        stn.push(1); // video count
        stn.push(2); // audio count
        stn.push(1); // pg count
        stn.extend_from_slice(&[0u8; 9]); // padding to 14 bytes

        // Video stream
        stn.push(1);
        stn.push(0); // elen=1
        stn.push(2);
        stn.extend_from_slice(&[0x1b, 0x71]); // alen=2, format 7 = UHD

        // Audio stream 1 (eng)
        stn.push(1);
        stn.push(0); // elen=1
        stn.push(5);
        stn.extend_from_slice(&[0x81, 0x31, b'e', b'n', b'g']); // alen=5

        // Audio stream 2 (jpn)
        stn.push(1);
        stn.push(0); // elen=1
        stn.push(5);
        stn.extend_from_slice(&[0x81, 0x31, b'j', b'p', b'n']); // alen=5

        // PG stream 1 (eng)
        stn.push(1);
        stn.push(0); // elen=1
        stn.push(4);
        stn.extend_from_slice(&[0x90, b'e', b'n', b'g']); // alen=4

        item.extend_from_slice(&(stn.len() as u16).to_be_bytes());
        item.extend_from_slice(&stn);

        data.extend_from_slice(&(item.len() as u16).to_be_bytes());
        data.extend_from_slice(&item);

        let temp_dir = std::env::temp_dir().join("test_mpls_synth");
        let _ = std::fs::create_dir_all(&temp_dir);
        let mpls_path = temp_dir.join("00001.mpls");
        std::fs::write(&mpls_path, &data).unwrap();

        let parsed = parse_mpls_file(&mpls_path).expect("parse synthetic mpls");
        assert_eq!(parsed.duration_ms, 100_000);
        assert_eq!(parsed.audio, vec!["English", "Japanese"]);
        assert_eq!(parsed.subs, vec!["English"]);
        assert!(parsed.is_uhd, "format 7 must mark is_uhd=true");

        let _ = std::fs::remove_file(&mpls_path);
    }

    fn synthetic_mpls(clips: &[&str]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(b"MPLS0300");
        data.extend_from_slice(&40u32.to_be_bytes());
        data.extend_from_slice(&0u32.to_be_bytes());
        data.extend_from_slice(&[0u8; 24]);
        data.extend_from_slice(&[0u8; 6]);
        data.extend_from_slice(&(clips.len() as u16).to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        for c in clips {
            let mut item = Vec::new();
            item.extend_from_slice(c.as_bytes());
            item.extend_from_slice(b"M2TS");
            item.extend_from_slice(&[0u8; 20]);
            data.extend_from_slice(&(item.len() as u16).to_be_bytes());
            data.extend_from_slice(&item);
        }
        data
    }

    #[test]
    fn missing_playlist_clips_reports_only_absent_streams() {
        let root =
            std::env::temp_dir().join(format!("nebulae_missing_clips_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("BDMV/PLAYLIST")).unwrap();
        std::fs::create_dir_all(root.join("BDMV/STREAM")).unwrap();
        std::fs::write(
            root.join("BDMV/PLAYLIST/00004.mpls"),
            synthetic_mpls(&["00004", "00005", "00010"]),
        )
        .unwrap();
        std::fs::write(
            root.join("BDMV/PLAYLIST/00001.mpls"),
            synthetic_mpls(&["00001"]),
        )
        .unwrap();
        for f in ["00001.M2TS", "00004.m2ts", "00010.m2ts"] {
            std::fs::write(root.join("BDMV/STREAM").join(f), b"x").unwrap();
        }
        let missing = missing_playlist_clips(root.to_str().unwrap());
        assert_eq!(missing, vec!["00005.m2ts".to_string()]);

        std::fs::write(root.join("BDMV/STREAM/00005.m2ts"), b"x").unwrap();
        assert!(missing_playlist_clips(root.to_str().unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_native_mpls_chapters_with_pts_offset() {
        let mut data = Vec::new();
        data.extend_from_slice(b"MPLS0200");
        let pl_start: u32 = 40;
        let mk_start: u32 = 120;
        data.extend_from_slice(&pl_start.to_be_bytes());
        data.extend_from_slice(&mk_start.to_be_bytes());
        data.extend_from_slice(&[0u8; 24]); // pad to 40 bytes

        // Playlist section:
        data.extend_from_slice(&[0u8; 4]); // length
        data.extend_from_slice(&[0u8; 2]); // reserved
        data.extend_from_slice(&1u16.to_be_bytes()); // nitems = 1
        data.extend_from_slice(&0u16.to_be_bytes()); // nsubpaths = 0

        // PlayItem with non-zero tin (PTS starts at 1000s = 45,000,000 ticks)
        let tin = 45_000u32 * 1000;
        let tout = 45_000u32 * 2000; // duration 1000s
        let mut item = Vec::new();
        item.extend_from_slice(b"00001M2TS"); // 0..9
        item.extend_from_slice(&[0u8; 3]); // 9..12
        item.extend_from_slice(&tin.to_be_bytes()); // in_time = 1000s
        item.extend_from_slice(&tout.to_be_bytes()); // out_time = 2000s
        item.extend_from_slice(&[0u8; 12]); // 20..32
        data.extend_from_slice(&(item.len() as u16).to_be_bytes());
        data.extend_from_slice(&item);

        // Pad to mk_start (120)
        while data.len() < 120 {
            data.push(0);
        }

        // Marks section:
        data.extend_from_slice(&[0u8; 4]); // length
        data.extend_from_slice(&2u16.to_be_bytes()); // nmarks = 2

        // Mark 1: pi_ref=0, ts=tin (should map to 0ms offset)
        data.push(0); // reserved
        data.push(1); // mark_type = entry mark
        data.extend_from_slice(&0u16.to_be_bytes()); // pi_ref = 0
        data.extend_from_slice(&tin.to_be_bytes()); // ts = tin
        data.extend_from_slice(&[0u8; 6]); // reserved

        // Mark 2: pi_ref=0, ts=tin + 120s (should map to 120,000ms offset)
        let ts2 = tin + 45_000 * 120;
        data.push(0); // reserved
        data.push(1); // mark_type = entry mark
        data.extend_from_slice(&0u16.to_be_bytes()); // pi_ref = 0
        data.extend_from_slice(&ts2.to_be_bytes()); // ts = tin + 120s
        data.extend_from_slice(&[0u8; 6]); // reserved

        let temp_dir = std::env::temp_dir().join("test_mpls_ch_pts");
        let _ = std::fs::create_dir_all(&temp_dir);
        let mpls_path = temp_dir.join("00002.mpls");
        std::fs::write(&mpls_path, &data).unwrap();

        let parsed = parse_mpls_file(&mpls_path).expect("parse synthetic mpls");
        assert_eq!(parsed.duration_ms, 1_000_000);
        assert_eq!(parsed.chapters_ms, vec![0, 120_000]);

        let _ = std::fs::remove_file(&mpls_path);
    }

    fn build_synthetic_index_bdmv(top_menu_obj: [u8; 12]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"INDX0200");
        let index_start: u32 = 78;
        bytes.extend_from_slice(&index_start.to_be_bytes());
        bytes.extend_from_slice(&0u32.to_be_bytes()); // extension_data_start
        while bytes.len() < index_start as usize {
            bytes.push(0);
        }
        // index_len = 26 (12 first_play + 12 top_menu + 2 num_titles=0)
        bytes.extend_from_slice(&26u32.to_be_bytes());
        // first_play: HDMV (1 << 6), id_ref = 0x0000
        let mut first_play = [0u8; 12];
        first_play[0] = 1 << 6;
        bytes.extend_from_slice(&first_play);
        // top_menu
        bytes.extend_from_slice(&top_menu_obj);
        // num_titles = 0
        bytes.extend_from_slice(&0u16.to_be_bytes());
        bytes
    }

    #[test]
    fn index_bdmv_distinguishes_authored_and_absent_top_menu() {
        let root = std::env::temp_dir().join(format!("nebulae_index_bdmv_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("BDMV/BDJO")).unwrap();

        // 1. HDMV Top Menu absent (id_ref = 0xFFFF): popup-only / menuless Blu-ray.
        let mut absent = [0u8; 12];
        absent[0] = 1 << 6;
        absent[6] = 0xFF;
        absent[7] = 0xFF;
        std::fs::write(
            root.join("BDMV/index.bdmv"),
            build_synthetic_index_bdmv(absent),
        )
        .unwrap();
        assert_eq!(
            is_disc_top_menu_supported(root.to_str().unwrap()),
            Some(false)
        );
        // Also works when caller passes .../BDMV directly (multi-disc play_target).
        assert_eq!(
            is_disc_top_menu_supported(root.join("BDMV").to_str().unwrap()),
            Some(false)
        );

        // 2. HDMV Top Menu present (id_ref = 0x0001).
        let mut hdmv_ok = [0u8; 12];
        hdmv_ok[0] = 1 << 6;
        hdmv_ok[4] = 1 << 6; // interactive
        hdmv_ok[6] = 0x00;
        hdmv_ok[7] = 0x01;
        std::fs::write(
            root.join("BDMV/index.bdmv"),
            build_synthetic_index_bdmv(hdmv_ok),
        )
        .unwrap();
        assert_eq!(
            is_disc_top_menu_supported(root.to_str().unwrap()),
            Some(true)
        );

        // 3. BD-J Top Menu: requires matching .bdjo file on disk.
        let mut bdj = [0u8; 12];
        bdj[0] = 2 << 6;
        bdj[4] = 3 << 6;
        bdj[6..11].copy_from_slice(b"00000");
        std::fs::write(
            root.join("BDMV/index.bdmv"),
            build_synthetic_index_bdmv(bdj),
        )
        .unwrap();
        assert_eq!(
            is_disc_top_menu_supported(root.to_str().unwrap()),
            Some(false)
        );
        std::fs::write(root.join("BDMV/BDJO/00000.bdjo"), b"BDJO0200").unwrap();
        assert_eq!(
            is_disc_top_menu_supported(root.to_str().unwrap()),
            Some(true)
        );

        // 4. Non-Blu-ray directory returns None (DVD / plain file untouched).
        let dvd_dir = root.join("VIDEO_TS");
        std::fs::create_dir_all(&dvd_dir).unwrap();
        assert_eq!(is_disc_top_menu_supported(dvd_dir.to_str().unwrap()), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
