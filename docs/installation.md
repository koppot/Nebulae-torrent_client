# Nebulae Installation and User Guide

This guide provides step-by-step, beginner-friendly instructions for installing, configuring, and updating **Nebulae** (Subtitle: **Torrent Client by Asian DVD Club**) on Windows, macOS, and Linux.

---

## Table of Contents

1. [Understanding Nebulae](#understanding-nebulae)
2. [Windows x64 Installation (NSIS Installer)](#1-windows-x64-installation-nsis-installer)
   - [System Requirements](#windows-system-requirements)
   - [Downloading Nebulae-Setup-x64.exe](#downloading-nebulae-setup-x64exe)
   - [Windows SmartScreen & Antivirus Notice](#windows-smartscreen--antivirus-notice)
   - [Step-by-Step Installation Walkthrough](#step-by-step-installation-walkthrough)
   - [First Launch & Windows Firewall Configuration](#first-launch--windows-firewall-configuration)
   - [Adding Your First Torrent](#adding-your-first-torrent-windows)
   - [Updating Nebulae on Windows](#updating-nebulae-on-windows)
   - [Uninstalling Nebulae on Windows](#uninstalling-nebulae-on-windows)
   - [Windows Troubleshooting & Log Locations](#windows-troubleshooting)
3. [macOS Apple Silicon Installation (M1, M2, M3, M4, M5)](#2-macos-apple-silicon-installation)
   - [Confirming Apple Silicon](#confirming-apple-silicon)
   - [Downloading Nebulae-macOS-arm64.dmg](#downloading-nebulae-macos-arm64dmg)
   - [Step-by-Step Installation Walkthrough](#step-by-step-macos-installation)
   - [macOS Gatekeeper Verification](#macos-gatekeeper-verification)
   - [First Launch & Permissions](#first-launch--permissions-macos)
   - [Adding Your First Torrent](#adding-your-first-torrent-macos)
   - [Updating Nebulae on macOS](#updating-nebulae-on-macos)
   - [Uninstalling Nebulae on macOS](#uninstalling-nebulae-on-macos)
   - [macOS Troubleshooting & Log Locations](#macos-troubleshooting)
4. [macOS Intel Installation (x86_64)](#3-macos-intel-installation-x86_64)
   - [Confirming an Intel Mac](#confirming-an-intel-mac)
   - [Downloading Nebulae-macOS-x64.dmg](#downloading-nebulae-macos-x64dmg)
   - [Installation & Gatekeeper Walkthrough](#installation--gatekeeper-intel)
5. [Linux x86_64 Installation (.deb, .rpm, .AppImage)](#4-linux-x86_64-installation-deb-rpm-appimage)
   - [Supported Distributions & Baseline](#linux-system-requirements)
   - [Debian, Ubuntu & Linux Mint (.deb)](#debian-ubuntu-and-linux-mint-deb)
   - [Fedora & Red Hat (.rpm)](#fedora-and-red-hat-rpm)
   - [openSUSE Leap 15.6 (.rpm — not supported in v0.2.9)](#opensuse-rpm)
   - [Portable AppImage](#portable-appimage)
   - [Linux Desktop Integration & File Pickers](#linux-desktop-integration)
   - [Uninstalling on Linux](#uninstalling-on-linux)
6. [Isolated Internal Storage & Diagnostics](#5-isolated-internal-storage--diagnostics)
7. [Optical Disc Cinema & Media Playback](#6-optical-disc-cinema--media-playback)
   - [Nebulae Cinema — Included Media and Disc Playback](#nebulae-cinema--included-media-and-disc-playback)
   - [UHD Blu-ray & Commercial Discs (AACS Limitation)](#uhd-blu-ray--commercial-discs-aacs-limitation)
   - [Java Runtime & BD-J Navigation](#java-runtime--bd-j-navigation)

---

## Understanding Nebulae

- **Product Name**: **Nebulae**
- **Product Subtitle**: **Torrent Client by Asian DVD Club**
- **Included Core Components**: Nebulae desktop packages include **Nebulae Core** for downloads and seeding and **Nebulae Cinema** for integrated media and disc playback. You do not need to install Transmission or VLC separately.
- **Executable Name**: **`nebulae`** (`nebulae.exe` on Windows)
- **macOS Application Bundle**: **`Nebulae.app`**
- **Installers & Disk Images**:
  - Windows Installer: **`Nebulae-Setup-x64.exe`**
  - Windows Portable: **`Nebulae-Windows-x64-portable.zip`**
  - macOS Apple Silicon: **`Nebulae-macOS-arm64.dmg`** (`Nebulae-macOS-arm64.dmg-app.zip` archive)
  - macOS Intel: **`Nebulae-macOS-x64.dmg`** (`Nebulae-macOS-x64.dmg-app.zip` archive)
  - Linux Debian/Ubuntu: **`Nebulae-Linux-x86_64.deb`** (install + `ldd` tested on Ubuntu 22.04 & Debian 12, no GUI run)
  - Linux Fedora/RHEL: **`Nebulae-Linux-x86_64.rpm`** (install + `ldd` tested on Fedora 40, no GUI run; does not install natively on openSUSE Leap 15.6 in v0.2.9 — see [Linux guide](linux.md))
  - Linux Portable: **`Nebulae-Linux-x86_64.AppImage`**
  - Linux Raw Executable: **`nebulae-linux-x86_64`**
- **Startup Splash Screen**: On launch, Nebulae presents a startup splash screen displaying internal initialization progress and a community invitation to visit `asiandvdclub.org`. The splash screen can be skipped immediately or disabled in Settings.
- **Isolated Technical Files**: Database files, session logs, engine state, and caches are isolated in an internal directory (`Nebulae/internal/`) and never exposed in the standard interface.

---

## 1. Windows x64 Installation (NSIS Installer)

### Windows System Requirements

| Specification | Requirement |
| :--- | :--- |
| **Operating System** | Windows 10 (64-bit) or Windows 11 (64-bit) |
| **Processor** | 64-bit Intel or AMD processor |
| **Memory (RAM)** | 2 GB minimum (4 GB recommended) |
| **Disk Storage** | 120 MB free space for application + storage for downloaded media |
| **Network** | Broadband internet connection |

### Downloading Nebulae-Setup-x64.exe

1. Navigate to the official releases repository: `https://github.com/koppot/Nebulae-torrent_client/releases`
2. Under the latest release header, locate the **Assets** section.
3. Download **`Nebulae-Setup-x64.exe`**.

#### Code signing policy

> **SignPath Foundation application declined due to insufficient project history. Windows beta builds are currently unsigned unless another signing provider is configured.** SmartScreen will warn about an unrecognized publisher; see the notice below, and verify downloads against `SHA256SUMS.txt`. The [Code signing policy](code-signing-policy.md) describes the provider-neutral rules that will govern signed releases once a provider is onboarded; no signing provider is active today, and no signature is claimed for any Windows artifact.

### Windows SmartScreen & Antivirus Notice

When running newly released open-source software on Windows, **Windows Defender SmartScreen** or third-party antivirus utilities may display a warning dialog stating:
> *"Windows protected your PC — Microsoft Defender SmartScreen prevented an unrecognized app from starting."*

#### How to Proceed Safely:
1. Click the text link labeled **"More info"**.
2. A button labeled **"Run anyway"** will appear in the bottom-right corner.
3. Click **"Run anyway"** to launch the installer.

---

### Step-by-Step Installation Walkthrough

1. Double-click the downloaded **`Nebulae-Setup-x64.exe`** file.
2. Select your language (**English**) and click **OK**.
3. Choose your destination directory (default is `C:\Program Files\Nebulae` or `%LOCALAPPDATA%\Programs\Nebulae`).
4. Choose whether to create a Desktop Shortcut and Start Menu icon.
5. Click **Install**.
6. When the installation finishes, check **"Launch Nebulae"** and click **Finish**.

---

### First Launch & Windows Firewall Configuration

When Nebulae launches for the first time, Windows Defender Firewall will prompt you to allow network access:

1. Check both **Private networks** (home or work) and **Public networks**.
2. Click **Allow access**.
3. If this dialog does not appear, open **Windows Defender Firewall** → **Allow an app through firewall** → verify that `nebulae.exe` is checked for both Private and Public networks.

---

### Adding Your First Torrent (Windows)

- **Magnet Links**: Click any `magnet:?xt=...` link in your web browser. Nebulae will handle the protocol.
- **Torrent Files**: Drag and drop any `.torrent` file directly onto the Nebulae window.
- **Manual Input**: Click **+ Add Torrent** in the top title bar to paste magnet links or inspect file details.

---

### Updating Nebulae on Windows

Nebulae includes an integrated, silent background updater designed around explicit user consent:

- **Automatic Silent Updates (Recommended & Default)**: When *"Automatically keep Nebulae updated (recommended)"* is enabled, Nebulae checks for signed releases on startup, downloads updates quietly in the background without any popups, and stages them to apply automatically when you naturally quit the application. Active torrent downloads and seeding swarms are never interrupted.
- **Disabling Automatic Updates**: You can disable automatic update downloads and staging at any time in **Settings → Options (Behavior)**. When disabled, Nebulae performs a read-only startup check of `latest.json` for version availability only and never downloads or stages update packages in the background.
- **Manual Update**: You can also download the latest **`Nebulae-Setup-x64.exe`** directly from GitHub Releases and run it. The installer automatically detects your existing installation and preserves your database, settings, and active torrent transfers.

---

### Uninstalling Nebulae on Windows

1. Open **Windows Settings** (Win + I) → **Apps** → **Installed apps**.
2. Find **Nebulae** in the list.
3. Click the three dots (...) and select **Uninstall**.
4. To remove all database state and logs, delete the directory `%APPDATA%\ADC\`.

---

### Windows Troubleshooting

| Symptom | Cause | Solution |
| :--- | :--- | :--- |
| **SmartScreen blocks installer** | App reputation score on new release | Click "More info" → "Run anyway". |
| **Zero peer connections** | Windows Firewall blocking port 6881 | Open Windows Firewall settings and allow `nebulae.exe`. |
| **Crashes on startup** | Corrupted piece cache or SQLite lock | Open Settings → Show Advanced Diagnostics → Clear Internal Cache, or delete `%LOCALAPPDATA%\Nebulae\internal\cache\`. |

---

## 2. macOS Apple Silicon Installation

- **Minimum OS**: macOS 11 (Big Sur) or later for torrenting and playback; **macOS 13 (Ventura) or later** is required for embedded Tailscale (ADC Network).

### Confirming Apple Silicon

1. Click the **Apple logo ()** in the top-left corner of your menu bar.
2. Select **About This Mac**.
3. In the summary window, find the line labeled **Chip**.
4. If it says **Apple M1, Apple M2, Apple M3, Apple M4, Apple M5** (or Pro / Max / Ultra), your Mac has Apple Silicon.

### Downloading Nebulae-macOS-arm64.dmg

1. Visit `https://github.com/koppot/Nebulae-torrent_client/releases`.
2. Download **`Nebulae-macOS-arm64.dmg`**.

---

### Step-by-Step macOS Installation

1. Double-click the downloaded **`Nebulae-macOS-arm64.dmg`** file.
2. A window opens showing **`Nebulae.app`** and a shortcut arrow pointing to your **Applications** folder.
3. Drag **`Nebulae.app`** into **Applications**.
4. In Finder, click the **Eject (⏏)** icon next to the mounted disk image.
5. Open **Applications** (or Launchpad) and double-click **Nebulae**.

---

### macOS Gatekeeper Verification

If using an unsigned or newly tagged community build, macOS Gatekeeper may display:
> *"Nebulae cannot be opened because Apple cannot check it for malicious software."*

#### Step-by-Step Bypass:
- **macOS 15 (Sequoia) or later**:
  1. Attempt to open **Nebulae** from **Applications** once so macOS registers the blocked launch.
  2. Click **Done** on the Gatekeeper dialog (do **not** move the app to Trash).
  3. Open **System Settings** → **Privacy & Security** → scroll down to the *Security* section → click **Open Anyway** next to the notice about Nebulae.
- **macOS 14 (Sonoma) or earlier**:
  1. Open **Finder** → **Applications**, hold `Control` (or **right-click**) on **`Nebulae.app`**, and choose **Open**.
  2. Click **Open** in the confirmation prompt.
- Note that these builds are ad-hoc signed, so Apple OS folder/volume permission prompts may reappear after an app update and require re-approval once.

#### Quarantine Flag Fix (Terminal):
If macOS displays *"Nebulae is damaged and can't be opened"*, open Terminal and run:
```bash
xattr -cr /Applications/Nebulae.app
```
Press Enter. Nebulae will open immediately.

---

### First Launch & Permissions (macOS)

1. **Download Location Access**: When saving files to `~/Downloads` or an external drive, macOS will prompt: *"Nebulae would like to access files in your Downloads folder"*. Click **OK**.
2. **Speed Limits**: Open **Settings** to set upload and download limits to preserve your connection bandwidth.

---

### Adding Your First Torrent (macOS)

- Drag any `.torrent` file from Finder onto the Nebulae window.
- Click **+ Add Torrent** to paste an `adc://` or `magnet:?xt=...` link.
- **Disc images**: Nebulae registers as a viewer for `.iso` disc image files (document type `public.iso-image`). Double-clicking an `.iso` in Finder can open it in Nebulae, and it can be dropped onto the window like a torrent file. Nebulae registers **files only** — folders cannot be associated with an application on macOS, so "Open folder in Nebulae" does not exist there (unlike Windows, where the installer registers `.iso`, `.img`, and folder handling).

---

### Updating Nebulae on macOS

- **Automatic Silent Updates**: When *"Automatically keep Nebulae updated (recommended)"* is enabled, Nebulae checks for signed releases on startup, downloads verified packages quietly in the background, and replaces the application bundle in `/Applications/` non-destructively. The new version takes effect the next time Nebulae launches.
- **Disabling Automatic Updates**: Toggle *"Automatically keep Nebulae updated (recommended)"* off at any time in **Settings → Options (Behavior)**. When toggled off, Nebulae still runs a read-only version availability check on startup, and skips downloading or staging updates automatically.
- **Manual Update**: Download `Nebulae-macOS-arm64.dmg` (or `Nebulae-macOS-x64.dmg` for Intel), drag `Nebulae.app` into Applications, and click **Replace**. All preferences and torrent history remain safe in `~/Library/Application Support/ADC/`.

---

### Uninstalling Nebulae on macOS

1. Quit Nebulae (Command + Q).
2. Open Finder → **Applications** → Drag **`Nebulae.app`** to the **Trash**.
3. To delete all saved data, open Terminal and run:
   ```bash
   rm -rf ~/Library/Application\ Support/ADC
   ```

---

### macOS Troubleshooting

| Symptom | Cause | Solution |
| :--- | :--- | :--- |
| **"Nebulae is damaged" warning** | macOS Quarantine extended attribute | Run `xattr -cr /Applications/Nebulae.app` in Terminal. |
| **Cannot save to external drive** | Missing macOS Folder Permission | Open **System Settings** → **Privacy & Security** → **Files and Folders** → enable Nebulae for removable volumes. |
| **Where internal files and logs are stored** | Isolated internal directory | Stored at `~/Library/Application Support/Nebulae/internal/logs/nebulae_session.log`. |

---

## 3. macOS Intel Installation (x86_64)

- **Minimum OS**: macOS 11 (Big Sur) or later for torrenting and playback; **macOS 13 (Ventura) or later** is required for embedded Tailscale (ADC Network).

### Confirming an Intel Mac

1. Click **Apple menu ()** → **About This Mac**.
2. Look at the line labeled **Processor**.
3. If it displays **Intel Core i5, Intel Core i7, Intel Core i9, or Intel Xeon**, your Mac uses an Intel CPU.

### Downloading Nebulae-macOS-x64.dmg

- Download **`Nebulae-macOS-x64.dmg`** from GitHub Releases.
- *Note*: Intel Macs cannot run the ARM64 build. Always verify you download `Nebulae-macOS-x64.dmg`.

### Installation & Gatekeeper (Intel)

1. Open `Nebulae-macOS-x64.dmg` and drag `Nebulae.app` into **Applications**.
2. If Gatekeeper blocks first launch: on **macOS 15 (Sequoia)+**, click **Done** and then open **System Settings → Privacy & Security → Open Anyway**; on **macOS 14 (Sonoma) or earlier**, Control-click (right-click) `Nebulae.app` → **Open** → **Open**.
3. If quarantine triggers, run:
   ```bash
   xattr -cr /Applications/Nebulae.app
   ```

---

## 4. Linux x86_64 Installation (.deb, .rpm, .AppImage)

Nebulae provides native Linux packages compiled against a pinned **Ubuntu 22.04 LTS (GLIBC 2.35)** baseline. This preserves broad binary compatibility across modern and enterprise distributions without requiring Docker or containerization.

For in-depth architectural notes, dependency trees, and display server troubleshooting, see the dedicated [Linux Packaging and Verification Guide](linux.md).

### Linux System Requirements

| Specification | Requirement |
| :--- | :--- |
| **Operating System** | **Audit-tested (install + `ldd` only, no GUI run, under amd64 emulation on arm64):** Ubuntu 22.04 & Debian 12 (`.deb`), Fedora 40 (`.rpm`). **Untested:** Ubuntu 24.04+, Linux Mint 21+, Fedora 38–39/41+. **Not supported in v0.2.9:** openSUSE Leap 15.6 (`.rpm` fails `zypper` on missing `webkit2gtk4.1`) |
| **Architecture** | 64-bit x86 (`x86_64` / `amd64`) |
| **Desktop Environment** | GNOME, KDE Plasma, XFCE, Cinnamon, MATE, or Sway/wlroots (X11 or Wayland) |
| **Core Libraries** | WebKitGTK 4.1 (`libwebkit2gtk-4.1.so.0`; `.deb` declares `libwebkit2gtk-4.1-0 \| libwebkit2gtk-4.0-37`, `.rpm` requires `webkit2gtk4.1`), GTK 3, Ayatana AppIndicator, OpenSSL |

---

### Debian, Ubuntu, and Linux Mint (`.deb`)

1. Download **`Nebulae-Linux-x86_64.deb`** from the latest GitHub Release.
2. Install via APT to automatically resolve dependencies:
   ```bash
   sudo apt update
   sudo apt install ./Nebulae-Linux-x86_64.deb
   ```
3. Alternatively, install via `dpkg`:
   ```bash
   sudo dpkg -i Nebulae-Linux-x86_64.deb
   sudo apt-get install -f -y
   ```
4. Launch Nebulae from your application menu or run `nebulae` in your terminal.

---

### Fedora and Red Hat (`.rpm`)

1. Download **`Nebulae-Linux-x86_64.rpm`** from GitHub Releases.
2. Install using DNF:
   ```bash
   sudo dnf install ./Nebulae-Linux-x86_64.rpm
   ```

---

<a name="opensuse-rpm"></a>
### openSUSE Leap 15.6 (`.rpm` — Not Supported in v0.2.9)

The `v0.2.9` `.rpm` package does **not** install cleanly on openSUSE Leap 15.6: `zypper` fails with `nothing provides 'webkit2gtk4.1'` because the `.rpm` declares the Fedora package name rather than Leap's `libwebkit2gtk-4_1-0`.

**Container-tested manual workaround** (verified in a throwaway `opensuse/leap:15.6` `linux/amd64` container under emulation for install and `ldd /usr/bin/nebulae` with zero missing libraries; no GUI launch tested):

```bash
sudo zypper install libwebkit2gtk-4_1-0 libgtk-3-0 libayatana-appindicator3-1 librsvg-2-2 libopenssl3
sudo rpm -ivh --nodeps ./Nebulae-Linux-x86_64.rpm
```

Alternatively, `Nebulae-Linux-x86_64.AppImage` avoids system `.rpm` dependency resolution (runtime untested on Leap 15.6).

---

### Portable AppImage

1. Download **`Nebulae-Linux-x86_64.AppImage`**.
2. Mark it as executable:
   ```bash
   chmod +x Nebulae-Linux-x86_64.AppImage
   ```
3. Run the AppImage:
   ```bash
   ./Nebulae-Linux-x86_64.AppImage
   ```
*Note on FUSE*: If your distribution (e.g. minimal Ubuntu 24.04) does not have FUSE installed, run `./Nebulae-Linux-x86_64.AppImage --appimage-extract-and-run` or install `libfuse2t64` / `libfuse2`.

### Updating Nebulae on Linux

- **Portable AppImage**: When running the portable AppImage with auto-updates enabled, Nebulae silently downloads the updated AppImage in the background and replaces the executable in-place. The update takes effect upon restarting the application.
- **Debian, Ubuntu & Linux Mint (.deb)**: Native package installations are managed directly by your system package manager (`apt`). Update by downloading the new `.deb` or updating through your local repository:
  ```bash
  sudo apt install ./Nebulae-Linux-x86_64.deb
  ```
- **Fedora / RHEL (.rpm)**: Native RPM installations are managed by `dnf` (note: openSUSE Leap 15.6 is not supported by the `v0.2.9` `.rpm`):
  ```bash
  sudo dnf upgrade ./Nebulae-Linux-x86_64.rpm
  ```
- **Disabling Automatic Updates**: Unchecking *"Automatically keep Nebulae updated (recommended)"* in **Settings → Options (Behavior)** disables background download and staging of updates; startup still performs a read-only release version check against `latest.json`.

---

### Linux Desktop Integration

- **Application Launcher**: Registered automatically at `/usr/share/applications/Nebulae.desktop`.
- **System Tray**: Displays status in the system notification tray via Ayatana AppIndicator.
- **Native File Choosers**: Seamlessly opens GTK file choosers (`zenity`) on GNOME/Cinnamon or Qt file choosers (`kdialog`) on KDE.
- **MIME Associations**: Automatically handles `.torrent` files, `.adc` files, and `magnet:` links.

---

### Uninstalling on Linux

- **Debian / Ubuntu**:
  ```bash
  sudo dpkg -r nebulae
  sudo dpkg --purge nebulae
  ```
- **Fedora / RHEL**:
  ```bash
  sudo dnf remove nebulae
  ```
- **openSUSE (if installed via manual `--nodeps` workaround)**:
  ```bash
  sudo rpm -e nebulae
  ```
- **Purge User Data & Logs**:
  ```bash
  rm -rf ~/.local/share/Nebulae ~/.config/ADC
  ```

---

## 5. Isolated Internal Storage & Diagnostics

To maintain a clean and reliable interface, Nebulae strictly isolates technical files:

```text
[macOS]   ~/Library/Application Support/Nebulae/internal/
[Windows] %LOCALAPPDATA%\Nebulae\internal\
          ├── db/             # SQLite metadata database (nebulae.db)
          ├── logs/           # Rotated session logs (nebulae_session.log)
          ├── cache/          # Fast resume state & piece cache
          ├── engine-state/   # BitTorrent engine checkpoints
          └── diagnostics/    # Crash and panic reports
```

### Accessing Diagnostics
1. Click the **Settings (gear)** icon in the top right.
2. Scroll to the bottom and click **Show Advanced Diagnostics**.
3. Available actions:
   - **Open Logs Folder**: Opens the isolated logs folder in Finder / Explorer.
   - **Copy Diagnostic Summary**: Copies sanitized system and engine state.
   - **Clear Internal Cache**: Safely purges temporary piece caches.
   - **Reset Settings to Factory Defaults**: Clears all user preferences.
   - **Export Logs (Sanitized)**: Displays logs with all magnet links and private URLs redacted.

---

## 6. Optical Disc Cinema & Media Playback

Nebulae includes a dedicated media station mode designed specifically for Asian DVD Club's optical archive library, featuring interactive menu playback for DVD (`VIDEO_TS`, ISO), Blu-ray (`BDMV`, ISO), and 4K UHD Blu-ray releases.

### Nebulae Cinema — Included Media and Disc Playback

Nebulae desktop packages include **Nebulae Core** for downloads and seeding and **Nebulae Cinema** for integrated media and disc playback. You do not need to install Transmission or VLC separately.

- **Integrated Optical Playback:** Nebulae Cinema provides native interactive menu playback for DVD (`VIDEO_TS`, ISO), Blu-ray (`BDMV`, ISO), and 4K UHD releases on all supported platforms (Windows, macOS, and Linux). On a clean operating system, interactive disc menus work out of the box with zero third-party player dependencies.
- **Self-Contained Runtime:** Nebulae carries the required playback libraries directly inside the desktop application package. On Linux, the only host requirement is the platform C runtime (glibc 2.35 or newer, covering Ubuntu 22.04+, Debian 12+, and equivalent modern distributions).
- **Optional External Players:** If you prefer using a standalone external player (such as external VLC, mpv, or IINA), you can launch titles in your external player from the release cards or context menu. This optional handoff is completely separate from Nebulae Cinema's integrated in-app playback.
- **Player Status:** Current player detection and capability details can be inspected at any time in **Settings → Media**.

### First Launch on macOS (Gatekeeper)

macOS releases are currently ad-hoc signed and not notarized, so first launch requires approval: on **macOS 15 (Sequoia) or later**, click **Done** on the warning and choose **Open Anyway** in **System Settings → Privacy & Security**; on **macOS 14 (Sonoma) or earlier**, Control-click (right-click) `Nebulae.app` → **Open**. Playback runs in-process via the bundled `libvlc` libraries inside `Nebulae.app` (there is no separate standalone player helper app). When signed and notarized builds ship in the future, this manual step disappears.

### UHD Blu-ray & Commercial Discs (AACS Limitation)

- **Unprotected & Raw Home Rips:** Nebulae supports playback and interactive navigation of unprotected DVD, Blu-ray, and 4K UHD disc structures and community raw image dumps.
- **Commercial Pressed Discs (AACS Limitation):** Nebulae does **not** ship or support DRM circumvention, CSS decrypters, AACS keys, key databases, or `libaacs`. Commercial encrypted retail discs must be decrypted prior to playback.

### Java Runtime & BD-J Navigation

- **Bundled JRE:** Nebulae ships its own minimal Java runtime (produced with `jlink`) inside the package, so BD-J interactive menus — including Java-based menus on 4K UHD discs — work with no Java installation on the user's machine. No `JAVA_HOME` setup is required.
- **System JRE fallback:** if the bundled JRE is absent (for example a development build), Nebulae uses a system JVM when one is detected (`JAVA_HOME` or OS Java locations).
- **Graceful Fallback:** if neither a bundled nor a system JVM is available, Nebulae automatically falls back to clean stream playback and standard title/playlist navigation with an informative log line, without crashing or presenting error dialogs.
