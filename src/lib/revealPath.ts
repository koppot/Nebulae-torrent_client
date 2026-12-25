/**
 * Platform-aware helpers for revealing torrent files/folders in the OS file manager (ASI-47).
 */

export function revealTargetLabel(isMac: boolean): 'Finder' | 'Explorer' {
  return isMac ? 'Finder' : 'Explorer';
}

function isWindowsPath(path: string): boolean {
  return path.includes('\\') || /^[A-Za-z]:(?:$|[/\\])/.test(path);
}

/**
 * Join a torrent's save_path with its single top-level root folder (if all files
 * share one), using the platform-appropriate separator and never producing
 * mixed `/` and `\` on Windows.
 */
export function resolveTorrentDataDir(t: {
  save_path: string;
  files?: { name: string }[];
}): string {
  const rawSave = t.save_path;
  if (!rawSave) return rawSave;

  const win = isWindowsPath(rawSave);
  const sep = win ? '\\' : '/';
  const cleanSave = (win ? rawSave.replace(/\//g, '\\') : rawSave).replace(/[/\\]+$/, '');

  const roots = (t.files ?? [])
    .map((f) => f.name.split(/[/\\]/)[0])
    .filter(Boolean);

  if (roots.length > 0 && roots.every((r) => r === roots[0])) {
    return `${cleanSave}${sep}${roots[0]}`;
  }
  return cleanSave;
}
