import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const saved: any[] = [];
let failSave = false;
let storedSettings: any;
globalThis.window = {
  __TAURI_INTERNALS__: {
    invoke: async (cmd: string, args: any) => {
      if (cmd === 'save_user_settings') {
        if (failSave) throw new Error('boom');
        saved.push(args.settings);
        return undefined;
      }
      if (cmd === 'load_user_settings') return storedSettings;
      return undefined;
    },
  },
} as any;

import { useSettingsStore } from '../src/stores/settingsStore.ts';
import { useConnectivityStore } from '../src/stores/connectivityStore.ts';

const report = { listening_port: 41413, port_status: 'Closed' } as any;

test('Apply sends the chosen port to the backend and the store keeps it', async () => {
  await useSettingsStore.getState().saveSettings({ listening_port: 51413 });
  assert.equal(saved.at(-1).listening_port, 51413);
  assert.equal(useSettingsStore.getState().settings.listening_port, 51413);
});

test('a port change drops the cached doctor report about the old port', async () => {
  useConnectivityStore.setState({ report });
  await useSettingsStore.getState().saveSettings({ listening_port: 52222 });
  assert.equal(useConnectivityStore.getState().report, null);
});

test('saving another setting keeps the cached report', async () => {
  useConnectivityStore.setState({ report });
  await useSettingsStore.getState().saveSettings({ enable_upnp: false });
  assert.equal(useConnectivityStore.getState().report, report);
});

test('a failed save restores the old port and keeps the report', async () => {
  useConnectivityStore.setState({ report });
  failSave = true;
  await assert.rejects(useSettingsStore.getState().saveSettings({ listening_port: 53333 }));
  failSave = false;
  assert.equal(useSettingsStore.getState().settings.listening_port, 52222);
  assert.equal(useConnectivityStore.getState().report, report);
});

test('an unrelated save does not undo a port the backend changed (stale cached port)', async () => {
  await useSettingsStore.getState().saveSettings({ listening_port: 41413 });
  // The startup port test saved 41415 in the database; the UI still holds 41413.
  storedSettings = { listening_port: 41415 };
  useConnectivityStore.setState({ report });
  await useSettingsStore.getState().saveSettings({ enable_upnp: true });
  assert.equal(saved.at(-1).listening_port, 41415, 'the stored port is sent, not the stale one');
  assert.equal(useSettingsStore.getState().settings.listening_port, 41415);
  assert.equal(useConnectivityStore.getState().report, null, 'report about the old port dropped');
});

test('a save that sets the port uses the user value, not the stored one', async () => {
  storedSettings = { listening_port: 41415 };
  await useSettingsStore.getState().saveSettings({ listening_port: 52000 });
  assert.equal(saved.at(-1).listening_port, 52000);
});

test('refreshListeningPort picks up a changed port, ignores an unchanged or unreadable answer', async () => {
  storedSettings = { listening_port: 52000 };
  useConnectivityStore.setState({ report });
  await useSettingsStore.getState().refreshListeningPort();
  assert.equal(useConnectivityStore.getState().report, report, 'same port: nothing dropped');
  storedSettings = { listening_port: 44444 };
  await useSettingsStore.getState().refreshListeningPort();
  assert.equal(useSettingsStore.getState().settings.listening_port, 44444);
  storedSettings = undefined;
  await useSettingsStore.getState().refreshListeningPort();
  assert.equal(useSettingsStore.getState().settings.listening_port, 44444);
});

test('the status bar re-reads the stored port after each connectivity check', () => {
  const bar = readFileSync(new URL('../src/components/layout/StatusBar.tsx', import.meta.url), 'utf8');
  assert.match(bar, /if \(lastDoctorRun\) void refreshListeningPort\(\);/);
});

test('the status bar and the port window show the configured port, not a cached or default one', () => {
  const bar = readFileSync(new URL('../src/components/layout/StatusBar.tsx', import.meta.url), 'utf8');
  assert.match(bar, /const port = settings\.listening_port \|\| report\?\.listening_port \|\| 41413;/);
  const win = readFileSync(new URL('../src/components/modals/ConnectivityDoctorModal.tsx', import.meta.url), 'utf8');
  assert.match(win, /configuredPort \|\| \(report \? report\.listening_port/);
  assert.ok(!/report \? report\.listening_port : \(isRunningTest/.test(win));
});
