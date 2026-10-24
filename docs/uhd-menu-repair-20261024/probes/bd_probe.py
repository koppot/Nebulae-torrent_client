#!/usr/bin/env python3
"""Static libbluray title probe.

Mirrors src-tauri/src/player/bluray_meta.rs::disc_title_dump (bd_open +
bd_get_titles + bd_get_title_info) and adds bd_get_main_title /
bd_get_current_title. This reads disc metadata only; it does not play video.
"""
import ctypes
import sys

LIB = "/opt/homebrew/lib/libbluray.4.dylib"


class BdClipInfo(ctypes.Structure):
    _fields_ = [
        ("pkt_count", ctypes.c_uint),
        ("still_mode", ctypes.c_ubyte),
        ("still_time", ctypes.c_ushort),
        ("video_stream_count", ctypes.c_ubyte),
        ("audio_stream_count", ctypes.c_ubyte),
        ("pg_stream_count", ctypes.c_ubyte),
        ("ig_stream_count", ctypes.c_ubyte),
        ("sec_audio_stream_count", ctypes.c_ubyte),
        ("sec_video_stream_count", ctypes.c_ubyte),
        ("dv_stream_count", ctypes.c_ubyte),
        ("video_streams", ctypes.c_void_p),
        ("audio_streams", ctypes.c_void_p),
        ("pg_streams", ctypes.c_void_p),
        ("ig_streams", ctypes.c_void_p),
        ("sec_audio_streams", ctypes.c_void_p),
        ("sec_video_streams", ctypes.c_void_p),
        ("dv_streams", ctypes.c_void_p),
        ("start_time", ctypes.c_ulonglong),
        ("in_time", ctypes.c_ulonglong),
        ("out_time", ctypes.c_ulonglong),
        ("clip_id", ctypes.c_char * 6),
    ]


class BdTitleInfo(ctypes.Structure):
    _fields_ = [
        ("idx", ctypes.c_uint),
        ("playlist", ctypes.c_uint),
        ("duration", ctypes.c_ulonglong),
        ("clip_count", ctypes.c_uint),
        ("angle_count", ctypes.c_ubyte),
        ("chapter_count", ctypes.c_uint),
        ("mark_count", ctypes.c_uint),
        ("clips", ctypes.POINTER(BdClipInfo)),
        ("chapters", ctypes.c_void_p),
        ("marks", ctypes.c_void_p),
        ("mvc_base_view_r_flag", ctypes.c_ubyte),
        ("sdr_conversion_notification_flag", ctypes.c_ubyte),
    ]


def probe(disc):
    lib = ctypes.CDLL(LIB)
    lib.bd_open.restype = ctypes.c_void_p
    lib.bd_open.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
    lib.bd_get_titles.restype = ctypes.c_uint
    lib.bd_get_titles.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint]
    lib.bd_get_title_info.restype = ctypes.POINTER(BdTitleInfo)
    lib.bd_get_title_info.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint]
    lib.bd_free_title_info.argtypes = [ctypes.POINTER(BdTitleInfo)]
    lib.bd_get_main_title.restype = ctypes.c_uint
    lib.bd_get_main_title.argtypes = [ctypes.c_void_p]
    lib.bd_get_current_title.restype = ctypes.c_uint
    lib.bd_get_current_title.argtypes = [ctypes.c_void_p]
    lib.bd_close.argtypes = [ctypes.c_void_p]

    bd = lib.bd_open(disc.encode(), None)
    if not bd:
        print(f"  bd_open failed for {disc}")
        return
    count = lib.bd_get_titles(bd, 0, 999)
    main = lib.bd_get_main_title(bd)
    cur = lib.bd_get_current_title(bd)
    print(f"  titles={count}  main_title={main}  current_title={cur}")
    for i in range(count):
        info = lib.bd_get_title_info(bd, i, 0)
        if not info:
            continue
        t = info.contents
        dur_ms = t.duration // 90
        clips = []
        for c in range(t.clip_count):
            ci = t.clips[c]
            clips.append(ci.clip_id.decode(errors="replace"))
        print(
            f"    title {t.idx}: playlist={t.playlist:05d} dur_ms={dur_ms:>9} "
            f"clips={t.clip_count} chapters={t.chapter_count} marks={t.mark_count} "
            f"clips_id={','.join(clips)}"
        )
        lib.bd_free_title_info(info)
    lib.bd_close(bd)


if __name__ == "__main__":
    for d in sys.argv[1:]:
        print(f"=== {d}")
        probe(d)
