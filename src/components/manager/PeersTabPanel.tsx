import React, { useState, useEffect, useMemo, useRef, useCallback } from 'react';
import { createPortal } from 'react-dom';
import { invoke } from '@tauri-apps/api/core';
import { Settings, ChevronDown, ChevronUp, ChevronsUpDown, Loader2, AlertCircle, RotateCw, Ban } from 'lucide-react';
import { open } from '@tauri-apps/plugin-shell';
import {
  PeerTelemetry, PeeringSettings, PeeringMode, LocalityTier,
  SwarmMember, TorrentTrackerItem,
} from '../../types';
import { formatSpeed } from '../../lib/formatters';
import {
  clearSwarmRetryState,
  getResolvedSwarm,
  storeSwarmResults,
  getCooldownRemaining,
  markSwarmLookupFailed,
  registerCooldownListener,
} from '../../utils/swarmMembersCache';
import {
  getAdcSwarmNotice,
  isAdcTracker,
  isValidAdcProfileUrl,
  lookupSwarmMembers,
  normalizeProfileUrl,
} from '../../utils/adcSwarmMembersIpc';
import { useTrackerStore } from '../../stores/trackerStore';
import { useUiStore } from '../../stores/uiStore';
import { compareCountryNames, getCountryName } from '../../utils/countryNames';
import { peersTabBlockButton, type PeerBlockCapability } from '../../lib/peerBlocking';

interface BlockedPeerIpEntry {
  ip: string;
  blocked_at_epoch_ms: number;
}

// ── Locality chip ────────────────────────────────────────────────────────────

const LOCALITY_COLORS: Record<LocalityTier, string> = {
  Lan: 'bg-emerald-500/20 text-emerald-400 border-emerald-500/30',
  Asn: 'bg-cyan-500/20 text-cyan-400 border-cyan-500/30',
  Region: 'bg-blue-500/20 text-blue-400 border-blue-500/30',
  Country: 'bg-violet-500/20 text-violet-400 border-violet-500/30',
  Global: 'bg-[#1f1f1f] text-[#a3a3a3] border-[#333333]',
};

const LocalityChip: React.FC<{ tier: LocalityTier }> = ({ tier }) => (
  <span
    className={`inline-flex items-center px-1.5 py-0.5 rounded text-[9px] font-mono font-semibold border flex-shrink-0 ${LOCALITY_COLORS[tier]}`}
  >
    {tier.toUpperCase()}
  </span>
);

// ── Quality bar ──────────────────────────────────────────────────────────────

const QualityBar: React.FC<{ score: number }> = ({ score }) => {
  const pct = Math.round(Math.min(1, Math.max(0, score)) * 100);
  const color =
    pct >= 70 ? '#10b981' : pct >= 40 ? '#f59e0b' : '#e50914';
  return (
    <div className="flex items-center gap-1.5 min-w-[72px]">
      <div className="flex-1 h-1.5 rounded-full bg-[#333333] overflow-hidden">
        <div
          className="h-full rounded-full transition-[width] duration-500"
          style={{ width: `${pct}%`, backgroundColor: color }}
        />
      </div>
      <span className="text-[10px] font-mono text-[#a3a3a3] w-7 text-right">{pct}%</span>
    </div>
  );
};

// ── Protocol flags ───────────────────────────────────────────────────────────

const Flag: React.FC<{ label: string; active: boolean }> = ({ label, active }) => (
  <span
    className={`text-[9px] font-mono px-1 py-0.5 rounded border select-none ${
      active
        ? 'bg-[#1a2e1a] text-emerald-400 border-emerald-700/40'
        : 'text-[#444] border-[#2a2a2a] bg-[#141414]'
    }`}
  >
    {label}
  </span>
);

// ── Sort ─────────────────────────────────────────────────────────────────────

type SortKey =
  | 'client_name'
  | 'ip'
  | 'locality_tier'
  | 'country_code'
  | 'rtt_ms'
  | 'sustained_dl_bps'
  | 'sustained_ul_bps'
  | 'stability_score';

const LOCALITY_ORDER: Record<LocalityTier, number> = {
  Lan: 0,
  Asn: 1,
  Region: 2,
  Country: 3,
  Global: 4,
};

function sortPeers(peers: PeerTelemetry[], key: SortKey, asc: boolean): PeerTelemetry[] {
  return [...peers].sort((a, b) => {
    let cmp = 0;
    switch (key) {
      case 'client_name':
        cmp = a.client_name.localeCompare(b.client_name);
        break;
      case 'ip':
        cmp = a.ip.localeCompare(b.ip);
        break;
      case 'locality_tier':
        cmp = LOCALITY_ORDER[a.locality_tier] - LOCALITY_ORDER[b.locality_tier];
        break;
      case 'country_code':
        cmp = compareCountryNames(a.country_code, b.country_code);
        break;
      case 'rtt_ms':
        cmp = a.rtt_ms - b.rtt_ms;
        break;
      case 'sustained_dl_bps':
        cmp = a.sustained_dl_bps - b.sustained_dl_bps;
        break;
      case 'sustained_ul_bps':
        cmp = a.sustained_ul_bps - b.sustained_ul_bps;
        break;
      case 'stability_score':
        cmp = a.stability_score - b.stability_score;
        break;
    }
    return asc ? cmp : -cmp;
  });
}

// ── Column header ────────────────────────────────────────────────────────────

const ColHeader: React.FC<{
  label: string;
  sortKey: SortKey;
  current: SortKey;
  asc: boolean;
  onSort: (k: SortKey) => void;
}> = ({ label, sortKey, current, asc, onSort }) => {
  const active = current === sortKey;
  const Icon = active ? (asc ? ChevronUp : ChevronDown) : ChevronsUpDown;
  return (
    <th
      className="py-1.5 px-2 cursor-pointer select-none whitespace-nowrap"
      onClick={() => onSort(sortKey)}
    >
      <span className="flex items-center gap-1 text-[10px] uppercase font-mono text-[#a3a3a3] hover:text-white transition">
        {label}
        <Icon className={`w-3 h-3 flex-shrink-0 ${active ? 'text-[#e50914]' : 'opacity-40'}`} />
      </span>
    </th>
  );
};

// ── Peering Settings panel ───────────────────────────────────────────────────

const MODES: { value: PeeringMode; label: string; desc: string }[] = [
  { value: 'Balanced', label: 'Balanced', desc: 'Equal weight on speed, locality, and stability' },
  { value: 'SpeedFirst', label: 'Speed First', desc: 'Prioritise highest-throughput peers' },
  { value: 'LatencyFirst', label: 'Latency First', desc: 'Prefer low-RTT, geographically close peers' },
  { value: 'LocalFirst', label: 'Local First', desc: 'Strongly prefer LAN / same-ASN peers' },
  { value: 'PrivacyFirst', label: 'Privacy First', desc: 'Disable RTT probing, avoid geo-tagging' },
];

const PeeringSettingsPanel: React.FC<{
  settings: PeeringSettings;
  onSave: (s: PeeringSettings) => Promise<void>;
}> = ({ settings, onSave }) => {
  const [draft, setDraft] = useState<PeeringSettings>({ ...settings });
  const [saving, setSaving] = useState(false);
  const [saved, setSaved] = useState(false);

  // Sync if parent settings change (e.g. fresh fetch)
  useEffect(() => {
    setDraft({ ...settings });
  }, [settings]);

  const isDirty = JSON.stringify(draft) !== JSON.stringify(settings);

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSave(draft);
      setSaved(true);
      setTimeout(() => setSaved(false), 1800);
    } finally {
      setSaving(false);
    }
  };

  const set = <K extends keyof PeeringSettings>(k: K, v: PeeringSettings[K]) =>
    setDraft((prev) => ({ ...prev, [k]: v }));

  return (
    <div className="space-y-3">
      {/* Mode */}
      <div>
        <span className="text-[10px] uppercase text-[#a3a3a3] block font-mono mb-1">Peering Mode</span>
        <div className="flex flex-wrap gap-1.5">
          {MODES.map(({ value, label, desc }) => (
            <button
              key={value}
              type="button"
              title={desc}
              onClick={() => set('mode', value)}
              className={`px-2.5 py-1 rounded text-[11px] font-medium border transition ${
                draft.mode === value
                  ? 'bg-[#e50914] text-white border-[#e50914]'
                  : 'bg-[#1a1a1a] text-[#a3a3a3] border-[#333333] hover:text-white hover:border-[#555]'
              }`}
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      {/* Limits row */}
      <div className="grid grid-cols-2 gap-3">
        <div>
          <label className="text-[10px] uppercase text-[#a3a3a3] block font-mono mb-1">
            Max peers / torrent
          </label>
          <input
            type="number"
            min={1}
            max={500}
            value={draft.max_peers_per_torrent}
            onChange={(e) => set('max_peers_per_torrent', Math.max(1, parseInt(e.target.value) || 1))}
            className="w-full px-2.5 py-1 rounded bg-[#141414] border border-[#333333] text-white font-mono text-xs focus:outline-none focus:border-[#e50914]"
          />
        </div>
        <div>
          <label className="text-[10px] uppercase text-[#a3a3a3] block font-mono mb-1">
            Max global peers
          </label>
          <input
            type="number"
            min={1}
            max={5000}
            value={draft.max_global_peers}
            onChange={(e) => set('max_global_peers', Math.max(1, parseInt(e.target.value) || 1))}
            className="w-full px-2.5 py-1 rounded bg-[#141414] border border-[#333333] text-white font-mono text-xs focus:outline-none focus:border-[#e50914]"
          />
        </div>
      </div>

      {/* Toggles row */}
      <div className="flex flex-wrap gap-x-5 gap-y-2">
        {(
          [
            { key: 'locality_enabled', label: 'Locality scoring' },
            { key: 'prefer_utp', label: 'Prefer µTP' },
            { key: 'require_encryption', label: 'Require encryption' },
            { key: 'probe_rtt_enabled', label: 'RTT probing' },
          ] as { key: keyof PeeringSettings & string; label: string }[]
        ).map(({ key, label }) => {
          const val = draft[key as keyof PeeringSettings] as boolean;
          return (
            <label key={key} className="flex items-center gap-2 cursor-pointer select-none">
              <button
                type="button"
                role="switch"
                aria-checked={val}
                onClick={() => set(key as keyof PeeringSettings, !val as PeeringSettings[typeof key])}
                className={`relative w-8 h-4 rounded-full border transition ${
                  val
                    ? 'bg-[#e50914] border-[#e50914]'
                    : 'bg-[#1a1a1a] border-[#333333]'
                }`}
              >
                <span
                  className={`absolute top-0.5 w-3 h-3 rounded-full bg-white transition-[left] duration-200 ${
                    val ? 'left-4' : 'left-0.5'
                  }`}
                />
              </button>
              <span className="text-[11px] text-[#a3a3a3] font-sans">{label}</span>
            </label>
          );
        })}
      </div>

      {/* RTT probe notice */}
      {draft.probe_rtt_enabled && (
        <p className="text-[10px] text-amber-400/80 font-sans">
          RTT probes make bounded outbound TCP connects to connected peers: at most 5 at once, once per peer per minute, with a 2-second timeout. Local peers are skipped, and probing pauses whenever an app-configured peer proxy, VPN mode, or kill switch cannot be honored. Turn this off to opt out.
        </p>
      )}

      {/* Save */}
      <div className="flex items-center gap-3">
        <button
          type="button"
          disabled={!isDirty || saving}
          onClick={handleSave}
          className={`px-4 py-1.5 rounded text-xs font-semibold transition ${
            isDirty && !saving
              ? 'bg-[#e50914] hover:bg-[#f40612] text-white'
              : 'bg-[#1f1f1f] text-[#555] cursor-not-allowed border border-[#2a2a2a]'
          }`}
        >
          {saving ? 'Saving…' : saved ? 'Saved ✓' : 'Save Settings'}
        </button>
        {isDirty && !saving && (
          <button
            type="button"
            onClick={() => setDraft({ ...settings })}
            className="text-[11px] text-[#a3a3a3] hover:text-white transition"
          >
            Discard
          </button>
        )}
      </div>
    </div>
  );
};

// ── Helpers ───────────────────────────────────────────────────────────────────

function formatBytes(bytes: number): string {
  if (bytes >= 1_099_511_627_776) return `${(bytes / 1_099_511_627_776).toFixed(2)} TiB`;
  if (bytes >= 1_073_741_824) return `${(bytes / 1_073_741_824).toFixed(2)} GiB`;
  if (bytes >= 1_048_576) return `${(bytes / 1_048_576).toFixed(1)} MiB`;
  if (bytes >= 1_024) return `${(bytes / 1_024).toFixed(0)} KiB`;
  return `${bytes} B`;
}

// ── ADC member hover card ─────────────────────────────────────────────────────

const AdcMemberCell: React.FC<{ member: SwarmMember }> = ({ member }) => {
  const [open_, setOpen_] = useState(false);
  const buttonRef = useRef<HTMLButtonElement>(null);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);

  const updatePosition = useCallback(() => {
    if (!buttonRef.current) return;
    const rect = buttonRef.current.getBoundingClientRect();
    const cardWidth = 224; // w-56 is 14rem = 224px
    const cardHeight = 135;

    let top: number;
    if (rect.top >= cardHeight + 12) {
      top = rect.top - cardHeight - 6;
    } else {
      top = rect.bottom + 6;
    }

    let left = rect.left;
    if (left + cardWidth > window.innerWidth - 12) {
      left = window.innerWidth - cardWidth - 12;
    }
    if (left < 12) {
      left = 12;
    }

    setCoords({ top, left });
  }, []);

  useEffect(() => {
    if (!open_) return;
    updatePosition();

    const handleReposition = () => {
      updatePosition();
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen_(false);
    };

    window.addEventListener('scroll', handleReposition, true);
    window.addEventListener('resize', handleReposition);
    window.addEventListener('keydown', handleKeyDown);

    return () => {
      window.removeEventListener('scroll', handleReposition, true);
      window.removeEventListener('resize', handleReposition);
      window.removeEventListener('keydown', handleKeyDown);
    };
  }, [open_, updatePosition]);

  const handleUsernameClick = async (e: React.MouseEvent) => {
    e.stopPropagation();
    const targetUrl = normalizeProfileUrl(member.profile_url, member.user_id);
    if (isValidAdcProfileUrl(targetUrl)) {
      try {
        await open(targetUrl);
      } catch {
        /* degrade silently */
      }
    }
  };

  return (
    <div className="relative inline-flex items-center">
      <button
        ref={buttonRef}
        type="button"
        onMouseEnter={() => setOpen_(true)}
        onMouseLeave={() => setOpen_(false)}
        onFocus={() => setOpen_(true)}
        onBlur={() => setOpen_(false)}
        onClick={handleUsernameClick}
        className="text-[#e50914] hover:underline font-sans text-[11px] leading-none truncate max-w-[110px]"
        title={`ADC user: ${member.username} — click to open profile`}
      >
        {member.username}
      </button>

      {/* Hover card portal escaping table overflow clipping */}
      {open_ && coords && typeof document !== 'undefined' && createPortal(
        <div
          style={{
            position: 'fixed',
            top: `${coords.top}px`,
            left: `${coords.left}px`,
          }}
          className="z-[9999] w-56 rounded border border-[#333333] bg-[#141414] shadow-2xl p-2.5 text-[11px] font-sans pointer-events-auto"
          onMouseEnter={() => setOpen_(true)}
          onMouseLeave={() => setOpen_(false)}
        >
          <p className="text-white font-semibold mb-1.5 truncate">{member.username}</p>
          <div className="space-y-1 text-[#a3a3a3]">
            <div className="flex justify-between">
              <span>Ratio</span>
              <span className={`font-mono ${member.ratio >= 1 ? 'text-emerald-400' : 'text-amber-400'}`}>
                {member.ratio.toFixed(2)}
              </span>
            </div>
            <div className="flex justify-between">
              <span>Upload</span>
              <span className="font-mono text-white">{formatBytes(member.uploaded_bytes)}</span>
            </div>
            <div className="flex justify-between">
              <span>Download</span>
              <span className="font-mono text-white">{formatBytes(member.downloaded_bytes)}</span>
            </div>
            <div className="flex justify-between">
              <span>BP</span>
              <span className="font-mono text-cyan-400">{member.bonus_points.toFixed(0)}</span>
            </div>
          </div>
        </div>,
        document.body,
      )}
    </div>
  );
};

// ── Main component ────────────────────────────────────────────────────────────

interface PeersTabPanelProps {
  peers: PeerTelemetry[];
  isLoading?: boolean;
  error?: string | null;
  isStale?: boolean;
  onRetry?: () => void;
  torrentStatus?: string;
  settings: PeeringSettings | null;
  fetchSettings: () => Promise<void>;
  saveSettings: (s: PeeringSettings) => Promise<void>;
  isTransmission: boolean;
  /** 40-char lowercase hex. Required for ADC peer lookup. */
  infoHash?: string | null;
  /** Tracker list of the selected torrent, used to detect ADC membership. */
  trackers?: TorrentTrackerItem[];
  /**
   * Numeric id of the selected torrent. Block needs it to disconnect the
   * peer now (the persisted block itself is global); without it the Block
   * action is hidden and unblocking stays in Peer History.
   */
  torrentId?: string | null;
}

export const PeersTabPanel: React.FC<PeersTabPanelProps> = ({
  peers,
  isLoading = false,
  error = null,
  isStale = false,
  onRetry,
  torrentStatus,
  settings,
  fetchSettings,
  saveSettings,
  isTransmission,
  infoHash,
  trackers = [],
  torrentId = null,
}) => {
  const [sortKey, setSortKey] = useState<SortKey>('sustained_dl_bps');
  const [sortAsc, setSortAsc] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [adcStatus, setAdcStatus] = useState<string>('idle');
  const [adcRetry, setAdcRetry] = useState(0);
  const credentialRevision = useTrackerStore((s) => s.credentialRevision);
  const setShowTrackerDashboard = useUiStore((s) => s.setShowTrackerDashboard);

  // Map<"ip:port", SwarmMember> for fast per-row lookup.
  const [adcMap, setAdcMap] = useState<Map<string, SwarmMember>>(new Map());
  const adcMapRef = useRef(adcMap);
  adcMapRef.current = adcMap;
  const [cooldownTrigger, setCooldownTrigger] = useState(0);
  const lastIdentity = useRef<string | null>(null);

  // ── Peer blocking (D24) ────────────────────────────────────────────────────
  // Same persisted global block list and backend enforcement as Peer History;
  // Unblock stays in Peer History only.
  const [blockCapability, setBlockCapability] = useState<PeerBlockCapability | null>(null);
  const [blockedIps, setBlockedIps] = useState<Set<string>>(new Set());
  const [blockBusyIp, setBlockBusyIp] = useState<string | null>(null);
  const [blockConfirmIp, setBlockConfirmIp] = useState<string | null>(null);
  const [blockNotice, setBlockNotice] = useState<string | null>(null);
  const blockConfirmTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const refreshBlockState = useCallback(async () => {
    try {
      const [cap, blocks] = await Promise.all([
        invoke<PeerBlockCapability>('get_peer_block_capability'),
        invoke<BlockedPeerIpEntry[]>('list_blocked_peer_ips'),
      ]);
      setBlockCapability(cap);
      setBlockedIps(new Set(blocks.map((b) => b.ip)));
    } catch {
      // Capability/blocked list are best-effort; buttons degrade to disabled.
    }
  }, []);

  useEffect(() => {
    void refreshBlockState();
    const interval = setInterval(() => void refreshBlockState(), 10000);
    return () => {
      clearInterval(interval);
      if (blockConfirmTimer.current) clearTimeout(blockConfirmTimer.current);
    };
  }, [refreshBlockState]);

  const disarmBlockConfirm = useCallback(() => {
    if (blockConfirmTimer.current) clearTimeout(blockConfirmTimer.current);
    blockConfirmTimer.current = null;
    setBlockConfirmIp(null);
  }, []);

  const blockPeer = useCallback(
    async (ip: string, port: number) => {
      if (!torrentId) return;
      // Confirm step: the first click only arms the button; a second click
      // (within a few seconds) blocks the address globally.
      if (blockConfirmIp !== ip) {
        setBlockConfirmIp(ip);
        if (blockConfirmTimer.current) clearTimeout(blockConfirmTimer.current);
        blockConfirmTimer.current = setTimeout(disarmBlockConfirm, 5000);
        return;
      }
      disarmBlockConfirm();
      setBlockBusyIp(ip);
      setBlockNotice(null);
      try {
        await invoke('block_peer_ip', { torrentId, ip, port, connected: true });
        setBlockNotice(`${ip} blocked globally across torrents.`);
        await refreshBlockState();
      } catch (error) {
        setBlockNotice(String(error));
      } finally {
        setBlockBusyIp(null);
      }
    },
    [torrentId, blockConfirmIp, disarmBlockConfirm, refreshBlockState],
  );
  const requestId = useRef(0);

  // Subscribe to automatic cooldown expiry so background refresh fires seamlessly across torrents
  useEffect(() => {
    return registerCooldownListener(() => {
      setCooldownTrigger((v) => v + 1);
    });
  }, []);

  const hasAdcTracker = useCallback(
    () => trackers.some((tr) => isAdcTracker(tr.url)),
    [trackers],
  );

  useEffect(() => {
    const identity = `${infoHash ?? ''}:${credentialRevision}:${hasAdcTracker()}`;
    const identityChanged = lastIdentity.current !== identity;
    if (identityChanged) {
      lastIdentity.current = identity;
      requestId.current += 1;
    }

    if (!infoHash || !hasAdcTracker()) {
      setAdcStatus('idle');
      setAdcMap(new Map());
      return;
    }
    if (peers.length === 0) {
      setAdcStatus('waiting_for_peers');
      return;
    }

    const peerAddrs = peers.map((p) => ({ ip: p.ip, port: p.port }));

    // 1. Resolve immediately from cache for continuous display
    const {
      cachedMap,
      unresolvedPeers,
      hasRecentFailure,
    } = getResolvedSwarm(infoHash, credentialRevision, peerAddrs);

    // If torrent or identity changed, start from cachedMap (or empty map)
    if (identityChanged) {
      setAdcMap(cachedMap);
      if (cachedMap.size > 0) {
        setAdcStatus('matched');
      } else {
        setAdcStatus('idle');
      }
    } else if (cachedMap.size > 0) {
      // Merge cachedMap into adcMap so existing members remain visible
      setAdcMap((prev) => {
        let changed = false;
        const merged = new Map(prev);
        for (const [k, v] of cachedMap.entries()) {
          if (!merged.has(k) || merged.get(k) !== v) {
            merged.set(k, v);
            changed = true;
          }
        }
        return changed ? merged : prev;
      });
      setAdcStatus('matched');
    }

    // 2. If all peers are already resolved (or negative-cached within TTL), we're done
    if (unresolvedPeers.length === 0) {
      if (cachedMap.size === 0 && !hasRecentFailure) {
        setAdcStatus('no_matching_peers');
      }
      return;
    }

    // 3. Check account-wide rate limit cooldown
    const cooldown = getCooldownRemaining();
    if (cooldown > 0) {
      if (cachedMap.size === 0 && adcMapRef.current.size === 0) {
        setAdcStatus('rate_limited');
      }
      return;
    }

    // 4. Batch query unresolved peers (up to 100 peers)
    if (cachedMap.size === 0 && adcMapRef.current.size === 0) {
      setAdcStatus('loading');
    }

    const request = requestId.current;
    const batchToFetch = unresolvedPeers.slice(0, 100);

    void lookupSwarmMembers(infoHash, batchToFetch, undefined, String(credentialRevision))
      .then((lookup) => {
        if (request !== requestId.current) return;
        if (lookup.kind === 'ipc_error') {
          markSwarmLookupFailed(infoHash, credentialRevision, batchToFetch);
          setAdcMap((curr) => {
            if (curr.size === 0) setAdcStatus('ipc_error');
            return curr;
          });
          return;
        }

        const result = lookup.result;
        storeSwarmResults(infoHash, credentialRevision, batchToFetch, result);
        const fresh = getResolvedSwarm(infoHash, credentialRevision, peerAddrs);
        if (fresh.cachedMap.size > 0) {
          setAdcMap((prev) => new Map([...prev, ...fresh.cachedMap]));
        }

        if (result.status === 'matched' || result.status === 'no_matching_peers') {
          setAdcStatus(fresh.cachedMap.size > 0 ? 'matched' : result.status);
        } else if (result.status === 'rate_limited') {
          setAdcMap((curr) => {
            if (curr.size === 0) setAdcStatus('rate_limited');
            return curr;
          });
        } else {
          setAdcMap((curr) => {
            if (curr.size === 0 || ['credential_required', 'not_linked', 'credential_access_denied', 'authentication_failed'].includes(result.status)) {
              setAdcStatus(result.status);
            }
            return curr;
          });
        }
      })
      .catch(() => {
        if (request !== requestId.current) return;
        markSwarmLookupFailed(infoHash, credentialRevision, batchToFetch);
        setAdcMap((curr) => {
          if (curr.size === 0) setAdcStatus('ipc_error');
          return curr;
        });
      });
  }, [infoHash, peers, hasAdcTracker, credentialRevision, adcRetry, cooldownTrigger]);

  useEffect(() => () => {
    requestId.current += 1;
  }, []);

  // Load settings once on mount if not yet loaded
  useEffect(() => {
    if (!settings) {
      fetchSettings();
    }
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const handleSort = (key: SortKey) => {
    if (sortKey === key) {
      setSortAsc((a) => !a);
    } else {
      setSortKey(key);
      setSortAsc(false); // new column defaults to descending
    }
  };

  const sorted = useMemo(() => sortPeers(peers, sortKey, sortAsc), [peers, sortKey, sortAsc]);

  // Keep the column visible for ADC torrents even when credentials need
  // attention, so a failed lookup never silently removes the feature.
  const showAdcCol = hasAdcTracker();
  // colSpan must account for the extra ADC column when shown.
  const colCount = showAdcCol ? 10 : 9;
  const adcNotice = getAdcSwarmNotice(adcStatus);

  return (
    <div className="flex flex-col gap-2 h-full">
      {/* Toolbar */}
      <div className="flex items-center justify-between">
        <span className="text-[11px] text-[#a3a3a3] font-mono">
          {peers.length} peer{peers.length !== 1 ? 's' : ''} connected
        </span>
        {blockNotice && (
          <span className="text-[10px] text-[#a3a3a3] font-sans max-w-[60%] truncate" title={blockNotice}>
            {blockNotice}
          </span>
        )}
        {isTransmission && (
          <button
            type="button"
            onClick={() => {
              if (!showSettings && !settings) fetchSettings();
              setShowSettings((v) => !v);
            }}
            className={`flex items-center gap-1.5 px-2.5 py-1 rounded text-[11px] font-medium border transition ${
              showSettings
                ? 'bg-[#e50914]/10 text-[#e50914] border-[#e50914]/30'
                : 'bg-[#1a1a1a] text-[#a3a3a3] border-[#333333] hover:text-white'
            }`}
          >
            <Settings className="w-3.5 h-3.5" />
            <span>Peering Settings</span>
          </button>
        )}
      </div>

      {/* Inline Peering Settings panel */}
      {showSettings && settings && (
        <div className="p-3 rounded bg-[#1a1a1a] border border-[#2a2a2a]">
          <PeeringSettingsPanel settings={settings} onSave={saveSettings} />
        </div>
      )}

      {showAdcCol && adcNotice && adcStatus !== 'loading' && (adcMap.size === 0 || ['credential_required', 'not_linked', 'credential_access_denied', 'credential_storage_unavailable', 'credential_storage_error', 'authentication_failed'].includes(adcStatus)) && (
        <div className="flex items-center justify-between gap-3 px-2.5 py-1.5 rounded border border-[#333333] bg-[#1a1a1a] text-[11px] text-[#a3a3a3]">
          <span>{adcNotice}</span>
          {['credential_required', 'not_linked', 'credential_access_denied', 'credential_storage_unavailable', 'credential_storage_error', 'authentication_failed'].includes(adcStatus) ? (
            <button
              type="button"
              onClick={() => setShowTrackerDashboard(true)}
              className="shrink-0 text-[#e50914] hover:underline"
            >
              Open Tracker settings
            </button>
          ) : (
            ['network_error', 'ipc_error', 'rate_limited'].includes(adcStatus) && (
              <button
                type="button"
              onClick={() => {
                if (infoHash) {
                  clearSwarmRetryState(
                    infoHash,
                    credentialRevision,
                    peers.map(({ ip, port }) => ({ ip, port })),
                  );
                }
                setAdcRetry((value) => value + 1);
              }}
                className="shrink-0 text-[#e50914] hover:underline"
              >
                Retry
              </button>
            )
          )}
        </div>
      )}

      {/* Stale peers warning notice when refresh failed but last-good rows are retained */}
      {(error || isStale) && sorted.length > 0 && (
        <div className="flex items-center justify-between px-3 py-1.5 rounded bg-amber-500/10 border border-amber-500/20 text-amber-300 text-xs font-sans">
          <div className="flex items-center gap-1.5">
            <AlertCircle className="w-3.5 h-3.5 text-amber-400 shrink-0" />
            <span>Showing retained peer observations{error ? ` · update failed: ${error}` : ' (retained)'}</span>
          </div>
          {onRetry && (
            <button
              type="button"
              onClick={onRetry}
              className="flex items-center gap-1 px-2 py-0.5 bg-[#262626] hover:bg-[#333333] text-white rounded text-[11px] transition"
            >
              <RotateCw className="w-3 h-3" />
              <span>Retry</span>
            </button>
          )}
        </div>
      )}

      {/* Peer table */}
      <div className="overflow-x-auto border border-[#262626] rounded flex-1">
        <table className="w-full text-left border-collapse text-xs">
          <thead className="bg-[#1f1f1f] border-b border-[#262626]">
            <tr>
              <th className="py-1.5 px-2 text-[10px] uppercase font-mono text-[#a3a3a3]">Flags</th>
              <ColHeader label="Client" sortKey="client_name" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="IP / Port" sortKey="ip" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="Locality" sortKey="locality_tier" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="Country" sortKey="country_code" current={sortKey} asc={sortAsc} onSort={handleSort} />
              {showAdcCol && (
                <th
                  scope="col"
                  aria-label="ADC user"
                  className="py-1.5 px-2 text-[10px] uppercase font-mono text-[#a3a3a3] min-w-[90px] whitespace-nowrap"
                >
                  ADC user
                </th>
              )}
              <ColHeader label="RTT" sortKey="rtt_ms" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="Down" sortKey="sustained_dl_bps" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="Up" sortKey="sustained_ul_bps" current={sortKey} asc={sortAsc} onSort={handleSort} />
              <ColHeader label="Quality" sortKey="stability_score" current={sortKey} asc={sortAsc} onSort={handleSort} />
            </tr>
          </thead>
          <tbody className="divide-y divide-[#262626] font-mono text-[11px]">
            {isLoading && sorted.length === 0 ? (
              <tr>
                <td colSpan={colCount} className="py-8 text-center text-[#a3a3a3] font-sans text-xs">
                  <div className="flex flex-col items-center justify-center gap-2">
                    <Loader2 className="w-5 h-5 animate-spin text-[#e50914]" />
                    <span>Loading connected peers...</span>
                  </div>
                </td>
              </tr>
            ) : error && sorted.length === 0 ? (
              <tr>
                <td colSpan={colCount} className="py-8 text-center text-[#e50914] font-sans text-xs">
                  <div className="flex flex-col items-center justify-center gap-2">
                    <div className="flex items-center gap-1.5 text-red-400">
                      <AlertCircle className="w-4 h-4" />
                      <span>Failed to query peer telemetry: {error}</span>
                    </div>
                    {onRetry && (
                      <button
                        type="button"
                        onClick={onRetry}
                        className="mt-1 flex items-center gap-1.5 px-3 py-1 bg-[#262626] hover:bg-[#333333] text-white rounded text-xs transition"
                      >
                        <RotateCw className="w-3 h-3" />
                        <span>Retry</span>
                      </button>
                    )}
                  </div>
                </td>
              </tr>
            ) : sorted.length === 0 ? (
              <tr>
                <td colSpan={colCount} className="py-8 text-center text-[#a3a3a3] font-sans text-xs">
                  {torrentStatus === 'Seeding'
                    ? 'Seeding to swarm — no active downloaders currently connected'
                    : torrentStatus === 'Paused'
                    ? 'Torrent is paused — peer connections closed'
                    : torrentStatus === 'Downloading'
                    ? 'No peers currently connected — waiting for swarm connections'
                    : 'No active peers connected to this torrent'}
                </td>
              </tr>
            ) : (
              sorted.map((p) => {
                const adcKey = `${p.ip}:${p.port}`;
                const member = adcMap.get(adcKey);
                return (
                  <tr key={adcKey} className="hover:bg-[#1f1f1f] transition-colors">
                    {/* Protocol flags */}
                    <td className="py-1.5 px-2">
                      <div className="flex items-center gap-0.5">
                        <Flag label="µTP" active={p.utp} />
                        <Flag label="Enc" active={p.encryption} />
                        <Flag label="v6" active={p.ipv6} />
                        <Flag label="DHT" active={p.dht} />
                        <Flag label="PEX" active={p.pex} />
                      </div>
                    </td>

                    {/* Client name */}
                    <td className="py-1.5 px-2 text-white font-sans max-w-[120px] truncate" title={p.client_name}>
                      {p.client_name || <span className="text-[#555]">Unknown</span>}
                    </td>

                    {/* IP:port — always visible, with the block action (D24) */}
                    <td className="py-1.5 px-2 text-[#a3a3a3] whitespace-nowrap">
                      <div className="flex items-center gap-1.5">
                        <span>
                          {p.ip}
                          <span className="text-[#555]">:{p.port}</span>
                        </span>
                        {torrentId && (() => {
                          const isBlocked = blockedIps.has(p.ip);
                          const action = peersTabBlockButton(p.ip, isBlocked, blockCapability, blockConfirmIp === p.ip);
                          if (action.kind === 'none') return null;
                          return (
                            <button
                              type="button"
                              title={action.title}
                              disabled={action.disabled || blockBusyIp !== null}
                              onClick={() => {
                                if (action.kind === 'block') void blockPeer(p.ip, p.port);
                              }}
                              className={`flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 text-[9px] font-medium transition disabled:cursor-not-allowed disabled:opacity-40 ${
                                action.kind === 'blocked' || blockConfirmIp === p.ip
                                  ? 'border-[#e50914] text-[#ff6b6b] bg-[#e50914]/10'
                                  : 'border-[#555] text-[#a3a3a3] hover:text-white hover:border-[#888]'
                              }`}
                            >
                              {blockBusyIp === p.ip ? (
                                <Loader2 className="w-3 h-3 animate-spin" />
                              ) : (
                                <Ban className="w-3 h-3" />
                              )}
                              {action.label}
                            </button>
                          );
                        })()}
                      </div>
                    </td>

                    {/* Locality */}
                    <td className="py-1.5 px-2">
                      <LocalityChip tier={p.locality_tier} />
                    </td>

                    {/* Full country name — ISO code remains in telemetry only */}
                    <td className="py-1.5 px-2 text-[#a3a3a3] min-w-[110px]">
                      {p.country_code ? (
                        <span className="text-white">{getCountryName(p.country_code)}</span>
                      ) : (
                        <span className="text-[#444]">—</span>
                      )}
                    </td>

                    {/* ADC member — only when ADC column is shown */}
                    {showAdcCol && (
                      <td className="py-1.5 px-2 min-w-[90px] max-w-[130px] whitespace-nowrap">
                        {member ? (
                          <AdcMemberCell member={member} />
                        ) : (
                          <span className="text-[#444]">—</span>
                        )}
                      </td>
                    )}

                    {/* RTT */}
                    <td className="py-1.5 px-2 whitespace-nowrap">
                      {p.rtt_ms > 0 ? (
                        <span
                          className={
                            p.rtt_ms < 30
                              ? 'text-emerald-400'
                              : p.rtt_ms < 100
                              ? 'text-amber-400'
                              : 'text-[#e50914]'
                          }
                        >
                          {p.rtt_ms}ms
                        </span>
                      ) : (
                        <span className="text-[#444]">—</span>
                      )}
                    </td>

                    {/* Down speed */}
                    <td className="py-1.5 px-2 text-white whitespace-nowrap">
                      {formatSpeed(p.sustained_dl_bps / 8)}
                    </td>

                    {/* Up speed */}
                    <td className="py-1.5 px-2 text-[#a3a3a3] whitespace-nowrap">
                      {formatSpeed(p.sustained_ul_bps / 8)}
                    </td>

                    {/* Quality bar */}
                    <td className="py-1.5 px-2">
                      <QualityBar score={p.stability_score} />
                    </td>
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
};

export default PeersTabPanel;
