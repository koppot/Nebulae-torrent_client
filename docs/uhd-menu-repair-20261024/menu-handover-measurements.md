# Menu handover measurements — 2026-10-24 (second session)

This file records the measurements that settled the design of the startup menu
watcher. It resolves hypotheses **H1** and **H2** from
`../uhd-menu-repair-handover-20261024.md` and explains why the watcher ended up
observing the disc instead of issuing requests of its own.

All runs use the bundled patched libVLC (`3.0.23 Vetinari`) through
`src-tauri/examples/menu_probe.rs`, headless (`--vout=dummy --aout=dummy`), one
libVLC instance per disc. The probe prints the app's own watcher decision lines
(`[app] …`) so a headless run and an in-app run are directly comparable.

## 1. The discs reach their authored menu unaided

`MENU_PROBE_SECS` long enough to outlast the disc's own first play, **no request
of any kind issued**:

| Disc | First-play duration | Authored menu reached | Final title | Kind |
|---|---|---|---|---|
| Summer Wars | `00000.mpls` = 5,255 ms | **t = 6.01 s** | `cur=0/8` "Top Menu", dur 65,310,992 ms | `Menu` |
| Patlabor 2 | `00000.mpls` = 62,061 ms | **t = 61.95 s** | `cur=0/10`, dur 600,600 ms | `Menu` |

Raw output: `patlabor2_no_intervention_100s.txt` (100 s run, 2 state transitions
total: title 9 at 0.10 s, then the menu at 61.95 s and no further change).

**Consequence:** the authored first-play program always hands off to the authored
Top Menu on its own. There is no state in which the app must *force* the menu to
appear; the only question is how long the disc takes.

## 2. Forcing `set_title(0)` is rejected, and when it is not, it does not hold

Patlabor 2, the app's retired forcing algorithm (repeat `set_title(menu_index)`
every *N* ms, 8 attempts max):

| Cadence | Result |
|---|---|
| 1500 ms | 8 attempts, **every one** logged `bluray.c:3494: menu call masked` + `cannot play bd title '0'`. Final title 9 "First Play", kind `Interactive`. **Never reached.** |
| 600 ms | menu read at t = 0.84 s, but the disc **oscillated back** to title 9. Final title 9 "First Play". |
| 300 ms | menu read at t = 0.52 s, then **oscillated back** to title 9 by t = 1.25 s. Final title 9 "First Play". |

A single `set_title(0)` at t = 0.3 s: masked, no menu within 20 s.

**Consequence:** the mask is not a gate that "lifts and waits". `_update_hdmv_uo_mask`
recomputes from the *currently running* movie object, so the mask clears precisely
because the disc has already advanced itself. A client request that arrives while
the mask is set is dropped (`_try_menu_call`), and a request that lands just as the
disc changes object races the disc's own transition — which is why the faster
cadences appear to "succeed" briefly and then revert.

This is H2 answered: the 0.99 seek was stable on Patlabor because it let the disc
execute its own authored navigation, not because seeking is a better menu call.
The disc reaches the same menu at 62 s with no request at all.

## 3. The two discs fail for two different reasons (H1 confirmed)

* **Summer Wars** failed because the library record pointed at the *collection
  root* `/Volumes/300TB/UHD`, and `resolve_disc_target` ranked every BDMV root
  under it equally and picked the alphabetically first sibling
  (`Fullmetal Alchemist`). Fixed in the resolver, not in the player.
* **Mary** opened the correct disc. It is blocked by a missing clip — see §4.

### 3.1 Both halves of the fix: resolve AND import

`resolve_disc_target` refuses an ambiguous collection root, so a stored record
pointing at one now fails with a descriptive error instead of playing a sibling
disc. That alone is not enough: the import path would still *store* such a
record, recreating the same defect at a different moment (the entry saves fine
and can only ever fail on play).

`external_media_import_check`, applied in `add_external_media` before the record
is written, refuses exactly the shapes the resolver refuses — several disc roots
that are not a numbered disc set — and names the disc folders so the user knows
which one to add instead. Measured precondition: the real collection root
`/Volumes/300TB/UHD` holds **20** BDMV roots at depth 0 (the scan limit is 4),
so it is refused.

Legitimate shapes are unaffected, each pinned by a test: a single disc folder, a
numbered multi-disc set (resolves to disc 1), a disc-less folder of video files,
and a file or ISO.

## 4. Mary: the disc image is incomplete (read-only finding)

`BDMV/STREAM/00005.m2ts` is **absent** from the disc (only `00005.clpi` exists;
no `.m2ts` under any name, any case, anywhere on the volume). It is referenced
99 times by `00004.mpls`, the Top Menu playlist (1 × 3,003 ms + 99 × 60,060 ms =
5,948,943 ms, matching the menu duration measured earlier). Reaching the menu
therefore dies at the stream open:

```
disc.c:437: error opening file BDMV/STREAM/00005.m2ts
bluray.c:671: Unable to open clip 00005.m2ts!
```

The title list then collapses. This is a **source-media** problem, not an app
problem: the disc image is 79 GB and incomplete. The complete disc must be
supplied. No substitution or fabrication is possible or appropriate.
Section 7 records the follow-up measurement that shows exactly how far the menu
call gets before this clip is needed.

## 5. What the watcher does now

* Blu-ray: **observe only**, bounded at `MENU_WATCH_BUDGET_MS` = 75,000 ms
  (clears the slowest measured handover, 62.0 s, with margin). No `set_title`,
  no seek, no retry. Retires immediately on the authored menu.
* DVD/ISO: one `INPUT_NAV_MENU` (`dvdnav_menu_call`, the documented mechanism for
  those formats), then the same bounded observation. Deliberately **not** used for
  Blu-ray: libVLC's `DEMUX_NAV_MENU` handler for bluray falls back to synthesising
  a `BD_VK_POPUP` key when the disc masks the call, which can activate a menu
  button the user never chose (measured on all three discs).
* The decision is a pure function, `menu_watch_step(kind, elapsed_ms)`, so the
  contract is unit-testable without libVLC.
* Session-scoped throughout: every poll re-checks the session generation, the
  `started` flag, the player pointer and the owner-navigation generation, so a
  stop, a replacement, a Resume or any owner navigation (Menu, menu navigate,
  title select/step, chapter, seek) retires the watcher immediately.

There is no `libvlc_media_player_set_position` call site anywhere in the app
(guarded by a test). The only seek is `player_seek`, the user's own seekbar.

### 5.1 Platform matrix for the DVD/ISO menu request

`startup_menu_request(is_bluray, has_navigate_menu)` (pure, tested):

| Disc | Runtime | Request |
|---|---|---|
| Blu-ray | any | **none** (observe only) |
| DVD/ISO | navigate-menu extension present | `INPUT_NAV_MENU` -> `dvdnav_menu_call` |
| DVD/ISO | extension absent | `set_title(0)` — on DVD, title 0 is the menu domain |

The extension is present only on macOS, where the bundled runtime is the patched
custom build. Windows stages stock VLC 3.0.21
(`scripts/bundle-vlc-windows.ps1`) and Linux uses the system libvlc
(`scripts/bundle-vlc-linux.sh`); neither exports it, so the `set_title` fallback
is what keeps the DVD menu call working there. Without it the DVD branch was a
silent no-op on both platforms.

Verified: `dvd://` on a real DVD reaches "DVD Menu" (flags `0x0003`) and
classifies as `TitleKind::Menu`.

### 5.3 The interactive controls still work (Summer Wars, headless, real disc)

Script `select@9.0,nav@30.0` — `select` is the app's `player_menu_navigate(mode 0)`
(menu-button activation), `nav` is `INPUT_NAV_MENU` (the user-facing Menu button /
`player_return_to_menu`):

```
t=  0.11 cur=7/8 flags=0x0000 dur=5255      <- First Play logo, kind=Video
t=  6.12 cur=0/8 flags=0x0003 MENU          <- authored menu reached unaided
-> select at t=9.02s                        <- activate the highlighted button
t=  9.44 cur=2/8 flags=0x0000 dur=9217      <- 9.2 s intro plays
t= 19.30 cur=1/8 flags=0x0000 dur=6840917   <- THE FEATURE (1 h 54 m)
-> nav at t=30.05s                          <- Menu button, during the feature
t= 30.26 cur=0/8 flags=0x0003 MENU          <- back at the Top Menu, 0.21 s
FINAL cur=0/8, kind = Menu
```

So menu activation, the return-to-menu control and (separately) "Play again" all
work on the disc this repair was reported against.

**Play again** (`replay` -> `player_seek(0)`), script `select@9.0,restart@38.0`,
feature playing at `time=17926`:

```
t= 38.05 time=17926   -> restart at t=38.05s
t= 38.16 time=3380
t= 38.27 time=0       <- and stays at 0
```

### 5.4 Correction: the mask is first-play-scoped, not permanent

An earlier revision of the code comment claimed `INPUT_NAV_MENU` "is rejected on
every Blu-ray measured". That is only true **while the disc's first-play object
holds the mask**. Measured on Summer Wars, the same call issued during the
feature returned to the Top Menu in 0.21 s with no `menu call masked` line. The
mask belongs to the first-play object, and the feature runs under a different
one. This is why the user-facing Menu button can keep using `INPUT_NAV_MENU`; it
is the *startup* watcher that must not, because at startup the disc is in first
play and the call would be dropped or trigger the `BD_VK_POPUP` fallback.

### 5.2 A discarded rule, and why

An earlier revision of the watcher stopped observing as soon as a *plain video
title* appeared, on the theory that the disc had gone straight to its feature.
That rule is unsound: **a disc's own first-play logo is a plain video title.**
Measured on Summer Wars, the 5.2 s logo reports as `flags=0x0000, dur=5255`
(`TitleKind::Video`), so the watcher retired at t = 0.10 s and never saw the
authored menu the same disc reached unaided at 6.01 s.

The rule was removed rather than tightened. Observation never touches the
player, so there is nothing to protect a running feature from; the budget alone
ends the watcher. A regression test
(`test_menu_watch_keeps_watching_through_a_first_play_logo`) pins this.

## 6. Mary, re-measured with no intervention

```
t=  0.11 cur=2/9 flags=0x0002 dur=30030      <- intro 1 (00002.mpls, 30.0 s)
t= 30.82 cur=3/9 flags=0x0002 dur=0
t= 30.93 cur=3/9 flags=0x0002 dur=38038      <- intro 2 (00003.mpls, 38.0 s)
t= 69.71 cur=1/9 flags=0x0000 dur=6169371    <- THE FEATURE (00001.mpls, 6,169,371 ms)
```

Mary's authored first play goes intro → intro → **feature**. It never calls the
Top Menu on its own, so startup is unaffected by the missing clip: the feature
plays. The watcher timed out at 75 s and left the disc alone, which is the
correct outcome for a disc authored not to open its menu at startup.

## 7. Mary: the Menu button reaches the menu, but the menu cannot be displayed

The Menu button was exercised read-only during the feature (script
`nav@75.0,title0@78.0`):

```
t= 69.88 cur=1/9  dur=6169371            <- the feature is playing
t= 75.11 cur=0/9 flags=0x0003 MENU dur=0        <- INPUT_NAV_MENU accepted
t= 75.22 cur=0/9 flags=0x0003 MENU dur=5948943  <- the Top Menu playlist loads
disc.c:437: error opening file BDMV/STREAM/00005.m2ts
bluray.c:671: Unable to open clip 00005.m2ts!
t= 75.53 cur=0/0 flags=0xffff            <- the title list collapses
FINAL cur=0/0, kind = Unknown
```

Two things this establishes:

1. **The menu call itself works on Mary.** The menu appeared at t = 75.11 s,
   immediately after `INPUT_NAV_MENU` at t = 75.0 s and well before the
   `set_title(0)` that was scheduled for t = 78.0 s. So `return_to_menu`'s
   `navigate_menu` path is not blocked here. (The mask that blocks menu calls
   during *first play* belongs to object 0, which is `menu_call_mask=1
   title_search_mask=1`; the feature runs under a different object, and the Top
   Menu object 1 is `0/0`.)
2. **The menu cannot be shown** because `00004.mpls` — the Top Menu playlist,
   5,948,943 ms, matching the `dur` reported above — references
   `BDMV/STREAM/00005.m2ts` 99 times and that file is **absent from the disc
   image**. libbluray cannot open the clip, so it collapses the title list and
   playback dies.

This is a **source-media defect**, not an application defect. The image is
79 GB and incomplete. The complete disc must be supplied; no substitution or
fabrication is possible or appropriate.
