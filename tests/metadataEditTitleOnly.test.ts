// ASI-38 P1-6: Edit Metadata must allow saving a custom title alone, with no
// provider result selected. Regression test for the empty-title case where
// every provider search comes back empty and the only fix is a typed title.
// Static source assertions (same pattern as peerBlocking.test.ts) because the
// modal needs a running Tauri webview to execute.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const root = join(import.meta.dirname, '..');
const modal = readFileSync(
  join(root, 'src/components/modals/MetadataEditModal.tsx'),
  'utf8',
);
const mediaView = readFileSync(
  join(root, 'src/components/media/SimpleMediaView.tsx'),
  'utf8',
);

test('title-only save path exists in the Edit Metadata modal', () => {
  // The confirm handler must proceed when nothing is selected but a title is
  // typed, and route it through the custom (attribution-free) save.
  assert.match(
    modal,
    /const titleOnly = query\.trim\(\);/,
    'confirm handler must compute the trimmed typed title',
  );
  assert.match(
    modal,
    /if \(!selected && !titleOnly\) return;/,
    'confirm must still refuse when there is neither a selection nor a typed title',
  );
  assert.match(
    modal,
    /if \(!selected\) \{[\s\S]*?provider: 'custom',[\s\S]*?posterUrl: null,/,
    'title-only save must call save_media_metadata_and_poster with provider custom and no poster',
  );
});

test('save button stays enabled for a typed title alone and is disabled while the title is empty', () => {
  assert.match(
    modal,
    /disabled=\{isConfirming \|\| \(!selected && !query\.trim\(\)\)\}/,
    'save must be disabled while the title is empty, otherwise enabled even with no selection',
  );
  assert.match(
    modal,
    /'Save Title'/,
    'title-only save must be labelled Save Title',
  );
  assert.match(
    modal,
    /saving keeps the typed title without provider metadata/,
    'the hint must tell the user a typed title is saved without provider metadata',
  );
});

test('Reset to provider title action is preserved in SimpleMediaView', () => {
  assert.match(
    mediaView,
    /Reset to provider title/,
    'Reset to provider title must remain available',
  );
});
