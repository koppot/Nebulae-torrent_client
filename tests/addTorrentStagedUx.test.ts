import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('getFilterHideNotice flags status filters that hide a newly added torrent (ASI-45)', async () => {
  const { getFilterHideNotice } = await import('../src/lib/addTorrentFilterNotice.ts');
  assert.equal(getFilterHideNotice('all', false, false), null);
  assert.equal(getFilterHideNotice('all', true, false), null);
  assert.equal(getFilterHideNotice('paused', false, false), null);
  assert.match(getFilterHideNotice('downloading', false, false) ?? '', /hidden/i);
  assert.match(getFilterHideNotice('seeding', true, false) ?? '', /hidden/i);
  assert.match(getFilterHideNotice('completed', true, false) ?? '', /hidden/i);
  assert.match(getFilterHideNotice('downloading', true, true) ?? '', /hidden/i);
  assert.match(getFilterHideNotice('paused', true, false) ?? '', /hidden/i);
});

test('AddTorrentModal exposes root folder name without expanding Inspect Content and offers verify before starting (ASI-46)', () => {
  const modal = readFileSync(
    new URL('../src/components/modals/AddTorrentModal.tsx', import.meta.url),
    'utf8'
  );
  // Root folder name input sits outside the showFilePreviewList conditional
  const previewIdx = modal.indexOf('showFilePreviewList && inspectPreview.files.length > 0 && stagingSupported');
  const rootLabelIdx = modal.indexOf('Root Folder Name');
  assert.ok(rootLabelIdx > 0, 'must render a visible Root Folder Name input');
  assert.ok(
    rootLabelIdx < previewIdx,
    'Root Folder Name input must render before/outside the collapsed Inspect Content tree'
  );
  assert.match(modal, /Verify existing files before starting/);
  assert.match(modal, /verify_before_start:/);
});
