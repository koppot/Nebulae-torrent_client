# Changelog

All notable changes to the **Nebulae** project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [0.2.10] - 2026-12-26

### Added
- **Rotating VLC diagnostics log (`vlc_log`)**: Registers `libvlc_log_set` writing errors/warnings (and verbose output when `NEBULAE_VLC_VERBOSE=1`) to a bounded rotating `nebulae_vlc.log` under the app log directory. Redacts user home names, disc/torrent content names, and secrets while keeping `libbluray` jar and JRE search paths readable. Wraps the callback in `catch_unwind` and guards null `va_list` before `vsnprintf` (preventing Linux x86_64 SIGSEGV).
- **Runtime asset protocol scope**: Dynamically grants recursive asset read access only to configured, existing non-root library/download/torrent folders via `asset_protocol_scope().allow_directory` instead of exposing whole drives (e.g., `D:/**`) in `tauri.conf.json`.
- **Add Torrent UX (`ASI-45`, `ASI-46`)**: Exposes the staged `Root Folder Name (on disk)` field without opening Inspect Content; adds a `Verify existing files before starting` checkbox when renaming onto existing content (triggering `torrent-verify` on Transmission); shows a dismissible amber banner when the active status filter hides a newly added torrent.

### Changed
- **Windows Direct3D 11 hardware blending default ON (`ASI-48`, `ASI-49`)**: Re-enables D3D11 hardware subpicture blending by default on Windows (reversing `a37715b`'s `--no-direct3d11-hw-blending` default) based on user testing showing BD-J menu text and disc subtitles work with hardware blending enabled. Adds explicit opt-out env var `NEBULAE_DISABLE_D3D11_HW_BLENDING=1` (also `true`/`yes`) to restore software blending.
- **Windows BD-J 1.5.0 jar staging & verification**: Requires `libbluray-j2se-1.5.0.jar` and `libbluray-awt-j2se-1.5.0.jar` in both `resources/vlc/plugins/access/` (next to `liblibbluray_plugin.dll`) and `resources/vlc/`. Removes the root-only fallback in `scripts/windows/verify_installer.py`.
- **Windows build pins & verification**:
  - Updated `liblibbluray_plugin.dll` pin to `681,212` B (`d62e692b...`, stripped, `109/109` export parity, ASI-50 live scaling) and `bluray-menu-first.patch` pin to LF `12,934` B (`de611b63...`) with `.gitattributes` enforcing `*.patch text eol=lf` across platforms (CRLF alt `13,244` B / `d4fe3eec...` accepted for pre-`.gitattributes` checkouts).
  - **Bundled Java runtime (BD-J menus)**: Keeps **Temurin JRE `21.0.13+9`** (same default as `v0.2.9`, `315` files pinned in `scripts/windows/jre-21013-files.sha256`) and aligns `expected-values.json["pinned"]` anchor hashes (`release` `4f1df3e1...`, `jvm.dll` `a778dc86...`) with `21.0.13+9` instead of the older `21.0.12+8` fallback anchors.
  - Re-pinned embedded WebView2 offline installer to `295,200,992` B (`3676000d...`, CN=Microsoft Corporation) with local cache seeding (`pin_webview2_cache.py`).
  - Fixed `fetch_inputs.py --verify-only/--offline` so mismatched cached files are never deleted.
  - Fixed `verify_installer.py` deny-list wording quirk (`PRESENT:` was printed when all items were absent) and deferred baseline CSV hash comparison for files explicitly re-pinned in `expected-values.json`.

### Fixed
- **UHD Blu-ray disc menu mouse scaling (`ASI-50`)**: Restores live `p_fmt_src` vs `ov->width/height` coordinate scaling inside `patches/vlc-3.0.23/bluray-menu-first.patch` (`bluray.c` `onMouseEvent`), attaches mouse callbacks for background vouts, removes the Rust byte-scan heuristic and Rust-side halving, and adds `[menu-input] bluray mouse` diagnostic logging. Verified on Supermicro (7/7 discs: *Suzume* UHD, *Mary and the Witch's Flower* UHD, *Patlabor 2* UHD, *Fuuka*, *Megazone 23*, *Banner of the Stars III*, *Patapata Hikousen*).
- **Windows Explorer reveal (`ASI-47`)**: Displays `"Show in Explorer"` (with Explorer error text) outside macOS, builds paths with platform separators, and normalizes separators without `\\?\` prefixes.
- **Settings push isolation (`ASI-40`)**: Sends `incomplete-dir` to Transmission only when enabled and absolute, isolates failures so port changes still reach the engine, and renders partial-apply warnings in amber (`text-amber-400`) instead of green.
- **Context menu clamping/flipping (`ASI-41`)**: Flips and clamps Manager and Media context menus inside the viewport using measured menu dimensions.
- **Create-torrent cancel (`ASI-39`)** & **blank title recovery (`ASI-38`)**: Confirmed on isolated Windows profile (`create_small.torrent` created cleanly; mid-hash cancel stops cleanly with zero output files and resets dialog; blank DB title override recovers to torrent name).

### Known Issues & Limitations
- **D3D11 hardware blending on real GPU (`known, unverified on real GPU`)**: On Supermicro RDP/WARP (no discrete GPU), *Fuuka* (1080p BD) showed 1px HDMV quad seams (`x=1857, 2347, 2518`, `y=1311`) and a slight pink bar RGB shift `(220,59,91) → (207,41,93)` with D3D11 hardware blending enabled. This was **not** checked on a real physical GPU. Workaround: set `NEBULAE_DISABLE_D3D11_HW_BLENDING=1`.
- **Known behavior change — Peer-ID `"nebulae"` profile fallback (`0.2.10`)**: In `0.2.9`, fresh installs defaulted to stock `Transmission/4.1.3` (`-TR4130-`), while users who explicitly selected `"nebulae"` emitted `Nebulae/0.2.9` / `-NE0290-`. In `0.2.10`, patch version `10` exceeds the tracker single-digit pattern `/^-NE0([0-9])([0-9])0-/`, so `derive_nebulae_peer_id_prefix("0.2.10")` returns an error:
  - Fresh installs remain on stock `Transmission/4.1.3` (`-TR4130-`).
  - Existing users with `"nebulae"` selected automatically fall back at daemon spawn to stock `Transmission/4.1.3` (`-TR4130-`) with a warning log (`[identity] native Nebulae identity unavailable: ...; falling back to stock Transmission`). The saved preference stays `"nebulae"`, the `"nebulae"` radio button is disabled in Settings with the limitation notice, and `SettingsModal` flags a profile mismatch (`restart_required`) until changed.
- **Deferred to `v0.2.11`**: `NEBULAE_DATA_DIR` isolation fixes (`asset_scope.rs` thumbnails directory, `external_media_path`), and hardcoded HTTP `.user_agent("Nebulae/0.2.7")` / `"Nebulae/0.2.5"` strings in `adc_device.rs`, `adc_download.rs`, `inbox.rs`, and `tracker.rs`.
- **Not tested in `v0.2.10` release verification**: macOS disc-menu runtime, Linux runtime, non-ASCII `V:\` asset path, reporter discs for `ASI-48`/`ASI-49` (*Outlanders* 7629, *Cutie Honey* 7439), D3D11 hardware blending on a real GPU, and `100%/125%/150%` Windows DPI scaling.

---

## [0.2.8] - 2026-11-18

### Added (since the first 0.2.8 candidates)
- **Server tab**: the Manager always shows the local engine; the Server tab shows the same Manager UI against the connected Nebulae Server (Docker) with a connection banner. Add, pause, resume, remove, file priorities and sequential download act on the server.
- **Docker image** (`server/docker`, `.github/workflows/server-image.yml`): versioned `nebulae-server` image with build/start/update/stop/backup/rollback documentation.
- **Windows tray/taskbar**: Close keeps the taskbar button and tray icon when "close to tray" is on; Minimize follows the "minimize to tray" option.
- **Address-family binding**: IPv4-only and IPv6-only incoming binding options are applied to the engine.

### Fixed (since the first 0.2.8 candidates)
- **TailNet on Windows**: our own tailscaled is now recognised after an app restart (the path filter no longer doubles backslashes), so it is adopted instead of the app waiting on an unmatched daemon.
- **Website delivery**: a request interrupted while claimed is recovered after restart; requests that hit the tracker's 30 s download limit wait it out instead of failing; the info hash is computed from the original info dict bytes so torrents carrying extra keys (such as `source`) are confirmed in the engine instead of reported as failed.
- **Windows speed band**: antialiased rendering and stable repeated toggling.
- **Session log**: rotated at 20 MiB.
- **Server**: file-priority validation message states the accepted values.

### Added
- **ADC Website One-Click Torrent Addition**: Nebulae action button on torrent listing pages, weekly promotions section, and single-torrent detail pages. Dedicated column before the uploader cell. Authentic Nebulae artwork with transparent background and dark keyline. Accessible: aria-label, tooltip, focus-visible.
- **ADC Device Registration and Delivery Polling**: Clients register with the ADC server on startup and after account linking. Background polling fetches pending website deliveries and auto-adds torrents without an Add Torrent dialog. Delivery acknowledgement and queue expiration (24-hour TTL with opaque 256-bit tokens).
- **ADC Inbox Notifications**: Private message inbox with toolbar badge, popover preview, and background polling (5-minute intervals, 60-second recovery). Durable offline read-sync retry queue in SQLite. Pagination footer when >20 unread. Account-scoped caches with wipe on unlink. No private message content in logs. OS notifications dispatched <50ms after fetch.
- **Bug Report System**: Browser-based GitHub issue pre-fill with zero embedded tokens. Multi-pass PII scrubbing (secrets, URLs, paths, IPs). Offline draft persistence in SQLite. Recovery screen integration for fatal errors. SHA-256 fingerprint deduplication. Public disclosure banner.
- **GeoIP Database Support**: Bundled GeoLite2-Country and GeoLite2-ASN databases. File-mapped reader with zero network I/O. IPv4 and IPv6 lookups. User-data directory override (`65cad4f`). 14 integration tests. CI staging workflow with `--geo-dir` and `--require-geo` inputs.
- **Headless Server (nebulae-server)**: Nebulae Server powered by Nebulae Core with authenticated REST API, Docker/docker-compose deployment, bearer token auth, persistent volume mounts, and migration documentation.
- **Windows NSIS Default Programs Registration**: File associations (`.torrent`, `.adc`) and URL associations (`magnet`, `adc`) registered in `HKCU\Software\Nebulae\Capabilities` for Windows 10/11 Default Apps. Uninstaller cleanup included.
- **ADC Upload Content Validation**: Server-side detection of `desktop.ini`, `.DS_Store`, `Thumbs.db`, `__MACOSX`, `._*` resource forks, dot-prefixed junk directories (`.AppleDouble`, `.Spotlight-V100`, `.Trashes`, `.fseventsd`, `.TemporaryItems`), and AACS encryption artifacts. Exact path feedback with actionable warnings.
- **Delivery Security Hardening (E10-E15)**: Opaque 256-bit delivery tokens with 24-hour expiry. Device-specific claiming (poll and ack filter by exact `device_id`). Device deregistration cancels pending deliveries. CSRF protection, rate limiting, and device ownership enforcement.
- **Seedbox Outreach Preparation**: Compatibility checklist and provider outreach document for 7 seedbox providers.

### Fixed
- **Windows Minimize/Restore**: Changed `minimize_to_tray` default to `false`. One-time migration resets existing installations. `win.minimize()` retains taskbar button. Speed overlay click restores through Tauri API (not raw `ShowWindow`) to keep Tao window flags synchronized. Root cause: raw Win32 `ShowWindow(SW_RESTORE)` bypassed Tao `WindowFlags::VISIBLE`, desynchronizing subsequent minimize/hide/focus handlers.
- **Windows Speed Overlay**: Checkbox moved to "Appearance & Behavior" tab for discoverability. Immediate toggle (no Apply/Done required). Right-side taskbar placement anchored to notification area, separated from application launcher icon. Duplicate overlay prevention via `INIT_ONCE`.
- **Windows Disc Menu Mouse Navigation**: Coordinate mapping with letterbox, resize, fullscreen, and DPI scaling correction. Recursive HWND search targeting `ACTIVE_VIDEO_SLOT`. Per-session `NebulaeVideoSlot` lifecycle with bind/unbind/retire. Keyboard navigation (arrow keys + Enter), wheel scroll (300ms throttle), and direct pointer hit-testing preserved. D-pad removed in favor of unified navigation. `menuReturnGuardRef` prevents feature restart from Menu/Popup actions.
- **ADC Inbox PDO HY093**: Separated `:uid` and `:sender_uid` parameters in `announce.php` to fix duplicate binding error.
- **ADC Inbox SQLite Passkey Fallback**: Keychain credential retrieval falls back to SQLite-stored passkey when keychain is unavailable.
- **Port Status Diagnostic Alignment**: `REPORT_FRESH_MS` aligned with 10-minute poll interval to prevent stale cache display. External probe timeouts classified as `PortStatus::Unknown` rather than `Closed`.
- **Website Delivery Status Differentiation**: Server distinguishes `client_update_required` (linked with old client) from `no_registered_device` (never linked). Torrent/listing pages show "Update Required" toast with download link when client lacks delivery code.

### Changed
- **Settings Tab**: Renamed to "Appearance & Behavior" for discoverability.
- **Responsiveness**: SQLite writes offloaded to `spawn_blocking`. Poster fetcher debounced. Torrent-engine RPC calls made asynchronous. Overlay redraws throttled with `requestAnimationFrame`.
- **Peer Information Panel**: ADC member usernames with profile links, hover tooltips (ratio, stats, client ID, BP), historical identity badges, and session-level peer blocking via connection teardown.
- **Themes**: Light and ADC beige themes verified across all components including new Inbox and Delivery views.
- **Networking**: Folder rename preserves torrent state and seeding. IPv6 dual-stack socket bind. UPnP/NAT-PMP lease auto-refresh. RTT probing enabled by default.
- **Packaging**: Verified 375 MB installed footprint (nebulae.exe 34MB, VLC 140MB, JRE 146MB, engine 54MB). 366 functional VLC plugins retained; unused locale translations stripped. Zero Qt dependencies in bundled engine daemon. WebView2 COM loader statically linked with offline installer.

### Runtime Verification Pending
- Disc menu mouse navigation on physical Blu-ray/UHD Blu-ray/DVD media with Windows D3D11 GPU
- Minimize/restore/speed overlay visual behavior on Windows taskbar
- IPv6 incoming peer connections (socket bind verified, actual peer RUNTIME PENDING)
- BD-J Java runtime with Oracle JRE on Windows
- 4K HDR display tone-mapping

## [0.2.5] - Unreleased (Pending)

### Added
- **Import from qBittorrent into Nebulae**:
  - Import existing qBittorrent torrents into Nebulae with automatic profile discovery, selectable imports, and preservation of download paths, file renames, and per-file priorities.
  - Optional safe removal of imported torrents from qBittorrent with verified backup and selective restoration. Downloaded files are never deleted by source-entry removal.
  - Genuine hash rechecking on import and persistent “Last checked” metadata with sortable Manager column.
  - Multi-step migration wizard: initial confirmation dialog, directory validation, interactive torrent selection table with live selection counter, category filtering, search, and pre-disabled items for torrents already loaded in Nebulae.
  - Dual storage format support: parses legacy file storage (`BT_backup` `.torrent` and `.fastresume` pairs with lossy UTF-8 bencode tolerance) and modern dynamic SQLite database storage (`torrents.db` with runtime schema introspection and read-only URI locking prevention).
  - Preservation of critical transfer state: save paths, content layout (Original, Subfolder, NoSubfolder), `mapped_files` file renames, per-file priorities, categories, tags, speed and share limits, sequential flags, and original add/completion dates.
  - Settings fidelity and unsupported settings disclosure:
    - Preserved: save path, file renames, file priorities (normal/high/skipped), maximum download/upload rate limits, ratio limits, sequential download flag, category, tags, add date, completed date.
    - Unsupported settings: `qBt-seedingTimeLimit` is not supported because Transmission does not track elapsed seeding duration; `auto_managed` is not supported because Transmission does not offer a matching queue-management toggle. Both are surfaced in the import report rather than silently dropped.
  - Background verification queue: adds imported torrents in paused state, applies file renames prior to verification, schedules hash checks with a concurrency limit of 2, auto-resumes completed transfers that were active in qBittorrent, and tags transfers as "Imported from qBittorrent".
  - Safety guarantees for optional removal: qBittorrent running-process detection (aborts removal if qBittorrent is running), required confirmation modal, hard safety path guard (strictly restricts deletion to `<qbit_data_dir>/BT_backup/<hash>.(torrent|fastresume)`, rejecting payload paths), mandatory pre-removal backup to `<profile>/qbit_backups/<timestamp>/` with integrity validation and `manifest.json`, and atomic SQLite transaction deletion with instant rollback on error.
  - Summary report dialog detailing imported, skipped, and removed counts, failure reasons, backup location with open-folder button, and copyable log text.

### Fixed
- **Windows Tray Speed Reporting**: Fixed Windows tray speed reporting regression during idle states by initializing `last_active` to a stale timestamp on startup so idle state cleanly reports `None` instead of returning initial zero rates.
- **Windows Test Suite & Manifest Compatibility**: Fixed Windows test suite initialization and Common Controls manifest compatibility (`0xc0000139`, `STATUS_ENTRYPOINT_NOT_FOUND`) on Windows GNU targets by generating and embedding an RT_MANIFEST referencing Common-Controls 6.0 via `windres`, enabling `rfd` task dialogs.
- **Windows Recycle Bin Path Handling**: Fixed native Windows Recycle Bin deletion handling for verbatim extended paths by stripping `\\?\` verbatim UNC prefixes before passing paths to PowerShell `[Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile`, ensuring Recycle Bin deletions succeed without argument exceptions.

### Changed / Documentation
- **Architectural Plan**: Added architectural specification for qBittorrent import and safe source removal.
- **Settings-Fidelity Matrix**: Added cross-platform testing matrix and settings fidelity documentation.
- **Acceptance Evidence & Safety Audit**: Documented evidence-based acceptance audit and destructive-operation safety bounds.
- **Real-Engine Verification**: Added end-to-end integration and real-engine verification reports confirming non-destructive payload mapping, genuine verification, and selective restoration.

## [0.2.4] - 2026-10-30

### Fixed
- **Windows Full-Bleed Branding & Multi-Resolution Icons**: Replaced padded and downscaled icon assets across application, installer, and web surfaces with official unpadded full-bleed branding. Generated multi-layer Windows `.ico` containing 16, 24, 32, 48, 64, 128, and 256 pixel layers, providing a dedicated 24×24 pixel bitmap for standard Windows taskbar buttons without downsampling distortion.
- **Windows Shortcut & Jump List Icon Binding**: Pointed desktop and start menu shortcuts directly to `$INSTDIR\app.ico, 0` and pinned `AppUserModelId`. Configured Jump List tasks (`Quit Nebulae`, `Open Nebulae`) to explicitly resolve their icons from `$INSTDIR\app.ico`.
- **Shell Icon Cache Notifications & Stale Jump List Eviction**: Added `taskbar_windows::flush_icon_cache()` calling `SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSHNOWAIT)` at application launch and updater execution. Added `dest_list.DeleteList(APP_ID)` before building Jump Lists to clear stale destination bitmaps cached by Windows Explorer. Updated NSIS post-install and pre-uninstall hooks to purge `%APPDATA%\Microsoft\Windows\Recent\CustomDestinations\36134c10a5336e21.customDestinations-ms` and broadcast shell cache updates via `SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_FLUSH, 0, 0)`.
- **Preserved Playback Engine & Video Surface Fixes**: Preserved the DVD playback startup delay fix, Fuuka Blu-ray interactive menu navigation, and the black loading video surface preventing white flashes during player initialization on Windows.
- **Blu-ray Menu Navigation and Input Control**: Resolved an issue where manual menu invocation during feature playback could fail or briefly appear without accepting input. Added a ground-truth menu visibility check via `libvlc_media_player_get_bluray_menu_open()` and scoped UO Disabled menu opening on disc mount. The fix ensures menu commands only execute when the disc's graphics controller is ready to accept input, and that subsequent menu commands don't replay warnings on re-entry.
- **Runtime Dependency Completeness**: Verified all bundled libraries, plugins, and runtime data are present in Release builds including patched VLC with the working Blu-ray menu fix, libbluray with BD-J JARs, bundled Java runtime, Transmission with its complete dependency chain, Tailnet/Tailscale and required assets, fonts/fontconfig, and all license notices.

### Added
- **Menu Visibility Ground Truth**: New FFI symbol `libvlc_media_player_get_bluray_menu_open()` provides accurate menu visibility state from the disc's graphics controller, used by the Rust menu watcher to gate navigation commands and prevent stale retry/fallback behavior.

### Changed
- **Minimum macOS Version**: Updated documented minimum macOS to 11.0 to match the actual bundled components.

### Known Limitations
- **Fullmetal Alchemist: The Conqueror of Shamballa authored menu transition**: Selecting "Play" in the authored Blu-ray menu triggers an application crash (`EXC_BAD_ACCESS` in `libvlc_media_tracks_get`) due to an internal libVLC title transition race where track enumeration runs against a transient null input item. Under active investigation.

## [0.2.3] - 2026-10-24

### Fixed
- **Player Close Idempotence & Generation Fencing**: Resolved an issue where pressing Q or clicking the player close button (X) could leave the UI trapped on a dead player overlay or cause the overlay to reopen seconds later due to un-fenced asynchronous player polling and repeat events. Added frontend `CloseCoordinator` and monotonic backend session generation reporting to drop stale engine callbacks.
- **Direct-to-Menu Title Fallback for Authored Blu-ray Menus**: Added a direct title fallback (`engine::find_menu_title` / `set_title`) in the menu watcher when `INPUT_NAV_MENU` is rejected or masked during disc startup (e.g. Mary and the Witch's Flower reaching its authored interactive menu).
- **Auto-Updater Manifest Synchronization**: Regenerated release checksums, `latest.json`, and valid minisign signatures for macOS Apple Silicon artifacts.

### Known Limitations
- **Fullmetal Alchemist: The Conqueror of Shamballa authored menu transition**: Selecting "Play" in the authored Blu-ray menu triggers an application crash (`EXC_BAD_ACCESS` in `libvlc_media_tracks_get`) due to an internal libVLC title transition race where track enumeration runs against a transient null input item. Under active investigation.

### Fixed
- **UPnP Port Forwarding Was Never Enabled**: the engine session was built with `enable_upnp_port_forwarding: false` behind a comment deferring to a "Phase 4" UPnP implementation that does not exist, while the Connection settings exposed an `enable_upnp` switch (default on) and the connectivity diagnostics even reported "UPnP automatic port mapping is active" based on router probes alone. A passive client behind NAT cannot accept incoming peer connections, which starves swarms down to the few openly-connectable peers (a major contributor to "download uses only one peer" and speeds far below what the connection allows). The engine now honors the user setting (connections apply on restart, like the listen port).
- **Peer Count Underreported**: the Peers column counted only peers with an established connection and ignored peers currently being connected to, showing e.g. 1 while dozens of discovered peers sat in the connect queue. The count is now established + connecting.
- **Seeds Column Shows Real Swarm Counts (Tracker Scrape)**: librqbit discards the `complete`/`incomplete` swarm counts returned by announce responses (they are `#[allow(dead_code)]` in its tracker-comms crate), exposes no connected-seed flag in its peer API, and implements no scrape. The engine now runs its own client-side scrape loop per torrent (announce → scrape URL mapping, bencode response parser, 2-minute cadence with error backoff), and the seeds/peers figures and tracker status messages come from those live scrape results. The General tab gains a Tracker Status line showing the trackers' real announce/scrape message (including tracker failure reasons) instead of a hardcoded "Announce OK".
- **File/Folder Rename Was a Silent No-Op**: the Files tab rename actions invoked engine stubs that accepted the request and changed nothing on disk. The engine has no in-torrent path remapping (librqbit 9.0.1 exposes none, and a bare disk rename + recheck would re-download the data), so: the torrent's top-level folder now renames for real (detach without deleting files → rename the directory on disk → re-attach at the new path → forced recheck → display title and metadata preserved); actions that genuinely cannot work (individual files, nested folders) were removed from the UI with an explanatory tooltip and fail loudly with a clear error if invoked. The store no longer fakes optimistic renames when the engine rejects a request.
- **Professional Speed Display**: download/upload speeds are no longer presented from raw per-second engine reports (which burst between e.g. 4 MB/s and 0 B/s on small swarms). Matching qBittorrent (libtorrent's ~2s windowed rate) and Transmission (~2s decaying counter average), Nebulae now derives the displayed speed from cumulative byte counters over a ~3s decaying window, decays to zero when traffic stops, and snaps to an exact 0 B/s when a torrent has been idle for a few seconds.
- **Stable ETA**: the remaining-time estimate was computed from the raw spiky rate and jumped between 0, infinity and hours. It is now derived from the same smoothed speed the UI displays (remaining bytes / windowed rate), so it moves slowly and consistently, and shows infinity only for a genuinely stalled download.
- **Honest Seeds Column (superseded by tracker scrape above)**: the seeds column no longer shows a meaningless placeholder; see the tracker-scrape entry for the final behavior.
- **Progress Bar Volumes**: the torrent list progress bar now carries small monospace figures - downloaded bytes ("1.2 GiB of 4.5 GiB") while downloading, switching to uploaded bytes ("3.1 GiB uploaded") once the torrent is complete (both the manager table and the compact bar view).
- **Add-Torrent Modal Blank Screen (macOS)**: clicking Add could leave the entire window as a blank dark screen. A hook was called after the modal's early return, so opening the modal changed the number of hooks between renders and React unmounted the whole app tree (no error boundary). The effect moved above the return, an ESLint `rules-of-hooks` gate now runs inside `pnpm build` (this class of bug can no longer be built or tagged), and the full codebase was audited with the rule - this was the only instance.
- **Second Instance Fought Over the Listening Port (Recovery Screen)**:
  - Closing the window only hides Nebulae to the tray, so launching it again (for example right after installing an update) started a second process whose engine could not bind port 51413 (`Address already in use`), landing in the recovery screen. A new instance now automatically terminates the previously active Nebulae daemon (identified via an instance lock file, with PID-recycle protection) and takes over the engine port and persistence files.
  - When the takeover happens across versions, the persisted settings are re-stamped with the new version (and any newly introduced defaults), so settings are updated by the new install.

### Added
- **Honest Recovery Screen**: the recovery screen now fetches and displays the actual engine initialization error (collapsible technical details) and, for port conflicts, explains precisely that a Nebulae instance is likely still alive in the menu bar/tray or another client holds the port - instead of generic static advice only.

### Changed
- **Release Page Deduplicated**: the release workflow no longer uploads raw, unrenamed bundles through tauri-action alongside the canonical renamed artifacts (which made the release page show two copies of nearly every file). The release is created by a dedicated job with the canonical body, and only the canonical asset set is uploaded (Windows installer + standalone + updater signature, two macOS disk images + updater payloads, Linux deb/rpm/AppImage/standalone, latest.json, checksums, signing status).

## [0.9.0] - 2026-10-14

Release consolidation: all earlier `v0.1.0-beta.*` releases were removed from
the GitHub Releases page; this is the single supported release. The version
number moved to `0.9.0` so the in-app silent updater can finally resolve and
compare releases correctly (GitHub `/releases/latest` never resolves
pre-release-marked releases, and the old updater manifest pointed at stale
`v0.1.0-beta.1` assets).

### Added
- **Bundled Optical Disc Player (Zero-Prerequisite Playback)**:
  - **Windows (NSIS)**: Bundled pinned portable `mpv.exe` + `d3dcompiler_43.dll` compiled with `libdvdnav` and `libbluray` (`shinchiro/mpv-winbuild-cmake` tag `20261014`, SHA-256: `ab6236a2b78a3e9e93a156c1f638d3182ee906006d019c15d1b7b056a7c9a4c5`) into `$INSTDIR/resources/player/`.
  - **Linux (.deb, .rpm, AppImage)**: Fully self-contained on every Linux package format: the bundled `mpv` now carries its complete non-system shared-library tree (`scripts/bundle-linux-mpv.sh`: `ldd` dependency walk, `patchelf` RPATH wiring, self-containment verification); the `mpv` distribution-package dependency was REMOVED from `.deb`/`.rpm`. Requires host glibc >= 2.35 (Ubuntu 22.04+/Debian 12+ era).
  - **macOS (.dmg, .app)**: Bundled relocatable `mpv` binary and complete non-system dynamic library tree (`scripts/bundle-macos-mpv.sh`) with `@rpath` rewriting and hardened runtime codesigning.
  - **Bundled JRE (all platforms)**: A minimal Java runtime produced with `jlink` (Temurin 21 base, modules `java.se` + `jdk.unsupported` + `jdk.crypto.ec`) ships inside the package so BD-J interactive menus — including Java-based menus on 4K UHD discs — render with no user-installed Java. The bundled JRE is preferred over any system JVM.
  - **Canonical resource resolution**: Player and JRE discovery resolves through Tauri's resource directory first (`AppHandle::path().resource_dir()`), with per-layout fallbacks (NSIS `$INSTDIR`, `.app` bundle, deb/rpm `/usr/lib/nebulae`, AppImage `$APPDIR`), fixing packaged-layout detection.
  - **Package size**: The bundled player, library tree, and JRE add roughly 50-120 MB per platform before installer compression.
  - **Nebulae-Only Player Engine**: Playback uses only the bundled Nebulae player; no system mpv, VLC, IINA, OS default launcher, or system JVM is ever probed or used. A missing bundled player is reported honestly as an incomplete installation.
  - **External Disc Playback**: The Media Station offers "Play External Disc": pick the mounted DVD/Blu-ray/UHD volume and the bundled engine plays it with full menu navigation. macOS packages declare `NSRemovableVolumesUsageDescription` so removable-volume access is provisioned.
  - **ISO Menu Routing**: Routed DVD and Blu-ray ISO images (`.iso`, `.img`) through `dvdnav://` and `bd://` device paths, enabling interactive menu navigation for raw disc dumps.
  - **Settings → Media**: Added dedicated Media preferences tab displaying detected player engine, binary locations, format capabilities, BD-J Java runtime status, and commercial AACS limitations.
  - **Informative Launch Diagnostics**: Informative failure and warning reporting indicating attempted player binary and troubleshooting guidance.
  - **Third-Party GPL Compliance**: Shipped `THIRD-PARTY-NOTICES.md` documenting `mpv` (GPLv2+) license terms and upstream source repositories.
- **Optical Disc Cinema & Interactive Menu Launcher (Phase 4)**:
  - Real optical disc structure detector (`DiscDetector`) identifying DVD-Video (`VIDEO_TS`), DVD-Audio (`AUDIO_TS`), Blu-ray (`BDMV`), 4K UHD Blu-ray, and disc ISOs (`.iso`/`.img`).
  - Layer specification classification: DVD-5, DVD-9, BD-25, BD-50, UHD BD-66, and UHD BD-100.
  - Interactive menu launcher (`launch_disc_player`) with automated Java JRE environment injection (`JAVA_HOME`) for BD-J and 4K UHD menu rendering via `libbluray`.
  - Local cover art and disc scan detection (`scan_disc_artwork`) searching for authentic booklet and cover scans (`folder.jpg`, `cover.jpg`, `scans/`).
  - Video frame thumbnail generator with persistent caching under `Nebulae/internal/cache/thumbnails/`.
- **Rename Existing Content When Adding a Torrent**:
  - File and folder names are part of a torrent's info-hash, so renames happen on disk, not in the metainfo. The Add Torrent window can scan the save destination, match existing files to the torrent's expected layout by size and name, show the mapping (expected path on the left, current disk location editable on the right), and move files into the torrent's expected layout before adding, so the initial recheck finds the data and the torrent seeds with its original info-hash.
  - Path traversal and absolute paths are rejected; folders are created as needed and nothing is ever deleted.
- **Extended Tray Menu**:
  - The tray/taskbar menu now offers Pause All Torrents and Resume All Torrents (features that exist in Nebulae) alongside Open Nebulae and Quit Nebulae.
- **Multi-Disc Boxset & Series Aggregator**:
  - Clustered multi-disc releases into unified Boxset carousels in `SimpleMediaView` with individual disc selection pills.
- **Disk Space Cleaner & Completed Media Organizer**:
  - Volume disk space inspection (`get_volume_disk_space`) surfacing free headroom and usage gauges.
  - Temporary piece cache pruner (`clean_cache_files`) supporting dry-run inspection and safe cleanup.
  - Completed media organizer (`organize_completed_media`) automatically structuring finished discs into archival library paths.
- **CI Modernization**:
  - Updated `pnpm/action-setup` to `v4` across CI and release workflows, eliminating Node.js 20 runner deprecation warnings.
- **BEP 9 Magnet Link Resolver (`ut_metadata`)**:
  - Non-blocking asynchronous magnet link ingestion in `RqbitTorrentEngine` with honest `Downloading Metadata` status and live tracker resolution.
  - Added Magnet Link / URL tab in `AddTorrentModal` with instant `dn=` title preview and validation.
  - Added `pnpm.onlyBuiltDependencies: ["esbuild"]` in `package.json` matching Factory AI coordination guidance.

### Fixed
- **Windows Cross-Platform Compilation**:
  - Guarded Unix domain socket stream in `src-tauri/src/engine/rtorrent/scgi.rs` with `#[cfg(unix)]` to eliminate compilation failures on Windows.
  - Scoped `tauri::Manager` trait import in `src-tauri/src/updater.rs` under `#[cfg(windows)]` for `try_state`.
- **macOS: Adding Torrents Failed with "Read-only file system (os error 30)"**:
  - librqbit received the raw save destination, so a literal `~/Downloads` resolved against the process CWD (`/` for bundled GUI apps) onto the read-only system volume. Save destinations are now expanded (`~`), anchored to the home directory when relative, and pre-created with a clear error message when the folder cannot be written.
- **Drag-and-Drop Accepted Any File as a Torrent**:
  - Only `.torrent` and `.adc` metainfo files are accepted now (window-level drop filter plus validation in every Add Torrent path); anything else is rejected with a clear message instead of silently being treated as a torrent.
- **macOS: Window Could Not Be Restored After Close-to-Tray**:
  - Clicking the Dock icon after closing the window now shows and focuses the main window again (`RunEvent::Reopen` handling).
- **Multi-File Torrents Ignored the Torrent's Root Folder**:
  - librqbit writes multi-file contents flat into an explicitly provided output folder (its automatic sub-foldering only applies when no output folder is given), so downloads spilled their files directly into the chosen location. The engine now joins the torrent's root name itself: content lands in `<save destination>/<torrent name>/...` as expected, and the folder is created up front with a clear error if that fails.
- **Silent Updater Manifest Was Pointing at Stale Assets**:
  - `latest.json` previously reported version `v0.1.0-beta.1` with download URLs from that release (the workflow never exported the tag into the manifest step). The manifest now carries the real application version from `tauri.conf.json` and URLs of the actual release.

### Changed
- **Torrent Creator Defaults**:
  - "Start seeding when torrent is created" is now unchecked by default (opt-in).
  - A torrent file cannot be generated without at least one tracker URL; the creator shows "Please enter torrent tracker URL".

## [0.1.0-beta.8] - 2026-10-14

### Added
- **Remote Server Mode & Unraid Integration**:
  - Headless `nebulae-server` daemon and Docker container bridging rTorrent RPC/SCGI to the Nebulae desktop client.
  - End-user Unraid installation guides and template (`server/nebulae-server-unraid.xml`).
  - Remote engine adapter (`RemoteServerEngine` and `RtorrentRemoteEngine`) supporting full torrent monitoring, control, and pause/resume kill-switch flags over authenticated bearer token API.
- **Media Station & Local Title Parser (WS9)**:
  - Implemented local release title parser (`MediaTitleParser`) extracting clean titles, release years, resolutions, source formats, video codecs, audio standards, and editions without cloud mandates.
  - Enriched `TorrentItem` model with optional `media_meta` containing parsed release attributes.
  - Enhanced Simple Media Mode shelf cards with clean cinema titles, technical badges (Year, Resolution, Source, Edition), and instant default player streaming.
- **Tracker Keychain Safeguards & Private Swarm Tests (WS8)**:
  - Integrated OS Keychain storage (`keyring` crate) for personal tracker passkeys on account link (`link_adc_account`) and secure cleanup on unlink (`unlink_adc_account`).
  - Added BEP 27 private swarm integration tests confirming strict DHT/PEX isolation for Asian DVD Club private releases.
  - Added comprehensive unit tests for `SafeLogger` sanitization verifying full redaction of passkeys, query parameters, and auth tokens in application session logs.
- **Torrent Inspector, Speed Graph & Per-Torrent Controls (WS4)**:
  - Added Speed Graph tab with live SVG throughput curves powered by 500ms push telemetry.
  - Replaced hardcoded tracker status displays with honest tracker lists and per-tracker reannounce triggers.
  - Added interactive swarm toggles for sequential downloading, first/last piece header priority, and super-seeding with honest Observational banner (`docs/upstream-issues/rqbit-super-seeding.md`). *(Note: Engine-level superseeding [ASI-13] and first/last piece priority remain unimplemented in the Transmission backend; these entries reflect UI-honesty corrections and capability gating, not active engine support).*
  - Added per-torrent speed limits dialog (Download/Upload KiB/s and ratio cutoffs) in General tab and context menu.
- **ADC Connect In-App Supervisor Documentation (WS7)**:
  - Updated `docs/connectivity.md` to document ADC Connect as an internal supervisor coordinating the 500ms kill-switch watcher and seeding rules loops, maintaining single signed binary compliance.
- **UI Modes, Color System & Subsystem Splash Initialization (WS2)**:
  - Applied `docs/ui-design.md` color tokens (`adc-dark`, `adc-cardDark`, `adc-cardBorderDark`, `adc-accent`, `adc-gold`, `adc-cyan`, `adc-emerald`, `adc-violet`) as single source of truth in `tailwind.config.js`.
  - Restored and wired `SimpleMediaView` with 3 horizontal shelves: Active Downloads (speeds, progress, ETA), Ready to Watch (posters, direct streaming player launch, folder jump), and Completed & Seeding (ratio, file size).
  - Implemented `CompactBarView` for low-footprint desktop seeding with aggregated transfer gauges, quick pause/resume all controls, and tray minimize.
  - Added UI Mode Switcher to `TitleBar` with deep-link parameter support (`?view=media|manager|compact`) and `localStorage` persistence.
  - Added real subsystem-init progress bar in `SplashScreen` displaying actual boot stages (engine, SQLite DB, network/VPN, and tracker readiness).
  - Exposed `pause_all_torrents` and `resume_all_torrents` IPC commands in Rust backend and wired to `useTorrentStore`.
- **Three-Tier Honesty Engine & Production Recovery (P0)**:
  - Eliminated mock engine fallback in release builds: production builds strictly disallow `MockTorrentEngine` unless explicitly forced via `NEBULAE_FORCE_MOCK_ENGINE=1` in debug mode.
  - Implemented single bounded engine startup retry with 500ms backoff on startup failure.
  - Added Tier 3 Recovery Screen (`RecoveryScreen.tsx`) presenting clear, non-alarming guidance with one-click "Restart Nebulae", "Copy Diagnostic Report", and "Quit Application" controls.
  - Production command renaming: promoted `add_torrent_stub`, `remove_torrent_stub`, `pause_torrent_stub`, and `resume_torrent_stub` to production IPC handlers `add_torrent`, `remove_torrent`, `pause_torrent`, and `resume_torrent`.
  - Honest error reporting: removed synthetic 1.5GB torrent fallback generator; added Tier 2 error banner to `AddTorrentModal`.
  - Honest connectivity diagnostics: eliminated hardcoded mock report and fake certificate fallback; displays honest neutral probing/untested states.
- **Real Engine Telemetry, Network Probing & Seeding Rules (P1)**:
  - Real `.torrent` export serialization: `export_torrent_file` extracts raw metainfo from active torrent handles or reconstructs valid bencoded torrent files, writing to selected destination with fallback to default Downloads folder.
  - Real live peer telemetry: integrated `librqbit` peer stats snapshot (`librqbit::http_api_types::PeerStatsFilter`) into `get_peer_telemetry`, surfacing live peer IP, connection protocol (uTP/TCP), fetched/uploaded metrics, error counts, and reciprocity scoring to Smart Peering.
  - Parallel asynchronous Connectivity Doctor probes: implemented real non-blocking network verification via UPnP SSDP M-SEARCH multicast (`239.255.255.250:1900`), NAT-PMP gateway probes (`5351`), dual-stack IPv4/IPv6 socket tests, DNS resolution latency probes (`1.1.1.1:53`), and tracker reachability checks (`tracker.asiandvdclub.org`).
  - Honest ADC Tracker profile statistics: removed fabricated 185.4 GB, 68.2 GB, 3420 BP placeholders; derived ratio and passkey status honestly from SQLite persistence and real torrent stats.
  - Seeding Rules & Seed Time Shield background loop: implemented `spawn_seeding_rules_loop` running periodic 5s evaluations to record active seed time in SQLite and auto-pause torrents exceeding target ratio limits.
- **Real VPN Subsystem, OS Keychain Secrets & Kill Switch (P2)**:
  - OS Keychain credential storage via `keyring` crate: WireGuard private keys and OpenVPN credentials are saved into the OS Credential Store (macOS Keychain, Windows Credential Manager, Linux Secret Service) rather than plaintext SQLite.
  - OpenVPN `.ovpn` configuration parser: implemented `ParsedOpenVpnProfile::parse_ovpn` parsing remote host/port/proto, tun/tap device, DNS options, and inline `<ca>`, `<cert>`, `<key>`, and `<tls-auth>` cryptographic blocks.
  - Real system network interface enumeration: integrated `network-interface` crate to discover real network adapters (`get_network_interfaces`), distinguishing VPN tunnel adapters from physical interfaces.
  - Honest VPN status: eliminated hardcoded `utun3`/`10.64.0.2`/`198.51.100.10:51820` values in `get_vpn_status`; surfaces genuine connected state, actual tunnel interface IP, and actual transferred data volumes.
  - 500ms fail-closed kill-switch watcher: implemented `spawn_kill_switch_watcher` background loop checking interface availability every 500ms when armed in `AdcOnlyVpn` or `SystemVpn` mode, automatically pausing all transfers upon tunnel loss.
- **Push Telemetry, Watched Folders, RSS Automation & Media Player (P3)**:
  - Real-time 500ms push telemetry: implemented `spawn_telemetry_loop` pushing live swarm states via `nebulae://telemetry` event emitter, replacing aggressive 1000ms frontend polling with instantaneous stream updates and quiet heartbeat fallback.
  - Watched Folders subsystem: implemented `spawn_watched_folder_loop` background directory monitor automatically loading dropped `.torrent` files into the engine and archiving to `.torrent.loaded`.
  - RSS feed automation engine: implemented `spawn_rss_loop` and `parse_rss_xml` parsing title, link, enclosure torrent URLs, downloading new releases matching rules, and persisting downloaded IDs in SQLite to eliminate duplicates.
  - Media Station streaming & external player launcher: implemented `launch_media_player` supporting VLC, IINA, and mpv, executing silently on Windows with `create_hidden_command` without popup terminal windows.
- **Core Architecture**:
  - Tauri v2 + React 19 + TypeScript + Tailwind CSS application foundation.
  - Rust backend with SQLite database persistence under isolated platform directory (`ADC/internal/`).
  - Cross-platform packaging configurations for macOS (Apple Silicon & Intel DMG) and Windows (NSIS 64-bit installer).
- **Silent Background Auto-Updater (Consent-First)**:
  - Cryptographically verified background update subsystem powered by `tauri-plugin-updater` with Minisign (`.sig`) signature verification against hardcoded public key.
  - Zero-telemetry opt-out model: Single "Automatically keep Nebulae updated (recommended)" toggle (ON by default, visible on first run and in Settings -> Behavior). When disabled, immediate early-return blocks all network requests and DNS lookups.
  - Quiet staged update delivery: Updates download silently in the background without dialogs, toasts, or progress popups, and stage to install strictly on natural application exit (preventing any disruption to active torrent transfers).
  - NSIS installer disclosure: Upfront notification in Windows installer notifying users that updates occur silently with opt-out available in Settings.
  - Automated release pipeline: Matrix CI builds bundle update artifacts (Windows binaries currently unsigned — see the code signing policy), with `aggregate-release` automatically generating the unified `latest.json` manifest.
- **User Interface & Visual Identity**:
  - Full-screen cinematic splash screen with hardware-accelerated starfield animations and fast startup fade.
  - Three distinct interface perspectives:
    - **Torrent Seeding Manager**: Detailed data tables, swarm metrics, ratio indicators, and inspector panel.
    - **Simple Media View**: Visual media poster gallery, metadata overlay, and single-click playback/inspection.
    - **Compact / Mini-bar Mode**: Minimal distraction mode for low-footprint desktop seeding.
  - Original Nebulae brand assets, app icons, and developer mark (*Der Sperre*).
- **Networking & Swarm Modules**:
  - **Smart Peering (Observational Tier)**: Quality scoring algorithm balancing throughput, latency, reliability, and locality tiers (LAN, ASN, Region, Country, Global).
  - **Connectivity Doctor**: Port listening verification, UPnP/NAT-PMP state handling, local listener confirmation, and verified connectability certificate generator.
  - **VPN Manager**: System network interface detection, kill-switch fail-closed state model, WireGuard and OpenVPN profile parsers.
  - **Community Tracker Profile & Seed Time Shield**: Community tracker account statistics, H&R / Seed Time Shield timer calculations, and target ratio projections.
  - **Der Sperre Advanced Diagnostics**: Internal directory paths, scrubbed log exporter, cache cleaner, and database integrity checks.
- **Testing & Tooling**:
  - Unit tests covering WireGuard configuration parsing, peer scoring algorithms, passkey masking, ratio projections, and certificate generation.
  - GitHub Actions CI workflow for multi-platform linting, building, and test execution.

### Security
- Passkey redaction pattern ensuring secrets are never persisted in plain SQLite or written to exported logs.
- Safe path isolation ensuring runtime databases and logs are segregated in internal directories.
