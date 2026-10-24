# Patlabor 2 direct-menu startup correction

## Corrected recovery record

> Application restored to ff674eb, but direct-to-main-menu startup remains regressed according to the user's test.

`ff674eb` is not a working baseline for direct-to-main-menu startup. The user's test of the installed app is authoritative; reaching a menu after waiting through First Play, pressing Menu, or starting Play All does not meet the requirement.

## Candidate change

The repair branch restores the last non-seek startup route found in source history: for normal macOS Blu-ray Open only, resolve VLC's authored-menu title dynamically and issue at most six `set_title(menu_index)` requests, 1.2 seconds apart. The worker checks the current title and session/owner-navigation generations every 100 ms, stops requesting when VLC reports the menu title, and retires within 7.5 seconds. It does not use a hardcoded title, `INPUT_NAV_MENU`, a seek, or Play All. Resume and the Windows/Linux Blu-ray startup path remain unchanged.

The saved probe record includes masked menu requests and oscillation with a denser `set_title(0)` cadence. This bounded, dynamically resolved candidate has not been playback-tested and is not claimed to fix Patlabor 2. No playback tests or installed-app replacement were performed.
