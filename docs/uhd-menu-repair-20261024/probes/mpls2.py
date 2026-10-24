#!/usr/bin/env python3
"""Minimal MPLS parser: list play items, clip ids, durations and UO masks.

Layout follows libbluray's bdnav/mpls_parse.c:
  header  : 'MPLS' ver(4) list_pos(4) mark_pos(4) ext_pos(4) reserved(20)
  appinfo : len(4) reserved(1) playback_type(1) [count(2)] uo_mask(8) flags(1)
  playlist@list_pos: len(4) reserved(2) list_count(2) sub_count(2)
     playitem: len(2) clip_id(5) codec_id(4) ... in_time(4) out_time(4)
                uo_mask(8) random(1) still(1) still_time(2) ...
"""
import struct
import sys
import os


def uo_bits(mask8):
    names = [
        "menu_call", "title_search", "chapter_search", "time_search",
        "skip_next", "skip_prev", "play_firstplay", "stop",
        "pause_on", "pause_off", "still_off", "forward",
        "backward", "resume", "move_up", "move_down",
        "move_left", "move_right", "select", "activate",
        "select_and_activate", "primary_audio_change", "(spare)",
        "angle_change", "popup_on", "popup_off",
        "pg_enable_disable", "pg_change", "secondary_video_enable",
        "secondary_video_change", "secondary_audio_change",
    ]
    bits = []
    for i, n in enumerate(names):
        if i < 8:
            if mask8[0] & (1 << (7 - i)):
                bits.append(n)
        elif i < 16:
            if mask8[1] & (1 << (15 - i)):
                bits.append(n)
    return bits


def parse(path):
    d = open(path, "rb").read()
    assert d[0:4] == b"MPLS", d[0:4]
    list_pos, mark_pos, ext_pos = struct.unpack(">III", d[8:20])
    # app info starts at 40
    off = 40
    ai_len = struct.unpack(">I", d[off:off + 4])[0]
    off += 4
    off += 1  # reserved
    playback_type = d[off]
    off += 1
    if playback_type in (2, 3):
        off += 2
    else:
        off += 2
    app_uo = d[off:off + 8]
    off += 8

    off = list_pos
    pl_len = struct.unpack(">I", d[off:off + 4])[0]
    off += 4 + 2
    list_count, sub_count = struct.unpack(">HH", d[off:off + 4])
    off += 4

    items = []
    for _ in range(list_count):
        pi_start = off
        pi_len = struct.unpack(">H", d[off:off + 2])[0]
        off += 2
        clip_id = d[off:off + 5].decode("ascii", "replace")
        codec_id = d[off + 5:off + 9].decode("ascii", "replace")
        off += 9
        off += 2  # reserved + flags/connection
        stc_id = d[off]
        off += 1
        in_time, out_time = struct.unpack(">II", d[off:off + 8])
        off += 8
        pi_uo = d[off:off + 8]
        off += 8
        dur = out_time - in_time
        items.append(
            dict(clip=clip_id, codec=codec_id, in_time=in_time,
                 out_time=out_time, dur_ms=dur // 45, uo=pi_uo)
        )
        off = pi_start + 2 + pi_len
    return dict(path=path, playback_type=playback_type, app_uo=app_uo,
                items=items, list_count=list_count, sub_count=sub_count)


def main():
    root = sys.argv[1]
    pl_dir = os.path.join(root, "BDMV", "PLAYLIST")
    for name in sorted(os.listdir(pl_dir)):
        if not name.endswith(".mpls"):
            continue
        p = os.path.join(pl_dir, name)
        info = parse(p)
        total = sum(i["dur_ms"] for i in info["items"])
        auo = uo_bits(info["app_uo"])
        print(f"{name}: items={info['list_count']} subs={info['sub_count']} "
              f"playback_type={info['playback_type']} total={total} ms")
        print(f"    app_uo={auo if auo else '(none)'}")
        for i, it in enumerate(info["items"]):
            puo = uo_bits(it["uo"])
            print(f"    item {i}: clip={it['clip']}.{it['codec']} "
                  f"dur={it['dur_ms']} ms  uo={puo if puo else '(none)'}")


if __name__ == "__main__":
    main()
