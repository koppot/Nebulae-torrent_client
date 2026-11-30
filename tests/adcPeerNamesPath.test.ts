/**
 * ADC peer-name path, frontend half: IPC result -> lookup -> cache -> the
 * "ip:port" map PeersTabPanel reads for each row.
 *
 * The fixture is SYNTHETIC (see tests/fixtures/README.md). The Rust test
 * synthetic_adc_response_names_reach_the_ipc_payload_the_peers_view_reads
 * asserts the backend produces exactly this JSON.
 *
 * Run with:
 *   node --experimental-strip-types --test tests/adcPeerNamesPath.test.ts
 */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { describe, test, beforeEach } from 'node:test';
import { lookupSwarmMembers } from '../src/utils/adcSwarmMembersIpc.ts';
import {
  clearAllSwarmCache,
  getResolvedSwarm,
  storeSwarmResults,
} from '../src/utils/swarmMembersCache.ts';

const INFO_HASH = '340313449696d11fbfec8982c5055f90459c3ece';
const REVISION = 3;

const fixture = JSON.parse(
  readFileSync(new URL('./fixtures/adc-swarm-members-ipc-result.json', import.meta.url), 'utf8'),
);
// The fixture's match time is fixed so the Rust test can compare byte-for-byte;
// the cache treats anything older than 30 minutes as stale, so use "now" here.
const ipcResult = {
  ...fixture,
  matches: fixture.matches.map((m: Record<string, unknown>) => ({
    ...m,
    matched_at_epoch_ms: Date.now(),
  })),
};

// Peers exactly as PeersTabPanel builds them from PeerTelemetry (ip, port).
const peers = [
  { ip: '203.0.113.17', port: 51413 },
  { ip: '198.51.100.9', port: 6881 },
  { ip: '2001:db8::5', port: 51414 },
  { ip: '192.0.2.200', port: 6881 }, // not an ADC member
];

describe('ADC peer names reach the map the Peers table reads', () => {
  beforeEach(() => clearAllSwarmCache());

  test('IPC result -> lookup -> cache -> per-row "ip:port" lookup yields usernames', async () => {
    const calls: unknown[] = [];
    const lookup = await lookupSwarmMembers(INFO_HASH, peers, async (command, args) => {
      calls.push({ command, args });
      return ipcResult;
    });
    assert.equal(lookup.kind, 'result');
    if (lookup.kind !== 'result') return;

    storeSwarmResults(INFO_HASH, REVISION, peers, lookup.result);
    const { cachedMap, unresolvedPeers } = getResolvedSwarm(INFO_HASH, REVISION, peers);

    // PeersTabPanel: adcMap.get(`${p.ip}:${p.port}`) -> member.username
    const name = (ip: string, port: number) => cachedMap.get(`${ip}:${port}`)?.username;
    assert.equal(name('203.0.113.17', 51413), 'synthetic-member-one');
    assert.equal(name('198.51.100.9', 6881), 'synthetic-member-two');
    assert.equal(name('2001:db8::5', 51414), 'synthetic-member-three');
    assert.equal(name('192.0.2.200', 6881), undefined);

    // Profile links are normalised to /profile/<id> and are valid.
    assert.equal(
      cachedMap.get('203.0.113.17:51413')?.profile_url,
      'https://asiandvdclub.org/profile/7',
    );
    assert.equal(
      cachedMap.get('2001:db8::5:51414')?.profile_url,
      'https://asiandvdclub.org/profile/99',
    );
    // The non-member is negative-cached, not re-queried.
    assert.deepEqual(unresolvedPeers, []);
  });

  test('a peer reported as IPv4-mapped IPv6 still resolves to the member name', async () => {
    storeSwarmResults(INFO_HASH, REVISION, peers, ipcResult);
    const mapped = [{ ip: '::ffff:198.51.100.9', port: 6881 }];
    const { cachedMap } = getResolvedSwarm(INFO_HASH, REVISION, mapped);
    assert.equal(cachedMap.get('::ffff:198.51.100.9:6881')?.username, 'synthetic-member-two');
  });

  test('credential-state results carry no names and the UI sees none', async () => {
    const denied = { status: 'credential_access_denied', supported: false, matches: [], error: 'credential_access_denied', from_cache_only: false };
    storeSwarmResults(INFO_HASH, REVISION, peers, denied);
    const { cachedMap } = getResolvedSwarm(INFO_HASH, REVISION, peers);
    assert.equal(cachedMap.size, 0);
  });

  test('PeersTabPanel still reads the username through the ip:port key', () => {
    const src = readFileSync(
      new URL('../src/components/manager/PeersTabPanel.tsx', import.meta.url),
      'utf8',
    );
    assert.match(src, /const adcKey = `\$\{p\.ip\}:\$\{p\.port\}`;/);
    assert.match(src, /const member = adcMap\.get\(adcKey\);/);
    assert.match(src, /\{member\.username\}/);
    assert.match(src, /lookupSwarmMembers\(infoHash, batchToFetch/);
  });
});
