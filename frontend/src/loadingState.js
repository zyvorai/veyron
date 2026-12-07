// Shared "data has not arrived yet" handling for stat bands, so a count that is still
// loading never renders as a misleading zero.

/** Placeholder shown in place of a value while its data is loading. */
export const LOADING_TEXT = '—';

/** Text for a stat: the placeholder while loading, otherwise the value ('—' when empty). */
export function statText(value, loading) {
  if (loading) return LOADING_TEXT;
  return value == null || value === '' ? LOADING_TEXT : String(value);
}

/** True while any of `keys` has neither loaded nor failed (state is keyed by source name). */
export function anyPending(state, keys) {
  return keys.some((k) => !(k in state));
}

/** Average of the numeric `score` of the entries that apply; null when none do. */
export function applicableAverage(frameworks) {
  const list = (frameworks || []).filter((f) => f && f.applicable !== false);
  if (!list.length) return null;
  return Math.round(list.reduce((a, f) => a + (f.score || 0), 0) / list.length);
}
