// D24: Block action on live Peers tab rows. The button state machine lives in
// lib/peerBlocking.ts (peersTabBlockButton) so it is testable without a
// webview; component wiring is asserted with static source checks (same
// pattern as peerBlocking.test.ts and metadataEditTitleOnly.test.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { peersTabBlockButton } from '../src/lib/peerBlocking.ts';

const root = join(import.meta.dirname, '..');
const panel = readFileSync(
  join(root, 'src/components/manager/PeersTabPanel.tsx'),
  'utf8',
);
const managerView = readFileSync(
  join(root, 'src/components/manager/TorrentManagerView.tsx'),
  'utf8',
);

test('blockable peer with a capable engine: first click arms, second click blocks', () => {
  const armed = peersTabBlockButton('203.0.113.7', false, 'RepeatedDisconnect', true);
  const idle = peersTabBlockButton('203.0.113.7', false, 'RepeatedDisconnect', false);
  assert.deepEqual(idle, {
    kind: 'block',
    label: 'Block peer',
    disabled: false,
    title: 'Block this IP across all torrents',
  });
  assert.equal(armed.kind, 'block');
  assert.equal(armed.label, 'Confirm block');
  assert.equal(armed.disabled, false);
});

test('non-literal addresses can never be blocked', () => {
  for (const ip of ['', 'example.org', '0.0.0.0', '::']) {
    const action = peersTabBlockButton(ip, false, 'RepeatedDisconnect', false);
    assert.equal(action.kind, 'none');
    assert.equal(action.disabled, true);
  }
});

test('unsupported engine disables blocking; a blocked address shows state only', () => {
  const unsupported = peersTabBlockButton('203.0.113.7', false, 'Unsupported', false);
  assert.equal(unsupported.disabled, true);
  const unchecked = peersTabBlockButton('203.0.113.7', false, null, false);
  assert.equal(unchecked.disabled, true);
  const blocked = peersTabBlockButton('203.0.113.7', true, 'RepeatedDisconnect', false);
  assert.equal(blocked.kind, 'blocked');
  assert.equal(blocked.disabled, true);
  assert.match(blocked.title ?? '', /Peer History/);
});

test('the Peers tab wires the same persisted block list and block command', () => {
  // Panel uses the shared helper and the same global block command.
  assert.match(
    panel,
    /peersTabBlockButton, type PeerBlockCapability/,
    'panel must reuse the peerBlocking state machine',
  );
  assert.match(
    panel,
    /invoke<BlockedPeerIpEntry\[\]>\('list_blocked_peer_ips'\)/,
    'panel must read the persisted global block list',
  );
  assert.match(
    panel,
    /invoke\('block_peer_ip', \{ torrentId, ip, port, connected: true \}\)/,
    'panel must block through the same block_peer_ip command',
  );
  // Unblock stays in Peer History only.
  assert.doesNotMatch(
    panel,
    /unblock_peer_ip/,
    'the live Peers tab must not offer unblocking',
  );
  // Confirm step exists in the component.
  assert.match(panel, /blockConfirmIp !== ip/, 'first click must only arm the block');
  assert.match(panel, /disarmBlockConfirm, 5000/, 'armed confirm must expire');
});

test('the panel receives torrentId and the manager passes it', () => {
  assert.match(panel, /torrentId\?: string \| null;/);
  assert.match(
    managerView,
    /torrentId=\{selectedTorrent\?\.id \?\? null\}/,
    'TorrentManagerView must pass the selected torrent id to PeersTabPanel',
  );
});
