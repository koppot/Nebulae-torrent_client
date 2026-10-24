#!/usr/bin/env python3
"""Check that every clip referenced by a disc's playlists exists in BDMV/STREAM."""
import os
import sys
sys.path.insert(0, "/tmp")
from mpls2 import parse  # noqa: E402


def main():
    root = sys.argv[1]
    pl_dir = os.path.join(root, "BDMV", "PLAYLIST")
    st_dir = os.path.join(root, "BDMV", "STREAM")
    have = {f.lower() for f in os.listdir(st_dir)} if os.path.isdir(st_dir) else set()
    print(f"== {root}")
    print(f"   STREAM files: {len(have)}")
    for name in sorted(os.listdir(pl_dir)):
        if not name.endswith(".mpls"):
            continue
        info = parse(os.path.join(pl_dir, name))
        missing = sorted({f"{it['clip']}.{it['codec']}".lower()
                          for it in info["items"]
                          if f"{it['clip']}.{it['codec']}".lower() not in have})
        total = sum(i["dur_ms"] for i in info["items"])
        print(f"   {name}: items={info['list_count']} subs={info['sub_count']} "
              f"dur={total} ms missing={missing if missing else 'none'}")


if __name__ == "__main__":
    main()
