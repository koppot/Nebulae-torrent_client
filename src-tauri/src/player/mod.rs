//! Embedded playback built on VLC's engine library (libVLC).
//!
//! ONE media player for everything the user plays: video files, DVD and
//! Blu-ray disc images. libVLC is the only engine in the codebase with real
//! DVD menu support (mpv removed menus upstream years ago), and on macOS the
//! video renders into a native view layered above the webview so playback
//! lives inside Nebulae's own window with Nebulae's own controls - the VLC
//! application interface is never shown.
//!
//! libVLC itself is NOT bundled: it is loaded at runtime from the user's
//! installed VLC (VLC.app on macOS, the standard Windows/Linux installs).
//! Bundling VLC would relicense the whole app under GPL and ship ~200 MB of
//! plugins nobody needs duplicated.

pub mod airplay_macos;
pub mod device;
pub mod disc_restream;
pub mod engine;
pub mod hls_cast;
pub mod output;

#[cfg(target_os = "macos")]
pub use embed_macos::{
    apply_window_corner_radius, begin_window_drag, ensure_overlay, fit_player_window_to_aspect,
    leave_fullscreen_if_active, miniaturize, set_active_crop, set_overlay_hidden,
    set_window_corner_radius, sync_frame, toggle_fullscreen, update_blackout_state,
    window_close_native, window_is_maximized_native, window_maximize_toggle_native,
    window_minimize_native,
};
pub mod bluray_meta;
pub mod dvd_meta;
pub mod feature_lock;
pub mod letterbox;
pub mod menu_watch;
pub mod vlc_log;

#[cfg(target_os = "windows")]
pub use embed_windows::{
    apply_window_corner_radius, begin_window_drag, ensure_overlay, fit_player_window_to_aspect,
    leave_fullscreen_if_active, miniaturize, set_active_crop, set_overlay_hidden,
    set_video_surface_always_on_top, set_window_corner_radius, sync_frame, toggle_fullscreen,
    update_blackout_state, window_close_native, window_is_maximized_native,
    window_maximize_toggle_native, window_minimize_native,
};

#[cfg(target_os = "linux")]
pub use embed_linux::{
    apply_window_corner_radius, begin_window_drag, ensure_overlay, fit_player_window_to_aspect,
    leave_fullscreen_if_active, miniaturize, set_active_crop, set_overlay_hidden,
    set_window_corner_radius, sync_frame, toggle_fullscreen, update_blackout_state,
    window_close_native, window_is_maximized_native, window_maximize_toggle_native,
    window_minimize_native,
};

#[cfg(target_os = "macos")]
pub(crate) mod embed_macos;

#[cfg(target_os = "windows")]
pub(crate) mod embed_windows;

#[cfg(target_os = "linux")]
pub(crate) mod embed_linux;

use std::sync::atomic::AtomicUsize;
use std::sync::Mutex;

/// Global playback state shared by the Tauri commands.
///
/// Raw pointers are stored as `usize` because the NSView must only ever be
/// touched on the main thread (we re-cast inside `run_on_main_thread`), and
/// `Retained<NSView>` is `!Send`.
#[derive(Default)]
pub struct PlayerState {
    /// macOS: raw `NSView*` of the video overlay layering above the webview.
    pub overlay_view: AtomicUsize,
    /// macOS: raw `NebulaeEDRScreenObserver*` for screen-change notifications.
    /// Stored as AtomicUsize because Retained<EDRScreenObserver> is !Send.
    /// Lives for the process lifetime, like the overlay view itself.
    pub edr_observer: AtomicUsize,
    /// macOS: latches true once the EDR dynamic-range flag has actually been
    /// applied to the VLC video layer for the current session. Reset on each
    /// new session; the player poll retries until the layer exists.
    pub edr_applied: std::sync::atomic::AtomicBool,
    /// Indicates whether the active session is playing HDR / UHD content.
    /// Used by embed_macos to configure ITU-R BT.2100 PQ color space on the
    /// video layer instead of standard sRGB.
    pub is_hdr: std::sync::atomic::AtomicBool,
    /// Indicates whether the active session is playing in direct main-feature mode
    /// with menus bypassed (via :no-bluray-menu and :no-dvdnav-menu).
    pub bypass_menu: std::sync::atomic::AtomicBool,
    /// Indicates whether the active player session is currently at an authored disc menu.
    pub at_menu: std::sync::atomic::AtomicBool,
    /// The loaded libVLC, created on first use.
    pub lib: Mutex<Option<std::sync::Arc<engine::VlcLib>>>,
    /// libvlc_instance_t*
    pub instance: Mutex<usize>,
    /// libvlc_media_t*
    pub media: Mutex<usize>,
    /// libvlc_media_player_t*
    pub media_player: Mutex<usize>,
    /// Set once playback starts; lets `player_poll` report "ended" exactly once.
    pub started: Mutex<bool>,
    /// ONE libvlc instance shared by every session for the app's lifetime:
    /// releasing an instance (old behavior) runs libxml2's global
    /// xmlCleanupParser, which races the next session's metadata parsing
    /// and aborts (malloc "pointer being freed was not allocated" on Play).
    pub shared_instance: AtomicUsize,
    /// What the owner asked to play (may be a folder) — kept so "return to
    /// disc menu" can restart playback fresh when dvdnav ignores set_title.
    pub current_path: Mutex<Option<String>>,
    /// The resolved playback target (ISO/VIDEO_TS root) of the session.
    pub current_resolved: Mutex<Option<String>>,
    /// Guard around every VLC call that uses the media-player pointer and
    /// around the session teardown that releases it: background helpers
    /// (menu watcher) must never call into a released player. Held for the
    /// duration of each call, never across waits.
    pub media_player_cell: std::sync::Mutex<()>,
    /// Monotonic session generation: bumped by stop_session and by every
    /// successful open. Background helpers (liveness probe) capture the
    /// generation at spawn and must bail out when it changes, so a stale
    /// helper can never act on a session that replaced the one it was
    /// started for.
    pub session_gen: AtomicUsize,
    /// Serializes session open and teardown calls so concurrent open requests
    /// cannot race and create duplicate concurrent playback sessions.
    pub open_lock: tokio::sync::Mutex<()>,
    /// How many VLC teardowns (stop+release) are currently running on
    /// background "vlc-teardown" threads (Windows only; the sync macOS/Linux
    /// close path never increments this). B7 0.2.9-rc: a new open waits for
    /// this to reach 0 before touching libvlc, because every session shares
    /// ONE libvlc instance and calling into it while the old stop is still
    /// inside libvlc's object locks blocks the open for the whole teardown
    /// (BD-J stop measured at 9-20 s, once 37 s). Incremented by
    /// VlcSession::close_in_background before the thread spawns, decremented
    /// when the thread finishes (or immediately if it failed to spawn).
    /// Arc so the background thread can own a clone (the thread needs 'static).
    pub teardown_in_flight: std::sync::Arc<AtomicUsize>,
    /// Encoded black-bar cropping state.
    pub framing: Mutex<FramingState>,
    /// Last poll transition state logged: (gen, title, at_menu, playing) for bounded diagnostics.
    pub last_logged_poll_state: Mutex<Option<(u64, i32, bool, bool)>>,
    /// Last (session_gen, title) for which a poll length/time fallback was
    /// logged, so the fallback diagnostic is logged once per title, not once
    /// per second.
    pub last_length_fallback_log: Mutex<Option<(u64, i32)>>,
    /// Active disc restream (Part 6 "Play on Device" for authored discs):
    /// a SECOND media player + media on the shared libvlc instance streaming
    /// the main feature over HTTP. `None` when no restream runs.
    pub disc_restream: Mutex<Option<disc_restream::DiscRestream>>,
    /// DVD title the viewer just asked for with the step-title control. The
    /// main-feature lock (`feature_lock`) takes it so that it follows the
    /// viewer instead of pulling playback back. Cleared with every session.
    pub feature_lock_request: Mutex<Option<i32>>,
    /// Output coordinator tracking routing between local VLC, native AirPlay, and Google Cast.
    pub output_coordinator: Mutex<output::OutputCoordinator>,
    /// Bounded discovery manager for remote playback renderers (Chromecast, etc.).
    pub discovery_manager: Mutex<Option<device::DiscoveryManager>>,
    /// Active casting session state and truthful handoff/playback tracker.
    pub casting_state: Mutex<device::CastingSessionState>,
}

/// Consecutive agreeing samples after which framing sampling stops.
const STABLE_SAMPLES_TO_SETTLE: u32 = 2;

/// Black-bar measurement and crop tracking state for the active session.
pub struct FramingState {
    pub tracker: letterbox::CropTracker,
    pub title: i32,
    pub applied: Option<letterbox::Bars>,
    pub sampling: bool,
    pub pending: Option<letterbox::BarObservation>,
    pub last_sample_at: Option<std::time::Instant>,
    pub source: (u32, u32),
    pub sar: f64,
    pub window_fitted_aspect: Option<f64>,
    pub settled: bool,
    pub stable_samples: u32,
    pub polls_since_reassert: u32,
}

impl FramingState {
    pub fn reset(&mut self) {
        self.tracker.reset();
        self.title = -1;
        self.applied = None;
        self.sampling = false;
        self.pending = None;
        self.last_sample_at = None;
        self.source = (0, 0);
        self.sar = 1.0;
        self.window_fitted_aspect = None;
        self.settled = false;
        self.stable_samples = 0;
        self.polls_since_reassert = 0;
    }

    pub fn forget_measurements(&mut self) {
        self.tracker.reset();
        self.applied = None;
        self.pending = None;
        self.sampling = false;
        self.settled = false;
        self.stable_samples = 0;
        self.polls_since_reassert = 0;
    }

    /// Feeds one snapshot observation to the tracker and returns the crop to apply,
    /// if this observation confirmed one.
    ///
    /// Sampling stops as soon as a crop is applied: later snapshots show the cropped
    /// picture and cannot say anything new about the encoded bars. Without a crop,
    /// sampling stops once the full frame is confirmed.
    pub fn accept(&mut self, obs: letterbox::BarObservation) -> Option<letterbox::Bars> {
        match self.tracker.observe(obs) {
            letterbox::CropAction::Set(bars) => {
                self.applied = Some(bars);
                self.stable_samples = 0;
                self.settled = true;
                Some(bars)
            }
            letterbox::CropAction::Stable => {
                self.stable_samples += 1;
                if self.stable_samples >= STABLE_SAMPLES_TO_SETTLE {
                    self.settled = true;
                }
                None
            }
            letterbox::CropAction::None => None,
        }
    }

    pub fn source_display_aspect(&self) -> Option<f64> {
        let (w, h) = self.source;
        if w == 0 || h == 0 {
            None
        } else {
            Some((w as f64 / h as f64) * self.sar)
        }
    }
}

impl Default for FramingState {
    fn default() -> Self {
        Self {
            tracker: letterbox::CropTracker::new(letterbox::DEFAULT_CONFIRMATIONS),
            title: -1,
            applied: None,
            sampling: false,
            pending: None,
            last_sample_at: None,
            source: (0, 0),
            sar: 1.0,
            window_fitted_aspect: None,
            settled: false,
            stable_samples: 0,
            polls_since_reassert: 0,
        }
    }
}

/// C13 (D9): a mouse click landing on the video surface may pull the main
/// window back to the foreground only when the main window is actually shown
/// and not minimized. If the surface is ever left visible while the main
/// window is hidden or iconic (for example over a borderless game), activating
/// Nebulae would minimize or cover the other application, so it is suppressed.
pub fn surface_click_may_reforeground(main_visible: bool, main_iconic: bool) -> bool {
    main_visible && !main_iconic
}

#[cfg(test)]
mod c13_focus_guard_tests {
    use super::surface_click_may_reforeground;

    #[test]
    fn surface_click_reforegrounds_only_when_main_is_shown_and_not_minimized() {
        // Normal case: main window shown and restored — a click on the video
        // surface may re-foreground the app (direct user interaction).
        assert!(surface_click_may_reforeground(true, false));
        // Surface still visible while the main window is minimized (e.g. over
        // a borderless game): activating Nebulae would minimize the game.
        assert!(!surface_click_may_reforeground(true, true));
        // Main window hidden (player closed but surface leaked visible).
        assert!(!surface_click_may_reforeground(false, false));
        assert!(!surface_click_may_reforeground(false, true));
    }
}

#[cfg(test)]
mod framing_state_tests {
    use super::letterbox::{BarObservation, Bars};
    use super::FramingState;

    fn uhd_bars(top: u32, bottom: u32) -> Bars {
        Bars {
            top,
            bottom,
            left: 0,
            right: 0,
            frame_width: 3840,
            frame_height: 2160,
            sar: 1.0,
        }
    }

    #[test]
    fn a_confirmed_crop_is_applied_once_and_sampling_stops() {
        let mut fs = FramingState::default();
        let crop = uhd_bars(44, 40);

        assert_eq!(fs.accept(BarObservation::Bars(crop)), None);
        assert!(!fs.settled, "one sample is not a confirmation");

        assert_eq!(fs.accept(BarObservation::Bars(crop)), Some(crop));
        assert_eq!(fs.applied, Some(crop));
        assert!(fs.settled, "no further snapshots once the crop is applied");
    }

    #[test]
    fn cropped_snapshots_leave_the_applied_crop_alone() {
        let mut fs = FramingState::default();
        let crop = uhd_bars(44, 40);
        fs.accept(BarObservation::Bars(crop));
        fs.accept(BarObservation::Bars(crop));

        for _ in 0..30 {
            assert_eq!(fs.accept(BarObservation::NoBars), None);
            assert_eq!(fs.accept(BarObservation::Unknown), None);
        }
        assert_eq!(fs.applied, Some(crop));
        assert_eq!(fs.tracker.applied(), Some(crop));
        assert!(fs.settled);
    }

    #[test]
    fn ambiguous_observations_never_apply_or_settle() {
        let mut fs = FramingState::default();
        for _ in 0..50 {
            assert_eq!(fs.accept(BarObservation::Unknown), None);
        }
        assert_eq!(fs.applied, None);
        assert!(!fs.settled);
    }

    #[test]
    fn a_confirmed_full_frame_settles_without_a_crop() {
        let mut fs = FramingState::default();
        for _ in 0..3 {
            assert_eq!(fs.accept(BarObservation::NoBars), None);
        }
        assert_eq!(fs.applied, None);
        assert!(fs.settled);
    }

    #[test]
    fn a_title_or_menu_change_forgets_the_crop() {
        let mut fs = FramingState::default();
        let crop = uhd_bars(44, 40);
        fs.accept(BarObservation::Bars(crop));
        fs.accept(BarObservation::Bars(crop));
        fs.window_fitted_aspect = Some(1.85);

        fs.forget_measurements();
        assert_eq!(fs.applied, None);
        assert_eq!(fs.tracker.applied(), None);
        assert!(!fs.settled);
        assert!(fs.pending.is_none());

        // The next title is measured from scratch: one sample confirms nothing.
        let other = uhd_bars(0, 0);
        assert_eq!(fs.accept(BarObservation::Bars(other)), None);
        assert_eq!(fs.applied, None);
    }

    #[test]
    fn media_change_resets_all_framing_state() {
        let mut fs = FramingState::default();
        let crop = uhd_bars(44, 40);
        fs.title = 2;
        fs.source = (3840, 2160);
        fs.sar = 1.0;
        fs.accept(BarObservation::Bars(crop));
        fs.accept(BarObservation::Bars(crop));
        fs.window_fitted_aspect = Some(1.85);
        fs.polls_since_reassert = 12;

        fs.reset();

        assert_eq!(fs.title, -1);
        assert_eq!(fs.applied, None);
        assert_eq!(fs.tracker.applied(), None);
        assert_eq!(fs.source, (0, 0));
        assert_eq!(fs.window_fitted_aspect, None);
        assert_eq!(fs.polls_since_reassert, 0);
        assert!(!fs.settled && !fs.sampling && fs.pending.is_none());
    }
}
