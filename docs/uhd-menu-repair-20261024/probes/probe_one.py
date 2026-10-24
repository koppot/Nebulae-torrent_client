#!/usr/bin/env python3
"""Single-disc menu probe with a selectable action, one process per run so a
crash in one configuration does not hide the others."""
import importlib.util
import os
import sys
import time
import ctypes

spec = importlib.util.spec_from_file_location("mp", "/tmp/menu_probe.py")
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def main():
    action = sys.argv[1]          # nav | title0 | nav+seek | none
    disc = sys.argv[2]
    extra = sys.argv[3:]          # extra libvlc args
    m.ensure_copy()
    os.environ["VLC_PLUGIN_PATH"] = os.path.join(m.WORK, "plugins")
    vlc = m.make_lib()
    args = [b"--no-osd", b"--bluray-menu", b"--no-mouse-events", b"--no-keyboard-events"]
    args += [a.encode() for a in extra]
    arr = (ctypes.c_char_p * len(args))(*args)
    inst = vlc.libvlc_new(len(args), arr)
    if not inst:
        print("instance failed")
        return
    media = vlc.libvlc_media_new_location(inst, f"bluray://{disc}".encode())
    mp = vlc.libvlc_media_player_new_from_media(media)
    t0 = time.time()
    vlc.libvlc_media_player_play(mp)
    done = False
    seek_done = False
    last = None
    while time.time() - t0 < 30:
        time.sleep(0.15)
        el = time.time() - t0
        ts = m.titles(vlc, mp)
        cur = vlc.libvlc_media_player_get_title(mp)
        cnt = vlc.libvlc_media_player_get_title_count(mp)
        tm = vlc.libvlc_media_player_get_time(mp)
        curinfo = ts[cur] if 0 <= cur < len(ts) else None
        flags = curinfo[2] if curinfo else -1
        at_menu = bool(flags & 1)
        snap = (cur, cnt, flags, curinfo[0] if curinfo else -1, tm)
        if snap != last:
            print(
                f"  t={el:6.2f} cur={cur}/{cnt} flags=0x{flags:04x} "
                f"{'MENU ' if at_menu else '     '}dur={curinfo[0] if curinfo else -1:<8} time={tm}",
                flush=True,
            )
            last = snap
        if not done and el >= 1.0:
            done = True
            if action.startswith("nav"):
                print(f"  -> navigate_menu() at {el:.2f}", flush=True)
                vlc.libvlc_media_player_navigate_menu(mp)
            elif action.startswith("title"):
                print(f"  -> set_title(0) at {el:.2f}", flush=True)
                vlc.libvlc_media_player_set_title(mp, 0)
        if action.endswith("seek") and not seek_done and el >= 2.0:
            if not at_menu:
                seek_done = True
                print(f"  -> set_position(0.99) at {el:.2f}", flush=True)
                vlc.libvlc_media_player_set_position(mp, ctypes.c_float(0.99))
        if at_menu:
            print(f"  *** REACHED AUTHORED MENU at t={el:.2f}s ***", flush=True)
            time.sleep(1.0)
            break
    print("  END", flush=True)


main()
