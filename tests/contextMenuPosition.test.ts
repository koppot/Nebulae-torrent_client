import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('computeContextMenuPosition flips and clamps inside viewport (ASI-41)', async () => {
  const { computeContextMenuPosition } = await import('../src/lib/contextMenuPosition.ts');

  // Room below and right: stays at cursor
  assert.deepEqual(
    computeContextMenuPosition(100, 120, 200, 300, 1280, 720),
    { left: 100, top: 120 }
  );

  // Near bottom edge: flips upward above cursor
  assert.deepEqual(
    computeContextMenuPosition(100, 680, 200, 300, 1280, 720),
    { left: 100, top: 380 }
  );

  // Near right edge: flips left of cursor
  assert.deepEqual(
    computeContextMenuPosition(1200, 120, 200, 300, 1280, 720),
    { left: 1000, top: 120 }
  );

  // Tiny viewport: clamps to margin without negative coordinates
  assert.deepEqual(
    computeContextMenuPosition(50, 50, 400, 400, 300, 250),
    { left: 8, top: 8 }
  );
});

test('TorrentManagerView and SimpleMediaView use measured menu clamping instead of hardcoded offsets', () => {
  const mgr = readFileSync(
    new URL('../src/components/manager/TorrentManagerView.tsx', import.meta.url),
    'utf8'
  );
  const media = readFileSync(
    new URL('../src/components/media/SimpleMediaView.tsx', import.meta.url),
    'utf8'
  );
  assert.ok(!mgr.includes('style={{ top: contextMenu.y, left: contextMenu.x }}'));
  assert.ok(!media.includes('window.innerWidth - 190'));
  assert.ok(!media.includes('window.innerHeight - 210'));
  assert.match(mgr, /computeContextMenuPosition/);
  assert.match(media, /computeContextMenuPosition/);
});
