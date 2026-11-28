// D28: Nebulae declares an ISO document type in the macOS bundle config so
// Finder can open .iso disc images with Nebulae (the torrent and adc types
// were the only declared document types before). Windows already registers
// .iso/.img via the NSIS installer; folders are deliberately not registered.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const root = join(import.meta.dirname, '..');
const conf = JSON.parse(
  readFileSync(join(root, 'src-tauri/tauri.conf.json'), 'utf8'),
);
const plist = readFileSync(join(root, 'src-tauri/Info.plist'), 'utf8');

test('tauri.conf.json fileAssociations declares the iso document type', () => {
  const assoc = conf.bundle?.fileAssociations ?? [];
  const iso = assoc.filter((a) => a.ext?.includes('iso'));
  assert.equal(iso.length, 1, 'exactly one iso file association');
  assert.equal(iso[0].mimeType, 'application/x-iso9660-image');
  // Viewer rank Default: Finder may open ISOs with Nebulae without stealing
  // the role from a dedicated mounting tool.
  assert.equal(iso[0].role, 'Viewer');
  assert.equal(iso[0].rank, 'Default');
  // No folder registration: extensions only, never a folder claim.
  for (const a of assoc) {
    assert.ok(
      Array.isArray(a.ext) && a.ext.every((e: string) => !e.includes('/')),
      'file associations must not register folders',
    );
  }
});

test('the existing torrent and adc associations are preserved', () => {
  const exts = (conf.bundle?.fileAssociations ?? []).flatMap((a) => a.ext ?? []);
  assert.ok(exts.includes('torrent'));
  assert.ok(exts.includes('adc'));
});

test('Info.plist CFBundleDocumentTypes declares iso via the system UTI', () => {
  // public.iso-image is Apple's system UTI for ISO disc images, so no
  // UTExportedTypeDeclarations entry is needed for it.
  assert.match(
    plist,
    /<key>CFBundleTypeExtensions<\/key>\s*<array>\s*<string>iso<\/string>/,
    'iso must be a declared document type extension',
  );
  assert.match(plist, /<string>public\.iso-image<\/string>/);
  assert.match(plist, /<string>ISO Disc Image<\/string>/);
  // The pre-existing document types stay declared.
  assert.match(plist, /<string>org\.bittorrent\.torrent<\/string>/);
  assert.match(plist, /<string>org\.asiandvdclub\.adc<\/string>/);
  // iso is declared as a document type, not registered as a folder handler.
  assert.doesNotMatch(
    plist,
    /<key>CFBundleTypeOSTypes<\/key>\s*<array>\s*<string>fold/i,
    'folders must not be registered',
  );
});

test('the macOS iso support is documented', () => {
  const docs = readFileSync(join(root, 'docs/installation.md'), 'utf8');
  assert.match(docs, /public\.iso-image/, 'installation docs must mention the declared UTI');
  assert.match(
    docs,
    /folders cannot be associated/,
    'docs must state the folder-registration limit',
  );
});
