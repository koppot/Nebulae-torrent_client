# Upstream reference sources (NOT tracked in git)

These files are **verbatim upstream sources** consulted while investigating the macOS
UHD Blu-ray menu-startup failures. They are kept here for offline reference only and
are excluded from git by the `.gitignore` in this directory, because they are
GPL/LGPL-licensed third-party code:

| file | upstream project | version / path | licence |
|---|---|---|---|
| `vlc-3.0.23-modules-access-bluray.c` | VideoLAN VLC | tag `3.0.23`, `modules/access/bluray.c` | LGPL-2.1+ |
| `libbluray-bluray.c` | libbluray | `src/libbluray/bluray.c` | LGPL-2.1+ |
| `libbluray-mpls_parse.c` | libbluray | `src/libbluray/bdnav/mpls_parse.c` | LGPL-2.1+ |
| `libbluray-uomask.c`, `libbluray-uomask.h` | libbluray | `src/libbluray/bdnav/uo_mask.{c,h}` | LGPL-2.1+ |
| `libbluray-hdmvvm.c`, `libbluray-hdmvvm.h` | libbluray | `src/libbluray/hdmv/hdmv_vm.{c,h}` | LGPL-2.1+ |
| `libbluray-index-parse.c` | libbluray | `src/libbluray/bdnav/index_parse.c` | LGPL-2.1+ |
| `libbluray-mobj-parse.c` | libbluray | `src/libbluray/hdmv/mobj_parse.c` | LGPL-2.1+ |

The file names on disk use the `libbluray-*.c` / `libbluray-*.h` prefix; the mapping to
upstream paths is in the table above.

Re-fetch (if needed):

```bash
curl -sLo vlc-3.0.23-modules-access-bluray.c \
  https://raw.githubusercontent.com/videolan/vlc/3.0.23/modules/access/bluray.c
B=https://raw.githubusercontent.com/ShiftMediaProject/libbluray/master/src/libbluray
curl -sLo libbluray-bluray.c        $B/bluray.c
curl -sLo libbluray-mpls_parse.c    $B/bdnav/mpls_parse.c
curl -sLo libbluray-uomask.c        $B/bdnav/uo_mask.c
curl -sLo libbluray-uomask.h        $B/bdnav/uo_mask.h
curl -sLo libbluray-hdmvvm.c        $B/hdmv/hdmv_vm.c
curl -sLo libbluray-hdmvvm.h        $B/hdmv/hdmv_vm.h
curl -sLo libbluray-index-parse.c   $B/bdnav/index_parse.c
curl -sLo libbluray-mobj-parse.c    $B/hdmv/mobj_parse.c
```

Key facts these files establish for the repair (see `../raw/experiments-transcript.md`
for the measurements):

* `modules/access/bluray.c` `blurayInitTitles()` — VLC always synthesises a
  `Top Menu` title (index 0, `INPUT_TITLE_MENU | INPUT_TITLE_INTERACTIVE`) and a
  `First Play` title (last index) when `--bluray-menu` is on.
* `modules/access/bluray.c` `bluraySetTitle()` — title 0 ⇒ `bd_menu_call(bd, -1)`;
  last title ⇒ `bd_play_title(bd, BLURAY_TITLE_FIRST_PLAY)`.
* `modules/access/bluray.c` `DEMUX_NAV_MENU` — on a rejected `bd_menu_call()` VLC
  falls back to `sendKeyEvent(p_sys, BD_VK_POPUP)`, i.e. a BD POPUP key that can
  auto-activate a menu button.
* `libbluray/bluray.c` `_try_menu_call()` — rejects with "menu call masked" when
  `bd->uo_mask.menu_call` is set.
* `libbluray/bluray.c` `_try_play_title()` — rejects with "title search masked" when
  `bd->uo_mask.title_search` is set.
* `libbluray/hdmv/hdmv_vm.c` `hdmv_vm_get_uo_mask()` — the mask comes from the
  **currently running Movie Object** (`menu_call_mask` / `title_search_mask`).
* `libbluray/bdnav/uo_mask.h` `uo_mask_combine()` — the masks are OR-combined.
* `libbluray/hdmv/mobj_parse.c` `_mobj_parse_object()` — per-object
  `resume_intention_flag` / `menu_call_mask` / `title_search_mask` bit layout.
* `libbluray/bdnav/index_parse.c` `_parse_index()` — `first_play` / `top_menu` /
  title table layout of `index.bdmv`.
