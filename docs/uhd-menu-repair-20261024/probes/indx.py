#!/usr/bin/env python3
"""Parse index.bdmv: first play, top menu and title list (libbluray layout)."""
import struct
import sys
import os

PLAYBACK_TYPE = {0: "movie", 1: "interactive"}


def parse(path):
    d = open(path, "rb").read()
    assert d[0:4] == b"INDX", d[0:4]
    index_start, ext_start = struct.unpack(">II", d[8:16])

    off = index_start
    index_len = struct.unpack(">I", d[off:off + 4])[0]
    off += 4

    def playback_obj(o):
        otype = d[o] >> 6
        o += 4
        if otype == 1:  # hdmv
            pb_type = (d[o] >> 6) & 0x03
            id_ref = struct.unpack(">H", d[o + 2:o + 4])[0]
            return o + 8, dict(type="hdmv", playback_type=pb_type, id_ref=id_ref)
        elif otype == 2:  # bdj
            pb_type = d[o] & 0x03
            return o + 4, dict(type="bdj", playback_type=pb_type, id_ref=None)
        return o + 4, dict(type="unknown", playback_type=None, id_ref=None)

    off, first_play = playback_obj(off)
    off, top_menu = playback_obj(off)
    num_titles = struct.unpack(">H", d[off:off + 2])[0]
    off += 2
    titles = []
    for _ in range(num_titles):
        otype = d[off] >> 6
        access = (d[off] >> 4) & 0x03
        off += 4
        if otype == 1:
            pb_type = (d[off] >> 6) & 0x03
            id_ref = struct.unpack(">H", d[off + 2:off + 4])[0]
            off += 8
            titles.append(dict(type="hdmv", access=access, id_ref=id_ref,
                               playback_type=pb_type))
        else:
            off += 4
            titles.append(dict(type="bdj", access=access, id_ref=None))
    return first_play, top_menu, titles


def main():
    root = sys.argv[1]
    p = os.path.join(root, "BDMV", "index.bdmv")
    fp, tm, titles = parse(p)
    print(f"index.bdmv: {p}")
    print(f"  first_play: {fp}")
    print(f"  top_menu  : {tm}")
    print(f"  num_titles: {len(titles)}")
    for i, t in enumerate(titles):
        print(f"    title {i}: {t}")


if __name__ == "__main__":
    main()
