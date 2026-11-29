//! macOS: native video overlay layered BELOW the webview.
//!
//! The overlay is a plain black NSView added to the main window's content
//! view positioned below the WKWebView. libVLC renders the video INTO this
//! view (`libvlc_media_player_set_nsobject`), so playback happens inside
//! Nebulae's own window. The window and webview are transparent while the
//! player is up (the frontend unmounts its opaque shell), so the video
//! shows through and the frontend's floating control bar draws over it.
//!
//! NOTE: the view must NOT be layer-backed — libVLC's `caopengllayer` vout
//! attaches its own layer to the view and refuses/breaks on views that
//! already manage a layer (observed: video renders black).
//!
//! All view work happens on the main thread (Tauri's `run_on_main_thread`);
//! the frontend drives position/size with `player_sync_viewport`.
//!
//! HDR: When the window is on an Apple Silicon XDR display, the content
//! view's layer has `wantsExtendedDynamicRangeContent = YES` enabled so
//! the underlying caopengllayer can emit values above 1.0. The window
//! listens for screen changes and re-applies this when the window moves
//! between displays.

use objc2::rc::Retained;
use objc2::{class, sel, MainThreadOnly};
use objc2_app_kit::{
    NSEvent, NSEventModifierFlags, NSView, NSWindow, NSWindowDidChangeScreenNotification,
    NSWindowOrderingMode,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use tauri::{AppHandle, Manager};

// The overlay NSView sits BELOW the webview, so mouse and keyboard events
// reach the frontend first; the native subclass stays as a fallback for
// first-responder keyboard input and provides native drag/fullscreen when
// the video view is the responder (e.g. after a menu-click handoff).
objc2::define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "NebulaeVideoOverlayView"]
    struct VideoOverlayView;

    impl VideoOverlayView {
        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(this: &VideoOverlayView, event: &NSEvent) {
            if event.clickCount() >= 2 {
                // Borderless windows ignore toggleFullScreen: unless their
                // collection behavior advertises fullscreen support, so use
                // the manual frame/style-mask toggle.
                if let Some(win) = this.window() {
                    let app_opt = overlay_app();
                    toggle_fullscreen_win(&win, app_opt);
                    // Notify the frontend — same event emitted by the public
                    // toggle_fullscreen() path (button / F key).
                    if let Some(app) = app_opt {
                        use tauri::Emitter;
                        let is_fs = FULLSCREEN_ON.load(Ordering::SeqCst);
                        let radius = if is_fs { 0.0 } else { 10.0 };
                        apply_window_corner_radius(app, radius);
                        let _ = app.emit("player://fullscreen-changed", is_fs);
                    }
                }
            } else if let Some(win) = this.window() {
                // Become first responder so keyDown reaches us (keyboard
                // controls).
                let _: bool = objc2::msg_send![&*win, makeFirstResponder: this];
                let is_fs = FULLSCREEN_ON.load(Ordering::SeqCst);
                if !is_fs {
                    let at_menu = overlay_app()
                        .map(|app| {
                            app.state::<crate::player::PlayerState>()
                                .at_menu
                                .load(Ordering::SeqCst)
                        })
                        .unwrap_or(false);
                    if !at_menu {
                        let _: () = objc2::msg_send![&*win, performWindowDragWithEvent: event];
                    }
                }
            }
        }

        #[unsafe(method(keyDown:))]
        unsafe fn key_down(this: &VideoOverlayView, event: &NSEvent) {
            if let Some(app) = overlay_app() {
                if let Some(key) = native_key_name(event) {
                    use tauri::Emitter;
                    let _ = app.emit("player-native-key", key);
                    return;
                }
            }
            let _: () = objc2::msg_send![super(this), keyDown: event];
        }

        #[unsafe(method(acceptsFirstResponder))]
        unsafe fn accepts_first_responder(this: &VideoOverlayView) -> bool {
            let _ = this;
            true // receive keyDown when the user interacts with the video
        }

        #[unsafe(method(hitTest:))]
        unsafe fn hit_test(this: &VideoOverlayView, point: NSPoint) -> *mut NSView {
            let _ = this;
            let _ = point;
            // The view sits BELOW the webview; webview hit-testing wins.
            objc2::msg_send![this, self]
        }
    }
);

// Single module-level storage for the AppHandle used by native key forwarding.
// Two function-local statics with the same name are distinct memory — using
// separate locals means overlay_app_init writes one cell and overlay_app reads
// a different empty cell, so overlay_app always returns None.
static OVERLAY_APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

fn overlay_app() -> Option<&'static AppHandle> {
    OVERLAY_APP.get()
}

/// Handle for cross-module use (e.g. the poll-driven EDR retry in the
/// player commands). None until the first overlay is created.
pub(crate) fn overlay_app_handle() -> Option<&'static AppHandle> {
    OVERLAY_APP.get()
}

fn overlay_app_init(app: AppHandle) {
    let _ = OVERLAY_APP.set(app);
}

extern "C" {
    fn CGColorSpaceCreateWithName(name: *const std::ffi::c_void) -> *mut std::ffi::c_void;
    fn CGColorSpaceRelease(space: *mut std::ffi::c_void);
    #[allow(dead_code)]
    static kCGColorSpaceDisplayP3: *const std::ffi::c_void;
    static kCGColorSpaceSRGB: *const std::ffi::c_void;
}

/// The `CADynamicRange` constants (`CADynamicRangeHigh`, `CADynamicRangeStandard`)
/// are macOS 26.0-only symbols (`API_AVAILABLE(macos(26.0))` in QuartzCore).
/// Statically importing them makes every link against an older SDK fail with
/// undefined symbols (the macos-15-intel runner's Xcode 16.4 ships the macOS 15
/// SDK) and turns them into eager dyld binds, so a minos-11.0 binary would
/// refuse to launch on macOS < 26. Resolve them at runtime instead: `dlsym`
/// returns the address of the exported global, whose value is the constant
/// `NSString` object (`CADynamicRange` is an `NSString` typedef). `None` means
/// the running system lacks the symbol and the layer keeps its default range.
unsafe fn dynamic_range_constant(name: &str) -> Option<&'static objc2_quartz_core::CADynamicRange> {
    let Ok(c_name) = std::ffi::CString::new(name) else {
        return None;
    };
    let slot = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c_name.as_ptr()) };
    if slot.is_null() {
        return None;
    }
    let object = unsafe { *(slot as *const *const objc2_quartz_core::CADynamicRange) };
    (!object.is_null()).then(|| unsafe { &*object })
}

/// Apply EDR (Extended Dynamic Range) settings and colorspace to a CALayer.
///
/// Follows MacLC 1.3 `caopengllayer.m:1303-1340` for SDR tone-mapped output:
/// - When `_is_hdr` is true:
///   The custom `libcaopengllayer_plugin.dylib` OpenGL fragment shader evaluates
///   the ACES filmic tone-mapping curve and transforms BT.2020 PQ
///   into BT.709 (gamma 2.2). We tag the layer with `kCGColorSpaceSRGB`,
///   `wantsExtendedDynamicRangeContent = false`, and `preferredDynamicRange = CADynamicRangeStandard`.
///   This ensures macOS WindowServer interprets the tone-mapped 8-bit framebuffer
///   accurately without compositor clipping or washed-out colors.
/// - When `_is_hdr` is false (SDR Blu-ray / DVD):
///   `colorspace = kCGColorSpaceSRGB`, standard dynamic range.
pub(crate) unsafe fn apply_edr_to_layer(layer: &CALayer, _is_hdr: bool) {
    // 1. Extended Dynamic Range content opt-in: false because shader tone-maps to SDR [0, 1]
    #[allow(deprecated)]
    layer.setWantsExtendedDynamicRangeContent(false);

    // 2. Modern dynamic range preference (macOS 26+; symbol resolved at runtime)
    if layer.respondsToSelector(sel!(setPreferredDynamicRange:)) {
        if let Some(standard) = dynamic_range_constant("CADynamicRangeStandard") {
            layer.setPreferredDynamicRange(standard);
        }
    }

    // 3. Headroom configuration (macOS 14+)
    if layer.respondsToSelector(sel!(setContentsHeadroom:)) {
        let _: () = objc2::msg_send![layer, setContentsHeadroom: 1.0f64];
    }

    // 4. Tone map mode (macOS 15+)
    // Disable Core Animation automatic tone mapping so WindowServer does not
    // double-tonemap or compress our shader-rendered SDR sRGB layer.
    if layer.respondsToSelector(sel!(setToneMapMode:)) {
        let mode = objc2_foundation::NSString::from_str("never");
        let _: () = objc2::msg_send![layer, setToneMapMode: &*mode];
    }

    // 5. Colorspace (supported on CAOpenGLLayer and CAMetalLayer)
    // Our custom fragment shader tone-maps BT.2020 PQ to standard sRGB / BT.709
    // SDR color space with gamma 2.2. Tagging the layer with kCGColorSpaceSRGB ensures
    // macOS WindowServer displays 100% accurate, rich, saturated colors without gamut clipping.
    if layer.respondsToSelector(sel!(setColorspace:)) {
        let cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        if !cs.is_null() {
            let _: () = objc2::msg_send![layer, setColorspace: cs];
            CGColorSpaceRelease(cs);
        }
    }
}

/// Apply EDR to the VLC-owned video layer attached to the overlay view.
/// Returns true when a layer was found and configured.
///
/// The overlay NSView is deliberately NOT layer-backed (VLC's caopengllayer
/// vout refuses views that manage their own layer), so the overlay's own
/// layer is nil. The vout instead inserts its own layer-backed VLCVideoLayerView
/// as a SUBVIEW (modules/video_output/caopengllayer.m, Open(): addSubview:),
/// and that subview's layer IS the CAOpenGLLayer the video renders into. That is
/// the layer that carries preferredDynamicRange, wantsExtendedDynamicRangeContent,
/// contentsHeadroom, and colorspace for native HDR headroom on XDR displays.
///
/// The video subview is created asynchronously when the vout opens (after the
/// decoder starts), so a call right after play() usually finds nothing yet;
/// callers retry via maybe_apply_edr until it reports true. Idempotent.
#[cfg(target_os = "macos")]
pub unsafe fn apply_edr_to_video_layer(app: &AppHandle) -> bool {
    let state = app.state::<crate::player::PlayerState>();
    let ptr = state.overlay_view.load(std::sync::atomic::Ordering::SeqCst);
    if ptr == 0 {
        return false;
    }
    let is_hdr = state.is_hdr.load(std::sync::atomic::Ordering::SeqCst);
    let view = &*(ptr as *mut NSView);

    let mut gl_layer_found = false;

    // Apply EDR dynamic range properties to the hosting overlay view's layer
    if let Some(layer) = view.layer() {
        apply_edr_to_layer(&layer, is_hdr);
        if layer.respondsToSelector(sel!(setColorspace:)) {
            gl_layer_found = true;
        }
    }

    // Traverse the subview tree to find the actual video rendering layer
    // (the layer that responds to setColorspace:, specifically VLCCAOpenGLLayer).
    // We only return true (latching edr_applied) when that target layer is found and configured.
    unsafe fn visit_view_for_edr(v: &NSView, is_hdr: bool, found: &mut bool) {
        if let Some(layer) = v.layer() {
            apply_edr_to_layer(&layer, is_hdr);
            if layer.respondsToSelector(sel!(setColorspace:)) {
                *found = true;
            }
        }
        let subviews = v.subviews();
        for sub in subviews.iter() {
            visit_view_for_edr(&sub, is_hdr, found);
        }
    }

    let subviews = view.subviews();
    for sub in subviews.iter() {
        visit_view_for_edr(&sub, is_hdr, &mut gl_layer_found);
    }

    if gl_layer_found {
        tracing::info!(
            "[player] EDR/HDR video layer (VLCCAOpenGLLayer) configured: is_hdr={is_hdr}"
        );
    }

    gl_layer_found
}

/// Apply EDR to the video layer once per playback session. Cheap to call
/// from any thread and on every player poll: it dispatches to the main
/// thread only until the layer has actually been found and configured, and
/// PlayerState::edr_applied latches the success. No timers or sleeps: the
/// frontend's existing 1 Hz poll is the retry cadence.
#[cfg(target_os = "macos")]
pub fn maybe_apply_edr(app: &AppHandle) {
    let state = app.state::<crate::player::PlayerState>();
    if state.edr_applied.load(Ordering::SeqCst) {
        return;
    }
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let applied = unsafe { apply_edr_to_video_layer(&app2) };
        if applied {
            app2.state::<crate::player::PlayerState>()
                .edr_applied
                .store(true, Ordering::SeqCst);
        }
    });
}

/// Force re-application of EDR and colorspace to the video layer,
/// bypassing the edr_applied check. Used when transitioning from SDR to HDR
/// (e.g. menu to UHD feature).
#[cfg(target_os = "macos")]
pub fn force_apply_edr(app: &AppHandle) {
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let applied = unsafe { apply_edr_to_video_layer(&app2) };
        if applied {
            app2.state::<crate::player::PlayerState>()
                .edr_applied
                .store(true, Ordering::SeqCst);
        }
    });
}

// Observer for NSWindow.didChangeScreenNotification. Re-applies EDR settings
// when the window moves between displays with different dynamic range
// capabilities.
objc2::define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NebulaeEDRScreenObserver"]
    struct EDRScreenObserver;

    impl EDRScreenObserver {
        #[unsafe(method(screenDidChange:))]
        unsafe fn screen_did_change(&self, _notification: *mut std::ffi::c_void) {
            if let Some(app) = crate::player::embed_macos::overlay_app() {
                if let Some(win) = app.get_webview_window("main") {
                    if let Ok(raw) = win.ns_window() {
                        let ns_win = raw as *mut NSWindow;
                        apply_edr_to_window(&*ns_win);
                        if FULLSCREEN_ON.load(Ordering::SeqCst) {
                            if let Some(screen) = (*ns_win).screen() {
                                let f = screen.frame();
                                let _: () = objc2::msg_send![&*ns_win, setFrame: f, display: true];
                            }
                            refresh_blackout_windows(app, &*ns_win);
                        }
                    }
                }
                // Re-apply EDR to the VLC-owned video layer on screen change
                // (XDR vs non-XDR displays have different dynamic range).
                let _ = apply_edr_to_video_layer(app);
            }
        }
    }
);

/// Apply EDR settings to a window's content view layer.
unsafe fn apply_edr_to_window(win: &NSWindow) {
    let Some(content) = win.contentView() else {
        return;
    };
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        #[allow(deprecated)]
        layer.setWantsExtendedDynamicRangeContent(true);
        if layer.respondsToSelector(sel!(setPreferredDynamicRange:)) {
            if let Some(high) = dynamic_range_constant("CADynamicRangeHigh") {
                layer.setPreferredDynamicRange(high);
            }
        }
    }
}

/// Translate a native key event into the frontend's key-name vocabulary.
fn native_key_name(event: &NSEvent) -> Option<String> {
    let flags = event.modifierFlags();
    if flags.intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option,
    ) {
        return None;
    }
    let chars = event.charactersIgnoringModifiers()?.to_string();
    match chars.as_str() {
        " " => Some(" ".to_string()),
        "\r" => Some("Enter".to_string()),
        "\x1b" => Some("Escape".to_string()),
        "\u{f700}" => Some("ArrowUp".to_string()),
        "\u{f701}" => Some("ArrowDown".to_string()),
        "\u{f702}" => Some("ArrowLeft".to_string()),
        "\u{f703}" => Some("ArrowRight".to_string()),
        other => Some(other.to_string()),
    }
}

pub fn ensure_overlay(app: &AppHandle) -> Result<usize, String> {
    overlay_app_init(app.clone());
    let existing = app
        .state::<crate::player::PlayerState>()
        .overlay_view
        .load(std::sync::atomic::Ordering::SeqCst);
    if existing != 0 {
        return Ok(existing);
    }

    let app2 = app.clone();
    let (tx, rx) = mpsc::channel::<Result<usize, String>>();
    app.run_on_main_thread(move || {
        let res = attach_main_window_view(&app2);
        let _ = tx.send(res);
    })
    .map_err(|e| format!("main thread unavailable: {e}"))?;
    let view_ptr = rx
        .recv()
        .map_err(|_| "main thread callback lost".to_string())??;

    app.state::<crate::player::PlayerState>()
        .overlay_view
        .store(view_ptr, std::sync::atomic::Ordering::SeqCst);
    Ok(view_ptr)
}

/// Saved window frame for leaving fullscreen (boxed NSRect pointer).
static SAVED_BOX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Whether the player window is currently in our manual fullscreen.
static FULLSCREEN_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Window frame saved while the player reshapes the window to 16:9.
static PLAYER_FRAME_BOX: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Saved presentation options prior to entering fullscreen.
static SAVED_PRESENTATION_OPTIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
/// Pointers to active blackout windows created on non-playback displays.
static BLACKOUT_WINDOWS: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

fn is_blackout_enabled(app: &AppHandle) -> bool {
    app.try_state::<std::sync::Arc<crate::db::Database>>()
        .and_then(|db| db.get_setting("user_settings_json").ok().flatten())
        .and_then(|json| {
            serde_json::from_str::<crate::commands::settings::UserSettings>(&json).ok()
        })
        .map(|s| s.blackout_other_displays_in_fullscreen)
        .unwrap_or(true)
}

unsafe fn apply_fullscreen_presentation() {
    let app_class = match objc2::runtime::AnyClass::get(c"NSApplication") {
        Some(c) => c,
        None => return,
    };
    let ns_app: *mut objc2::runtime::AnyObject = objc2::msg_send![app_class, sharedApplication];
    if ns_app.is_null() {
        return;
    }
    let cur_opts: usize = objc2::msg_send![ns_app, presentationOptions];
    SAVED_PRESENTATION_OPTIONS.store(cur_opts, Ordering::SeqCst);
    // NSApplicationPresentationAutoHideDock (1) | NSApplicationPresentationAutoHideMenuBar (4) = 5
    let fs_opts: usize = 1 | 4;
    let _: () = objc2::msg_send![ns_app, setPresentationOptions: fs_opts];
}

unsafe fn restore_fullscreen_presentation() {
    let app_class = match objc2::runtime::AnyClass::get(c"NSApplication") {
        Some(c) => c,
        None => return,
    };
    let ns_app: *mut objc2::runtime::AnyObject = objc2::msg_send![app_class, sharedApplication];
    if ns_app.is_null() {
        return;
    }
    let saved_opts = SAVED_PRESENTATION_OPTIONS.swap(0, Ordering::SeqCst);
    let _: () = objc2::msg_send![ns_app, setPresentationOptions: saved_opts];
}

unsafe fn close_blackout_windows() {
    let mut wins = match BLACKOUT_WINDOWS.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    for ptr in wins.drain(..) {
        let win = ptr as *mut objc2::runtime::AnyObject;
        if !win.is_null() {
            let nil: *mut std::ffi::c_void = std::ptr::null_mut();
            let _: () = objc2::msg_send![win, orderOut: nil];
            let _: () = objc2::msg_send![win, close];
        }
    }
}

unsafe fn refresh_blackout_windows(app: &AppHandle, main_win: &NSWindow) {
    close_blackout_windows();
    if !FULLSCREEN_ON.load(Ordering::SeqCst) || !is_blackout_enabled(app) {
        return;
    }
    let screen_class = match objc2::runtime::AnyClass::get(c"NSScreen") {
        Some(c) => c,
        None => return,
    };
    let screens: *mut objc2::runtime::AnyObject = objc2::msg_send![screen_class, screens];
    if screens.is_null() {
        return;
    }
    let count: usize = objc2::msg_send![screens, count];
    if count <= 1 {
        // Single display: no blackout needed
        return;
    }
    let win_screen: *mut objc2::runtime::AnyObject = objc2::msg_send![main_win, screen];
    let win_class = match objc2::runtime::AnyClass::get(c"NSWindow") {
        Some(c) => c,
        None => return,
    };
    let color_class = match objc2::runtime::AnyClass::get(c"NSColor") {
        Some(c) => c,
        None => return,
    };
    let black_color: *mut objc2::runtime::AnyObject = objc2::msg_send![color_class, blackColor];

    let mut new_wins = Vec::new();
    for idx in 0..count {
        let sc: *mut objc2::runtime::AnyObject = objc2::msg_send![screens, objectAtIndex: idx];
        if sc.is_null() || sc == win_screen {
            continue;
        }
        let frame: NSRect = objc2::msg_send![sc, frame];
        let alloc_win: *mut objc2::runtime::AnyObject = objc2::msg_send![win_class, alloc];
        let black_win: *mut objc2::runtime::AnyObject = objc2::msg_send![
            alloc_win,
            initWithContentRect: frame,
            styleMask: 0usize, // NSWindowStyleMaskBorderless
            backing: 2usize,   // NSBackingStoreBuffered
            defer: false
        ];
        if black_win.is_null() {
            continue;
        }
        let _: () = objc2::msg_send![black_win, setBackgroundColor: black_color];
        let _: () = objc2::msg_send![black_win, setOpaque: true];
        let _: () = objc2::msg_send![black_win, setHasShadow: false];
        let _: () = objc2::msg_send![black_win, setIgnoresMouseEvents: false];
        let _: () = objc2::msg_send![black_win, setHidesOnDeactivate: false];
        let collection_behavior: usize = 1 | 256; // canJoinAllSpaces | fullScreenAuxiliary
        let _: () = objc2::msg_send![black_win, setCollectionBehavior: collection_behavior];
        let _: () = objc2::msg_send![black_win, setLevel: 0usize];
        let _: () = objc2::msg_send![black_win, orderFrontRegardless];
        new_wins.push(black_win as usize);
    }
    if let Ok(mut g) = BLACKOUT_WINDOWS.lock() {
        *g = new_wins;
    }
}

unsafe fn restore_player_window_frame(win: &NSWindow) {
    let raw = PLAYER_FRAME_BOX.load(Ordering::SeqCst) as *mut NSRect;
    if !raw.is_null() {
        let f = *raw;
        let _: () = objc2::msg_send![win, setFrame: f, display: true];
        let _ = Box::from_raw(raw);
        PLAYER_FRAME_BOX.store(0, Ordering::SeqCst);
    }
}

/// Enter/leave fullscreen for the borderless player window by moving the
/// frame only. The native toggleFullScreen: animation ignores borderless
/// windows, and setting NSWindowStyleMaskFullScreen on one aborts the
/// process (NSPerformVisuallyAtomicChange) — so never touch the style mask.
unsafe fn toggle_fullscreen_win(win: &NSWindow, app: Option<&AppHandle>) {
    if FULLSCREEN_ON.load(Ordering::SeqCst) {
        FULLSCREEN_ON.store(false, Ordering::SeqCst);
        restore_fullscreen_presentation();
        close_blackout_windows();
        // Leaving fullscreen: restore the saved frame.
        let raw = SAVED_BOX.load(Ordering::SeqCst) as *mut NSRect;
        if !raw.is_null() {
            let f = *raw;
            let _: () = objc2::msg_send![win, setFrame: f, display: true];
        }
    } else {
        let ptr = Box::into_raw(Box::new(win.frame()));
        let old = SAVED_BOX.swap(ptr as usize, Ordering::SeqCst) as *mut NSRect;
        if !old.is_null() {
            let _ = Box::from_raw(old);
        }
        if let Some(screen) = win.screen() {
            let f = screen.frame();
            let _: () = objc2::msg_send![win, setFrame: f, display: true];
        }
        FULLSCREEN_ON.store(true, Ordering::SeqCst);
        apply_fullscreen_presentation();
        if let Some(app_handle) = app {
            refresh_blackout_windows(app_handle, win);
        }
    }
}

pub fn leave_fullscreen_if_active(app: &AppHandle) {
    if !FULLSCREEN_ON.load(Ordering::SeqCst) {
        return;
    }
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        unsafe {
            let ns_win = raw as *mut NSWindow;
            if ns_win.is_null() {
                return;
            }
            if FULLSCREEN_ON.load(Ordering::SeqCst) {
                toggle_fullscreen_win(&*ns_win, Some(&app2));
                apply_window_corner_radius(&app2, 10.0);
                use tauri::Emitter;
                let _ = app2.emit("player://fullscreen-changed", false);
            }
        }
    });
}

pub fn update_blackout_state(app: &AppHandle) {
    if !FULLSCREEN_ON.load(Ordering::SeqCst) {
        return;
    }
    let app2 = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        unsafe {
            let ns_win = raw as *mut NSWindow;
            if !ns_win.is_null() {
                refresh_blackout_windows(&app2, &*ns_win);
            }
        }
    });
}

/// Toggle fullscreen for the player window (F key / fullscreen button /
/// double-click). Sets the corner radius to 0 in fullscreen, 3 px out.
/// Miniaturize (yellow traffic light) the main window. Commanded from the
/// webview dot controls on the borderless player window. Honors the
/// `minimize_to_tray` setting: when enabled, hides the window to the tray
/// instead of minimizing it to the Dock.
pub fn miniaturize(app: &AppHandle) -> Result<(), String> {
    let minimize_to_tray = app
        .try_state::<std::sync::Arc<crate::db::Database>>()
        .and_then(|db| db.get_setting("user_settings_json").ok().flatten())
        .and_then(|json| {
            serde_json::from_str::<crate::commands::settings::UserSettings>(&json).ok()
        })
        .map(|s| s.minimize_to_tray)
        .unwrap_or(false);

    if minimize_to_tray {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
            return Ok(());
        }
        return Err("main window not found".into());
    }

    let app2 = app.clone();
    app.run_on_main_thread(move || {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        unsafe {
            let ns_win = raw as *mut NSWindow;
            if ns_win.is_null() {
                return;
            }
            let nil: *mut std::ffi::c_void = std::ptr::null_mut();
            let _: () = objc2::msg_send![&*ns_win, miniaturize: nil];
        }
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

pub fn toggle_fullscreen(app: &AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        unsafe {
            let ns_win = raw as *mut NSWindow;
            if ns_win.is_null() {
                return;
            }
            toggle_fullscreen_win(&*ns_win, Some(&app2));
            let is_fs = FULLSCREEN_ON.load(Ordering::SeqCst);
            let radius = if is_fs { 0.0 } else { 10.0 };
            apply_window_corner_radius(&app2, radius);
            // Notify the frontend: Tauri's win.isFullscreen() always returns
            // false for borderless windows toggled via manual frame resize.
            // The frontend listens on this event to keep its icon in sync.
            use tauri::Emitter;
            let _ = app2.emit("player://fullscreen-changed", is_fs);
        }
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

/// Begin a native window drag. Tauri's startDragging (async IPC) fails to
/// move borderless windows on current macOS; a synthetic left-mouse-down
/// handed to performWindowDragWithEvent on the MAIN thread works reliably.
pub fn begin_window_drag(app: &AppHandle) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        let ns_win = raw as *mut NSWindow;
        if ns_win.is_null() {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let ns_app = objc2_app_kit::NSApplication::sharedApplication(mtm);
        if let Some(event) = ns_app.currentEvent() {
            unsafe {
                let _: () = objc2::msg_send![ns_win, performWindowDragWithEvent: &*event];
            }
        } else {
            let _ = win.start_dragging();
        }
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

fn attach_main_window_view(app: &AppHandle) -> Result<usize, String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "main window not found".to_string())?;
    let raw = win.ns_window().map_err(|e| format!("no NSWindow: {e}"))?;
    let webview_raw = win.ns_view().map_err(|e| format!("no NSView: {e}"))?;
    unsafe {
        let ns_win: *mut NSWindow = raw as *mut NSWindow;
        if ns_win.is_null() {
            return Err("NSWindow pointer is null".into());
        }
        let content = (*ns_win)
            .contentView()
            .ok_or_else(|| "window has no contentView".to_string())?;
        // Slightly rounded window corners (owner): the borderless window is
        // square by default; rounding the content view's layer clips the
        // webview and the video overlay to the same radius.
        content.setWantsLayer(true);
        if let Some(layer) = content.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
        }
        let bounds = content.bounds();
        let mtm = MainThreadMarker::new().ok_or("not on main thread")?;
        let view: Retained<VideoOverlayView> = objc2::msg_send![VideoOverlayView::alloc(mtm), init];
        view.setFrame(bounds);
        view.setHidden(true);
        // The video view sits BELOW the webview (owner: controls must float
        // OVER the video). The window and webview are transparent while the
        // player is up, so the video shows through and the frontend's
        // floating control bar draws on top.
        let webview_ptr = webview_raw as *mut NSView;
        assert!(!webview_ptr.is_null(), "webview NSView is null");
        let webview = &*webview_ptr;
        content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, Some(webview));
        // Intentionally leak one overlay view for the process lifetime;
        // repeated play/stop reuses it.

        // Configure EDR (Extended Dynamic Range) headroom tracking for
        // Apple Silicon XDR displays. We set the content view's layer flag
        // which allows the caopengllayer vout to emit HDR values above 1.0
        // without clipping when the window is on an XDR display.
        // Source: MacLC 1.3, modules/video_output/apple/VLCSampleBufferDisplay.m
        apply_edr_to_window(&*ns_win);

        // Register for window screen-change notifications so EDR settings are
        // re-applied when the window moves between displays with different
        // dynamic range capabilities. The observer is tied to this specific
        // window and stored in PlayerState for cleanup.
        let observer: Retained<EDRScreenObserver> =
            objc2::msg_send![EDRScreenObserver::alloc(mtm), init];
        let nc: *mut objc2::runtime::AnyObject =
            objc2::msg_send![class!(NSNotificationCenter), defaultCenter];
        let _: () = objc2::msg_send![
            nc,
            addObserver: &*observer as *const EDRScreenObserver as *mut objc2::runtime::AnyObject,
            selector: sel!(screenDidChange:),
            name: NSWindowDidChangeScreenNotification,
            object: ns_win as *mut objc2::runtime::AnyObject
        ];
        if let Some(ns_string_class) = objc2::runtime::AnyClass::get(c"NSString") {
            let param_notif_name: *mut objc2::runtime::AnyObject = objc2::msg_send![
                ns_string_class,
                stringWithUTF8String: c"NSApplicationDidChangeScreenParametersNotification".as_ptr()
            ];
            let nil_obj: *mut objc2::runtime::AnyObject = std::ptr::null_mut();
            let _: () = objc2::msg_send![
                nc,
                addObserver: &*observer as *const EDRScreenObserver as *mut objc2::runtime::AnyObject,
                selector: sel!(screenDidChange:),
                name: param_notif_name,
                object: nil_obj
            ];
        }
        // Store the observer in PlayerState for bookkeeping. Like the
        // overlay view, it is intentionally leaked for the process lifetime:
        // the window and view outlive individual sessions, so removing the
        // observer at session stop (the old behavior) silently disabled
        // screen-change EDR re-application for every later session, because
        // ensure_overlay reuses the view and never re-registers.
        app.state::<crate::player::PlayerState>()
            .edr_observer
            .store(Retained::into_raw(observer) as usize, Ordering::SeqCst);

        Ok(Retained::into_raw(view) as usize)
    }
}

/// Round the window corners (owner): 4 px for the media/manager UI, 3 px
/// while the player is up, 0 in fullscreen.
pub fn set_window_corner_radius(app: &AppHandle, radius: f64) -> Result<(), String> {
    let app2 = app.clone();
    app.run_on_main_thread(move || unsafe {
        apply_window_corner_radius(&app2, radius);
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

/// # Safety
///
/// Modifies NSView / CALayer properties on macOS and must be invoked on the main Cocoa thread.
pub unsafe fn apply_window_corner_radius(app: &AppHandle, radius: f64) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let Ok(raw) = win.ns_window() else {
        return;
    };
    let ns_win = raw as *mut NSWindow;
    let Some(content) = (*ns_win).contentView() else {
        return;
    };
    content.setWantsLayer(true);
    if let Some(layer) = content.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
}

/// Reshape the player window to match the confirmed active picture aspect ratio.
///
/// Dispatched to the main thread asynchronously. If fullscreen is active, leaves
/// the window untouched so fullscreen presentation and scaling remain unaffected.
pub fn fit_player_window_to_aspect(app: &AppHandle, aspect: f64) -> Result<(), String> {
    if !aspect.is_finite() || !(0.5..=4.0).contains(&aspect) {
        return Err(format!("implausible aspect {aspect}"));
    }
    let app2 = app.clone();
    app.run_on_main_thread(move || unsafe {
        let Some(win) = app2.get_webview_window("main") else {
            return;
        };
        let Ok(raw) = win.ns_window() else {
            return;
        };
        let ns_win = raw as *mut NSWindow;
        if ns_win.is_null() || FULLSCREEN_ON.load(Ordering::SeqCst) {
            return;
        }

        let f = (*ns_win).frame();
        if f.size.width < 100.0 {
            return;
        }

        let new_h = (f.size.width / aspect).round();
        if (new_h - f.size.height).abs() < 2.0 {
            return;
        }

        let mut new_y = f.origin.y + (f.size.height - new_h);
        let mut new_x = f.origin.x;
        let mut new_w = f.size.width;
        let mut final_h = new_h;

        if let Some(screen) = (*ns_win).screen() {
            let vis = screen.visibleFrame();
            if final_h > vis.size.height {
                final_h = vis.size.height;
                new_w = (final_h * aspect).round();
                new_x = f.origin.x + (f.size.width - new_w) / 2.0;
            }
            if new_y < vis.origin.y {
                new_y = vis.origin.y;
            }
            if new_y + final_h > vis.origin.y + vis.size.height {
                new_y = vis.origin.y + vis.size.height - final_h;
            }
            if new_x < vis.origin.x {
                new_x = vis.origin.x;
            }
            if new_x + new_w > vis.origin.x + vis.size.width {
                new_x = vis.origin.x + vis.size.width - new_w;
            }
        }

        let new_frame = NSRect::new(NSPoint::new(new_x, new_y), NSSize::new(new_w, final_h));
        let _: () = objc2::msg_send![&*ns_win, setFrame: new_frame, display: true];
        tracing::info!(
            "[player] framing: window fitted to aspect {:.3}:1 ({}x{})",
            aspect,
            new_w,
            final_h
        );
    })
    .map_err(|e| e.to_string())
}

pub fn set_active_crop(_app: &AppHandle, _crop: Option<crate::player::letterbox::Bars>) {}

/// Show/hide the overlay without tearing the view down.
///
/// Waits for the main thread to apply the change: callers are the async
/// VLC lifecycle commands, and the vout must never attach to a view that
/// is still hidden (a dead black rectangle). Never call from the main
/// thread itself — the wait would deadlock.
///
/// The wait is BOUNDED (2s): an unbounded wait here hung `player_close`
/// forever when the main thread stopped servicing callbacks, trapping the
/// frontend in the dead player UI (its store only closed once the invoke
/// resolved). On timeout the closure stays queued and applies when the
/// main thread recovers; the session lifecycle moves on without it.
pub fn set_overlay_hidden(app: &AppHandle, hidden: bool) -> Result<(), String> {
    let view_ptr = app
        .state::<crate::player::PlayerState>()
        .overlay_view
        .load(std::sync::atomic::Ordering::SeqCst);
    if view_ptr == 0 {
        return Ok(());
    }
    let app2 = app.clone();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    app.run_on_main_thread(move || unsafe {
        let view = view_ptr as *mut NSView;
        if !view.is_null() {
            (*view).setHidden(hidden);
            // Player window: 3 px corners; media/manager UI: 4 px corners.
            apply_window_corner_radius(&app2, 10.0);
            // The video view always covers the whole window; the frontend's
            // floating bar draws above it. Full-window frame here guarantees
            // sane geometry even before the first frontend sync arrives.
            if let Some(win) = (*view).window() {
                if let Some(content) = win.contentView() {
                    let b = content.bounds();
                    (*view).setFrame(b);
                }
                // The native traffic lights are dead on this borderless
                // window (no AX entries, clicks land in the webview): hide
                // them so the working webview controls stand alone.
                for btn_id in [0u64, 1, 2] {
                    let btn: *mut objc2::runtime::AnyObject = objc2::msg_send![
                        &*win,
                        standardWindowButton: btn_id
                    ];
                    if !btn.is_null() {
                        let _: () = objc2::msg_send![btn, setHidden: true];
                    }
                }
                if !hidden {
                    // Bring the player window to key status: without this
                    // the traffic lights render grayed out and the FIRST
                    // click (which macOS spends on activating a
                    // non-key window) never reaches the ✕/bar buttons.
                    let _: () = objc2::msg_send![&*win, makeKeyAndOrderFront: std::ptr::null::<objc2::runtime::AnyObject>()];
                    let app_class = objc2::runtime::AnyClass::get(
                        std::ffi::CString::new("NSApplication").unwrap().as_c_str(),
                    )
                    .unwrap();
                    let shared: *mut objc2::runtime::AnyObject =
                        objc2::msg_send![app_class, sharedApplication];
                    if !shared.is_null() {
                        let _: () = objc2::msg_send![shared, activateIgnoringOtherApps: true];
                    }
                }
                // The player window opens at 16:9 so the video fills it
                // edge to edge; the manager/media UI restores its frame.
                if !FULLSCREEN_ON.load(Ordering::SeqCst) {
                    if hidden {
                        restore_player_window_frame(&win);
                    } else {
                        let f = win.frame();
                        let ptr = Box::into_raw(Box::new(f));
                        let old = PLAYER_FRAME_BOX.swap(ptr as usize, Ordering::SeqCst) as *mut NSRect;
                        if !old.is_null() {
                            let _ = Box::from_raw(old);
                        }
                        let new_h = f.size.width * 9.0 / 16.0;
                        let new_frame = NSRect::new(
                            NSPoint::new(f.origin.x, f.origin.y + (f.size.height - new_h)),
                            NSSize::new(f.size.width, new_h),
                        );
                        let _: () = objc2::msg_send![&*win, setFrame: new_frame, display: true];
                    }
                }
            }
        }
        let _ = tx.send(());
    })
    .map_err(|e| format!("main thread unavailable: {e}"))?;
    match rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(()) => Ok(()),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            // The main thread is wedged; the queued closure still applies
            // when it recovers. Never hold the session lifecycle hostage.
            tracing::warn!(
                "set_overlay_hidden(hidden={hidden}): main thread did not answer within 2s; continuing with the change queued"
            );
            Ok(())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err("main thread callback lost".to_string())
        }
    }
}

/// Position the overlay to match a frontend placeholder rect.
///
/// `x`/`y` are CSS-pixel (logical point) coordinates relative to the TOP of
/// the window viewport, as reported by the frontend; Cocoa wants bottom-left
/// origin, so flip using the superview (content view) height. `bar_height`
/// is accepted for API compatibility; the floating control bar is webview
/// content drawn above the video, so no native cutout is needed.
pub fn sync_frame(
    app: &AppHandle,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    _bar_height: f64,
) -> Result<(), String> {
    let view_ptr = app
        .state::<crate::player::PlayerState>()
        .overlay_view
        .load(std::sync::atomic::Ordering::SeqCst);
    if view_ptr == 0 {
        return Ok(());
    }
    app.run_on_main_thread(move || unsafe {
        let view = view_ptr as *mut NSView;
        if view.is_null() {
            return;
        }
        let superview = match (*view).superview() {
            Some(s) => s,
            None => return,
        };
        let content_height = superview.frame().size.height;
        let rect = NSRect::new(NSPoint::new(x, content_height - y - h), NSSize::new(w, h));
        (*view).setFrame(rect);
        tracing::debug!(
            "sync_frame: viewport=({x},{y},{w}x{h}) -> rect=({:?},{:?},{:?}x{:?})",
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height
        );
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

/// Forward mouse movement to the native video view for interactive disc menus.
pub fn forward_mouse_move(app: &AppHandle, x: f64, y: f64) -> Result<(), String> {
    let view_ptr = app
        .state::<crate::player::PlayerState>()
        .overlay_view
        .load(Ordering::SeqCst);
    if view_ptr == 0 {
        return Ok(());
    }
    app.run_on_main_thread(move || unsafe {
        let view = view_ptr as *mut NSView;
        if view.is_null() {
            return;
        }
        let win = match (*view).window() {
            Some(w) => w,
            None => return,
        };
        let content_height = match win.contentView() {
            Some(cv) => cv.frame().size.height,
            None => return,
        };
        let loc = NSPoint::new(x, content_height - y);
        let win_num = win.windowNumber();

        // Synthesize NSEventTypeMouseMoved (5)
        let ev: *mut objc2::runtime::AnyObject = objc2::msg_send![
            class!(NSEvent),
            mouseEventWithType: 5usize,
            location: loc,
            modifierFlags: 0usize,
            timestamp: 0.0f64,
            windowNumber: win_num,
            context: std::ptr::null::<NSObject>(),
            eventNumber: 0isize,
            clickCount: 0isize,
            pressure: 0.0f32
        ];
        if ev.is_null() {
            return;
        }

        unsafe fn send_move(v: &NSView, ev: *mut objc2::runtime::AnyObject) {
            if v.class().name().to_bytes() != b"NebulaeVideoOverlayView" {
                let sel = sel!(mouseMoved:);
                if v.respondsToSelector(sel) {
                    let _: () = objc2::msg_send![v, mouseMoved: ev];
                }
            }
            let subviews = v.subviews();
            for sub in subviews.iter() {
                send_move(&sub, ev);
            }
        }

        let subviews = (*view).subviews();
        for sub in subviews.iter() {
            send_move(&sub, ev);
        }
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

/// Forward mouse click (down + up) to the native video view for interactive disc menus.
pub fn forward_mouse_click(app: &AppHandle, x: f64, y: f64) -> Result<(), String> {
    let view_ptr = app
        .state::<crate::player::PlayerState>()
        .overlay_view
        .load(Ordering::SeqCst);
    if view_ptr == 0 {
        return Ok(());
    }
    app.run_on_main_thread(move || unsafe {
        let view = view_ptr as *mut NSView;
        if view.is_null() {
            return;
        }
        let win = match (*view).window() {
            Some(w) => w,
            None => return,
        };
        let content_height = match win.contentView() {
            Some(cv) => cv.frame().size.height,
            None => return,
        };
        let loc = NSPoint::new(x, content_height - y);
        let win_num = win.windowNumber();

        // 1: NSLeftMouseDown
        let ev_down: *mut objc2::runtime::AnyObject = objc2::msg_send![
            class!(NSEvent),
            mouseEventWithType: 1usize,
            location: loc,
            modifierFlags: 0usize,
            timestamp: 0.0f64,
            windowNumber: win_num,
            context: std::ptr::null::<NSObject>(),
            eventNumber: 0isize,
            clickCount: 1isize,
            pressure: 1.0f32
        ];

        // 2: NSLeftMouseUp
        let ev_up: *mut objc2::runtime::AnyObject = objc2::msg_send![
            class!(NSEvent),
            mouseEventWithType: 2usize,
            location: loc,
            modifierFlags: 0usize,
            timestamp: 0.0f64,
            windowNumber: win_num,
            context: std::ptr::null::<NSObject>(),
            eventNumber: 0isize,
            clickCount: 1isize,
            pressure: 0.0f32
        ];

        if ev_down.is_null() || ev_up.is_null() {
            return;
        }

        unsafe fn send_click(
            v: &NSView,
            ev_down: *mut objc2::runtime::AnyObject,
            ev_up: *mut objc2::runtime::AnyObject,
        ) {
            if v.class().name().to_bytes() != b"NebulaeVideoOverlayView" {
                if v.respondsToSelector(sel!(mouseDown:)) {
                    let _: () = objc2::msg_send![v, mouseDown: ev_down];
                }
                if v.respondsToSelector(sel!(mouseUp:)) {
                    let _: () = objc2::msg_send![v, mouseUp: ev_up];
                }
            }
            let subviews = v.subviews();
            for sub in subviews.iter() {
                send_click(&sub, ev_down, ev_up);
            }
        }

        let subviews = (*view).subviews();
        for sub in subviews.iter() {
            send_click(&sub, ev_down, ev_up);
        }
    })
    .map_err(|e| format!("main thread unavailable: {e}"))
}

/// Window controls for the undecorated window (Tauri API works on macOS).
pub fn window_minimize_native(app: &AppHandle) -> Result<(), String> {
    if minimize_to_tray_enabled(app) {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
            return Ok(());
        }
        return Err("main window not found".into());
    }
    if let Some(win) = app.get_webview_window("main") {
        return win.minimize().map_err(|e| format!("minimize: {e}"));
    }
    Err("main window not found".into())
}

/// Reads the `minimize_to_tray` user setting (defaults to false).
fn minimize_to_tray_enabled(app: &AppHandle) -> bool {
    app.try_state::<std::sync::Arc<crate::db::Database>>()
        .and_then(|db| db.get_setting("user_settings_json").ok().flatten())
        .and_then(|json| {
            serde_json::from_str::<crate::commands::settings::UserSettings>(&json).ok()
        })
        .map(|s| s.minimize_to_tray)
        .unwrap_or(false)
}

pub fn window_maximize_toggle_native(app: &AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let zoomed = win.is_maximized().unwrap_or(false);
        if zoomed {
            return win.unmaximize().map_err(|e| format!("unmaximize: {e}"));
        }
        return win.maximize().map_err(|e| format!("maximize: {e}"));
    }
    Err("main window not found".into())
}

pub fn window_close_native(app: &AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        return win.close().map_err(|e| format!("close: {e}"));
    }
    Err("main window not found".into())
}

pub fn window_is_maximized_native(app: &AppHandle) -> Result<bool, String> {
    if let Some(win) = app.get_webview_window("main") {
        return win.is_maximized().map_err(|e| format!("is_maximized: {e}"));
    }
    Err("main window not found".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_coregraphics_colorspaces() {
        unsafe {
            let cs_p3 = CGColorSpaceCreateWithName(kCGColorSpaceDisplayP3);
            assert!(
                !cs_p3.is_null(),
                "kCGColorSpaceDisplayP3 must resolve to a valid CGColorSpaceRef"
            );
            CGColorSpaceRelease(cs_p3);

            let cs_srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            assert!(
                !cs_srgb.is_null(),
                "kCGColorSpaceSRGB must resolve to a valid CGColorSpaceRef"
            );
            CGColorSpaceRelease(cs_srgb);
        }
    }

    #[test]
    fn test_apply_edr_to_layer_does_not_crash() {
        let layer = CALayer::new();
        unsafe {
            apply_edr_to_layer(&layer, true);
            apply_edr_to_layer(&layer, false);
        }

        // Also test with CAOpenGLLayer if available at runtime
        if let Some(cls) = objc2::runtime::AnyClass::get(c"CAOpenGLLayer") {
            let gl_layer: Retained<CALayer> = unsafe { objc2::msg_send![cls, new] };
            assert!(
                gl_layer.respondsToSelector(sel!(setColorspace:)),
                "CAOpenGLLayer must respond to setColorspace:"
            );
            unsafe {
                apply_edr_to_layer(&gl_layer, true);
                apply_edr_to_layer(&gl_layer, false);
            }
        }
    }
}
