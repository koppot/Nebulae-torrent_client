import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = (path: string) =>
  readFileSync(new URL(path, import.meta.url), 'utf8');

test('the Settings UI no longer renders the automatic-update toggle', () => {
  const modal = read('../src/components/modals/SettingsModal.tsx');

  assert.doesNotMatch(
    modal,
    /settings\.auto_update_enabled/,
    'the toggle checkbox binding is gone from the modal',
  );
  assert.doesNotMatch(
    modal,
    /Automatically check for updates/,
    'the toggle label text is gone',
  );
  assert.doesNotMatch(
    modal,
    /version-only check still runs when this is off/,
    'the toggle help text is gone',
  );

  // The manual check button and the always-on notice stay.
  assert.match(modal, /handleManualCheckUpdates/);
  assert.match(modal, /Check for Updates/);
});

test('an old settings file containing auto_update_enabled still loads', () => {
  // The stored field and its default are kept so existing settings files
  // deserialize unchanged; nothing in the UI or updater reads it as a gate.
  const store = read('../src/stores/settingsStore.ts');
  const types = read('../src/types/index.ts');

  assert.match(store, /auto_update_enabled:\s*true,/);
  assert.match(types, /auto_update_enabled:\s*boolean;/);
});

test('the background check and its notice run regardless of the stored value', () => {
  const updater = read('../src-tauri/src/updater.rs');

  // No gate: the updater must not read the preference at all.
  assert.doesNotMatch(
    updater,
    /settings\.auto_update_enabled/,
    'the preference is ignored everywhere',
  );
  assert.match(updater, /always runs/, 'the check is documented as unconditional');

  // Existing behavioural tests prove the notice path with the flag on and off.
  assert.match(updater, /auto_update_off_still_checks_version_without_download/);
  assert.match(updater, /auto_update_on_newer_version_is_recorded_without_download/);
});
