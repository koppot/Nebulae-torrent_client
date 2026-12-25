//! Runtime loader for the system libVLC and a minimal VLC 3.x FFI.
//!
//! Only the handful of symbols playback needs are bound. Everything is
//! dynamically resolved from the user's own VLC installation, so the exact
//! dylib path differs per platform.

use libloading::{Library, Symbol};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};

/// The loaded libVLC and the symbols we use.
pub struct VlcLib {
    // The Library must outlive the symbols resolved from it; it is never
    // read directly, only held open.
    #[allow(dead_code)]
    lib: Library,
    // libvlc.dylib/.so/.dll references libvlccore via @rpath (macOS) or a
    // bare soname; loading it out of VLC.app fails unless libvlccore is
    // preloaded by absolute path FIRST. These handles must also outlive
    // `lib`.
    #[allow(dead_code)]
    deps: Vec<Library>,
    pub libvlc_new: unsafe extern "C" fn(c_int, *const *const c_char) -> *mut c_void,
    pub libvlc_release: unsafe extern "C" fn(*mut c_void),
    pub libvlc_errmsg: unsafe extern "C" fn() -> *const c_char,
    pub libvlc_get_version: unsafe extern "C" fn() -> *const c_char,
    pub libvlc_media_new_path: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    // MRL-based media (bluray://, dvd://) — folder-based disc images.
    pub libvlc_media_new_location: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    pub libvlc_media_add_option: unsafe extern "C" fn(*mut c_void, *const c_char),
    pub libvlc_media_release: unsafe extern "C" fn(*mut c_void),
    // libvlccore internal, exported by the bundled dylib: sets a variable on
    // a VLC object directly. Needed because libvlc_media_player_set_nsobject()
    // resets "vout" (and "avcodec-hw", "window") to empty strings on the
    // media player object (upstream 3.0.x lib/media_player.c), which shadows
    // any --vout passed to libvlc_new for every vout under that player.
    pub var_set_checked: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, usize) -> c_int,
    pub libvlc_media_player_new_from_media: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    pub libvlc_media_player_release: unsafe extern "C" fn(*mut c_void),
    pub libvlc_media_player_set_nsobject: unsafe extern "C" fn(*mut c_void, *mut c_void),
    pub libvlc_media_player_set_hwnd: unsafe extern "C" fn(*mut c_void, *mut c_void),
    pub libvlc_media_player_set_xwindow: unsafe extern "C" fn(*mut c_void, u32),
    pub libvlc_media_player_play: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_stop: unsafe extern "C" fn(*mut c_void),
    pub libvlc_media_player_pause: unsafe extern "C" fn(*mut c_void),
    // Idempotent pause (1) / resume (0). `libvlc_media_player_pause` only
    // toggles, which a background helper cannot use without racing the viewer.
    pub libvlc_media_player_set_pause: Option<unsafe extern "C" fn(*mut c_void, c_int)>,
    pub libvlc_media_player_is_playing: unsafe extern "C" fn(*mut c_void) -> c_int,
    /// libvlc_state_t: 6 = Ended, 7 = Error.
    pub libvlc_media_player_get_state: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_get_time: unsafe extern "C" fn(*mut c_void) -> i64,
    pub libvlc_media_player_set_time: unsafe extern "C" fn(*mut c_void, i64),
    pub libvlc_media_player_set_position: unsafe extern "C" fn(*mut c_void, f32),
    /// Playback position as a fraction (0.0–1.0) of the current item. Used by
    /// the poll timing fallback to derive a plausible time on discs whose
    /// dvdnav time reports jump or go negative. Optional: kept Option so an
    /// unexpectedly old runtime still loads.
    pub libvlc_media_player_get_position: Option<unsafe extern "C" fn(*mut c_void) -> f32>,
    pub libvlc_media_player_get_length: unsafe extern "C" fn(*mut c_void) -> i64,
    // DVD/Blu-ray navigation: titles map to disc features, title 0 is the
    // menu domain on DVD (dvdnav); chapters are per-title.
    pub libvlc_media_player_get_title_count: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_get_title: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_set_title: unsafe extern "C" fn(*mut c_void, c_int),
    pub libvlc_media_player_get_chapter_count: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_get_chapter: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_media_player_set_chapter: unsafe extern "C" fn(*mut c_void, c_int),
    pub libvlc_audio_set_volume: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub libvlc_video_set_deinterlace: unsafe extern "C" fn(*mut c_void, *const c_char),
    // DVD/BD menu interaction. Mouse events do NOT reach dvdnav when the
    // vout is embedded into an external NSView (verified empirically: 10
    // synthesized clicks over 35 s never activated a menu button, while
    // libvlc_media_player_navigate(activate) switched title 0 -> 1 on the
    // first call). This API is therefore the ONLY reliable menu input path.
    pub libvlc_media_player_navigate: unsafe extern "C" fn(*mut c_void, c_int),
    pub libvlc_media_player_navigate_menu: Option<unsafe extern "C" fn(*mut c_void)>,
    // Returns the active Blu-ray MPLS playlist number (0–99999) as reported by
    // BD_EVENT_PLAYLIST, or -1 when no playlist is active or when the media is
    // not a Blu-ray disc. Present only in custom-patched libvlc builds
    // (patches/vlc-3.0.23/bluray-playlist-id.patch).
    pub libvlc_media_player_get_bluray_playlist_id:
        Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    // Reports the Blu-ray graphics controller's interactive-menu-visible state
    // (BD_EVENT_MENU): 1 while a menu is displayed, 0 while none is, -1 on
    // non-Blu-ray media. Unlike the current-title report, a set_title the
    // disc's VM refused can never set it. Present only in custom-patched
    // libvlc builds (patches/vlc-3.0.23/bluray-menu-first.patch).
    pub libvlc_media_player_get_bluray_menu_open:
        Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    // Full title/chapter descriptions: real chapter time offsets for the
    // seek bar marks, and duration-aware title navigation (features only).
    pub libvlc_media_player_get_full_title_descriptions:
        unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcTitleDescription) -> c_int,
    pub libvlc_title_descriptions_release:
        unsafe extern "C" fn(*mut *mut VlcTitleDescription, c_int),
    pub libvlc_media_player_get_full_chapter_descriptions:
        unsafe extern "C" fn(*mut c_void, c_int, *mut *mut *mut VlcChapterDescription) -> c_int,
    pub libvlc_chapter_descriptions_release:
        unsafe extern "C" fn(*mut *mut VlcChapterDescription, c_int),
    // Subtitle / audio track enumeration and selection (track popovers).
    pub libvlc_video_get_spu_count: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_video_get_spu: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_video_set_spu: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub libvlc_video_get_spu_description:
        unsafe extern "C" fn(*mut c_void) -> *mut VlcTrackDescription,
    pub libvlc_audio_get_track_count: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_audio_get_track: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub libvlc_audio_set_track: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub libvlc_audio_get_track_description:
        unsafe extern "C" fn(*mut c_void) -> *mut VlcTrackDescription,
    pub libvlc_track_description_list_release: unsafe extern "C" fn(*mut VlcTrackDescription),
    pub libvlc_video_get_size: Option<
        unsafe extern "C" fn(
            *mut c_void,
            std::ffi::c_uint,
            *mut std::ffi::c_uint,
            *mut std::ffi::c_uint,
        ) -> c_int,
    >,
    pub libvlc_media_player_get_media: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    pub libvlc_media_tracks_get:
        Option<unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcMediaTrack) -> std::ffi::c_uint>,
    pub libvlc_media_tracks_release:
        Option<unsafe extern "C" fn(*mut *mut VlcMediaTrack, std::ffi::c_uint)>,
    pub libvlc_video_set_crop_geometry: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    pub libvlc_video_get_crop_geometry: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_char>,
    pub libvlc_video_take_snapshot: Option<
        unsafe extern "C" fn(
            *mut c_void,
            std::ffi::c_uint,
            *const c_char,
            std::ffi::c_uint,
            std::ffi::c_uint,
        ) -> c_int,
    >,
    // Renderer discovery and casting
    pub libvlc_renderer_discoverer_new:
        Option<unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    pub libvlc_renderer_discoverer_release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub libvlc_renderer_discoverer_start: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    pub libvlc_renderer_discoverer_stop: Option<unsafe extern "C" fn(*mut c_void)>,
    pub libvlc_renderer_discoverer_event_manager:
        Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    pub libvlc_renderer_discoverer_list_get:
        Option<unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcRdDescription) -> usize>,
    pub libvlc_renderer_discoverer_list_release:
        Option<unsafe extern "C" fn(*mut *mut VlcRdDescription, usize)>,
    pub libvlc_renderer_item_hold: Option<unsafe extern "C" fn(*mut c_void) -> *mut c_void>,
    pub libvlc_renderer_item_release: Option<unsafe extern "C" fn(*mut c_void)>,
    pub libvlc_renderer_item_name: Option<unsafe extern "C" fn(*const c_void) -> *const c_char>,
    pub libvlc_renderer_item_type: Option<unsafe extern "C" fn(*const c_void) -> *const c_char>,
    pub libvlc_renderer_item_icon_uri: Option<unsafe extern "C" fn(*const c_void) -> *const c_char>,
    pub libvlc_renderer_item_flags: Option<unsafe extern "C" fn(*const c_void) -> c_int>,
    pub libvlc_media_player_set_renderer:
        Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>,
    pub libvlc_media_player_is_seekable: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
    pub libvlc_event_attach:
        Option<unsafe extern "C" fn(*mut c_void, c_int, VlcEventCallback, *mut c_void) -> c_int>,
    pub libvlc_event_detach:
        Option<unsafe extern "C" fn(*mut c_void, c_int, VlcEventCallback, *mut c_void)>,
    pub libvlc_log_set: Option<
        unsafe extern "C" fn(*mut c_void, crate::player::vlc_log::VlcLogCallback, *mut c_void),
    >,
    pub libvlc_log_get_context: Option<crate::player::vlc_log::VlcLogGetContext>,
}

/// Mirror of libvlc_rd_description_t (C layout, header-verified).
#[repr(C)]
pub struct VlcRdDescription {
    pub psz_name: *mut c_char,
    pub psz_longname: *mut c_char,
}

pub const LIBVLC_RENDERER_CAN_AUDIO: c_int = 0x0001;
pub const LIBVLC_RENDERER_CAN_VIDEO: c_int = 0x0002;

pub const LIBVLC_RENDERER_DISCOVERER_ITEM_ADDED: c_int = 0x502;
pub const LIBVLC_RENDERER_DISCOVERER_ITEM_DELETED: c_int = 0x503;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct VlcRendererItemEvent {
    pub item: *mut c_void,
}

#[repr(C)]
pub union VlcEventUnion {
    pub item_added: VlcRendererItemEvent,
    pub item_deleted: VlcRendererItemEvent,
    pub padding: [u8; 16],
}

#[repr(C)]
pub struct VlcEvent {
    pub r#type: c_int,
    pub p_obj: *mut c_void,
    pub u: VlcEventUnion,
}

pub type VlcEventCallback = unsafe extern "C" fn(*const VlcEvent, *mut c_void);

/// Mirror of libvlc_title_description_t (C layout, header-verified).
#[repr(C)]
pub struct VlcTitleDescription {
    pub i_duration: i64,
    pub psz_name: *mut c_char,
    pub i_flags: u32,
}

/// Title flags per libvlc: INPUT_TITLE_MENU=0x01, INPUT_TITLE_INTERACTIVE=0x02
/// From upstream include/vlc_input.h (3.0.x)
pub const INPUT_TITLE_MENU: u32 = 0x01;
pub const INPUT_TITLE_INTERACTIVE: u32 = 0x02;

/// Return true if the current title is the disc's authored TOP MENU.
///
/// Only INPUT_TITLE_MENU (0x01) qualifies. INPUT_TITLE_INTERACTIVE (0x02)
/// must NOT be treated as "at menu": VLC's bluray demux (3.0.23
/// modules/access/bluray.c, blurayInitTitles) flags EVERY HDMV title that
/// has a movie object as INTERACTIVE — including First Play, the intro
/// chain, and feature titles — so a 0x02-based test reports "at menu"
/// from the first poll on a pure-HDMV disc (observed on Patlabor 2 UHD:
/// at_menu was true during the studio logos). dvdnav (modules/access/
/// dvdnav.c) likewise marks only its menu title with INPUT_TITLE_MENU.
///
/// Title indices are validated defensively: libvlc_media_player_get_title
/// returns -1 while the demuxer is still starting.
///
/// Tri-state cache of `BDMV/index.bdmv` Top Menu support for the active session:
/// `-1` = non-Blu-ray (DVD, file) or unknown, `0` = Blu-ray with no Top Menu
/// (`id_ref == 0xFFFF` or `bypass_menu`), `1` = Blu-ray with an authored Top Menu.
static CURRENT_DISC_TOP_MENU_SUPPORTED: std::sync::atomic::AtomicI8 =
    std::sync::atomic::AtomicI8::new(-1);

static CURRENT_SESSION_IS_BLURAY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Source path of the active session plus the last per-playlist pop-up lookup,
/// so the 250 ms poll does not re-read the MPLS from disk.
type PopupLookup = Option<(i32, Option<bool>)>;
static CURRENT_DISC_SOURCE: std::sync::Mutex<Option<(String, PopupLookup)>> =
    std::sync::Mutex::new(None);

/// Whether playlist `playlist_id` of the active Blu-ray carries an IG (pop-up
/// menu) stream. `None` when it cannot be determined (ISO, unknown id, no BDMV).
pub fn current_playlist_has_popup(playlist_id: i32) -> Option<bool> {
    let mut guard = CURRENT_DISC_SOURCE
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let (path, cache) = guard.as_mut()?;
    if let Some((id, v)) = cache {
        if *id == playlist_id {
            return *v;
        }
    }
    let v = crate::player::bluray_meta::playlist_has_ig_stream(path, playlist_id);
    *cache = Some((playlist_id, v));
    v
}

/// Whether the active VLC session opened a Blu-ray disc/ISO (false for DVD and plain files).
pub fn current_session_is_bluray() -> bool {
    CURRENT_SESSION_IS_BLURAY.load(std::sync::atomic::Ordering::SeqCst)
}

/// Detect whether `path` is a Blu-ray disc folder (`BDMV`) or Blu-ray ISO image,
/// distinguishing DVD `.iso` images (`DVDVIDEO-VMG`) from Blu-ray `.iso` images.
pub fn is_bluray_media_path(path: &str) -> bool {
    if crate::player::bluray_meta::is_disc_top_menu_supported(path).is_some() {
        return true;
    }
    let p = std::path::Path::new(path);
    if p.join("BDMV").exists() || p.join("bdmv").exists() {
        return true;
    }
    if p.is_file() && path.to_ascii_lowercase().ends_with(".iso") {
        if let Ok(file) = std::fs::File::open(p) {
            use std::io::Read;
            let mut buf = Vec::new();
            if file.take(8 * 1024 * 1024).read_to_end(&mut buf).is_ok() {
                if buf.windows(12).any(|w| w == b"DVDVIDEO-VMG") {
                    return false;
                }
                if buf
                    .windows(8)
                    .any(|w| w == b"INDX0100" || w == b"INDX0200" || w == b"INDX0300")
                    || buf.windows(4).any(|w| w == b"BDMV")
                {
                    return true;
                }
            }
        }
    }
    false
}

pub fn current_disc_has_top_menu() -> Option<bool> {
    match CURRENT_DISC_TOP_MENU_SUPPORTED.load(std::sync::atomic::Ordering::SeqCst) {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Pure helper combining libVLC's title table, `BD_EVENT_MENU` ground truth
/// (`bluray_open`), and `BDMV/index.bdmv` Top Menu presence (`top_menu_supported`)
/// to decide whether an interactive disc menu is currently on screen.
pub fn resolve_menu_title_visibility(
    titles: &[TitleSnapshot],
    current: i32,
    bluray_open: Option<bool>,
    top_menu_supported: Option<bool>,
) -> bool {
    let kind = classify_current_title(titles, current);
    // If libVLC reports a DVD menu title ("DVD Menu"), never let a poisoned
    // `bluray-menu-open = 0` from blurayOpen() probe bailout suppress DVD menus.
    let has_dvd_menu_title = titles.iter().any(|t| {
        t.name.as_deref().is_some_and(|n| {
            n.eq_ignore_ascii_case("DVD Menu") || n.to_ascii_lowercase().contains("dvd menu")
        })
    });
    let effective_bluray_open = if has_dvd_menu_title {
        None
    } else {
        bluray_open
    };
    match effective_bluray_open {
        // Patched Blu-ray ground truth (`BD_EVENT_MENU` = 1): covers Title 0
        // Top Menus, Title 1..N interactive root menus, and in-feature Popup
        // Menus (`BD_VK_POPUP`), while excluding First Play studio intros.
        Some(true) => !matches!(kind, TitleKind::FirstPlay { .. }),
        // Patched Blu-ray ground truth (`BD_EVENT_MENU` = 0): vetoes spoofed
        // `set_title(0)` title announcements when no menu overlay is open.
        Some(false) => false,
        // DVD, plain file, or unpatched libVLC: trust `INPUT_TITLE_MENU` unless
        // `BDMV/index.bdmv` proved this Blu-ray has no Top Menu (`id_ref == 0xFFFF`).
        None => {
            if top_menu_supported == Some(false) {
                false
            } else {
                kind == TitleKind::Menu
            }
        }
    }
}

/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn is_menu_title(lib: &VlcLib, mp: usize) -> bool {
    let m = mp as *mut c_void;
    let bluray_open = bluray_menu_open(lib, mp);
    let mut titles_ptr: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    // libvlc_media_player_get_full_title_descriptions fills titles pointer
    // and returns the entry count (NOT NULL-terminated; <= 0 on none/error).
    let n = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles_ptr);
    if n <= 0 || titles_ptr.is_null() {
        return bluray_open == Some(true);
    }
    let current = (lib.libvlc_media_player_get_title)(m);
    let mut snaps = Vec::with_capacity(n as usize);
    for i in 0..n {
        let t = &**titles_ptr.add(i as usize);
        let name = if !t.psz_name.is_null() {
            Some(
                std::ffi::CStr::from_ptr(t.psz_name)
                    .to_string_lossy()
                    .into_owned(),
            )
        } else {
            None
        };
        snaps.push(TitleSnapshot {
            duration_ms: t.i_duration,
            flags: t.i_flags,
            name,
        });
    }
    (lib.libvlc_title_descriptions_release)(titles_ptr, n);
    resolve_menu_title_visibility(&snaps, current, bluray_open, current_disc_has_top_menu())
}

/// Whether the Blu-ray graphics controller reports an interactive menu on
/// screen right now.
///
/// - `Some(true)` / `Some(false)`: the patched bluray demuxer is publishing
///   BD_EVENT_MENU ("interactive menu visible"). This is ground truth: the
///   current-title report can claim the menu after a `set_title` the disc's
///   VM refused (3.0.x `input.c` announces the requested title
///   unconditionally), but it cannot set this.
/// - `None`: not a Blu-ray session (DVD, plain file) or an unpatched libvlc,
///   so the signal is unavailable and callers must fall back to the title
///   report.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn bluray_menu_open(lib: &VlcLib, mp: usize) -> Option<bool> {
    if !current_session_is_bluray() {
        return None;
    }
    let f = lib.libvlc_media_player_get_bluray_menu_open?;
    match f(mp as *mut c_void) {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Scale Windows mouse coordinates for 4K UHD Blu-ray interactive menus when the
/// bundled `liblibbluray_plugin.dll` lacks `3840x2160 -> 1920x1080` scaling:
/// VLC's `events.c` maps coordinates out of `active_rect` into `3840x2160`,
/// whereas libbluray's IG overlay expects `1920x1080`, so halving relative to
/// `active_rect` restores 1:1 hotspot alignment across any DPI or window size.
pub fn scale_uhd_bluray_menu_point(
    pt_x: i32,
    pt_y: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) -> (i32, i32) {
    if right <= left || bottom <= top {
        return (pt_x, pt_y);
    }
    let width = right - left;
    let height = bottom - top;
    let rel_x = (pt_x - left).clamp(0, width);
    let rel_y = (pt_y - top).clamp(0, height);
    (left + rel_x / 2, top + rel_y / 2)
}

/// Inspect raw `liblibbluray_plugin.dll` bytes to detect whether Hunk 2 of
/// `bluray-menu-first.patch` (`vid_w = 3840; vid_h = 2160;`) is compiled in,
/// preventing double-scaling once the rebuilt Windows DLL ships.
pub fn dll_contains_uhd_mouse_scaling(bytes: &[u8]) -> bool {
    let w_bytes = 3840u32.to_le_bytes();
    let h_bytes = 2160u32.to_le_bytes();
    for (idx, win) in bytes.windows(4).enumerate() {
        if win == w_bytes {
            let start = idx.saturating_sub(128);
            let end = (idx + 132).min(bytes.len());
            if bytes[start..end].windows(4).any(|w| w == h_bytes) {
                return true;
            }
        }
    }
    false
}

/// Return the 0-based index of the first title marked with INPUT_TITLE_MENU, if any.
/// Returns `None` when `BDMV/index.bdmv` proves the Blu-ray disc has no authored
/// Top Menu (`id_ref == 0xFFFF`), filtering out VLC's unconditional placeholder entry.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn find_menu_title(lib: &VlcLib, mp: usize) -> Option<i32> {
    if current_disc_has_top_menu() == Some(false) {
        return None;
    }
    let m = mp as *mut c_void;
    let mut titles: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    let n = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles);
    if n <= 0 || titles.is_null() {
        return None;
    }
    let mut found = None;
    for i in 0..n {
        let t = &**titles.add(i as usize);
        if (t.i_flags & INPUT_TITLE_MENU) != 0 {
            found = Some(i);
            break;
        }
    }
    (lib.libvlc_title_descriptions_release)(titles, n);
    found
}

/// Return true if the disc exposes at least one authored menu title.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn has_menu_title(lib: &VlcLib, mp: usize) -> bool {
    find_menu_title(lib, mp).is_some()
}

/// One entry of libvlc's title list, copied out of FFI-owned memory so the
/// classification below can be unit-tested without a live player.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleSnapshot {
    pub duration_ms: i64,
    pub flags: u32,
    pub name: Option<String>,
}

/// What VLC's own title list says the current title is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleKind {
    /// No title list yet, or the demuxer has not selected a title.
    Unknown,
    /// The authored Top Menu (INPUT_TITLE_MENU).
    Menu,
    /// The Blu-ray First Play title. `duration_ms` is 0 until its playlist
    /// has started.
    FirstPlay { duration_ms: i64 },
    /// Any other title: feature, intro clip, extra, DVD title.
    Other { duration_ms: i64 },
}

/// Classify the current title from VLC's title list.
///
/// First Play is identified positively, and only for the layout that VLC's
/// bluray demux builds with menus enabled (3.0.x modules/access/bluray.c,
/// blurayInitTitles and BD_EVENT_TITLE): entry 0 is the Top Menu flagged
/// INPUT_TITLE_MENU, the LAST entry is named "First Play", and the current
/// title index is that last entry while First Play runs. A title number or a
/// short duration never qualifies on its own, and a name that VLC has
/// localized fails closed (the title is reported as `Other`).
pub fn classify_current_title(titles: &[TitleSnapshot], current: i32) -> TitleKind {
    let Some(t) = usize::try_from(current).ok().and_then(|i| titles.get(i)) else {
        return TitleKind::Unknown;
    };
    if t.flags & INPUT_TITLE_MENU != 0 {
        return TitleKind::Menu;
    }
    let is_last = current as usize + 1 == titles.len();
    let menu_layout = titles.len() >= 2 && titles[0].flags & INPUT_TITLE_MENU != 0;
    let named_first_play = t
        .name
        .as_deref()
        .is_some_and(|n| n.trim().eq_ignore_ascii_case("first play"));
    if is_last && menu_layout && named_first_play {
        TitleKind::FirstPlay {
            duration_ms: t.duration_ms,
        }
    } else {
        TitleKind::Other {
            duration_ms: t.duration_ms,
        }
    }
}

/// May the startup menu watcher skip to the end of First Play?
///
/// Requires an authored menu, a positively identified First Play whose
/// playlist length is already known (before that the seek is a no-op and
/// would waste the single attempt), no active feature playback, and no
/// earlier skip in this session.
pub fn first_play_skip_allowed(
    has_menu: bool,
    kind: TitleKind,
    feature_active: bool,
    already_skipped: bool,
) -> bool {
    has_menu
        && !feature_active
        && !already_skipped
        && matches!(kind, TitleKind::FirstPlay { duration_ms } if duration_ms > 0)
}

/// Copy libvlc's title list and the current title index.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn snapshot_titles(lib: &VlcLib, mp: usize) -> Option<(Vec<TitleSnapshot>, i32)> {
    let m = mp as *mut c_void;
    let mut titles: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    let n = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles);
    if n <= 0 || titles.is_null() {
        return None;
    }
    let current = (lib.libvlc_media_player_get_title)(m);
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let t = &**titles.add(i as usize);
        let name = if t.psz_name.is_null() {
            None
        } else {
            Some(CStr::from_ptr(t.psz_name).to_string_lossy().into_owned())
        };
        out.push(TitleSnapshot {
            duration_ms: t.i_duration,
            flags: t.i_flags,
            name,
        });
    }
    (lib.libvlc_title_descriptions_release)(titles, n);
    Some((out, current))
}

/// Which path `resolve_poll_timing` used for the reported time/length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollTimingSource {
    /// libvlc's own get_time/get_length, unchanged.
    Direct,
    /// get_length reported 0 on a real title; the title snapshot's duration
    /// for that title is reported instead.
    TitleDurationFallback,
    /// The time report was implausible (negative or beyond the length) and
    /// was derived from the playback position fraction instead.
    PositionFractionFallback,
}

/// Resolve poll timing for discs that misreport length or time.
///
/// Glass Fleet (2006) D1 ISO: `libvlc_media_player_get_length` reads 0 for
/// the whole feature while the title list carries the correct 7,213,066 ms
/// duration, and dvdnav's time reports can jump or go negative (broken VOB
/// PTS). This is a strictly-when-broken fallback: discs that report normally
/// are untouched.
///
/// - length == 0 on a real title (> 0) and the snapshot's CURRENT title
///   matches: report that title's duration as the length.
/// - with a usable length (> 0), a negative time or a time beyond
///   length + 1 s is garbage: derive time = position * length when a
///   position fraction in (0, 1] is available.
pub(crate) fn resolve_poll_timing(
    time_ms: i64,
    length_ms: i64,
    title: i32,
    snapshot: Option<(&[TitleSnapshot], i32)>,
    position: Option<f32>,
) -> (i64, i64, PollTimingSource) {
    let mut length = length_ms;
    let mut time = time_ms;
    let mut source = PollTimingSource::Direct;

    if length == 0 && title > 0 {
        if let Some((titles, current)) = snapshot {
            if current == title {
                if let Some(t) = titles.get(title as usize) {
                    if t.duration_ms > 0 {
                        length = t.duration_ms;
                        source = PollTimingSource::TitleDurationFallback;
                    }
                }
            }
        }
    }

    if length > 0 && (time < 0 || time > length + 1000) {
        if let Some(p) = position {
            if p > 0.0 && p <= 1.0 {
                time = (p * length as f32) as i64;
                source = PollTimingSource::PositionFractionFallback;
            }
        }
    }

    (time, length, source)
}

/// Pick the disc's main feature from a title snapshot: the longest title
/// with a real duration, preferring non-menu titles on ties. Menu titles
/// (INPUT_TITLE_MENU) are only eligible when nothing else has a duration.
/// Returns the snapshot INDEX; the caller maps it onto the disc scheme's
/// title numbering (dvdread titles are 1-based and measured to match the
/// snapshot index of the feature on Glass Fleet D1: index 1 -> title #1).
pub(crate) fn main_feature_title(titles: &[TitleSnapshot]) -> Option<usize> {
    let mut best: Option<(i64, usize, bool)> = None; // (duration, index, is_menu)
    for (i, t) in titles.iter().enumerate() {
        if t.duration_ms <= 0 {
            continue;
        }
        let is_menu = t.flags & INPUT_TITLE_MENU != 0;
        let replace = match best {
            None => true,
            Some((d, _, menu)) => t.duration_ms > d || (t.duration_ms == d && menu && !is_menu),
        };
        if replace {
            best = Some((t.duration_ms, i, is_menu));
        }
    }
    best.map(|(_, i, _)| i)
}

/// Classify the player's current title. `Unknown` when libvlc has no list.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn current_title_kind(lib: &VlcLib, mp: usize) -> TitleKind {
    match snapshot_titles(lib, mp) {
        Some((titles, current)) => classify_current_title(&titles, current),
        None => TitleKind::Unknown,
    }
}

/// Return true if the player is actively playing a confirmed feature title
/// (i.e. playing, not a menu title, non-intro duration >= 120s, and not named
/// "First Play" or "Menu").
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn is_active_feature_playback(lib: &VlcLib, mp: usize) -> bool {
    if mp == 0 {
        return false;
    }
    let m = mp as *mut c_void;
    if (lib.libvlc_media_player_is_playing)(m) == 0 {
        return false;
    }
    if is_menu_title(lib, mp) {
        return false;
    }
    let current = (lib.libvlc_media_player_get_title)(m);
    if current < 0 {
        return false;
    }
    let cur_len = (lib.libvlc_media_player_get_length)(m);

    let mut titles_ptr: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    let n = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles_ptr);
    let mut is_named_menu_or_fp = false;
    let mut desc_dur = 0i64;
    let mut is_menu_flag = false;
    if n > 0 && !titles_ptr.is_null() {
        if current < n {
            let t = &**titles_ptr.add(current as usize);
            is_menu_flag = (t.i_flags & INPUT_TITLE_MENU) != 0;
            desc_dur = t.i_duration;
            if !t.psz_name.is_null() {
                let name = CStr::from_ptr(t.psz_name)
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if name.contains("menu") || name.contains("first play") {
                    is_named_menu_or_fp = true;
                }
            }
        }
        (lib.libvlc_title_descriptions_release)(titles_ptr, n);
    }
    if is_menu_flag || is_named_menu_or_fp {
        return false;
    }
    let effective_dur = cur_len.max(desc_dur);
    effective_dur >= 120_000
}

/// Find the first non-menu feature title.
///
/// On single-feature discs, this identifies the sole feature film.
/// On episodic discs with multiple features, this returns the first feature title
/// (e.g. Episode 1), adhering to the policy of never blindly picking the longest
/// title (which would select Play All or seamless branch duplicates).
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn find_main_feature_title(lib: &VlcLib, mp: usize) -> Option<i32> {
    if mp == 0 {
        return None;
    }
    let m = mp as *mut c_void;
    let mut titles_ptr: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    let n = (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut titles_ptr);
    if n <= 0 || titles_ptr.is_null() {
        return None;
    }
    let mut feature_candidates: Vec<i32> = Vec::new();
    for idx in 0..n {
        let t = &**titles_ptr.add(idx as usize);
        let is_menu = (t.i_flags & INPUT_TITLE_MENU) != 0;
        let is_named_menu_or_fp = if !t.psz_name.is_null() {
            let name = CStr::from_ptr(t.psz_name)
                .to_string_lossy()
                .to_ascii_lowercase();
            name.contains("menu") || name.contains("first play")
        } else {
            false
        };
        if !is_menu && !is_named_menu_or_fp && t.i_duration >= 120_000 {
            feature_candidates.push(idx);
        }
    }
    if feature_candidates.is_empty() {
        for idx in 0..n {
            let t = &**titles_ptr.add(idx as usize);
            let is_menu = (t.i_flags & INPUT_TITLE_MENU) != 0;
            let is_named_menu_or_fp = if !t.psz_name.is_null() {
                let name = CStr::from_ptr(t.psz_name)
                    .to_string_lossy()
                    .to_ascii_lowercase();
                name.contains("menu") || name.contains("first play")
            } else {
                false
            };
            if !is_menu && !is_named_menu_or_fp {
                feature_candidates.push(idx);
                break;
            }
        }
    }
    (lib.libvlc_title_descriptions_release)(titles_ptr, n);

    feature_candidates.first().copied()
}

/// Find the main feature title index using disc metadata (BDMV playlists)
/// when available, falling back to libvlc title descriptions.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn find_main_feature_title_with_disc_meta(
    lib: &VlcLib,
    mp: usize,
    disc_path: Option<&str>,
) -> Option<i32> {
    if mp == 0 {
        return None;
    }
    // 1. If disc path is available, try native BDMV playlist inspection first
    if let Some(path) = disc_path {
        if let Some((pl_num, dur_ms)) = crate::player::bluray_meta::find_main_feature_mpls(path) {
            let m = mp as *mut c_void;
            let title_count = (lib.libvlc_media_player_get_title_count)(m);
            // On Blu-ray with menu, Title 0 is Top Menu (if menu present).
            // Title pl_num corresponds to playlist pl_num.
            let has_menu = find_menu_title(lib, mp).is_some();
            let target_title = if has_menu {
                pl_num as i32
            } else {
                (pl_num - 1) as i32
            };
            if title_count > 0 && target_title < title_count {
                tracing::info!(
                    "[feature-meta] identified main feature from BDMV metadata: playlist {pl_num:05}.mpls (dur={dur_ms}ms) -> title {target_title} (has_menu={has_menu}, total_titles={title_count})"
                );
                return Some(target_title);
            }
        }
    }

    // 2. Fallback to title descriptions (for DVD, ISO, or where BDMV parse is unavailable)
    find_main_feature_title(lib, mp)
}

/// Mirror of libvlc_chapter_description_t (C layout, header-verified).
#[repr(C)]
pub struct VlcChapterDescription {
    pub i_time_offset: i64,
    pub i_duration: i64,
    pub psz_name: *mut c_char,
}

/// Mirror of libvlc_track_description_t (singly linked list).
#[repr(C)]
pub struct VlcTrackDescription {
    pub i_id: c_int,
    pub psz_name: *mut c_char,
    pub p_next: *mut VlcTrackDescription,
}

/// Mirror of libvlc_video_track_t (C layout, header-verified).
#[repr(C)]
pub struct VlcVideoTrack {
    pub i_height: std::ffi::c_uint,
    pub i_width: std::ffi::c_uint,
    pub i_sar_num: std::ffi::c_uint,
    pub i_sar_den: std::ffi::c_uint,
    pub i_frame_rate_num: std::ffi::c_uint,
    pub i_frame_rate_den: std::ffi::c_uint,
    pub i_orientation: std::ffi::c_int,
    pub i_projection: std::ffi::c_int,
    pub pose_yaw: f32,
    pub pose_pitch: f32,
    pub pose_roll: f32,
    pub pose_fov: f32,
}

/// Mirror of libvlc_media_track_t (C layout, header-verified).
#[repr(C)]
pub struct VlcMediaTrack {
    pub i_codec: u32,
    pub i_original_fourcc: u32,
    pub i_id: c_int,
    pub i_type: c_int,
    pub i_profile: c_int,
    pub i_level: c_int,
    pub video: *mut VlcVideoTrack,
    pub i_bitrate: std::ffi::c_uint,
    pub psz_language: *mut c_char,
    pub psz_description: *mut c_char,
}

/// Query the Sample Aspect Ratio (SAR) of the active video track.
/// Returns 1.0 (square pixels) if unavailable, unparsed, or 1:1.
///
/// # Safety
/// Caller must ensure `mp` is a valid pointer to a live libVLC media player.
pub unsafe fn video_track_sar(lib: &VlcLib, mp: usize) -> f64 {
    if mp == 0 {
        return 1.0;
    }
    let get_media = match lib.libvlc_media_player_get_media {
        Some(f) => f,
        None => return 1.0,
    };
    let tracks_get = match lib.libvlc_media_tracks_get {
        Some(f) => f,
        None => return 1.0,
    };
    let tracks_rel = match lib.libvlc_media_tracks_release {
        Some(f) => f,
        None => return 1.0,
    };

    let md = get_media(mp as *mut c_void);
    if md.is_null() {
        return 1.0;
    }

    let mut tracks: *mut *mut VlcMediaTrack = std::ptr::null_mut();
    let n = tracks_get(md, &mut tracks);
    (lib.libvlc_media_release)(md);

    if n == 0 || tracks.is_null() {
        return 1.0;
    }

    let mut sar = 1.0;
    for i in 0..n {
        let track_ptr = *tracks.add(i as usize);
        if track_ptr.is_null() {
            continue;
        }
        let track = &*track_ptr;
        // libvlc_track_video == 1
        if track.i_type == 1 && !track.video.is_null() {
            let vt = &*track.video;
            if vt.i_sar_num > 0 && vt.i_sar_den > 0 {
                sar = vt.i_sar_num as f64 / vt.i_sar_den as f64;
                break;
            }
        }
    }

    tracks_rel(tracks, n);
    sar
}

// The library handle is process-global and the symbols are plain functions;
// sharing across threads is exactly what libVLC is designed for.
unsafe impl Send for VlcLib {}
unsafe impl Sync for VlcLib {}

/// Percent-encode a filesystem path for use in an MRL: RFC 3986 unreserved
/// characters and path separators stay literal, everything else is escaped
/// (spaces as %20, parentheses, commas, etc. as %XX).
pub fn encode_mrl_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            other => {
                let hex = format!("%{other:02X}");
                out.push_str(&hex);
            }
        }
    }
    out
}

/// Normalizes Windows filesystem paths into a libVLC disc MRL (e.g. bluray:///V:/... or dvd:///C:/...).
/// On Windows, libVLC's disc demuxers (libbluray, dvdread) require:
/// - Three leading slashes after scheme (`bluray:///`)
/// - Forward slashes instead of backslashes
/// - Literal drive letter (e.g. `V:`, not percent-encoded `%3A`)
/// - Percent-encoded spaces and special characters (`%20`, etc.), preserving `/` and `:`.
pub fn format_disc_mrl_windows(scheme: &str, path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let chars: Vec<char> = normalized.chars().collect();
    let mut out = String::with_capacity(normalized.len() + 16);
    let mut i = 0;
    // Preserve literal drive letter if present: e.g. "V:/" or "C:/"
    if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        out.push(chars[0]);
        out.push(':');
        i = 2;
        if i < chars.len() && chars[i] == '/' {
            out.push('/');
            i += 1;
        }
    }
    for &c in &chars[i..] {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '/' | '-' | '.' | '_' | '~' => {
                out.push(c);
            }
            other => {
                let mut buf = [0u8; 4];
                let encoded = other.encode_utf8(&mut buf);
                for b in encoded.as_bytes() {
                    use std::fmt::Write;
                    let _ = write!(out, "%{:02X}", b);
                }
            }
        }
    }
    format!("{scheme}:///{out}")
}

/// Format a disc filesystem path (folder or image) into a platform-correct libVLC disc MRL.
pub fn format_disc_mrl(scheme: &str, path: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format_disc_mrl_windows(scheme, path)
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!("{scheme}://{}", encode_mrl_path(path))
    }
}

type VlcLogEmit = extern "C" fn(c_int, *const c_char);

/// Load the diagnostic log shim and attach it to `instance`.
unsafe fn install_vlc_log_shim(shim_path: &std::path::Path, instance: *mut c_void) {
    match Library::new(shim_path) {
        Ok(lib) => {
            let install: Symbol<unsafe extern "C" fn(*mut c_void, VlcLogEmit)> =
                lib.get(b"install_vlc_logger").expect("shim symbol");
            install(instance, vlc_log_emit);
            // The shim must outlive every VLC instance.
            std::mem::forget(lib);
        }
        Err(e) => eprintln!("vlc log shim load failed: {e}"),
    }
}

extern "C" fn vlc_log_emit(level: c_int, msg: *const c_char) {
    if msg.is_null() {
        return;
    }
    let msg = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/nebulae-vlc-cb.log")
    {
        use std::io::Write;
        let _ = writeln!(f, "[{level}] {msg}");
    }
}

impl VlcLib {
    /// Locate and load the bundled libVLC.
    pub fn load() -> Result<VlcLib, String> {
        let candidates = Self::candidate_paths();
        let mut failures: Vec<String> = Vec::new();
        for path in &candidates {
            if !path.exists() {
                continue;
            }
            // Add library directory to PATH so dynamic loaders (especially Windows
            // LoadLibrary for libvlccore.dll and plugin dependencies) resolve siblings.
            if let Some(dir) = path.parent() {
                if let Ok(curr_path) = std::env::var("PATH") {
                    let mut paths = std::env::split_paths(&curr_path).collect::<Vec<_>>();
                    if !paths.iter().any(|p| p == dir) {
                        paths.insert(0, dir.to_path_buf());
                        if let Ok(new_path) = std::env::join_paths(paths) {
                            std::env::set_var("PATH", new_path);
                        }
                    }
                }
            }
            // Preload libvlccore by absolute path: libvlc references it via
            // @rpath/soname or PE import table, which does not resolve from a
            // foreign process without preloading or directory registration.
            let deps = Self::preload_core_deps(path, &mut failures);
            unsafe {
                match Library::new(path) {
                    Ok(lib) => {
                        // Point VLC to its module plugins directory relative to itself.
                        // Setting VLC_PLUGIN_PATH must ONLY happen for the successfully
                        // loaded library so that failed candidates do not corrupt the path.
                        if let Some(plugins) = Self::plugin_dir_for(path) {
                            std::env::set_var("VLC_PLUGIN_PATH", &plugins);
                        }
                        if let Ok(mut p) = LOADED_PATH.lock() {
                            *p = Some(path.clone());
                        }
                        return Ok(Self::bind(lib, path, deps));
                    }
                    Err(e) => failures.push(format!("{}: {e}", path.display())),
                }
            }
        }
        Err(format!(
            "Nebulae's bundled playback engine (libvlc) was not found or failed to load. Attempts: {}",
            failures.join(" | ")
        ))
    }

    /// Preload VLC's support dylibs by absolute path. Disc plugins (bluray,
    /// dvdnav) link against @rpath dylibs like libbluray.2.dylib which cannot
    /// resolve from a foreign process; preloading registers each image under
    /// its install name so plugin dlopen calls match the already-loaded
    /// libraries. Failures are reported but the main load is still attempted.
    fn preload_core_deps(lib_path: &Path, failures: &mut Vec<String>) -> Vec<Library> {
        let Some(dir) = lib_path.parent() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // All shared libraries in the lib dir (skip libvlc itself, loaded separately).
        // Matches .dylib (macOS), .so (Linux), and .dll (Windows).
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let dep = entry.path();
                let is_dep = matches!(
                    dep.extension().and_then(|e| e.to_str()),
                    Some("dylib") | Some("so") | Some("dll")
                );
                let is_libvlc = dep
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("libvlc."))
                    .unwrap_or(false);
                if is_dep && !is_libvlc {
                    unsafe {
                        match Library::new(&dep) {
                            Ok(l) => out.push(l),
                            Err(e) => failures.push(format!("preload {}: {e}", dep.display())),
                        }
                    }
                }
            }
        }
        // Frameworks dir may hold additional dependencies (e.g. libbluray).
        if let Some(fw) = dir.parent().map(|p| p.join("Frameworks")) {
            if let Ok(entries) = std::fs::read_dir(&fw) {
                for entry in entries.flatten() {
                    let dep = entry.path();
                    if dep.extension().and_then(|e| e.to_str()) == Some("dylib") {
                        unsafe {
                            match Library::new(&dep) {
                                Ok(l) => out.push(l),
                                Err(e) => failures.push(format!("preload {}: {e}", dep.display())),
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn candidate_paths() -> Vec<PathBuf> {
        let mut c = Vec::new();
        if let Ok(p) = std::env::var("NEBULAE_LIBVLC_PATH") {
            c.push(PathBuf::from(p));
        }
        #[cfg(target_os = "macos")]
        {
            // Bundled libVLC ships INSIDE the app (strictly self-contained;
            // never depend on an external VLC install):
            // <bundle>/Contents/Resources/resources/vlc/lib/libvlc.dylib
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    c.push(dir.join("vlc").join("lib").join("libvlc.dylib"));
                    c.push(
                        dir.join("resources")
                            .join("vlc")
                            .join("lib")
                            .join("libvlc.dylib"),
                    );
                    if let Some(res) = dir.parent().map(|p| p.join("Resources")) {
                        c.push(
                            res.join("resources")
                                .join("vlc")
                                .join("lib")
                                .join("libvlc.dylib"),
                        );
                    }
                }
            }
            // Development / local fallback paths relative to working directory:
            c.push(PathBuf::from("src-tauri/resources/vlc/lib/libvlc.dylib"));
            c.push(PathBuf::from("resources/vlc/lib/libvlc.dylib"));
        }
        #[cfg(target_os = "windows")]
        {
            // Bundled libVLC ships INSIDE the app: never depend on a system VLC install.
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    c.push(dir.join("resources").join("vlc").join("libvlc.dll"));
                    c.push(
                        dir.join("resources")
                            .join("vlc")
                            .join("lib")
                            .join("libvlc.dll"),
                    );
                    c.push(dir.join("vlc").join("libvlc.dll"));
                }
                if let Some(parent) = exe.parent().and_then(|d| d.parent()) {
                    c.push(parent.join("resources").join("vlc").join("libvlc.dll"));
                    c.push(
                        parent
                            .join("resources")
                            .join("vlc")
                            .join("lib")
                            .join("libvlc.dll"),
                    );
                }
            }
            c.push(PathBuf::from("src-tauri/resources/vlc/libvlc.dll"));
            c.push(PathBuf::from("resources/vlc/libvlc.dll"));
            c.push(PathBuf::from("src-tauri/resources/vlc/lib/libvlc.dll"));
            c.push(PathBuf::from("resources/vlc/lib/libvlc.dll"));
            // Fallbacks if bundled library is damaged or missing
            c.push(PathBuf::from(
                "C:\\Program Files\\VideoLAN\\VLC\\libvlc.dll",
            ));
            c.push(PathBuf::from(
                "C:\\Program Files (x86)\\VideoLAN\\VLC\\libvlc.dll",
            ));
        }
        #[cfg(target_os = "linux")]
        {
            // Bundled libVLC ships INSIDE the app (never depend on a system
            // VLC install).
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    c.push(
                        dir.join("resources")
                            .join("vlc")
                            .join("lib")
                            .join("libvlc.so.5"),
                    );
                    c.push(dir.join("vlc").join("lib").join("libvlc.so.5"));
                }
                if let Some(prefix) = exe.parent() {
                    c.push(prefix.join("lib/Nebulae/resources/vlc/lib/libvlc.so.5"));
                    c.push(prefix.join("lib/Nebulae/resources/vlc/lib/libvlc.so"));
                    c.push(prefix.join("lib/nebulae/resources/vlc/lib/libvlc.so.5"));
                    c.push(prefix.join("share/nebulae/resources/vlc/lib/libvlc.so.5"));
                }
            }
            if let Ok(appdir) = std::env::var("APPDIR") {
                c.push(
                    PathBuf::from(&appdir).join("usr/lib/Nebulae/resources/vlc/lib/libvlc.so.5"),
                );
                c.push(
                    PathBuf::from(&appdir).join("usr/share/nebulae/resources/vlc/lib/libvlc.so.5"),
                );
            }
            c.push(PathBuf::from(
                "/usr/lib/Nebulae/resources/vlc/lib/libvlc.so.5",
            ));
            c.push(PathBuf::from(
                "/usr/lib/Nebulae/resources/vlc/lib/libvlc.so",
            ));
            c.push(PathBuf::from("src-tauri/resources/vlc/lib/libvlc.so.5"));
            c.push(PathBuf::from("resources/vlc/lib/libvlc.so.5"));
        }
        c
    }

    fn plugin_dir_for(lib_path: &Path) -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        {
            // .../resources/vlc/lib/libvlc.dylib -> .../resources/vlc/plugins
            if let Some(dir) = lib_path
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join("plugins"))
            {
                if dir.exists() {
                    return Some(dir);
                }
            }
            if let Some(dir) = lib_path.parent().map(|p| p.join("plugins")) {
                if dir.exists() {
                    return Some(dir);
                }
            }
            None
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Windows: resources/vlc/libvlc.dll -> resources/vlc/plugins (parent)
            // Linux: resources/vlc/lib/libvlc.so.5 -> resources/vlc/plugins (parent.parent)
            lib_path
                .parent()
                .map(|p| p.join("plugins"))
                .filter(|p| p.exists())
                .or_else(|| {
                    lib_path
                        .parent()
                        .and_then(|p| p.parent())
                        .map(|p| p.join("plugins"))
                        .filter(|p| p.exists())
                })
        }
    }

    unsafe fn bind(lib: Library, _path: &Path, deps: Vec<Library>) -> VlcLib {
        macro_rules! sym {
            ($name:literal : $ty:ty) => {{
                let s: Symbol<$ty> = lib
                    .get::<$ty>(concat!($name, "\0").as_bytes())
                    .unwrap_or_else(|e| panic!("libVLC symbol {} missing: {}", $name, e));
                *s
            }};
        }
        macro_rules! sym_opt {
            ($name:literal : $ty:ty) => {{
                let s: Option<Symbol<$ty>> = lib.get::<$ty>(concat!($name, "\0").as_bytes()).ok();
                s.map(|s| *s)
            }};
        }
        VlcLib {
            libvlc_new: sym!("libvlc_new": unsafe extern "C" fn(c_int, *const *const c_char) -> *mut c_void),
            libvlc_release: sym!("libvlc_release": unsafe extern "C" fn(*mut c_void)),
            libvlc_errmsg: sym!("libvlc_errmsg": unsafe extern "C" fn() -> *const c_char),
            libvlc_get_version: sym!("libvlc_get_version": unsafe extern "C" fn() -> *const c_char),
            libvlc_media_new_path: sym!("libvlc_media_new_path": unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void),
            libvlc_media_new_location: sym!("libvlc_media_new_location": unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void),
            libvlc_media_add_option: sym!("libvlc_media_add_option": unsafe extern "C" fn(*mut c_void, *const c_char)),
            libvlc_media_release: sym!("libvlc_media_release": unsafe extern "C" fn(*mut c_void)),
            // var_SetChecked lives in libvlccore, not libvlc; look it up in
            // the preloaded dependency libraries. libvlc.5 keeps libvlccore
            // mapped, so the pointer stays valid for the process lifetime.
            var_set_checked: {
                type VscFn =
                    unsafe extern "C" fn(*mut c_void, *const c_char, c_int, usize) -> c_int;
                let mut found: Option<Symbol<VscFn>> = None;
                for dep in &deps {
                    if let Ok(s) = dep.get::<VscFn>(b"var_SetChecked\0") {
                        found = Some(s);
                        break;
                    }
                }
                *found.unwrap_or_else(|| panic!("libvlccore symbol var_SetChecked missing"))
            },
            libvlc_media_player_new_from_media: sym!("libvlc_media_player_new_from_media": unsafe extern "C" fn(*mut c_void) -> *mut c_void),
            libvlc_media_player_release: sym!("libvlc_media_player_release": unsafe extern "C" fn(*mut c_void)),
            libvlc_media_player_set_nsobject: sym!("libvlc_media_player_set_nsobject": unsafe extern "C" fn(*mut c_void, *mut c_void)),
            libvlc_media_player_set_hwnd: sym!("libvlc_media_player_set_hwnd": unsafe extern "C" fn(*mut c_void, *mut c_void)),
            libvlc_media_player_set_xwindow: sym!("libvlc_media_player_set_xwindow": unsafe extern "C" fn(*mut c_void, u32)),
            libvlc_media_player_play: sym!("libvlc_media_player_play": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_stop: sym!("libvlc_media_player_stop": unsafe extern "C" fn(*mut c_void)),
            libvlc_media_player_pause: sym!("libvlc_media_player_pause": unsafe extern "C" fn(*mut c_void)),
            libvlc_media_player_set_pause: sym_opt!("libvlc_media_player_set_pause": unsafe extern "C" fn(*mut c_void, c_int)),
            libvlc_media_player_is_playing: sym!("libvlc_media_player_is_playing": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_state: sym!("libvlc_media_player_get_state": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_time: sym!("libvlc_media_player_get_time": unsafe extern "C" fn(*mut c_void) -> i64),
            libvlc_media_player_set_time: sym!("libvlc_media_player_set_time": unsafe extern "C" fn(*mut c_void, i64)),
            libvlc_media_player_set_position: sym!("libvlc_media_player_set_position": unsafe extern "C" fn(*mut c_void, f32)),
            libvlc_media_player_get_position: sym_opt!("libvlc_media_player_get_position": unsafe extern "C" fn(*mut c_void) -> f32),
            libvlc_media_player_get_length: sym!("libvlc_media_player_get_length": unsafe extern "C" fn(*mut c_void) -> i64),
            libvlc_media_player_get_title_count: sym!("libvlc_media_player_get_title_count": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_title: sym!("libvlc_media_player_get_title": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_set_title: sym!("libvlc_media_player_set_title": unsafe extern "C" fn(*mut c_void, c_int)),
            libvlc_media_player_get_chapter_count: sym!("libvlc_media_player_get_chapter_count": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_chapter: sym!("libvlc_media_player_get_chapter": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_set_chapter: sym!("libvlc_media_player_set_chapter": unsafe extern "C" fn(*mut c_void, c_int)),
            libvlc_audio_set_volume: sym!("libvlc_audio_set_volume": unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
            libvlc_video_set_deinterlace: sym!("libvlc_video_set_deinterlace": unsafe extern "C" fn(*mut c_void, *const c_char)),
            libvlc_media_player_navigate: sym!("libvlc_media_player_navigate": unsafe extern "C" fn(*mut c_void, c_int)),
            libvlc_media_player_navigate_menu: sym_opt!("libvlc_media_player_navigate_menu": unsafe extern "C" fn(*mut c_void)),
            libvlc_media_player_get_bluray_playlist_id: sym_opt!("libvlc_media_player_get_bluray_playlist_id": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_bluray_menu_open: sym_opt!("libvlc_media_player_get_bluray_menu_open": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_media_player_get_full_title_descriptions: sym!("libvlc_media_player_get_full_title_descriptions": unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcTitleDescription) -> c_int),
            libvlc_title_descriptions_release: sym!("libvlc_title_descriptions_release": unsafe extern "C" fn(*mut *mut VlcTitleDescription, c_int)),
            libvlc_media_player_get_full_chapter_descriptions: sym!("libvlc_media_player_get_full_chapter_descriptions": unsafe extern "C" fn(*mut c_void, c_int, *mut *mut *mut VlcChapterDescription) -> c_int),
            libvlc_chapter_descriptions_release: sym!("libvlc_chapter_descriptions_release": unsafe extern "C" fn(*mut *mut VlcChapterDescription, c_int)),
            libvlc_video_get_spu_count: sym!("libvlc_video_get_spu_count": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_video_get_spu: sym!("libvlc_video_get_spu": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_video_set_spu: sym!("libvlc_video_set_spu": unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
            libvlc_video_get_spu_description: sym!("libvlc_video_get_spu_description": unsafe extern "C" fn(*mut c_void) -> *mut VlcTrackDescription),
            libvlc_audio_get_track_count: sym!("libvlc_audio_get_track_count": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_audio_get_track: sym!("libvlc_audio_get_track": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_audio_set_track: sym!("libvlc_audio_set_track": unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
            libvlc_audio_get_track_description: sym!("libvlc_audio_get_track_description": unsafe extern "C" fn(*mut c_void) -> *mut VlcTrackDescription),
            libvlc_track_description_list_release: sym!("libvlc_track_description_list_release": unsafe extern "C" fn(*mut VlcTrackDescription)),
            libvlc_video_get_size: sym_opt!("libvlc_video_get_size": unsafe extern "C" fn(*mut c_void, std::ffi::c_uint, *mut std::ffi::c_uint, *mut std::ffi::c_uint) -> c_int),
            libvlc_media_player_get_media: sym_opt!("libvlc_media_player_get_media": unsafe extern "C" fn(*mut c_void) -> *mut c_void),
            libvlc_media_tracks_get: sym_opt!("libvlc_media_tracks_get": unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcMediaTrack) -> std::ffi::c_uint),
            libvlc_media_tracks_release: sym_opt!("libvlc_media_tracks_release": unsafe extern "C" fn(*mut *mut VlcMediaTrack, std::ffi::c_uint)),
            libvlc_video_set_crop_geometry: sym_opt!("libvlc_video_set_crop_geometry": unsafe extern "C" fn(*mut c_void, *const c_char)),
            libvlc_video_get_crop_geometry: sym_opt!("libvlc_video_get_crop_geometry": unsafe extern "C" fn(*mut c_void) -> *mut c_char),
            libvlc_video_take_snapshot: sym_opt!("libvlc_video_take_snapshot": unsafe extern "C" fn(*mut c_void, std::ffi::c_uint, *const c_char, std::ffi::c_uint, std::ffi::c_uint) -> c_int),
            libvlc_renderer_discoverer_new: sym_opt!("libvlc_renderer_discoverer_new": unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void),
            libvlc_renderer_discoverer_release: sym_opt!("libvlc_renderer_discoverer_release": unsafe extern "C" fn(*mut c_void)),
            libvlc_renderer_discoverer_start: sym_opt!("libvlc_renderer_discoverer_start": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_renderer_discoverer_stop: sym_opt!("libvlc_renderer_discoverer_stop": unsafe extern "C" fn(*mut c_void)),
            libvlc_renderer_discoverer_event_manager: sym_opt!("libvlc_renderer_discoverer_event_manager": unsafe extern "C" fn(*mut c_void) -> *mut c_void),
            libvlc_renderer_discoverer_list_get: sym_opt!("libvlc_renderer_discoverer_list_get": unsafe extern "C" fn(*mut c_void, *mut *mut *mut VlcRdDescription) -> usize),
            libvlc_renderer_discoverer_list_release: sym_opt!("libvlc_renderer_discoverer_list_release": unsafe extern "C" fn(*mut *mut VlcRdDescription, usize)),
            libvlc_renderer_item_hold: sym_opt!("libvlc_renderer_item_hold": unsafe extern "C" fn(*mut c_void) -> *mut c_void),
            libvlc_renderer_item_release: sym_opt!("libvlc_renderer_item_release": unsafe extern "C" fn(*mut c_void)),
            libvlc_renderer_item_name: sym_opt!("libvlc_renderer_item_name": unsafe extern "C" fn(*const c_void) -> *const c_char),
            libvlc_renderer_item_type: sym_opt!("libvlc_renderer_item_type": unsafe extern "C" fn(*const c_void) -> *const c_char),
            libvlc_renderer_item_icon_uri: sym_opt!("libvlc_renderer_item_icon_uri": unsafe extern "C" fn(*const c_void) -> *const c_char),
            libvlc_renderer_item_flags: sym_opt!("libvlc_renderer_item_flags": unsafe extern "C" fn(*const c_void) -> c_int),
            libvlc_media_player_set_renderer: sym_opt!("libvlc_media_player_set_renderer": unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int),
            libvlc_media_player_is_seekable: sym_opt!("libvlc_media_player_is_seekable": unsafe extern "C" fn(*mut c_void) -> c_int),
            libvlc_event_attach: sym_opt!("libvlc_event_attach": unsafe extern "C" fn(*mut c_void, c_int, VlcEventCallback, *mut c_void) -> c_int),
            libvlc_event_detach: sym_opt!("libvlc_event_detach": unsafe extern "C" fn(*mut c_void, c_int, VlcEventCallback, *mut c_void)),
            libvlc_log_set: sym_opt!("libvlc_log_set": unsafe extern "C" fn(*mut c_void, crate::player::vlc_log::VlcLogCallback, *mut c_void)),
            libvlc_log_get_context: sym_opt!("libvlc_log_get_context": crate::player::vlc_log::VlcLogGetContext),
            lib,
            deps,
        }
    }

    pub fn version(&self) -> String {
        unsafe {
            let s = (self.libvlc_get_version)();
            if s.is_null() {
                return String::new();
            }
            CStr::from_ptr(s).to_string_lossy().into_owned()
        }
    }

    /// Path of the libvlc that successfully loaded (for the status pane).
    pub fn last_loaded_path() -> Option<PathBuf> {
        LOADED_PATH.lock().ok()?.clone()
    }
}

static LOADED_PATH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// One playback session: an instance, a media, and its player.
#[derive(Clone, Copy)]
pub struct VlcSession {
    pub instance: usize,
    pub media: usize,
    pub media_player: usize,
}

#[cfg(target_os = "windows")]
fn session_video_targets() -> &'static std::sync::Mutex<std::collections::HashMap<usize, usize>> {
    static TARGETS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<usize, usize>>> =
        std::sync::OnceLock::new();
    TARGETS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

#[cfg(target_os = "windows")]
fn record_session_video_target(mp: usize, target: usize) {
    if mp == 0 || target == 0 {
        return;
    }
    let mut map = match session_video_targets().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    map.insert(mp, target);
}

#[cfg(target_os = "windows")]
fn take_session_video_target(mp: usize) -> Option<usize> {
    if mp == 0 {
        return None;
    }
    let mut map = match session_video_targets().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    map.remove(&mp)
}

/// Owned playback session. Dropping releases everything in order.
impl VlcSession {
    /// Start playing `path`, rendering video into `video_target` (a raw
    /// NSView pointer on macOS, 0 for none). The player is created attached
    /// to the target BEFORE `play()` so the vout lands in our view instead
    /// of spawning VLC's own window.
    pub fn open(lib: &VlcLib, path: &str, video_target: usize) -> Result<VlcSession, String> {
        // Standalone constructor: instance created here is kept for the
        // process lifetime (never released — see close()).
        let shared = std::sync::atomic::AtomicUsize::new(0);
        Self::open_shared(lib, &shared, path, video_target, false)
    }

    /// Shared-instance variant: the instance is created once and kept for
    /// the app's lifetime (never released) — see PlayerState::shared_instance.
    pub fn open_shared(
        lib: &VlcLib,
        shared: &std::sync::atomic::AtomicUsize,
        path: &str,
        video_target: usize,
        bypass_menu: bool,
    ) -> Result<VlcSession, String> {
        let c_path = CString::new(path).map_err(|_| "bad path".to_string())?;
        let top_menu_state = if bypass_menu {
            0
        } else {
            match crate::player::bluray_meta::is_disc_top_menu_supported(path) {
                Some(true) => 1,
                Some(false) => 0,
                None => -1,
            }
        };
        CURRENT_DISC_TOP_MENU_SUPPORTED.store(top_menu_state, std::sync::atomic::Ordering::SeqCst);
        CURRENT_SESSION_IS_BLURAY.store(
            is_bluray_media_path(path),
            std::sync::atomic::Ordering::SeqCst,
        );
        *CURRENT_DISC_SOURCE
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((path.to_string(), None));
        let mut args = vec![
            CString::new("--deinterlace=-1").unwrap(), // automatic: only when the stream is interlaced
            CString::new("--deinterlace-mode=yadif2x").unwrap(), // high-quality double-rate
            CString::new("--no-osd").unwrap(),
            // Suppress on-screen snapshot thumbnail popup
            CString::new("--no-snapshot-preview").unwrap(),
            CString::new("--bluray-menu").unwrap(),
            // VLC internal log is routed via the NEBULAE_VLC_LOG shim dylib
            // (libvlc_log_set C callback). The --file-logging / --logfile args
            // are VLC application flags and are silently ignored by libvlc_new.
            CString::new("--verbose=2").unwrap(),
            // Disc and media buffer tuning: 1000ms prevents stutter while avoiding excessive startup lag.
            CString::new("--file-caching=3000").unwrap(),
            CString::new("--network-caching=3000").unwrap(),
            CString::new("--disc-caching=1000").unwrap(),
            CString::new("--live-caching=3000").unwrap(),
        ];
        // Windows must leave mouse-events enabled: VLC's Win32 event thread
        // otherwise drops WM_MOUSEMOVE/button messages, and disables its child
        // window when both mouse and keyboard events are disabled. Keyboard
        // shortcuts remain frontend-owned. Preserve the previous input policy
        // on macOS/Linux, whose native overlay paths handle menu input.
        #[cfg(target_os = "windows")]
        args.push(CString::new("--no-keyboard-events").unwrap());
        #[cfg(not(target_os = "windows"))]
        args.extend([
            CString::new("--no-mouse-events").unwrap(),
            CString::new("--no-keyboard-events").unwrap(),
        ]);
        // HDR tone-mapping for UHD Blu-ray (BT.2020 PQ / ST2084 ->
        // SDR): handled by the vout's OpenGL tone-mapping shader
        // pipeline (VLC 3.0.x has no libplacebo; it lives in the
        // OpenGL vout helper). These variables are inherited by the
        // vout's GL
        // helper; they are NOT among the player-object variables that
        // libvlc_media_player_set_nsobject() resets, so they survive
        // embedding. A --vout pin is deliberately absent: set_nsobject
        // resets the player object's "vout" variable anyway (upstream
        // 3.0.x lib/media_player.c), and the default module probe
        // already selects caopengllayer for an embedded NSView
        // (priority 300 > vout_macosx 250, verified in
        // modules/video_output/caopengllayer.m and macosx.m).
        //
        // Not passed on Windows: the Direct3D 11 vout never reads them. It
        // tone-maps in its own pixel shader (patches/vlc-3.0.23/
        // d3d11-hdr-sdr-tonemap.patch), so the Hable arguments would only
        // suggest a behaviour that does not exist.
        #[cfg(not(target_os = "windows"))]
        args.extend([
            CString::new("--tone-mapping=3").unwrap(), // Hable filmic
            CString::new("--tone-mapping-param=1.0").unwrap(),
            CString::new("--tone-mapping-desat=0.5").unwrap(),
        ]);
        if let Some(plugin_dir) = std::env::var_os("VLC_PLUGIN_PATH") {
            if let Some(plugin_str) = plugin_dir.to_str() {
                if let Ok(arg) = CString::new(format!("--plugin-path={}", plugin_str)) {
                    args.push(arg);
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            // Probe whether any audio output devices are active.
            // On headless servers, VMs, or RDP sessions without redirected audio,
            // waveOutGetNumDevs() returns 0. If 0, VLC's default mmdevice audio output
            // fails and crashes during playback. Passing --aout=adummy avoids the crash.
            #[link(name = "winmm")]
            extern "system" {
                fn waveOutGetNumDevs() -> u32;
            }
            let audio_devs = unsafe { waveOutGetNumDevs() };
            if audio_devs == 0 {
                tracing::warn!("No active audio playback devices detected on Windows (waveOutGetNumDevs=0); using --aout=adummy to prevent mmdevice crash");
                args.push(CString::new("--aout=adummy").unwrap());
            }

            // Subpicture hardware blending in Direct3D 11 causes 1px horizontal and vertical line
            // artifacts around HDMV Interactive Graphics button quads (Fuuka disc menu) due to
            // bilinear sampler edge clamping and quad viewport rasterization boundaries.
            // Disabling Direct3D 11 hardware blending delegates subpicture compositing to VLC core's
            // software blender, which composites bit-perfect subpictures directly into the video
            // buffer before D3D11 presentation, matching macOS behavior and completely eliminating
            // the unwanted lines.
            // Experiment switch (off by default): NEBULAE_ENABLE_D3D11_HW_BLENDING=1 omits this flag.
            let d3d11_exp = std::env::var("NEBULAE_ENABLE_D3D11_HW_BLENDING").ok();
            if should_disable_d3d11_hw_blending(d3d11_exp.as_deref()) {
                args.push(CString::new("--no-direct3d11-hw-blending").unwrap());
            } else {
                tracing::warn!(
                    "EXPERIMENT-NOT-FOR-RELEASE: NEBULAE_ENABLE_D3D11_HW_BLENDING is set; omitting --no-direct3d11-hw-blending"
                );
            }
        }
        let argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr() as *const c_char).collect();
        unsafe {
            let mut instance = shared.load(std::sync::atomic::Ordering::SeqCst) as *mut c_void;
            if instance.is_null() {
                instance = (lib.libvlc_new)(argv.len() as c_int, argv.as_ptr());
                if instance.is_null() {
                    let detail = {
                        let msg_ptr = (lib.libvlc_errmsg)();
                        if !msg_ptr.is_null() {
                            CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
                        } else {
                            "unknown error".to_string()
                        }
                    };
                    return Err(format!("libvlc_new failed: {detail}"));
                }
                shared.store(instance as usize, std::sync::atomic::Ordering::SeqCst);
            }
            // Folder-based disc images must be opened through a disc MRL:
            // libvlc_media_new_path on a directory plays it as a plain
            // filesystem listing (single stream, no titles/chapters, no
            // menu), which is why folder Blu-ray showed no Menu button and
            // no chapter controls. VLC 3 exposes both via bluray:// /
            // dvd://.
            // Diagnostic: route VLC/libbluray/BD-J logs into the rotated app log
            // file (<logs_dir>/nebulae_vlc.log; WARN/ERROR by default, verbose
            // when NEBULAE_VLC_VERBOSE=1). Keep the legacy NEBULAE_VLC_LOG shim
            // override if explicitly set.
            if let Some(shim) = std::env::var_os("NEBULAE_VLC_LOG") {
                install_vlc_log_shim(std::path::Path::new(&shim), instance);
            } else if let Ok(app_paths) = crate::utils::paths::AppPaths::init() {
                crate::player::vlc_log::install(lib, instance, &app_paths.logs_dir);
            }
            let is_dir = std::path::Path::new(path).is_dir();
            let media = if is_dir {
                // Scheme follows the folder CONTENTS: a BDMV child means
                // Blu-ray, a VIDEO_TS child means DVD. The path string alone
                // is misleading — "Blu-ray" in a folder name does not imply
                // a BDMV under the disc root.
                let root = std::path::Path::new(path);
                let scheme = if root.join("BDMV").exists() || root.join("bdmv").exists() {
                    "bluray"
                } else {
                    "dvd"
                };
                let mrl = format_disc_mrl(scheme, path);
                let c_mrl = CString::new(mrl).map_err(|_| "bad path".to_string())?;
                (lib.libvlc_media_new_location)(instance, c_mrl.as_ptr())
            } else {
                (lib.libvlc_media_new_path)(instance, c_path.as_ptr())
            };
            if media.is_null() {
                // Do NOT release `instance` here: it is the shared app-lifetime
                // libvlc instance stored in PlayerState::shared_instance. Releasing
                // it leaves a dangling pointer in the AtomicUsize and causes a
                // use-after-free on the next playback attempt.
                return Err(format!("libvlc could not open {path}"));
            }
            if bypass_menu {
                if let Ok(opt) = CString::new(":no-bluray-menu") {
                    (lib.libvlc_media_add_option)(media, opt.as_ptr());
                }
                if let Ok(opt) = CString::new(":no-dvdnav-menu") {
                    (lib.libvlc_media_add_option)(media, opt.as_ptr());
                }
            }
            let mp = (lib.libvlc_media_player_new_from_media)(media);
            if mp.is_null() {
                (lib.libvlc_media_release)(media);
                return Err("media player creation failed".into());
            }
            if video_target != 0 {
                // Use the platform-correct vout attachment API. Calling
                // set_nsobject on Windows/Linux is a no-op at best; calling
                // the wrong variant on macOS would crash.
                #[cfg(target_os = "macos")]
                {
                    (lib.libvlc_media_player_set_nsobject)(mp, video_target as *mut c_void);
                    // NOTE: set_nsobject clears "vout" (and "avcodec-hw",
                    // "window") on the player (upstream sets them to ""),
                    // which would shadow a --vout libvlc_new arg for every
                    // vout created under this player. This is why no --vout
                    // is passed at all: the default probe selects
                    // caopengllayer for the embedded NSView, and that module
                    // carries the OpenGL tone-mapping pipeline (VLC 3.0.x
                    // has no libplacebo). If a future change ever needs a
                    // forced display module, it
                    // must re-set "vout" here AFTER the embedding call via
                    // var_SetChecked (bound above; VLC_VAR_STRING = 0x0040,
                    // the vlc_value_t union is 8 bytes so the C string
                    // pointer travels as usize).
                }
                #[cfg(target_os = "windows")]
                {
                    record_session_video_target(mp as usize, video_target);
                    (lib.libvlc_media_player_set_hwnd)(mp, video_target as *mut c_void);
                }
                #[cfg(target_os = "linux")]
                {
                    // Linux: video_target is an X11 Window id (u32/u64, cast to
                    // u32 for set_xwindow). Under native Wayland there is no X11
                    // drawable and ensure_overlay already returns an error, so
                    // this branch is never reached on a pure Wayland session.
                    (lib.libvlc_media_player_set_xwindow)(mp, video_target as u32);
                }
            }
            let rc = (lib.libvlc_media_player_play)(mp);
            if rc != 0 {
                #[cfg(target_os = "windows")]
                {
                    (lib.libvlc_media_player_set_hwnd)(mp, std::ptr::null_mut());
                }
                (lib.libvlc_media_player_release)(mp);
                (lib.libvlc_media_release)(media);
                #[cfg(target_os = "windows")]
                if let Some(target) = take_session_video_target(mp as usize) {
                    crate::player::embed_windows::release_session_surface(target);
                }
                return Err(format!("libvlc refused to play {path} (rc={rc})"));
            }
            Ok(VlcSession {
                instance: instance as usize,
                media: media as usize,
                media_player: mp as usize,
            })
        }
    }

    /// Open a playback session directing stream output to a remote renderer item (e.g. Chromecast).
    pub fn open_renderer(
        lib: &VlcLib,
        shared: &std::sync::atomic::AtomicUsize,
        path: &str,
        renderer_item: usize,
        start_time_s: Option<f64>,
    ) -> Result<VlcSession, String> {
        let c_path = CString::new(path).map_err(|_| "bad path".to_string())?;
        unsafe {
            let mut instance = shared.load(std::sync::atomic::Ordering::SeqCst) as *mut c_void;
            if instance.is_null() {
                let mut args = vec![
                    CString::new("--no-osd").unwrap(),
                    CString::new("--no-snapshot-preview").unwrap(),
                ];
                if let Some(plugin_dir) = std::env::var_os("VLC_PLUGIN_PATH") {
                    if let Some(plugin_str) = plugin_dir.to_str() {
                        if let Ok(arg) = CString::new(format!("--plugin-path={}", plugin_str)) {
                            args.push(arg);
                        }
                    }
                }
                let argv: Vec<*const c_char> =
                    args.iter().map(|a| a.as_ptr() as *const c_char).collect();
                instance = (lib.libvlc_new)(argv.len() as c_int, argv.as_ptr());
                if instance.is_null() {
                    return Err("libvlc_new failed".into());
                }
                shared.store(instance as usize, std::sync::atomic::Ordering::SeqCst);
            }

            let media = (lib.libvlc_media_new_path)(instance, c_path.as_ptr());
            if media.is_null() {
                return Err(format!("libvlc could not open {path}"));
            }
            if let Some(st) = start_time_s {
                if st > 0.0 {
                    if let Ok(opt) = CString::new(format!(":start-time={:.3}", st)) {
                        (lib.libvlc_media_add_option)(media, opt.as_ptr());
                    }
                }
            }
            let mp = (lib.libvlc_media_player_new_from_media)(media);
            if mp.is_null() {
                (lib.libvlc_media_release)(media);
                return Err("media player creation failed".into());
            }
            if let Some(set_renderer) = lib.libvlc_media_player_set_renderer {
                if renderer_item != 0 {
                    set_renderer(mp, renderer_item as *mut c_void);
                }
            }
            let rc = (lib.libvlc_media_player_play)(mp);
            if rc != 0 {
                if let Some(set_renderer) = lib.libvlc_media_player_set_renderer {
                    set_renderer(mp, std::ptr::null_mut());
                }
                (lib.libvlc_media_player_release)(mp);
                (lib.libvlc_media_release)(media);
                return Err(format!(
                    "libvlc refused to play {path} on renderer (rc={rc})"
                ));
            }
            Ok(VlcSession {
                instance: instance as usize,
                media: media as usize,
                media_player: mp as usize,
            })
        }
    }

    /// Tear down. Runs on the main thread on macOS (the vout view lives
    /// there); on other platforms any thread is fine.
    pub fn close(&self, lib: &VlcLib) {
        #[cfg(target_os = "windows")]
        let win_target = take_session_video_target(self.media_player);
        unsafe {
            if self.media_player != 0 {
                if let Some(set_renderer) = lib.libvlc_media_player_set_renderer {
                    set_renderer(self.media_player as *mut c_void, std::ptr::null_mut());
                }
                (lib.libvlc_media_player_stop)(self.media_player as *mut c_void);
                // libvlc_media_player_stop is synchronous in VLC 3.x — it
                // blocks until the player reaches Stopped. The polling loop
                // that followed was redundant and is removed.
                #[cfg(target_os = "windows")]
                {
                    (lib.libvlc_media_player_set_hwnd)(
                        self.media_player as *mut c_void,
                        std::ptr::null_mut(),
                    );
                }
                (lib.libvlc_media_player_release)(self.media_player as *mut c_void);
            }
            if self.media != 0 {
                (lib.libvlc_media_release)(self.media as *mut c_void);
            }
            // The libvlc instance is SHARED (PlayerState::shared_instance):
            // releasing it runs libxml2's global xmlCleanupParser, which
            // races the next session's metadata parsing and aborts the
            // process. Keep it for the app's lifetime.
        }
        #[cfg(target_os = "windows")]
        if let Some(target) = win_target {
            crate::player::embed_windows::release_session_surface(target);
        }
    }

    /// Offload VLC stop+release to a background OS thread so the tokio
    /// executor is not blocked during BD-J/disc teardown (which can take
    /// 10–20 s on Blu-ray titles).
    ///
    /// **Call this only after the caller has already zeroed the corresponding
    /// pointers in `PlayerState`** so no background helper can reach the live
    /// pointers while they are being torn down here.
    ///
    /// `lib` must be an `Arc` so it stays alive until the thread finishes.
    ///
    /// `teardown_in_flight` (B7 0.2.9-rc) is incremented before the thread
    /// spawns and decremented when it finishes (or immediately if the spawn
    /// fails), so a new open can wait for the teardown instead of colliding
    /// with it inside libvlc's object locks. The caller passes
    /// `&PlayerState::teardown_in_flight`.
    pub fn close_in_background(
        self,
        lib: std::sync::Arc<VlcLib>,
        teardown_in_flight: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        // Transfer raw pointer values as plain usize so they cross the thread
        // boundary without triggering Send checks on *mut c_void.
        let mp = self.media_player;
        let md = self.media;
        #[cfg(target_os = "windows")]
        let win_target = take_session_video_target(mp);
        // Count the teardown BEFORE spawning so a waiter can never miss it
        // (the thread may finish fast).
        teardown_in_flight.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let thread_counter = std::sync::Arc::clone(&teardown_in_flight);
        let spawned = std::thread::Builder::new()
            .name("vlc-teardown".into())
            .spawn(move || {
                let t = std::time::Instant::now();
                tracing::info!("[perf] vlc-teardown: started (mp={mp:#x}, md={md:#x})");
                unsafe {
                    if mp != 0 {
                        let t_stop = std::time::Instant::now();
                        (lib.libvlc_media_player_stop)(mp as *mut c_void);
                        tracing::info!(
                            "[perf] vlc-teardown: libvlc_media_player_stop elapsed={}ms",
                            t_stop.elapsed().as_millis()
                        );
                        #[cfg(target_os = "windows")]
                        {
                            let t_hwnd = std::time::Instant::now();
                            (lib.libvlc_media_player_set_hwnd)(
                                mp as *mut c_void,
                                std::ptr::null_mut(),
                            );
                            tracing::info!(
                                "[perf] vlc-teardown: libvlc_media_player_set_hwnd elapsed={}ms",
                                t_hwnd.elapsed().as_millis()
                            );
                        }
                        let t_rel = std::time::Instant::now();
                        (lib.libvlc_media_player_release)(mp as *mut c_void);
                        tracing::info!(
                            "[perf] vlc-teardown: libvlc_media_player_release elapsed={}ms",
                            t_rel.elapsed().as_millis()
                        );
                    }
                    if md != 0 {
                        let t_md = std::time::Instant::now();
                        (lib.libvlc_media_release)(md as *mut c_void);
                        tracing::info!(
                            "[perf] vlc-teardown: libvlc_media_release elapsed={}ms",
                            t_md.elapsed().as_millis()
                        );
                    }
                }
                #[cfg(target_os = "windows")]
                if let Some(target) = win_target {
                    let t_surf = std::time::Instant::now();
                    crate::player::embed_windows::release_session_surface(target);
                    tracing::info!(
                        "[perf] vlc-teardown: release_session_surface elapsed={}ms",
                        t_surf.elapsed().as_millis()
                    );
                }
                tracing::info!(
                    "[perf] vlc-teardown thread: total elapsed={}ms",
                    t.elapsed().as_millis()
                );
                // Release the waiter (see teardown_in_flight) LAST, after
                // every libvlc call and surface release is done.
                thread_counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        if spawned.is_err() {
            // If the thread fails to spawn, the pointers leak but the app
            // does not freeze. Release the waiter so an open does not wait
            // for a teardown that will never run.
            teardown_in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            tracing::warn!("[perf] vlc-teardown: thread failed to spawn; pointers leak");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vlc_event_ffi_abi_layout() {
        assert_eq!(std::mem::size_of::<VlcEvent>(), 32);
        assert_eq!(std::mem::size_of::<VlcEventUnion>(), 16);
        assert_eq!(std::mem::align_of::<VlcEvent>(), 8);
        assert_eq!(std::mem::align_of::<VlcEventUnion>(), 8);
        assert_eq!(LIBVLC_RENDERER_DISCOVERER_ITEM_ADDED, 0x502);
        assert_eq!(LIBVLC_RENDERER_DISCOVERER_ITEM_DELETED, 0x503);
    }

    #[test]
    fn test_format_disc_mrl_windows_drive_and_spaces() {
        let mrl =
            format_disc_mrl_windows("bluray", r"V:\Blu-ray\Fuuka (2017) Funimation\FUUKA_CS_D1");
        assert_eq!(
            mrl,
            "bluray:///V:/Blu-ray/Fuuka%20%282017%29%20Funimation/FUUKA_CS_D1"
        );
    }

    #[test]
    fn test_format_disc_mrl_windows_dvd() {
        let mrl = format_disc_mrl_windows(
            "dvd",
            r"C:\Users\administrator\Downloads\Banner of the Stars III OVA (2005) R2J\DISC1",
        );
        assert_eq!(
            mrl,
            "dvd:///C:/Users/administrator/Downloads/Banner%20of%20the%20Stars%20III%20OVA%20%282005%29%20R2J/DISC1"
        );
    }

    #[test]
    fn test_encode_mrl_path_unix() {
        let path = "/Volumes/Media/Fuuka (2017)/FUUKA_CS_D1";
        let encoded = encode_mrl_path(path);
        assert_eq!(encoded, "/Volumes/Media/Fuuka%20%282017%29/FUUKA_CS_D1");
    }

    // --- resolve_poll_timing: zero-length and time-jump fallbacks ----------

    fn feature_titles() -> Vec<TitleSnapshot> {
        vec![
            snap(Some("Menu"), 0, 0),
            snap(Some("Feature"), 0, 7_213_066),
        ]
    }

    #[test]
    fn poll_timing_direct_when_libvlc_reports_normally() {
        let titles = feature_titles();
        let (t, l, src) = resolve_poll_timing(82_000, 7_213_066, 1, Some((&titles, 1)), Some(0.01));
        assert_eq!((t, l), (82_000, 7_213_066));
        assert_eq!(src, PollTimingSource::Direct);
    }

    #[test]
    fn poll_timing_falls_back_to_title_duration_on_zero_length() {
        // Glass Fleet D1: get_length=0 for the whole feature, title list has
        // the correct duration (measured 2026-11-27).
        let titles = feature_titles();
        let (t, l, src) = resolve_poll_timing(1_557_340, 0, 1, Some((&titles, 1)), None);
        assert_eq!((t, l), (1_557_340, 7_213_066));
        assert_eq!(src, PollTimingSource::TitleDurationFallback);
    }

    #[test]
    fn poll_timing_zero_length_untouched_without_a_matching_snapshot() {
        // Current title mismatch, missing snapshot entry, or zero duration:
        // report libvlc's values as-is rather than inventing a length.
        let titles = feature_titles();
        let (t, l, src) = resolve_poll_timing(1_557_340, 0, 1, Some((&titles, 0)), None);
        assert_eq!((t, l), (1_557_340, 0));
        assert_eq!(src, PollTimingSource::Direct);

        let empty: Vec<TitleSnapshot> = vec![];
        let (_t, l, src) = resolve_poll_timing(1_557_340, 0, 1, Some((&empty, 1)), None);
        assert_eq!(l, 0);
        assert_eq!(src, PollTimingSource::Direct);

        let zero = vec![snap(Some("Feature"), 0, 0)];
        let (t, l, src) = resolve_poll_timing(1_557_340, 0, 0, Some((&zero, 0)), None);
        assert_eq!((t, l), (1_557_340, 0));
        assert_eq!(src, PollTimingSource::Direct);
    }

    #[test]
    fn poll_timing_negative_time_is_derived_from_position_fraction() {
        let titles = feature_titles();
        // dvdnav jump: time went negative while the position fraction is sane.
        let (t, l, src) = resolve_poll_timing(-1, 0, 1, Some((&titles, 1)), Some(0.25));
        assert_eq!((t, l), (1_803_266, 7_213_066)); // 0.25 * 7_213_066 = 1,803,266.5 -> 1_803_266
        assert_eq!(src, PollTimingSource::PositionFractionFallback);
    }

    #[test]
    fn poll_timing_time_beyond_length_is_derived_from_position_fraction() {
        let titles = feature_titles();
        // dvdnav jump: time reported past the end of the feature.
        let (t, l, src) =
            resolve_poll_timing(9_000_000, 7_213_066, 1, Some((&titles, 1)), Some(0.5));
        assert_eq!((t, l), (3_606_533, 7_213_066));
        assert_eq!(src, PollTimingSource::PositionFractionFallback);
    }

    #[test]
    fn poll_timing_keeps_garbage_time_when_no_position_is_available() {
        // Without get_position (older runtime) the length fallback still
        // applies; the time is reported as libvlc gave it rather than
        // derived from nothing.
        let titles = feature_titles();
        let (t, l, src) = resolve_poll_timing(9_000_000, 0, 1, Some((&titles, 1)), None);
        assert_eq!((t, l), (9_000_000, 7_213_066));
        assert_eq!(src, PollTimingSource::TitleDurationFallback);
    }

    #[test]
    fn poll_timing_ignores_out_of_range_position_fractions() {
        let titles = feature_titles();
        let (_t, l, src) = resolve_poll_timing(-1, 0, 1, Some((&titles, 1)), Some(1.5));
        assert_eq!(src, PollTimingSource::TitleDurationFallback);
        assert_eq!(l, 7_213_066);
    }

    // --- main_feature_title: the disc-restream feature picker --------------

    #[test]
    fn main_feature_picks_the_longest_real_title() {
        let titles = vec![
            snap(Some("Menu"), INPUT_TITLE_MENU | INPUT_TITLE_INTERACTIVE, 0),
            snap(Some("Feature"), 0, 7_213_066),
            snap(Some("Extra"), 0, 1_800_000),
        ];
        assert_eq!(main_feature_title(&titles), Some(1));
    }

    #[test]
    fn main_feature_prefers_non_menu_on_equal_duration() {
        let titles = vec![
            snap(Some("Loop"), INPUT_TITLE_MENU, 500_000),
            snap(Some("Feature"), 0, 500_000),
        ];
        assert_eq!(main_feature_title(&titles), Some(1));
    }

    #[test]
    fn main_feature_none_without_a_real_title() {
        assert_eq!(main_feature_title(&[]), None);
        let menus = vec![snap(Some("Menu"), INPUT_TITLE_MENU, 0)];
        assert_eq!(main_feature_title(&menus), None);
    }

    fn snap(name: Option<&str>, flags: u32, duration_ms: i64) -> TitleSnapshot {
        TitleSnapshot {
            duration_ms,
            flags,
            name: name.map(String::from),
        }
    }

    /// Title list VLC's bluray demux builds with menus enabled for a disc with
    /// one HDMV title (Gundam Narrative as logged: First Play 36 s, interactive).
    fn bd_menu_layout(first_play_ms: i64) -> Vec<TitleSnapshot> {
        vec![
            snap(
                Some("Top Menu"),
                INPUT_TITLE_MENU | INPUT_TITLE_INTERACTIVE,
                0,
            ),
            snap(None, INPUT_TITLE_INTERACTIVE, 0),
            snap(Some("First Play"), INPUT_TITLE_INTERACTIVE, first_play_ms),
        ]
    }

    #[test]
    fn first_play_is_identified_from_the_menu_layout() {
        let titles = bd_menu_layout(36_000);
        assert_eq!(
            classify_current_title(&titles, 2),
            TitleKind::FirstPlay {
                duration_ms: 36_000
            }
        );
        // Length unknown until the First Play playlist starts.
        assert_eq!(
            classify_current_title(&bd_menu_layout(0), 2),
            TitleKind::FirstPlay { duration_ms: 0 }
        );
    }

    #[test]
    fn menu_and_feature_titles_are_not_first_play() {
        let titles = bd_menu_layout(36_000);
        assert_eq!(classify_current_title(&titles, 0), TitleKind::Menu);
        assert_eq!(
            classify_current_title(&titles, 1),
            TitleKind::Other { duration_ms: 0 }
        );
    }

    #[test]
    fn duration_or_position_alone_never_identifies_first_play() {
        // A short intro clip and the last entry of a list without the
        // Top Menu / "First Play" layout stay `Other`.
        let mut titles = bd_menu_layout(36_000);
        titles[1] = snap(None, INPUT_TITLE_INTERACTIVE, 60_000);
        assert_eq!(
            classify_current_title(&titles, 1),
            TitleKind::Other {
                duration_ms: 60_000
            }
        );
        let dvd_like = vec![snap(None, 0, 5_400_000), snap(None, 0, 90_000)];
        assert_eq!(
            classify_current_title(&dvd_like, 1),
            TitleKind::Other {
                duration_ms: 90_000
            }
        );
    }

    #[test]
    fn first_play_name_without_the_menu_layout_is_not_enough() {
        let mut titles = bd_menu_layout(36_000);
        titles[0] = snap(Some("Title 0"), INPUT_TITLE_INTERACTIVE, 0);
        assert_eq!(
            classify_current_title(&titles, 2),
            TitleKind::Other {
                duration_ms: 36_000
            }
        );
        // "First Play" on a title that is not the last entry.
        let mut titles = bd_menu_layout(36_000);
        titles[1] = snap(Some("First Play"), INPUT_TITLE_INTERACTIVE, 36_000);
        assert_eq!(
            classify_current_title(&titles, 1),
            TitleKind::Other {
                duration_ms: 36_000
            }
        );
    }

    #[test]
    fn localized_or_missing_first_play_name_fails_closed() {
        let mut titles = bd_menu_layout(36_000);
        titles[2] = snap(Some("Premier lancement"), INPUT_TITLE_INTERACTIVE, 36_000);
        assert_eq!(
            classify_current_title(&titles, 2),
            TitleKind::Other {
                duration_ms: 36_000
            }
        );
        titles[2] = snap(None, INPUT_TITLE_INTERACTIVE, 36_000);
        assert_eq!(
            classify_current_title(&titles, 2),
            TitleKind::Other {
                duration_ms: 36_000
            }
        );
        // VLC's own spelling is matched case-insensitively and trimmed.
        titles[2] = snap(Some(" first PLAY "), INPUT_TITLE_INTERACTIVE, 36_000);
        assert_eq!(
            classify_current_title(&titles, 2),
            TitleKind::FirstPlay {
                duration_ms: 36_000
            }
        );
    }

    #[test]
    fn unavailable_title_state_is_unknown() {
        let titles = bd_menu_layout(36_000);
        assert_eq!(classify_current_title(&titles, -1), TitleKind::Unknown);
        assert_eq!(classify_current_title(&titles, 3), TitleKind::Unknown);
        assert_eq!(classify_current_title(&[], 0), TitleKind::Unknown);
    }

    #[test]
    fn first_play_skip_requires_every_condition() {
        let fp = TitleKind::FirstPlay {
            duration_ms: 36_000,
        };
        assert!(first_play_skip_allowed(true, fp, false, false));
        // No authored menu to reach.
        assert!(!first_play_skip_allowed(false, fp, false, false));
        // Feature playback is active.
        assert!(!first_play_skip_allowed(true, fp, true, false));
        // One skip per session.
        assert!(!first_play_skip_allowed(true, fp, false, true));
        // First Play playlist not started: the seek would be a no-op.
        assert!(!first_play_skip_allowed(
            true,
            TitleKind::FirstPlay { duration_ms: 0 },
            false,
            false
        ));
        // Anything that is not positively First Play.
        for kind in [
            TitleKind::Unknown,
            TitleKind::Menu,
            TitleKind::Other {
                duration_ms: 36_000,
            },
        ] {
            assert!(!first_play_skip_allowed(true, kind, false, false));
        }
    }

    #[test]
    fn menu_visibility_combines_bluray_ground_truth_and_index_bdmv_support() {
        let titles = bd_menu_layout(36_000);

        // 1. Patched Blu-ray ground truth open (`BD_EVENT_MENU = 1`):
        //    - Title 0 Top Menu -> true
        //    - Title 1 (Popup Menu or non-0 root menu) -> true
        //    - First Play studio intro (index 2) -> false
        assert!(resolve_menu_title_visibility(
            &titles,
            0,
            Some(true),
            Some(true)
        ));
        assert!(resolve_menu_title_visibility(
            &titles,
            1,
            Some(true),
            Some(false)
        ));
        assert!(!resolve_menu_title_visibility(
            &titles,
            2,
            Some(true),
            Some(true)
        ));

        // 2. Patched Blu-ray ground truth closed (`BD_EVENT_MENU = 0`):
        //    vetoes VLC's spoofed `set_title(0)` announcement.
        assert!(!resolve_menu_title_visibility(
            &titles,
            0,
            Some(false),
            Some(true)
        ));

        // 3. Unpatched libVLC / DVD (`bluray_open == None`):
        //    - DVD (`top_menu_supported == None`) trusts `INPUT_TITLE_MENU`
        //    - Blu-ray with `index.bdmv` `id_ref == 0xFFFF` (`Some(false)`) rejects placeholder title[0]
        assert!(resolve_menu_title_visibility(&titles, 0, None, None));
        assert!(resolve_menu_title_visibility(&titles, 0, None, Some(true)));
        assert!(!resolve_menu_title_visibility(
            &titles,
            0,
            None,
            Some(false)
        ));
    }

    #[test]
    fn dvd_menu_visibility_ignores_poisoned_bluray_menu_open() {
        let dvd_titles = vec![
            TitleSnapshot {
                duration_ms: 300_000,
                flags: 0x03,
                name: Some("DVD Menu".to_string()),
            },
            TitleSnapshot {
                duration_ms: 1_500_000,
                flags: 0x00,
                name: Some("Title 1".to_string()),
            },
        ];

        assert!(resolve_menu_title_visibility(
            &dvd_titles,
            0,
            Some(false),
            None
        ));
        assert!(!resolve_menu_title_visibility(
            &dvd_titles,
            1,
            Some(false),
            None
        ));
    }

    #[test]
    fn uhd_bluray_menu_point_scaling_and_dll_detection() {
        assert_eq!(
            scale_uhd_bluray_menu_point(960, 540, 0, 0, 1920, 1080),
            (480, 270)
        );
        assert_eq!(
            scale_uhd_bluray_menu_point(900, 500, 100, 50, 1700, 950),
            (500, 275)
        );
        assert_eq!(scale_uhd_bluray_menu_point(10, 20, 0, 0, 0, 0), (10, 20));

        assert!(!dll_contains_uhd_mouse_scaling(&[]));

        let mut patched = vec![0u8; 64];
        patched[8..12].copy_from_slice(&3840u32.to_le_bytes());
        patched[24..28].copy_from_slice(&2160u32.to_le_bytes());
        assert!(dll_contains_uhd_mouse_scaling(&patched));

        let mut too_far = vec![0u8; 512];
        too_far[8..12].copy_from_slice(&3840u32.to_le_bytes());
        too_far[400..404].copy_from_slice(&2160u32.to_le_bytes());
        assert!(!dll_contains_uhd_mouse_scaling(&too_far));
    }

    #[test]
    fn iso_magic_distinguishes_dvd_and_bluray_paths() {
        let dir = std::env::temp_dir().join(format!("nebulae_iso_detect_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dvd_iso = dir.join("DVD_DISC.ISO");
        let bd_iso = dir.join("UHD_DISC.iso");
        std::fs::write(&dvd_iso, b"header...DVDVIDEO-VMG...footer").unwrap();
        std::fs::write(&bd_iso, b"header...INDX0300...footer").unwrap();

        assert!(!is_bluray_media_path(&dvd_iso.to_string_lossy()));
        assert!(is_bluray_media_path(&bd_iso.to_string_lossy()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Returns `true` when Nebulae should pass `--no-direct3d11-hw-blending` on
/// Windows (the default shipped behavior). Setting the off-by-default
/// experiment env var `NEBULAE_ENABLE_D3D11_HW_BLENDING` to `1`, `true`, or
/// `yes` (case-insensitive) omits the flag so Windows testers can compare
/// D3D11 hardware subpicture blending against software blending (ASI-48/49).
#[allow(dead_code)]
pub(crate) fn should_disable_d3d11_hw_blending(env_val: Option<&str>) -> bool {
    !matches!(
        env_val.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

#[cfg(test)]
mod vlc_d3d11_experiment_tests {
    use super::should_disable_d3d11_hw_blending;

    #[test]
    fn d3d11_hw_blending_stays_disabled_by_default() {
        assert!(should_disable_d3d11_hw_blending(None));
        assert!(should_disable_d3d11_hw_blending(Some("")));
        assert!(should_disable_d3d11_hw_blending(Some("0")));
        assert!(should_disable_d3d11_hw_blending(Some("false")));
        assert!(!should_disable_d3d11_hw_blending(Some("1")));
        assert!(!should_disable_d3d11_hw_blending(Some("true")));
        assert!(!should_disable_d3d11_hw_blending(Some("YES")));
    }
}
