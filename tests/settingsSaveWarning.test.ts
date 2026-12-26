import test from 'node:test';
import assert from 'node:assert/strict';

let mockWarning: string | null | undefined = null;
globalThis.window = {
  __TAURI_INTERNALS__: {
    invoke: async (cmd: string) => {
      if (cmd === 'save_user_settings') return mockWarning;
      if (cmd === 'load_user_settings') return undefined;
      return undefined;
    },
  },
} as any;

import { useSettingsStore } from '../src/stores/settingsStore.ts';
import {
  classifySettingsStatusMessage,
  settingsStatusClassName,
} from '../src/lib/settingsStatusTone.ts';

test('saveSettings surfaces live-apply warning without rolling back persisted settings', async () => {
  mockWarning = 'Settings saved, but the running engine rejected some changes: incomplete-dir';
  const warning = await useSettingsStore.getState().saveSettings({ listening_port: 51414 });
  assert.equal(warning, mockWarning);
  assert.equal(
    useSettingsStore.getState().settings.listening_port,
    51414,
    'persisted port must not roll back on a live-apply warning'
  );

  mockWarning = null;
  const clean = await useSettingsStore.getState().saveSettings({ listening_port: 51415 });
  assert.equal(clean, null);
});

test('SettingsModal warning status renders amber instead of green (ASI-40)', () => {
  const warnMsg =
    "Settings saved, but the running engine rejected some changes: incomplete-dir ignored because path is not absolute: 'rel\\incomplete'";
  assert.equal(classifySettingsStatusMessage(warnMsg), 'warning');
  assert.match(settingsStatusClassName(warnMsg), /text-amber-400/);

  assert.equal(classifySettingsStatusMessage('Error saving preferences: boom'), 'error');
  assert.match(settingsStatusClassName('Error saving preferences: boom'), /text-\[#e50914\]/);

  assert.equal(classifySettingsStatusMessage('Preferences applied successfully'), 'success');
  assert.match(settingsStatusClassName('Preferences applied successfully'), /text-emerald-400/);
});
