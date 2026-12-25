import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

test('TorrentManagerView uses Finder on macOS and Explorer elsewhere (ASI-47)', () => {
  const src = readFileSync(
    new URL('../src/components/manager/TorrentManagerView.tsx', import.meta.url),
    'utf8'
  );
  assert.ok(
    !src.includes('<span>Show in Finder</span>'),
    'TorrentManagerView must not hardcode "Show in Finder"'
  );
  assert.ok(
    !src.includes('Could not reveal in Finder:'),
    'TorrentManagerView must not hardcode "Could not reveal in Finder:"'
  );
  assert.match(src, /revealTargetLabel/);
  assert.match(src, /resolveTorrentDataDir/);
});

test('resolveTorrentDataDir joins Windows paths with backslashes and avoids mixed slashes', async () => {
  const { resolveTorrentDataDir, revealTargetLabel } = await import('../src/lib/revealPath.ts');
  assert.equal(revealTargetLabel(true), 'Finder');
  assert.equal(revealTargetLabel(false), 'Explorer');
  assert.equal(
    resolveTorrentDataDir({
      save_path: 'D:\\Torrents',
      files: [{ name: 'Outlanders/BDMV/index.bdmv' }],
    }),
    'D:\\Torrents\\Outlanders'
  );
  assert.equal(
    resolveTorrentDataDir({
      save_path: 'C:/Torrents/',
      files: [{ name: 'Cutie Honey/BDMV/index.bdmv' }],
    }),
    'C:\\Torrents\\Cutie Honey'
  );
  assert.equal(
    resolveTorrentDataDir({
      save_path: '/Users/dev/Downloads/',
      files: [{ name: 'Show/ep1.mkv' }],
    }),
    '/Users/dev/Downloads/Show'
  );
});
