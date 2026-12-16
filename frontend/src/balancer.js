// DRS-style balancer: pure helpers for the console page (no React, no network).

export const BALANCER_NOTE =
  'Logic verified with fixtures, not on a multi-node cluster. Suggestions compare Machine vCPUs and memory with each node’s allocatable '
  + 'capacity (CPU from Prometheus when it is configured). Machines with passthrough devices, node-local storage, a node pin, a lease or a '
  + 'protected label are never suggested, and a move never pushes the target past 85% CPU or memory.';

export const MODE_OPTIONS = [
  { value: 'off', label: 'Off (show load only)' },
  { value: 'suggest', label: 'Suggest (show moves, you apply them)' },
  { value: 'auto', label: 'Auto (one move per cooldown, stops on failure)' },
];

const pct = (v) => `${Math.round(Number(v) || 0)}%`;

/** One table row per node. */
export function mapBalancerNode(n) {
  return {
    id: n.name,
    name: n.name,
    status: !n.eligible ? 'Excluded' : Number(n.load) >= 85 ? 'Hot' : 'Ready',
    machines: String(n.machines ?? 0),
    cpu: `${pct(n.cpu_ratio)} (${n.cpu_used}/${n.cpu_alloc})`,
    mem: `${pct(n.mem_ratio)} (${n.mem_requested_mib}/${n.mem_alloc_mib} MiB)`,
    load: pct(n.load),
    basis: n.cpu_basis === 'live' ? 'live CPU' : n.cpu_basis === 'mixed' ? 'live and requested' : 'requested',
    note: n.note || '',
  };
}

/** The headline under the page title. */
export function balancerHeadline(status) {
  if (!status) return '';
  const head = `Mode ${status.mode}. Imbalance score ${status.score} (threshold ${status.threshold}).`;
  return `${head} ${status.message || ''}`.trim();
}

/** One line per suggestion. */
export function suggestionLine(s) {
  return `${s.vm}: ${s.from} to ${s.to}, score ${s.score_before} to ${s.score_after}. ${s.reason}`;
}

export function skippedLine(k) {
  return `${k.vm} on ${k.node}: ${(k.reasons || []).join('; ')}`;
}

/** What the auto worker is doing, or why it stopped. */
export function autoLine(status) {
  const a = status?.auto;
  if (!a) return '';
  if (a.halted) return `Automatic moves stopped after a failure: ${a.halted.reason}. Resume them from Settings.`;
  if (status.mode !== 'auto') return '';
  if (a.pending) return `Waiting for ${a.pending.vm} to finish moving.`;
  const parts = [`${a.movesLastHour} of ${a.maxMovesPerHour} moves used this hour`];
  if (a.cooldownRemainingSeconds > 0) parts.push(`cooling down for ${Math.ceil(a.cooldownRemainingSeconds / 60)} min`);
  return `${parts.join(', ')}.`;
}

const csv = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);
const numberError = (min, max) => (v) => {
  const n = Number(v);
  return Number.isFinite(n) && n >= min && n <= max ? null : `A number from ${min} to ${max}`;
};

export function settingsFields(s) {
  return [
    { name: 'mode', label: 'Mode', options: MODE_OPTIONS, defaultValue: s?.mode ?? 'off' },
    { name: 'threshold', label: 'Imbalance threshold (percentage points, 1 to 50)', defaultValue: s?.threshold ?? 15, validate: numberError(1, 50) },
    { name: 'cooldown_minutes', label: 'Minutes between automatic moves (1 to 1440)', defaultValue: s?.cooldown_minutes ?? 30, validate: numberError(1, 1440) },
    { name: 'max_moves_per_hour', label: 'Most automatic moves per hour (1 to 20)', defaultValue: s?.max_moves_per_hour ?? 2, validate: numberError(1, 20) },
    { name: 'excluded_namespaces', label: 'Excluded namespaces (comma-separated)', defaultValue: (s?.excluded_namespaces || []).join(', '), required: false },
    { name: 'excluded_labels', label: 'Excluded labels, key or key=value (comma-separated)', defaultValue: (s?.excluded_labels || []).join(', '), required: false },
  ];
}

/** Request body for POST /balancer/settings from the dialog values. */
export function settingsBody(form, resume = false) {
  const body = {
    mode: form.mode,
    threshold: Number(form.threshold),
    cooldown_minutes: Number(form.cooldown_minutes),
    max_moves_per_hour: Number(form.max_moves_per_hour),
    excluded_namespaces: csv(form.excluded_namespaces),
    excluded_labels: csv(form.excluded_labels),
  };
  if (resume) body.resume = true;
  return body;
}
