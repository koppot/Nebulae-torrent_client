# Raw experiment transcript — UHD menu-startup investigation (2026-10-24)

All probes were run headlessly with the app's own bundled (patched) libVLC 3.0.23
Vetinari, loaded through the app's own `VlcLib::load()` / `player::engine` code path
(`src-tauri/examples/menu_probe.rs`), forcing `--vout=dummy --aout=dummy` so nothing is
drawn. libbluray's `BD_DEBUG(DBG_CRIT)` output appears inline ("menu call masked",
"title search masked", "error opening file ...").

Discs under test (paths verbatim):

| short | path |
|---|---|
| MARY | `/Volumes/300TB/UHD/UHD Mary and a witch's flower/Mary and the Witch's Flower (2017)` |
| SW | `/Volumes/300TB/UHD/Summer War (2009) UHD` |
| P2 | `/Volumes/300TB/UHD/Patlabor 2 the Movie (2002) UHD/PATLABOR2_THE_MOVIE_4K_UHD` |

---

## X1 — MARY, single `set_title(0)` at t=1.5 s  → FAILED

```
=== script='title0@1.5' disc=MARY
  t=  0.11 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> title0 at t=1.50s
bluray.c:3494: menu call masked
  RESULT: DID NOT REACH the authored menu
```

## X2 — MARY, `set_title(0)` twice (0.5 s, 1.5 s) → FAILED

```
=== script='title0@0.5,title0@1.5' disc=MARY
  -> title0 at t=0.52s
bluray.c:3494: menu call masked
  -> title0 at t=1.60s
bluray.c:3494: menu call masked
  RESULT: DID NOT REACH the authored menu
```

## X3 — MARY, `navigate_menu` every ~500 ms (0.5 → 3.0 s) → ALL MASKED

```
=== script='nav@0.5,nav@1.0,nav@1.5,nav@2.0,nav@2.5,nav@3.0' disc=MARY
  t=  0.10 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> nav at t=0.53s
bluray.c:3494: menu call masked
  -> nav at t=1.07s
bluray.c:3494: menu call masked
  -> nav at t=1.50s
bluray.c:3494: menu call masked
  -> nav at t=2.05s
bluray.c:3494: menu call masked
  -> nav at t=2.59s
bluray.c:3494: menu call masked
  -> nav at t=3.02s
bluray.c:3494: menu call masked
  RESULT: DID NOT REACH the authored menu
```

## X4 — MARY, `set_title(0)` every 100 ms from 0.5 s → reached menu, then OSCILLATED

```
=== script='title0@0.5,title0@0.6,...,title0@3.0' disc=MARY
  t=  0.10 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> title0 at t=0.54s
bluray.c:3494: menu call masked
  -> title0 at t=0.64s
  t=  0.75 cur=0/9 flags=0x0003 MENU dur=0          len=0        time=0
  *** REACHED AUTHORED MENU at t=0.75s ***
  -> title0 at t=0.75s ... (calls at 0.85 0.96 1.07 1.18)
bluray.c:3494: menu call masked
  t=  1.29 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> title0 at t=1.29s
  t=  1.40 cur=0/9 flags=0x0003 MENU dur=0          len=0        time=0
  -> title0 at t=1.40s ... (calls at 1.50 1.60 1.71 1.81 1.91 2.02 2.13 2.24)
bluray.c:3494: menu call masked
  t=  2.35 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> title0 at t=2.35s
  RESULT: reached authored menu at t=0.75s
```

## X5 — MARY, current app behaviour (`navigate_menu` then `set_position(0.99)`) → WRONG TITLE

```
=== script='nav@1.0,seek99@2.0' disc=MARY      (equivalent to the shipped watcher)
  t=  0.12 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  -> nav at t=1.01s
bluray.c:3494: menu call masked
  -> set_position(0.99) at t=2.02s (first_play_or_intro=true)
  t=  2.39 cur=3/9 flags=0x0002      dur=38038      len=0        time=0
  RESULT: DID NOT REACH the authored menu
```
→ the 0.99 seek lands on the NEXT masked intro playlist (title 3), not on the menu.

## X6 — MARY, no action at all, 240 s → disc's own progression

```
=== script='' (none) disc=MARY            MENU_PROBE_SECS=240
  t=  0.13 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
graphics_controller.c:1475:    auto-activate #0 not triggered (!cmds)
  t= 30.98 cur=3/9 flags=0x0002      dur=38038      len=0        time=0
  t= 69.84 cur=1/9 flags=0x0000      dur=0          len=0        time=0
  t= 69.97 cur=1/9 flags=0x0000      dur=6169371    len=6169372  time=0
  FINAL cur=1/9
  current title 1: (6169371, "", 0)
  RESULT: DID NOT REACH the authored menu
```
→ the disc auto-plays intro(30 s) → intro(38 s) → THE FEATURE (102.8 min). No menu.

## X7 — MARY, `navigate_menu` at t=80 s (after the feature started) → MENU REACHED, then clip error

```
=== script='nav@80' disc=MARY              MENU_PROBE_SECS=110
  t= 30.92 cur=3/9 flags=0x0002      dur=38038      len=0        time=0
  t= 69.73 cur=1/9 flags=0x0000      dur=6169371    len=6169372  time=0
  -> nav at t=80.02s
  t= 80.13 cur=0/9 flags=0x0003 MENU dur=0          len=0        time=0
  *** REACHED AUTHORED MENU at t=80.13s ***
  t= 80.24 cur=0/9 flags=0x0003 MENU dur=5948943    len=0        time=0
disc.c:437: error opening file BDMV/STREAM/00005.m2ts
bluray.c:671: Unable to open clip 00005.m2ts!
  t= 80.55 cur=0/0 flags=0xffff      dur=-1         len=0        time=0
  RESULT: reached authored menu at t=80.13s
```
→ the Top Menu IS reachable once the UO mask lifts, but the menu playlist
  (00004.mpls) references `BDMV/STREAM/00005.m2ts`, which is ABSENT from this disc
  image, so the menu object immediately dies.

## X8 — SW and P2, `navigate_menu` every ~500 ms

```
=== script='nav@0.5,...,nav@3.0' disc=SW
  t=  0.11 cur=7/8 flags=0x0000      dur=5255       len=5255     time=0
  -> nav at t=0.54s ... (6 calls, all masked)
  t=  6.02 cur=0/8 flags=0x0003 MENU dur=0          len=0        time=5255
  *** REACHED AUTHORED MENU at t=6.02s ***
  t=  6.13 cur=0/8 flags=0x0003 MENU dur=65310992   len=0        time=5255
  RESULT: reached authored menu at t=6.02s
```
```
=== script='nav@0.5,...,nav@3.0' disc=P2
  t=  0.11 cur=9/10 flags=0x0002      dur=62061      len=0        time=0
  -> nav at t=0.53s ... (6 calls, all masked)
  RESULT: DID NOT REACH the authored menu
```
→ `navigate_menu` (INPUT_NAV_MENU) is rejected on ALL THREE discs.

## X9 — SW / P2 / MARY, `set_title(0)` retry (25 calls, 0.5 s → 10 s)

```
=== SW
  t=  0.11 cur=7/8 flags=0x0000      dur=5255       len=5255     time=0
bluray.c:3494: menu call masked
  t=  0.65 cur=0/8 flags=0x0003 MENU dur=65310992   len=0        time=107
  *** REACHED AUTHORED MENU at t=0.65s ***
  FINAL cur=0/8
  current title 0: (65310992, "Top Menu", 3)
  RESULT: reached authored menu at t=0.65s
```
→ SW: ONE `set_title(0)` reaches a STABLE Top Menu (FINAL = title 0).
```
=== P2
  t=  0.10 cur=9/10 flags=0x0002      dur=62061      len=0        time=0
bluray.c:3494: menu call masked   (x7)
  t=  2.79 cur=0/10 flags=0x0003 MENU dur=0          len=0        time=0
  *** REACHED AUTHORED MENU at t=2.79s ***
bluray.c:3494: menu call masked
  t=  2.90 cur=9/10 flags=0x0002      dur=62061      len=0        time=0
  t=  3.11 cur=0/10 flags=0x0003 MENU dur=0          len=0        time=0
  ... oscillates 0 <-> 9 ...
  FINAL cur=9/10
  current title 9: (62061, "First Play", 2)
```
→ P2: `set_title(0)` OSCILLATES (reaches the menu but reverts).
```
=== MARY
  t=  0.10 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
bluray.c:3494: menu call masked
  t=  0.96 cur=0/9 flags=0x0003 MENU dur=0          len=0        time=0
  *** REACHED AUTHORED MENU at t=0.96s ***
bluray.c:3494: menu call masked
  t=  1.29 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  t=  1.61 cur=0/9 flags=0x0003 MENU dur=0          len=0        time=0
  t=  2.48 cur=2/9 flags=0x0002      dur=30030      len=0        time=0
  FINAL cur=2/9
```
→ MARY: `set_title(0)` OSCILLATES and ends off-menu (missing 00005.m2ts).

## X10 — SW / P2, shipped behaviour (`navigate_menu` + `set_position(0.99)`) → STABLE MENU

```
=== script='nav@1.0,seek99@2.0' disc=SW
bluray.c:3494: menu call masked
  -> set_position(0.99) at t=2.03s (first_play_or_intro=true)
  t=  2.16 cur=0/8 flags=0x0003 MENU dur=0          len=0        time=5203
  *** REACHED AUTHORED MENU at t=2.16s ***
  t=  2.29 cur=0/8 flags=0x0003 MENU dur=65310992   len=0        time=5203
  FINAL cur=0/8
  current title 0: (65310992, "Top Menu", 3)
  RESULT: reached authored menu at t=2.16s
```
```
=== script='nav@1.0,seek99@2.0' disc=P2
bluray.c:3494: menu call masked
  -> set_position(0.99) at t=2.02s (first_play_or_intro=true)
  t=  2.15 cur=0/10 flags=0x0003 MENU dur=0          len=0        time=0
  *** REACHED AUTHORED MENU at t=2.15s ***
  t=  3.65 cur=0/10 flags=0x0003 MENU dur=600600     len=0        time=0
  FINAL cur=0/10
  current title 0: (600600, "Top Menu", 3)
  RESULT: reached authored menu at t=2.15s
```
→ the shipped 0.99 seek IS what makes SW and P2 work today.

---

# Static disc analysis (parsers: `docs/uhd-menu-repair-20261024/probes/`)

## index.bdmv (`indx.py`)

```
MARY : first_play={hdmv,playback_type=1(interactive),id_ref=0}
       top_menu  ={hdmv,playback_type=1(interactive),id_ref=1}
       num_titles=7  -> id_ref 2,3,4,5,6,7,8 (playback_type 0=movie, 1=interactive)
SW   : first_play={hdmv,playback_type=0(movie),id_ref=0}
       top_menu  ={hdmv,playback_type=1(interactive),id_ref=1}
       num_titles=6  -> id_ref 2,4,5,7,8,9
P2   : first_play={hdmv,playback_type=1(interactive),id_ref=0}
       top_menu  ={hdmv,playback_type=1(interactive),id_ref=1}
       num_titles=8  -> id_ref 2..9
```

## MovieObject.bdmv (`mobj.py`) — per-object UO masks

```
MARY : 9 objects
  object 0 (FIRST PLAY): menu_call_mask=1 title_search_mask=1  cmds=131
  object 1 (TOP MENU)  : menu_call_mask=0 title_search_mask=0  cmds=623
  object 2              : menu_call_mask=0 title_search_mask=0  cmds=419
  objects 3..7          : menu_call_mask=1 title_search_mask=1
  object 8              : menu_call_mask=0 title_search_mask=1
SW   : 10 objects
  object 0 (FIRST PLAY): 1 / 1
  object 1 (TOP MENU)  : 1 / 1
  objects 3, 6          : 0 / 0
  others                : 1 / 1
P2   : 10 objects
  object 0 (FIRST PLAY): 1 / 1
  object 1 (TOP MENU)  : 1 / 1
  objects 2..7          : 0 / 1
  objects 8, 9          : 1 / 1
```

## PLAYLIST inventory + missing clips (`mpls2.py`, `clips.py`)

```
MARY (9 stream files)
  00001.mpls items=1   subs=1 dur=6169371 ms  missing=none   <- THE FEATURE
  00002.mpls items=1   subs=0 dur=30030 ms    missing=none   <- intro 1 (interactive)
  00003.mpls items=1   subs=1 dur=38038 ms    missing=none   <- intro 2 (interactive)
  00004.mpls items=100 subs=1 dur=5948943 ms  missing=['00005.m2ts']  <- TOP MENU
  00005.mpls items=1   subs=0 dur=1001 ms     missing=none
  00006.mpls items=1   subs=0 dur=8008 ms     missing=none
SW (10 stream files)
  00000.mpls items=1   subs=0 dur=5255 ms     missing=none   <- first play / logo
  00001.mpls items=902 subs=1 dur=256197766 ms missing=none  <- the feature (71 h of clips!)
  00002.mpls items=2   subs=1 dur=6840916 ms  missing=none
  00003/4/5.mpls dur=1001 ms, 00006.mpls dur=37037 ms, 00100.mpls dur=9217 ms  missing=none
P2 (15 stream files)
  00000.mpls items=2   subs=0 dur=62061 ms    missing=none   <- first play / logo
  00001..3.mpls items=2 dur=6827821 ms       missing=none   <- the feature
  01001.mpls items=10  subs=1 dur=600600 ms  missing=none   <- TOP MENU
  (all others missing=none)
```

## Filesystem facts

```
MARY/BDMV/STREAM : 00001 00002 00003 00004 00006 00007 00008 00009 00010
                   -> 00005.m2ts ABSENT (00005.clpi present, no .m2ts anywhere on the disc)
MARY size        : 79 GB
```
