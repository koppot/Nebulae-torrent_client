export type SettingsStatusTone = 'error' | 'warning' | 'success';

/**
 * Classify a SettingsModal footer status message for visual severity (ASI-40).
 * Partial-apply warnings (where settings persisted but the running engine
 * rejected one or more keys) must render in amber, never emerald green.
 */
export function classifySettingsStatusMessage(message: string): SettingsStatusTone {
  const lower = message.trim().toLowerCase();
  if (lower.startsWith('error')) {
    return 'error';
  }
  if (
    lower.includes('rejected some changes') ||
    lower.includes('did not take') ||
    lower.includes('warning') ||
    lower.includes('ignored because')
  ) {
    return 'warning';
  }
  return 'success';
}

export function settingsStatusClassName(message: string): string {
  const tone = classifySettingsStatusMessage(message);
  if (tone === 'error') return 'text-[#e50914] font-semibold';
  if (tone === 'warning') return 'text-amber-400 font-semibold';
  return 'text-emerald-400 font-semibold';
}
