/**
 * Returns a short notice when the active Manager status filter would hide a
 * torrent that was just added (ASI-45).
 */
export function getFilterHideNotice(
  activeFilter: string,
  startedImmediately: boolean,
  verifying: boolean
): string | null {
  const f = (activeFilter || 'all').toLowerCase();
  if (f === 'all') return null;
  if (verifying) {
    if (f === 'downloading' || f === 'seeding' || f === 'completed' || f === 'paused') {
      return `The added torrent is verifying and hidden by the "${activeFilter}" filter. Switch to All Torrents to see it.`;
    }
    return null;
  }
  if (!startedImmediately) {
    if (f === 'downloading' || f === 'seeding' || f === 'completed') {
      return `The added torrent is paused and hidden by the "${activeFilter}" filter. Switch to All Torrents to see it.`;
    }
    return null;
  }
  if (f === 'paused' || f === 'seeding' || f === 'completed') {
    return `The added torrent may be hidden by the "${activeFilter}" filter. Switch to All Torrents to see it.`;
  }
  return null;
}
