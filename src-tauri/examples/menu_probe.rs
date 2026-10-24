//! Headless Blu-ray menu-startup probe.
//!
//! Drives the bundled (patched) libVLC exactly like the app's menu watcher
//! does, but without a window and without the GUI: the video output module is
//! forced to "dummy", so nothing is ever drawn on screen.
//!
//! Usage:
//!   cargo run --example menu_probe -- <action-script> <disc-root> [<disc-root> ...]
//!
//! The action script is a comma separated list of `action@second` steps:
//!   nav       dispatch INPUT_NAV_MENU (bd_menu_call -> Top Menu)
//!   title0    libvlc_media_player_set_title(0)  (Top Menu)
//!   titleN    libvlc_media_player_set_title(N)  (N from the script, e.g. title1)
//!   seek99    libvlc_media_player_set_position(0.99)
//!
//! Example: "nav@1.0,title1@2.0,nav@4.0"
//!
//! The script `startup` instead replays the app's own bounded startup
//! algorithm verbatim (`commands/media.rs` menu watcher): a single optional
//! DVD/ISO menu call, then a bounded OBSERVATION window that waits for the disc
//! to arrive at its authored menu on its own. It prints the same decision lines
//! the app logs, so a headless run and an in-app run can be compared directly.
//!
//! Example: "startup"
//!
//! The timeline printed for every disc shows the current title index, its
//! name, duration and flags, so we can tell exactly when the disc reaches
//! its authored menu title (INPUT_TITLE_MENU == 0x01).

use nebulae_torrent_client_lib::player::engine::{
    current_title_kind, find_menu_title, format_disc_mrl, is_menu_title, TitleKind, VlcLib,
    VlcTitleDescription,
};
use std::ffi::{CStr, CString};
use std::time::{Duration, Instant};

const INPUT_TITLE_MENU: u32 = 0x01;

/// Mirrors `MENU_WATCH_TIMEOUT_MS` in `src-tauri/src/commands/media.rs`.
const MENU_WATCH_TIMEOUT_MS: u64 = 75_000;

#[derive(Clone, Debug)]
struct Step {
    at: f64,
    action: String,
}

fn parse_script(spec: &str) -> Vec<Step> {
    spec.split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let (at, action) = match s.split_once('@') {
                Some((a, b)) => (b.parse().unwrap_or(0.0), a.trim().to_string()),
                None => (0.0, s.trim().to_string()),
            };
            Step { at, action }
        })
        .collect()
}

/// One entry of libVLC's title list: (duration ms, name, flags).
type TitleInfo = (i64, String, u32);

fn title_timeline(
    lib: &VlcLib,
    mp: *mut std::ffi::c_void,
) -> (usize, Option<TitleInfo>, Vec<TitleInfo>) {
    let m = mp;
    let mut list: *mut *mut VlcTitleDescription = std::ptr::null_mut();
    let n = unsafe { (lib.libvlc_media_player_get_full_title_descriptions)(m, &mut list) };
    let mut all = Vec::new();
    if n > 0 && !list.is_null() {
        for i in 0..n as usize {
            let t = unsafe { &**list.add(i) };
            let name = if t.psz_name.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(t.psz_name) }
                    .to_string_lossy()
                    .into_owned()
            };
            all.push((t.i_duration, name, t.i_flags));
        }
        unsafe { (lib.libvlc_title_descriptions_release)(list, n) };
    }
    let cur = unsafe { (lib.libvlc_media_player_get_title)(m) };
    let curinfo = if cur >= 0 && (cur as usize) < all.len() {
        Some(all[cur as usize].clone())
    } else {
        None
    };
    (cur as usize, curinfo, all)
}

fn apply(lib: &VlcLib, mp: *mut std::ffi::c_void, action: &str) {
    let m = mp;
    match action {
        "nav" => match lib.libvlc_media_player_navigate_menu {
            Some(f) => unsafe { f(m) },
            None => unsafe {
                (lib.libvlc_media_player_set_title)(m, 0);
            },
        },
        "title0" => {
            let t = unsafe { find_menu_title(lib, mp as usize) }.unwrap_or(0);
            unsafe { (lib.libvlc_media_player_set_title)(m, t) };
        }
        // Menu-button activation: the app's `player_menu_navigate(mode 0)`
        // (libvlc_navigate_mode_t 0 = activate).
        "select" => unsafe { (lib.libvlc_media_player_navigate)(m, 0) },
        // Play again: the app's `replay` -> `player_seek(0)`.
        "restart" => unsafe { (lib.libvlc_media_player_set_time)(m, 0) },
        other => {
            if let Some(rest) = other.strip_prefix("navigate") {
                if let Ok(n) = rest.parse::<i32>() {
                    unsafe { (lib.libvlc_media_player_navigate)(m, n) };
                    return;
                }
            }
            if let Some(rest) = other.strip_prefix("title") {
                if let Ok(n) = rest.parse::<i32>() {
                    unsafe { (lib.libvlc_media_player_set_title)(m, n) };
                    return;
                }
            }
            if let Some(rest) = other.strip_prefix("seek") {
                if let Ok(p) = rest.parse::<f32>() {
                    unsafe { (lib.libvlc_media_player_set_position)(m, p) };
                    return;
                }
            }
            println!("     (unknown action {other})");
        }
    }
}

/// Replays the app's bounded OBSERVATION-only startup algorithm
/// (`commands/media.rs` menu watcher).
///
/// `MENU_PROBE_FORCE=1` switches to the retired forcing algorithm (repeat
/// `set_title(menu)` every `MENU_PROBE_SETTLE_MS` up to 8 times), which is kept
/// only so the rejection behaviour can be reproduced from the record.
struct StartupRunner {
    attempt: usize,
    next_action_at: f64,
    finished: bool,
    settle_s: f64,
    force: bool,
}

impl StartupRunner {
    fn new(settle_ms: u64, force: bool) -> Self {
        Self {
            attempt: 0,
            next_action_at: 0.0,
            finished: false,
            settle_s: settle_ms as f64 / 1000.0,
            force,
        }
    }

    fn tick(&mut self, lib: &VlcLib, mp: *mut std::ffi::c_void, el: f64, at_menu: bool) {
        if self.finished || el < self.next_action_at {
            return;
        }
        if at_menu {
            println!(
                "  [app] menu watcher: disc is at its authored menu; observation complete (after attempt {})",
                self.attempt
            );
            self.finished = true;
            return;
        }
        let _kind = unsafe { current_title_kind(lib, mp as usize) };
        if !self.force {
            if el >= MENU_WATCH_TIMEOUT_MS as f64 / 1000.0 {
                println!(
                    "  [app] menu watcher: disc had not reached an authored menu within {}s; leaving the disc's own flow alone",
                    MENU_WATCH_TIMEOUT_MS / 1000
                );
                self.finished = true;
            }
            // Observation never touches the player: the app's watcher keeps
            // watching regardless of the current title kind.
            return;
        }
        if _kind == TitleKind::Video && self.attempt > 0 {
            println!("  [app] menu watcher: disc moved on to a video title; leaving it alone");
            self.finished = true;
            return;
        }
        if self.attempt >= 8 {
            println!(
                "  [app] menu watcher: menu still masked after 8 attempts; leaving the disc's own flow alone"
            );
            self.finished = true;
            return;
        }
        let menu_title = unsafe { find_menu_title(lib, mp as usize) }.unwrap_or(0);
        println!(
            "  [app] menu watcher: set_title({menu_title}) (attempt {})",
            self.attempt + 1
        );
        unsafe { (lib.libvlc_media_player_set_title)(mp, menu_title) };
        self.attempt += 1;
        self.next_action_at = el + self.settle_s;
    }
}

fn env_flag(name: &str) -> bool {
    matches!(
        std::env::var(name).as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    )
}

fn main() {
    let mut args = std::env::args().skip(1);
    let script = args.next().unwrap_or_else(|| "nav@1.0".into());
    let discs: Vec<String> = args.collect();
    if discs.is_empty() {
        eprintln!("usage: menu_probe <action-script> <disc-root>...");
        std::process::exit(2);
    }
    let startup_mode = script.trim() == "startup";
    let steps = if startup_mode {
        Vec::new()
    } else {
        parse_script(&script)
    };
    let verbose = env_flag("MENU_PROBE_VERBOSE");
    let hold = env_flag("MENU_PROBE_HOLD");
    let force = env_flag("MENU_PROBE_FORCE");
    let settle_ms: u64 = std::env::var("MENU_PROBE_SETTLE_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);

    let lib = VlcLib::load().expect("load bundled libvlc");
    println!("libvlc: {}", lib.version());
    println!(
        "navigate_menu symbol: {}",
        if lib.libvlc_media_player_navigate_menu.is_some() {
            "present"
        } else {
            "ABSENT"
        }
    );
    let run_secs: u64 = std::env::var("MENU_PROBE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);

    for disc in &discs {
        println!("\n=== script='{script}' disc={disc}");

        // Own instance so the probe can force a headless video output.
        let cargs: Vec<CString> = [
            "--no-osd",
            "--bluray-menu",
            "--no-mouse-events",
            "--no-keyboard-events",
            "--vout=dummy",
            "--aout=dummy",
            "--no-video-title-show",
            "--file-caching=3000",
            "--network-caching=3000",
            "--disc-caching=3000",
            "--live-caching=3000",
        ]
        .iter()
        .map(|s| CString::new(*s).unwrap())
        .collect();
        let argv: Vec<*const std::ffi::c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
        let inst = unsafe { (lib.libvlc_new)(argv.len() as i32, argv.as_ptr()) };
        if inst.is_null() {
            eprintln!("  libvlc_new failed");
            continue;
        }

        // Mirror the app's own scheme selection (engine::open_shared):
        // a BDMV tree is opened as bluray://, everything else as dvd://.
        let root = std::path::Path::new(disc);
        let scheme = if root.join("BDMV").exists() || root.join("bdmv").exists() {
            "bluray"
        } else {
            "dvd"
        };
        println!("  scheme: {scheme}://");
        let mrl = CString::new(format_disc_mrl(scheme, disc)).unwrap();
        let media = unsafe { (lib.libvlc_media_new_location)(inst, mrl.as_ptr()) };
        if media.is_null() {
            eprintln!("  media_new_location failed");
            unsafe { (lib.libvlc_release)(inst) };
            continue;
        }
        let mp = unsafe { (lib.libvlc_media_player_new_from_media)(media) };
        if mp.is_null() {
            eprintln!("  media_player_new_from_media failed");
            unsafe {
                (lib.libvlc_media_release)(media);
                (lib.libvlc_release)(inst);
            }
            continue;
        }
        unsafe { (lib.libvlc_media_player_play)(mp) };

        let t0 = Instant::now();
        let mut done = vec![false; steps.len()];
        let mut reached: Option<f64> = None;
        let mut last: Option<(usize, i64, u32, bool)> = None;
        let mut runner = StartupRunner::new(settle_ms, force);
        // Longest unbroken stretch (seconds) the disc reported as being at the
        // authored menu: distinguishes a genuine menu page from a transient
        // reading produced while a rejected title change is being undone.
        let mut menu_since: Option<f64> = None;
        let mut menu_hold_max = 0.0f64;

        while t0.elapsed() < Duration::from_secs(run_secs) {
            std::thread::sleep(Duration::from_millis(100));
            let el = t0.elapsed().as_secs_f64();
            let (cur, curinfo, all) = title_timeline(&lib, mp);
            let m = mp;
            let tm = unsafe { (lib.libvlc_media_player_get_time)(m) };
            let len = unsafe { (lib.libvlc_media_player_get_length)(m) };
            let at_menu = unsafe { is_menu_title(&lib, mp as usize) };

            let line = format!(
                "t={el:6.2} cur={cur}/{all_len} flags=0x{flags:04x} {menu} dur={dur:<10} len={len:<8} time={tm}",
                all_len = all.len(),
                flags = curinfo.as_ref().map(|c| c.2).unwrap_or(0xffff),
                menu = if at_menu { "MENU" } else { "    " },
                dur = curinfo.as_ref().map(|c| c.0).unwrap_or(-1),
            );
            // Only report state transitions (the elapsed time changes every poll).
            let state = (
                cur,
                curinfo.as_ref().map(|c| c.0).unwrap_or(-1),
                curinfo.as_ref().map(|c| c.2).unwrap_or(0xffff),
                at_menu,
            );
            if last != Some(state) || verbose {
                println!("  {line}");
                last = Some(state);
            }
            if at_menu && reached.is_none() {
                reached = Some(el);
                println!("  *** REACHED AUTHORED MENU at t={el:.2}s ***");
            }
            match (at_menu, menu_since) {
                (true, None) => menu_since = Some(el),
                (false, Some(since)) => {
                    menu_hold_max = menu_hold_max.max(el - since);
                    menu_since = None;
                }
                _ => {}
            }

            for (i, step) in steps.iter().enumerate() {
                if !done[i] && el >= step.at {
                    done[i] = true;
                    println!("  -> {} at t={el:.2}s", step.action);
                    apply(&lib, mp, &step.action);
                }
            }
            if startup_mode {
                runner.tick(&lib, mp, el, at_menu);
            }
            if reached.is_some() && !hold && el > reached.unwrap() + 1.5 {
                break;
            }
            if startup_mode && runner.finished && !hold && el > 3.0 {
                break;
            }
        }

        if let Some(since) = menu_since {
            menu_hold_max = menu_hold_max.max(t0.elapsed().as_secs_f64() - since);
        }
        if reached.is_some() {
            println!("  longest unbroken MENU reading: {menu_hold_max:.2}s");
        }

        // Final state summary.
        let (cur, curinfo, all) = title_timeline(&lib, mp);
        println!("  FINAL cur={cur}/{} ", all.len());
        for (i, (d, n, f)) in all.iter().enumerate() {
            println!(
                "    title {i}: dur={d:<10} flags=0x{f:04x} {}name={n:?}",
                if f & INPUT_TITLE_MENU != 0 {
                    "MENU "
                } else {
                    ""
                }
            );
        }
        if let Some(c) = curinfo {
            println!("  current title {cur}: {c:?}");
        }
        let kind = unsafe { current_title_kind(&lib, mp as usize) };
        println!("  current title kind = {kind:?}");
        match reached {
            Some(el) => println!("  RESULT: reached authored menu at t={el:.2}s"),
            None => println!("  RESULT: DID NOT REACH the authored menu"),
        }

        unsafe {
            (lib.libvlc_media_player_stop)(mp);
            (lib.libvlc_media_player_release)(mp);
            (lib.libvlc_media_release)(media);
            (lib.libvlc_release)(inst);
        }
    }
}
