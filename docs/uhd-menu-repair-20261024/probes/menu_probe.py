#!/usr/bin/env python3
"""Headless Blu-ray menu-startup probe.

Runs the app's own bundled libVLC 3.0.23 (the patched build that exports
libvlc_media_player_navigate_menu) against a disc, headless:
  * video output module "dummy"  -> no window is ever created
  * no audio device
  * the VLC resource tree is COPIED to a temp dir first, so the installed
    application bundle is never written to (plugin cache, config, ...)

It records a timeline of
    current title index / name / duration / flags, get_length(), get_time()
so we can see exactly when the disc reaches its authored menu title
(flags & INPUT_TITLE_MENU == 0x01) and what happened before that.

Modes:
  nav   : dispatch navigate_menu once, then poll (no seek)
  seek  : dispatch navigate_menu, then (if not at the menu) set_position(0.99),
          i.e. exactly what the app's menu watcher does today.
"""
import ctypes
import os
import shutil
import sys
import time

APP_VLC = "/Applications/Nebulae.app/Contents/Resources/resources/vlc"
WORK = "/tmp/vlcprobe/vlc"

INPUT_TITLE_MENU = 0x01
INPUT_TITLE_INTERACTIVE = 0x02


class TitleDesc(ctypes.Structure):
    _fields_ = [
        ("i_duration", ctypes.c_int64),
        ("psz_name", ctypes.c_char_p),
        ("i_flags", ctypes.c_uint32),
    ]


def ensure_copy():
    if os.path.isdir(WORK):
        return WORK
    os.makedirs("/tmp/vlcprobe", exist_ok=True)
    shutil.copytree(APP_VLC, WORK)
    return WORK


def make_lib():
    libdir = os.path.join(WORK, "lib")
    ctypes.CDLL(os.path.join(libdir, "libvlccore.dylib"), mode=ctypes.RTLD_GLOBAL)
    vlc = ctypes.CDLL(os.path.join(libdir, "libvlc.dylib"), mode=ctypes.RTLD_GLOBAL)
    vlc.libvlc_new.restype = ctypes.c_void_p
    vlc.libvlc_new.argtypes = [ctypes.c_int, ctypes.POINTER(ctypes.c_char_p)]
    vlc.libvlc_media_new_location.restype = ctypes.c_void_p
    vlc.libvlc_media_new_location.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
    vlc.libvlc_media_player_new_from_media.restype = ctypes.c_void_p
    vlc.libvlc_media_player_new_from_media.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_play.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_get_title.restype = ctypes.c_int
    vlc.libvlc_media_player_get_title.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_get_title_count.restype = ctypes.c_int
    vlc.libvlc_media_player_get_title_count.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_get_full_title_descriptions.restype = ctypes.c_uint
    vlc.libvlc_media_player_get_full_title_descriptions.argtypes = [
        ctypes.c_void_p,
        ctypes.POINTER(ctypes.POINTER(ctypes.POINTER(TitleDesc))),
    ]
    vlc.libvlc_title_descriptions_release.argtypes = [
        ctypes.POINTER(ctypes.POINTER(TitleDesc)),
        ctypes.c_uint,
    ]
    vlc.libvlc_media_player_get_length.restype = ctypes.c_int64
    vlc.libvlc_media_player_get_length.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_get_time.restype = ctypes.c_int64
    vlc.libvlc_media_player_get_time.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_set_position.argtypes = [ctypes.c_void_p, ctypes.c_float]
    vlc.libvlc_media_player_stop.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_player_release.argtypes = [ctypes.c_void_p]
    vlc.libvlc_media_release.argtypes = [ctypes.c_void_p]
    vlc.libvlc_release.argtypes = [ctypes.c_void_p]
    return vlc


def titles(vlc, mp):
    out = ctypes.POINTER(ctypes.POINTER(TitleDesc))()
    n = vlc.libvlc_media_player_get_full_title_descriptions(mp, ctypes.byref(out))
    if n == 0 or not out:
        return []
    res = []
    for i in range(n):
        t = out[i].contents
        res.append((t.i_duration, t.psz_name.decode(errors="replace") if t.psz_name else "", t.i_flags))
    vlc.libvlc_title_descriptions_release(out, n)
    return res


def run(vlc, disc, mode, total_s=25.0, nav_at=0.8, seek_at=1.5):
    # Mirrors the app's libvlc argv (src-tauri/src/player/engine.rs), minus the
    # embedded window: --vout=dummy keeps this headless.
    args = [
        b"--no-osd",
        b"--bluray-menu",
        b"--no-mouse-events",
        b"--no-keyboard-events",
        b"--verbose=0",
        b"--file-caching=3000",
        b"--network-caching=3000",
        b"--disc-caching=3000",
        b"--live-caching=3000",
        b"--vout=dummy",
        b"--aout=dummy",
        b"--no-video-title-show",
    ]
    arr = (ctypes.c_char_p * len(args))(*args)
    inst = vlc.libvlc_new(len(args), arr)
    mrl = f"bluray://{disc}".encode()
    media = vlc.libvlc_media_new_location(inst, mrl)
    mp = vlc.libvlc_media_player_new_from_media(media)
    t0 = time.time()
    vlc.libvlc_media_player_play(mp)
    nav_done = False
    seek_done = False
    reached_at = None
    last = None
    while time.time() - t0 < total_s:
        time.sleep(0.1)
        el = time.time() - t0
        ts = titles(vlc, mp)
        cur = vlc.libvlc_media_player_get_title(mp)
        cnt = vlc.libvlc_media_player_get_title_count(mp)
        ln = vlc.libvlc_media_player_get_length(mp)
        tm = vlc.libvlc_media_player_get_time(mp)
        curinfo = ts[cur] if 0 <= cur < len(ts) else None
        flags = curinfo[2] if curinfo else -1
        dur = curinfo[0] if curinfo else -1
        name = curinfo[1] if curinfo else ""
        at_menu = bool(flags & INPUT_TITLE_MENU)
        snapshot = (cur, cnt, flags, dur, ln, tm)
        if snapshot != last:
            print(
                f"  t={el:6.2f} cur={cur:3d}/{cnt:<3d} flags=0x{flags & 0xFFFF:04x} "
                f"{'(MENU) ' if at_menu else '       '}name={name!r:<16} dur_field={dur:<12} "
                f"len={ln:<10} time={tm}",
                flush=True,
            )
            last = snapshot
        if at_menu and reached_at is None:
            reached_at = el
            print(f"  *** REACHED AUTHORED MENU at t={el:.2f}s ***", flush=True)
        if not nav_done and el >= nav_at:
            nav_done = True
            print(f"  -> navigate_menu() at t={el:.2f}s", flush=True)
            vlc.libvlc_media_player_navigate_menu(mp)
        if mode == "seek" and not seek_done and el >= seek_at:
            if not at_menu:
                seek_done = True
                print(f"  -> set_position(0.99) at t={el:.2f}s (len={ln})", flush=True)
                vlc.libvlc_media_player_set_position(mp, ctypes.c_float(0.99))
        if reached_at is not None and el > reached_at + 1.5:
            break
    if reached_at is None:
        print("  *** DID NOT REACH THE AUTHORED MENU ***", flush=True)
    vlc.libvlc_media_player_stop(mp)
    vlc.libvlc_media_player_release(mp)
    vlc.libvlc_media_release(media)
    vlc.libvlc_release(inst)
    return reached_at


if __name__ == "__main__":
    ensure_copy()
    os.environ["VLC_PLUGIN_PATH"] = os.path.join(WORK, "plugins")
    mode = sys.argv[1]
    for disc in sys.argv[2:]:
        print(f"=== {mode.upper()}  {disc}", flush=True)
        vlc = make_lib()
        try:
            run(vlc, disc, mode)
        except Exception as e:
            print(f"  ERROR: {e}", flush=True)
        print("", flush=True)
