#!/usr/bin/env python3
"""Static libbluray disc-info probe (metadata only, no playback).

Mirrors libbluray's BLURAY_DISC_INFO / BLURAY_TITLE ABI exactly as declared
in /opt/homebrew/include/libbluray/bluray.h so we can read the runtime facts
the app needs to decide how to reach a disc's authored menu:
  no_menu_support / first_play_supported / top_menu_supported
  num_titles / num_hdmv_titles / num_bdj_titles
  first_play + top_menu presence and their interactive/accessibility flags
  aacs / bdplus / bdj handling state
"""
import ctypes
import sys

LIB = "/opt/homebrew/lib/libbluray.4.dylib"


class BdTitle(ctypes.Structure):
    _fields_ = [
        ("name", ctypes.c_char_p),
        ("interactive", ctypes.c_ubyte),
        ("accessible", ctypes.c_ubyte),
        ("hidden", ctypes.c_ubyte),
        ("bdj", ctypes.c_ubyte),
        ("id_ref", ctypes.c_uint),
    ]


class BdDiscInfo(ctypes.Structure):
    _fields_ = [
        ("bluray_detected", ctypes.c_ubyte),
        ("disc_name", ctypes.c_char_p),
        ("udf_volume_id", ctypes.c_char_p),
        ("disc_id", ctypes.c_ubyte * 20),
        ("no_menu_support", ctypes.c_ubyte),
        ("first_play_supported", ctypes.c_ubyte),
        ("top_menu_supported", ctypes.c_ubyte),
        ("num_titles", ctypes.c_uint),
        ("titles", ctypes.POINTER(ctypes.POINTER(BdTitle))),
        ("first_play", ctypes.POINTER(BdTitle)),
        ("top_menu", ctypes.POINTER(BdTitle)),
        ("num_hdmv_titles", ctypes.c_uint),
        ("num_bdj_titles", ctypes.c_uint),
        ("num_unsupported_titles", ctypes.c_uint),
        ("bdj_detected", ctypes.c_ubyte),
        ("bdj_supported", ctypes.c_ubyte),
        ("libjvm_detected", ctypes.c_ubyte),
        ("bdj_handled", ctypes.c_ubyte),
        ("bdj_org_id", ctypes.c_char * 9),
        ("bdj_disc_id", ctypes.c_char * 33),
        ("video_format", ctypes.c_ubyte),
        ("frame_rate", ctypes.c_ubyte),
        ("content_exist_3D", ctypes.c_ubyte),
        ("initial_output_mode_preference", ctypes.c_ubyte),
        ("provider_data", ctypes.c_ubyte * 32),
        ("aacs_detected", ctypes.c_ubyte),
        ("libaacs_detected", ctypes.c_ubyte),
        ("aacs_handled", ctypes.c_ubyte),
        ("aacs_error_code", ctypes.c_int),
        ("aacs_mkbv", ctypes.c_int),
        ("bdplus_detected", ctypes.c_ubyte),
        ("libbdplus_detected", ctypes.c_ubyte),
        ("bdplus_handled", ctypes.c_ubyte),
        ("bdplus_gen", ctypes.c_ubyte),
        ("bdplus_date", ctypes.c_uint),
        ("initial_dynamic_range_type", ctypes.c_ubyte),
    ]


def cstr(p):
    if not p:
        return None
    try:
        return p.contents.name.decode(errors="replace")
    except Exception:
        return None


def probe(disc):
    lib = ctypes.CDLL(LIB)
    lib.bd_open.restype = ctypes.c_void_p
    lib.bd_open.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    lib.bd_get_disc_info.restype = ctypes.POINTER(BdDiscInfo)
    lib.bd_get_disc_info.argtypes = [ctypes.c_void_p]
    lib.bd_get_titles.restype = ctypes.c_uint
    lib.bd_get_titles.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint]
    lib.bd_get_main_title.restype = ctypes.c_uint
    lib.bd_get_main_title.argtypes = [ctypes.c_void_p]
    lib.bd_close.argtypes = [ctypes.c_void_p]

    bd = lib.bd_open(disc.encode(), None)
    if not bd:
        print("  bd_open FAILED")
        return
    di = lib.bd_get_disc_info(bd)
    d = di.contents
    print(f"  bluray_detected      = {d.bluray_detected}")
    print(f"  disc_name            = {cstr(d.disc_name)!r}")
    print(f"  udf_volume_id        = {d.udf_volume_id!r}")
    print(f"  NO_MENU_SUPPORT      = {d.no_menu_support}   <-- 1 means disc cannot be played with on-disc menus")
    print(f"  first_play_supported = {d.first_play_supported}")
    print(f"  top_menu_supported   = {d.top_menu_supported}")
    print(f"  num_titles           = {d.num_titles}")
    print(f"  num_hdmv_titles      = {d.num_hdmv_titles}")
    print(f"  num_bdj_titles       = {d.num_bdj_titles}")
    print(f"  num_unsupported      = {d.num_unsupported_titles}")
    print(f"  bdj_detected         = {d.bdj_detected}")
    print(f"  libjvm_detected      = {d.libjvm_detected}")
    print(f"  bdj_handled          = {d.bdj_handled}")
    print(f"  aacs_detected={d.aacs_detected} libaacs={d.libaacs_detected} handled={d.aacs_handled} err={d.aacs_error_code}")
    print(f"  bdplus_detected={d.bdplus_detected} libbdplus={d.libbdplus_detected} handled={d.bdplus_handled}")
    print(f"  main_title           = {lib.bd_get_main_title(bd)}")

    if d.top_menu:
        t = d.top_menu.contents
        print(
            f"  top_menu             = PRESENT name={cstr(t)!r} interactive={t.interactive} "
            f"accessible={t.accessible} hidden={t.hidden} bdj={t.bdj} id_ref={t.id_ref}"
        )
    else:
        print("  top_menu             = ABSENT")

    if d.first_play:
        t = d.first_play.contents
        print(
            f"  first_play           = PRESENT name={cstr(t)!r} interactive={t.interactive} "
            f"accessible={t.accessible} hidden={t.hidden} bdj={t.bdj} id_ref={t.id_ref}"
        )
    else:
        print("  first_play           = ABSENT")

    if d.titles:
        for i in range(0, d.num_titles + 2):
            p = d.titles[i]
            if not p:
                continue
            t = p.contents
            print(
                f"    titles[{i}] name={cstr(t)!r} interactive={t.interactive} "
                f"accessible={t.accessible} hidden={t.hidden} bdj={t.bdj} id_ref={t.id_ref}"
            )
    lib.bd_close(bd)


if __name__ == "__main__":
    for d in sys.argv[1:]:
        print(f"=== {d}")
        probe(d)
