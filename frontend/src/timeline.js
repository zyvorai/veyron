// Time Machine: how the console words the recording. Pure functions, tested in vitest.

export const PRESETS = [
  ['1h', 'Last hour'],
  ['6h', 'Last 6 hours'],
  ['24h', 'Last 24 hours'],
  ['7d', 'Last 7 days'],
];

export const KIND_LABEL = {
  appeared: 'Appeared',
  disappeared: 'Disappeared',
  phase: 'Phase',
  node: 'Moved node',
  resized: 'Resized',
  restarts: 'Restarts',
  health: 'Health',
  conditions: 'Conditions',
};

/** `2026-12-20T03:10:00Z` as `2026-12-20 03:10 UTC`. */
export function stamp(iso) {
  if (!iso) return '';
  return String(iso).replace('T', ' ').replace(/:\d\dZ$/, ' UTC');
}

export function secondsText(s) {
  if (s == null) return '';
  if (s < 120) return `${s} seconds`;
  if (s < 7200) return `${Math.round(s / 60)} minutes`;
  if (s < 172800) return `${Math.round(s / 3600)} hours`;
  return `${Math.round(s / 86400)} days`;
}

/** What to show when there is little or nothing recorded. Null when there is enough to look at. */
export function emptyNote(recorder) {
  if (!recorder) return '';
  if (!recorder.frames) return recorder.summary;
  if ((recorder.history_seconds || 0) < 3600) return `Short history: ${recorder.summary}`;
  return '';
}

/** One flat, sorted list from a diff answer. */
export function diffRows(d) {
  if (!d) return [];
  const rows = [];
  const m = d.machines || {};
  const n = d.nodes || {};
  (m.created || []).forEach((x) => rows.push({ key: `c${x.ns}/${x.name}`, kind: 'Created', tone: 'ok', ns: x.ns, name: x.name, detail: `${x.phase}${x.node ? ` on ${x.node}` : ''}` }));
  (m.deleted || []).forEach((x) => rows.push({ key: `d${x.ns}/${x.name}`, kind: 'Deleted', tone: 'err', ns: x.ns, name: x.name, detail: `was ${x.phase}` }));
  [['phase_changed', 'Phase', 'warn'], ['moved_node', 'Moved node', 'warn'], ['resized', 'Resized', 'info'], ['restarted', 'Restarts', 'warn']].forEach(([k, label, tone]) =>
    (m[k] || []).forEach((x) => rows.push({ key: `${k}${x.ns}/${x.name}`, kind: label, tone, ns: x.ns, name: x.name, detail: `${x.from} to ${x.to}` })));
  (n.added || []).forEach((x) => rows.push({ key: `na${x.name}`, kind: 'Node added', tone: 'ok', node: x.name, name: x.name, detail: x.ready ? 'Ready' : 'NotReady' }));
  (n.removed || []).forEach((x) => rows.push({ key: `nr${x.name}`, kind: 'Node removed', tone: 'err', node: x.name, name: x.name, detail: '' }));
  (n.state_changed || []).forEach((x) => rows.push({ key: `ns${x.name}`, kind: 'Node state', tone: x.to === 'Ready' ? 'ok' : 'err', node: x.name, name: x.name, detail: `${x.from} to ${x.to}` }));
  return rows;
}

/** The comparison actually made, in words. */
export function diffHeadline(d) {
  if (!d) return '';
  if (!d.from_frame || !d.to_frame) return (d.notes || [])[0] || 'No frames in that range.';
  const count = diffRows(d).length;
  const base = `Compared the frames at ${stamp(d.from_frame)} and ${stamp(d.to_frame)}`;
  return count === 0 ? `${base}: nothing changed.` : `${base}: ${count} change${count === 1 ? '' : 's'}.`;
}

/** Gap bars as percentages of [fromUnix, toUnix]. */
export function gapSegments(gaps, fromUnix, toUnix, nowUnix) {
  const span = toUnix - fromUnix;
  if (!(span > 0)) return [];
  return (gaps || [])
    .map((g) => {
      const a = Math.max(g.from_unix, fromUnix);
      const b = Math.min(g.to_unix ?? nowUnix, toUnix);
      return { from: g.from, to: g.to, left: ((a - fromUnix) / span) * 100, width: Math.max(((b - a) / span) * 100, 0.5), ongoing: !!g.ongoing, valid: b > a };
    })
    .filter((s) => s.valid);
}

/** The slider's range from the recorder block (unix seconds), or null with nothing recorded. */
export function sliderBounds(recorder) {
  if (!recorder?.first_frame || !recorder?.last_frame) return null;
  const min = Date.parse(recorder.first_frame) / 1000;
  const max = Date.parse(recorder.last_frame) / 1000;
  return Number.isFinite(min) && Number.isFinite(max) ? { min, max: Math.max(max, min) } : null;
}

export const unixToIso = (u) => new Date(u * 1000).toISOString().replace(/\.\d+Z$/, 'Z');

/** One line for a history item. */
export function historyLine(h) {
  const label = KIND_LABEL[h.kind] || h.kind;
  const body = h.from != null && h.to != null ? `${h.from} to ${h.to}` : h.to != null ? h.to : h.from != null ? `was ${h.from}` : '';
  return `${label}: ${body}${h.after_gap ? ' (happened during a gap in the recording)' : ''}`;
}

/** Machines at a moment as table rows. */
export function atRows(at) {
  return (at?.machines || []).map((m) => ({
    id: `${m.ns}/${m.name}`, ns: m.ns, name: m.name, phase: m.phase, node: m.node || '—', size: `${m.cpu || '?'} vCPU / ${m.mem || '?'}`, health: m.health == null ? '—' : String(m.health),
  }));
}
