import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

// Mock Tauri invoke BEFORE importing the store
let createDelay = 0;
let createError: string | null = null;
let backendRunning = false;
const calls: string[] = [];
let releaseCreate: (() => void) | null = null;
globalThis.window = {
  __TAURI_INTERNALS__: {
    invoke: async (cmd: string) => {
      calls.push(cmd);
      if (cmd === 'create_torrent_file') {
        if (createDelay > 0) {
          await new Promise<void>((r) => {
            releaseCreate = r;
          });
        }
        if (createError) throw createError;
        return '/out/x.torrent';
      }
      if (cmd === 'cancel_create_torrent') {
        releaseCreate?.();
        createError = 'cancelled';
        return true;
      }
      if (cmd === 'get_create_torrent_status') return backendRunning;
      if (cmd === 'list_torrents') return [];
      return undefined;
    },
  },
} as any;

import { useTorrentStore } from '../src/stores/torrentStore.ts';
import {
  isCreateCancelled,
  validateCreateInput,
  MISSING_TRACKER_MESSAGE,
} from '../src/lib/createTorrentFlow.ts';

const params = {
  source_path: '/s',
  output_path: '',
  piece_size_kib: 1024,
  trackers: ['http://t/announce'],
  web_seeds: [],
  is_private: true,
  comment: '',
  start_seeding: false,
};

test('validation rejects a missing tracker before any job exists', () => {
  const r = validateCreateInput('/movie.mkv', '  \n \n');
  assert.equal(r.ok, false);
  assert.equal(r.ok === false && r.message, MISSING_TRACKER_MESSAGE);
  assert.equal(useTorrentStore.getState().createTorrentRunning, false);
});

test('validation passes with a tracker and returns the trimmed list', () => {
  const r = validateCreateInput('/movie.mkv', ' http://a/announce \n\nhttp://b/announce');
  assert.deepEqual(r.ok && r.trackers, ['http://a/announce', 'http://b/announce']);
});

test('running state follows the job: true while it runs, false after success', async () => {
  createDelay = 1;
  createError = null;
  const p = useTorrentStore.getState().createTorrent(params);
  assert.equal(useTorrentStore.getState().createTorrentRunning, true);
  releaseCreate?.();
  assert.equal(await p, '/out/x.torrent');
  assert.equal(useTorrentStore.getState().createTorrentRunning, false);
});

test('running state resets after a failure', async () => {
  createDelay = 0;
  createError = 'Source path does not exist';
  await assert.rejects(useTorrentStore.getState().createTorrent(params));
  assert.equal(useTorrentStore.getState().createTorrentRunning, false);
});

test('Cancel reaches the backend and the cancelled job resets the state', async () => {
  createDelay = 1;
  createError = null;
  calls.length = 0;
  const p = useTorrentStore.getState().createTorrent(params);
  assert.equal(useTorrentStore.getState().createTorrentRunning, true);
  assert.equal(await useTorrentStore.getState().cancelCreateTorrent(), true);
  await assert.rejects(p, (e) => isCreateCancelled(e));
  assert.ok(calls.includes('cancel_create_torrent'));
  assert.equal(useTorrentStore.getState().createTorrentRunning, false);
});

test('a reopened dialog takes the running state from the backend, not from stale UI', async () => {
  useTorrentStore.setState({ createTorrentRunning: true }); // stale "process still going"
  backendRunning = false;
  await useTorrentStore.getState().syncCreateTorrentRunning();
  assert.equal(useTorrentStore.getState().createTorrentRunning, false);
  backendRunning = true; // a real job still runs
  await useTorrentStore.getState().syncCreateTorrentRunning();
  assert.equal(useTorrentStore.getState().createTorrentRunning, true);
  backendRunning = false;
  await useTorrentStore.getState().syncCreateTorrentRunning();
});

test('cancelled errors are recognised with or without the Error prefix', () => {
  assert.equal(isCreateCancelled('cancelled'), true);
  assert.equal(isCreateCancelled(new Error('cancelled')), true);
  assert.equal(isCreateCancelled('Failed: cancelled by disk'), false);
});

test('dialog source: validation before the job, edits clear the message, reopen resets', () => {
  const src = readFileSync(new URL('../src/components/modals/CreateTorrentModal.tsx', import.meta.url), 'utf8');
  const submit = src.slice(src.indexOf('const handleSubmit'), src.indexOf('const handleCancel'));
  assert.ok(submit.indexOf('validateCreateInput') >= 0);
  assert.ok(submit.indexOf('validateCreateInput') < submit.indexOf('await createTorrent('));
  assert.ok(!/setIsSubmitting/.test(src), 'running state is not owned by the dialog');
  // trackers edit clears the stale error
  assert.match(src, /setTrackers\(e\.target\.value\);\s*setStatusMessage\(null\)/);
  // reopen clears the message and re-reads the backend state
  assert.match(src, /if \(!showCreateTorrent\) return;\s*setStatusMessage\(null\);\s*void syncCreateTorrentRunning\(\)/);
  // no second submit while the "created" message waits for the dialog to close
  assert.match(submit, /if \(isSubmitting \|\| statusMessage\?\.type === 'ok'\) return;/);
  assert.match(src, /disabled=\{isSubmitting \|\| statusMessage\?\.type === 'ok' \|\| !sourcePath\.trim\(\)\}/);
  // both Cancel and the X go through handleCancel
  assert.equal((src.match(/onClick=\{handleCancel\}/g) || []).length, 2);
});
