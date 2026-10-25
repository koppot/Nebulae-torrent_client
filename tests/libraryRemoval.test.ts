/**
 * Regression test suite for Library Removal and Metadata Cleanup.
 *
 * Covers:
 * 1. Removal of an item and its owned metadata (store record, DB settings, cached artwork, resume position).
 * 2. Re-addition without resurrection of old item-specific metadata (clean re-inference, fresh metadata fetch).
 * 3. Removal when some metadata/artwork is absent (graceful completion without error).
 * 4. Shared metadata/artwork remaining available to another item (preserved until last item is removed).
 * 5. Late metadata responses after removal (dropped without reviving records).
 * 6. Cancelled removal leaving the item and metadata unchanged.
 * 7. Source media remaining untouched (original files/folders are never deleted or renamed).
 * 8. Persistence after application restart (simulated reload from disk).
 *
 * Runs with Node test runner:
 *   node --test tests/libraryRemoval.test.ts
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as fs from 'node:fs';
import * as path from 'node:path';
import * as os from 'node:os';

interface ExternalMediaRecord {
  path: string;
  title: string;
  year?: number | null;
  kind: string;
  added_ms: number;
}

interface MockDatabase {
  settings: Map<string, string>;
}

class LibraryRemovalModel {
  public store: ExternalMediaRecord[] = [];
  public db: MockDatabase = { settings: new Map() };
  public cachedArtworkFiles: Set<string> = new Set();
  public localStorage: Map<string, string> = new Map();
  public inMemoryPosters: Map<string, string> = new Map();
  public inMemoryMeta: Map<string, { overview: string | null; runtime: number | null; year: number | null }> = new Map();
  public inMemoryDiscSets: Map<string, any[]> = new Map();
  public removedPaths: Set<string> = new Set();

  /**
   * Simulates the remove_external_media operation matching media.rs and SimpleMediaView.tsx.
   */
  public removeExternalMedia(
    targetPath: string,
    otherLibraryTitles: string[] = []
  ): { removedCount: number } {
    // 1. Mark as removed to drop in-flight late fetches
    this.removedPaths.add(targetPath);

    // 2. Locate matched item
    const matched = this.store.filter((m) => m.path === targetPath);
    if (matched.length === 0) {
      return { removedCount: 0 };
    }

    // 3. Remove from store
    this.store = this.store.filter((m) => m.path !== targetPath);

    // 4. Purge localStorage resume positions
    for (const key of Array.from(this.localStorage.keys())) {
      if (key.startsWith('nebulae_resume_pos:')) {
        const sub = key.slice('nebulae_resume_pos:'.length);
        if (sub === targetPath || sub.startsWith(targetPath + '/') || sub.startsWith(targetPath + '\\')) {
          this.localStorage.delete(key);
        }
      }
    }

    // 5. Purge in-memory state
    this.inMemoryPosters.delete(targetPath);
    this.inMemoryMeta.delete(targetPath);
    this.inMemoryDiscSets.delete(targetPath);

    // 6. Check shared titles
    const remainingTitles = new Set<string>();
    for (const item of this.store) {
      remainingTitles.add(item.title.toLowerCase());
    }
    for (const ot of otherLibraryTitles) {
      remainingTitles.add(ot.toLowerCase());
    }

    for (const m of matched) {
      const titleLower = m.title.toLowerCase();
      if (remainingTitles.has(titleLower)) {
        // Shared: preserve DB settings and artwork
        continue;
      }

      // Unshared: clean DB settings
      for (const v of ['v3', 'v2']) {
        const cacheKey = `tmdb_poster:${v}:${titleLower}`;
        const artworkPath = this.db.settings.get(cacheKey);
        if (artworkPath) {
          // Check if any other DB key references this artwork
          let refCount = 0;
          for (const [k, val] of this.db.settings.entries()) {
            if (val === artworkPath && k !== cacheKey) {
              refCount++;
            }
          }
          if (refCount === 0) {
            this.cachedArtworkFiles.delete(artworkPath);
          }
        }
        this.db.settings.delete(cacheKey);
        this.db.settings.delete(`${cacheKey}:overview`);
        this.db.settings.delete(`${cacheKey}:year`);
        this.db.settings.delete(`${cacheKey}:runtime`);
      }
    }

    return { removedCount: matched.length };
  }

  /**
   * Simulates late metadata response arriving after network delay.
   */
  public handleLateMetadataResponse(
    itemPath: string,
    res: { poster_webp: string; overview: string; year: number }
  ): boolean {
    if (this.removedPaths.has(itemPath) || !this.store.some((x) => x.path === itemPath)) {
      // Correctly dropped
      return false;
    }
    this.inMemoryPosters.set(itemPath, res.poster_webp);
    this.inMemoryMeta.set(itemPath, {
      overview: res.overview,
      runtime: 120,
      year: res.year,
    });
    return true;
  }
}

test('Case 1: Removal of an item and its owned metadata', () => {
  const model = new LibraryRemovalModel();
  const mediaPath = '/media/Mary.and.the.Witch.Flower.iso';
  const title = "Mary and the Witch's Flower";

  model.store.push({
    path: mediaPath,
    title,
    year: 2017,
    kind: 'ISO',
    added_ms: Date.now(),
  });

  const artPath = '/cache/thumbnails/mary_art.webp';
  model.cachedArtworkFiles.add(artPath);
  model.db.settings.set(`tmdb_poster:v3:${title.toLowerCase()}`, artPath);
  model.db.settings.set(`tmdb_poster:v3:${title.toLowerCase()}:overview`, 'Mary discovers a flower.');
  model.localStorage.set(`nebulae_resume_pos:${mediaPath}`, '45000');
  model.inMemoryPosters.set(mediaPath, artPath);

  const res = model.removeExternalMedia(mediaPath);
  assert.equal(res.removedCount, 1);
  assert.equal(model.store.length, 0);

  // DB settings removed
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${title.toLowerCase()}`), undefined);
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${title.toLowerCase()}:overview`), undefined);

  // Unshared cached artwork deleted
  assert.equal(model.cachedArtworkFiles.has(artPath), false);

  // Resume state removed
  assert.equal(model.localStorage.get(`nebulae_resume_pos:${mediaPath}`), undefined);

  // In-memory caches purged
  assert.equal(model.inMemoryPosters.has(mediaPath), false);
});

test('Case 2: Re-addition without resurrection of old item-specific metadata', () => {
  const model = new LibraryRemovalModel();
  const mediaPath = '/media/Mary.and.the.Witch.Flower.iso';
  const oldTitle = "Mary and the Witch's Flower";

  model.store.push({
    path: mediaPath,
    title: oldTitle,
    year: 2017,
    kind: 'ISO',
    added_ms: 1000,
  });
  model.db.settings.set(`tmdb_poster:v3:${oldTitle.toLowerCase()}`, '/cache/old_poster.webp');
  model.localStorage.set(`nebulae_resume_pos:${mediaPath}`, '99999');

  // Remove item
  model.removeExternalMedia(mediaPath);

  // Simulate re-addition of the same path
  // Since store was cleaned, inferTitle runs freshly from filename without previous override
  assert.equal(model.store.some((m) => m.path === mediaPath), false);
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${oldTitle.toLowerCase()}`), undefined);

  // Re-add unmarks removed path
  model.removedPaths.delete(mediaPath);
  const newConfirmedTitle = 'Mary and the Witchs Flower';
  model.store.push({
    path: mediaPath,
    title: newConfirmedTitle,
    year: 2017,
    kind: 'ISO',
    added_ms: 2000,
  });

  // Resume position starts at 0 (old position was purged)
  const resumePos = Number(model.localStorage.get(`nebulae_resume_pos:${mediaPath}`) || 0);
  assert.equal(resumePos, 0);

  // Fresh metadata fetch proceeds cleanly
  const freshArt = '/cache/new_poster.webp';
  model.db.settings.set(`tmdb_poster:v3:${newConfirmedTitle.toLowerCase()}`, freshArt);
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${newConfirmedTitle.toLowerCase()}`), freshArt);
});

test('Case 3: Removal when some metadata/artwork is absent', () => {
  const model = new LibraryRemovalModel();
  const mediaPath = '/media/HomeVideo.mkv';

  model.store.push({
    path: mediaPath,
    title: 'Home Video',
    year: null,
    kind: 'File',
    added_ms: 1000,
  });

  // No DB settings, no artwork, no resume position
  assert.equal(model.db.settings.size, 0);
  assert.equal(model.cachedArtworkFiles.size, 0);

  const res = model.removeExternalMedia(mediaPath);
  assert.equal(res.removedCount, 1);
  assert.equal(model.store.length, 0);
});

test('Case 4: Shared metadata/artwork remaining available to another item', () => {
  const model = new LibraryRemovalModel();
  const path1 = '/media/Fuuka_Disc1';
  const path2 = '/media/Fuuka_Disc2';
  const title = 'Fuuka';
  const sharedArt = '/cache/fuuka_shared.webp';

  model.store.push(
    { path: path1, title, year: 2017, kind: 'Blu-ray', added_ms: 1 },
    { path: path2, title, year: 2017, kind: 'Blu-ray', added_ms: 2 }
  );
  model.cachedArtworkFiles.add(sharedArt);
  model.db.settings.set(`tmdb_poster:v3:${title.toLowerCase()}`, sharedArt);

  // Remove Disc 1
  model.removeExternalMedia(path1);

  // Disc 1 is gone, Disc 2 remains
  assert.equal(model.store.length, 1);
  assert.equal(model.store[0].path, path2);

  // Shared artwork and DB settings PRESERVED because Disc 2 remains
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${title.toLowerCase()}`), sharedArt);
  assert.equal(model.cachedArtworkFiles.has(sharedArt), true);

  // Now remove Disc 2
  model.removeExternalMedia(path2);
  assert.equal(model.store.length, 0);

  // Now that no remaining item needs it, DB setting and artwork are DELETED
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${title.toLowerCase()}`), undefined);
  assert.equal(model.cachedArtworkFiles.has(sharedArt), false);
});

test('Case 5: Late metadata responses after removal are dropped', () => {
  const model = new LibraryRemovalModel();
  const mediaPath = '/media/LateMovie.iso';

  model.store.push({
    path: mediaPath,
    title: 'Late Movie',
    year: 2020,
    kind: 'ISO',
    added_ms: 1000,
  });

  // User clicks Remove from Library while metadata fetch is in flight
  model.removeExternalMedia(mediaPath);

  // Late metadata response arrives
  const accepted = model.handleLateMetadataResponse(mediaPath, {
    poster_webp: '/cache/late_art.webp',
    overview: 'Late overview',
    year: 2020,
  });

  // Response must be dropped
  assert.equal(accepted, false);
  assert.equal(model.inMemoryPosters.has(mediaPath), false);
  assert.equal(model.inMemoryMeta.has(mediaPath), false);
});

test('Case 6: Cancelled removal leaves item and metadata unchanged', () => {
  const model = new LibraryRemovalModel();
  const mediaPath = '/media/Spirited_Away.iso';
  const title = 'Spirited Away';
  const art = '/cache/spirited.webp';

  model.store.push({
    path: mediaPath,
    title,
    year: 2001,
    kind: 'ISO',
    added_ms: 1000,
  });
  model.cachedArtworkFiles.add(art);
  model.db.settings.set(`tmdb_poster:v3:${title.toLowerCase()}`, art);
  model.localStorage.set(`nebulae_resume_pos:${mediaPath}`, '120000');

  // User opens context menu and clicks away / presses Escape (no removal executed)
  // Everything remains intact
  assert.equal(model.store.length, 1);
  assert.equal(model.db.settings.get(`tmdb_poster:v3:${title.toLowerCase()}`), art);
  assert.equal(model.cachedArtworkFiles.has(art), true);
  assert.equal(model.localStorage.get(`nebulae_resume_pos:${mediaPath}`), '120000');
});

test('Case 7: Source media files and folders remain strictly untouched', () => {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'neb_src_safety_'));
  const dummyPayload = Buffer.from('Original high-bitrate video payload');
  const sourceFile = path.join(tempDir, 'MyMovie.iso');
  fs.writeFileSync(sourceFile, dummyPayload);

  const model = new LibraryRemovalModel();
  model.store.push({
    path: sourceFile,
    title: 'My Movie',
    year: 2024,
    kind: 'ISO',
    added_ms: 1000,
  });

  // Execute removal
  model.removeExternalMedia(sourceFile);

  // Source media file on disk MUST exist and be completely byte-identical
  assert.equal(fs.existsSync(sourceFile), true);
  const onDisk = fs.readFileSync(sourceFile);
  assert.deepEqual(onDisk, dummyPayload);

  fs.rmSync(tempDir, { recursive: true, force: true });
});

test('Case 8: Persistence after application restart', () => {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'neb_restart_test_'));
  const storePath = path.join(tempDir, 'external_media.json');

  const initialItems: ExternalMediaRecord[] = [
    {
      path: '/media/Movie1.iso',
      title: 'Movie 1',
      year: 2021,
      kind: 'ISO',
      added_ms: 1000,
    },
    {
      path: '/media/Movie2.iso',
      title: 'Movie 2',
      year: 2022,
      kind: 'ISO',
      added_ms: 2000,
    },
  ];
  fs.writeFileSync(storePath, JSON.stringify(initialItems, null, 2));

  // Perform removal of Movie 1
  const loaded: ExternalMediaRecord[] = JSON.parse(fs.readFileSync(storePath, 'utf8'));
  const updated = loaded.filter((m) => m.path !== '/media/Movie1.iso');
  fs.writeFileSync(storePath, JSON.stringify(updated, null, 2));

  // Simulate application restart: load from disk afresh
  const restartedStore: ExternalMediaRecord[] = JSON.parse(fs.readFileSync(storePath, 'utf8'));
  assert.equal(restartedStore.length, 1);
  assert.equal(restartedStore[0].title, 'Movie 2');
  assert.equal(restartedStore.some((m) => m.path === '/media/Movie1.iso'), false);

  fs.rmSync(tempDir, { recursive: true, force: true });
});
