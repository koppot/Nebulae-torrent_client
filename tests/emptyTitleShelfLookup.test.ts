import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

// ASI-38 regression: the log of NBR-EDYG3EKE shows "[frontend] tmdb: no match
// for " with an empty trailing name, i.e. the media shelf effect called
// fetch_tmdb_release with an empty title for a torrent whose resolved name was
// empty. The shelf query must fall back from clean_title to the torrent name
// and be skipped entirely when both are empty, so no empty search reaches
// TMDB (or MAL, which answers an empty q with 400 Bad Request).
const read = (path: string) =>
  readFileSync(new URL(path, import.meta.url), 'utf8');

test('media shelf TMDB lookup never receives an empty title', () => {
  const view = read('../src/components/media/SimpleMediaView.tsx');

  // The external-media path already has the fallback (must keep it).
  assert.match(
    view,
    /title: parsed\.clean_title \|\| m\.title/,
    'external-media fallback regression',
  );

  // The shelf effect (fetch per readyToWatch/activeDownloads torrent) must
  // carry the clean_title -> torrent-name fallback...
  const shelfEffect = view.slice(
    view.indexOf('TMDB fallback art + synopsis'),
    view.indexOf('Local file paths must go through'),
  );
  assert.match(shelfEffect, /fetch_tmdb_release/);
  assert.match(
    shelfEffect,
    /parsed\.clean_title\?\.trim\(\) \|\| \(t\.name \?\? ''\)\.trim\(\)/,
    'shelf query must fall back to the torrent name',
  );
  // ...and skip the lookup entirely when the query would be empty.
  assert.match(
    shelfEffect,
    /if \(!query\) return null;/,
    'an empty shelf query must be skipped, not sent',
  );
});
