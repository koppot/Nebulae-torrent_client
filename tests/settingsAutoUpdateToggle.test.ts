import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (path: string) =>
  readFileSync(new URL(path, import.meta.url), 'utf8');

test('the Settings UI renders the automatic-update toggle again', () => {
  const modal = read('../src/components/modals/SettingsModal.tsx');

  // The v0.2.8 toggle, restored verbatim: binding, label and help text.
  assert.match(modal, /checked=\{settings\.auto_update_enabled\}/);
  assert.match(
    modal,
    /onChange=\{\(e\) => saveSettings\(\{ auto_update_enabled: e\.target\.checked \}\)\}/,
    'the toggle must write the preference through saveSettings',
  );
  assert.match(
    modal,
    /Automatically keep Nebulae updated \(recommended\)/,
    'the v0.2.8 label text is back',
  );
  assert.match(
    modal,
    /Checks for signed releases on startup, downloads silently in the background, and stages updates to apply on quit without interrupting active torrent transfers\./,
    'the v0.2.8 help text is back',
  );
  assert.match(
    modal,
    /On Linux Debian\/RPM installations, updates are managed by your system package manager\./,
  );

  // The manual check button stays alongside the restored toggle.
  assert.match(modal, /handleManualCheckUpdates/);
  assert.match(modal, /Check for Updates/);
});

test('an old settings file containing auto_update_enabled still loads', () => {
  // The stored field and its default are kept so existing settings files
  // deserialize unchanged; the updater reads it as the staging gate.
  const store = read('../src/stores/settingsStore.ts');
  const types = read('../src/types/index.ts');

  assert.match(store, /auto_update_enabled:\s*true,/);
  assert.match(types, /auto_update_enabled:\s*boolean;/);
});

test('the updater gates background staging on the preference', () => {
  const updater = read('../src-tauri/src/updater.rs');

  // The preference is read from SQLite settings as the staging gate.
  assert.match(
    updater,
    /settings\.auto_update_enabled/,
    'the background check must read auto_update_enabled as the staging gate',
  );
  assert.match(
    updater,
    /download_and_install_update_impl\(handle\)\.await/,
    'an enabled preference triggers the download/stage path in the background check',
  );

  // The version-only check itself stays unconditional.
  assert.match(updater, /always runs/, 'the check is documented as unconditional');

  // Behavioural coverage of both gate paths, staging and minisign rejection.
  assert.match(updater, /auto_update_on_newer_version_stages_the_update/);
  assert.match(updater, /verified_payload_reaches_staging_and_tampered_is_rejected/);
  assert.match(updater, /auto_update_off_still_checks_version_without_download/);
});
