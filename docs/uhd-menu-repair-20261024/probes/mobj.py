#!/usr/bin/env python3
"""Parse MovieObject.bdmv: per-object UO masks (libbluray layout)."""
import struct
import sys
import os


def parse(path):
    d = open(path, "rb").read()
    assert d[0:4] == b"MOBJ", d[0:4]
    data_len = struct.unpack(">I", d[40:44])[0]
    num_objects = struct.unpack(">H", d[48:50])[0]
    off = 50
    objs = []
    for _ in range(num_objects):
        flags = struct.unpack(">H", d[off:off + 2])[0]
        resume = (flags >> 15) & 1
        menu_call = (flags >> 14) & 1
        title_search = (flags >> 13) & 1
        off += 2
        num_cmds = struct.unpack(">H", d[off:off + 2])[0]
        off += 2 + 12 * num_cmds
        objs.append(dict(resume=resume, menu_call_mask=menu_call,
                         title_search_mask=title_search, num_cmds=num_cmds))
    return objs, num_objects


def main():
    root = sys.argv[1]
    p = os.path.join(root, "BDMV", "MovieObject.bdmv")
    if not os.path.exists(p):
        print(f"no MovieObject.bdmv in {root}")
        return
    objs, n = parse(p)
    print(f"MovieObject.bdmv: {p}")
    print(f"  num_objects={n}")
    for i, o in enumerate(objs):
        print(f"    object {i}: resume={o['resume']} "
              f"menu_call_mask={o['menu_call_mask']} "
              f"title_search_mask={o['title_search_mask']} "
              f"cmds={o['num_cmds']}")


if __name__ == "__main__":
    main()
