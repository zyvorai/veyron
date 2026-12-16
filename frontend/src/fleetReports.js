// Failover headroom and the VM protection report: how the console words and exports them.

export const FAILOVER_NOTE = 'Logic verified with fixtures, not on a multi-node cluster.';

const REASON_LABEL = {
  no_other_node: 'No other node',
  pinned: 'Pinned to the node',
  passthrough_device: 'Device claims',
  node_selector: 'Node selector',
  architecture: 'CPU architecture',
  taint: 'Taint not tolerated',
  local_storage: 'Local storage',
  cpu: 'Not enough CPU',
  memory: 'Not enough memory',
};

export const reasonLabel = (code) => REASON_LABEL[code] || code || '';

/** Badge for one machine's verdict. */
export function verdictInfo(m) {
  return m.verdict === 'restartable'
    ? { label: 'Restarts', tone: 'ok' }
    : { label: reasonLabel(m.reason_code) || 'Blocked', tone: 'err' };
}

/** The headline for the whole fleet. */
export function fleetHeadline(report) {
  const f = report?.fleet;
  if (!f) return { text: '', tone: 'info' };
  if (f.nodes < 2) return { text: f.summary, tone: 'warn' };
  return { text: f.summary, tone: f.n_plus_1 ? 'ok' : 'err' };
}

/** Per-node line for the node table. */
export function nodeLine(n) {
  if (!n.running_machines) return 'No running machines.';
  return `${n.restartable} of ${n.running_machines} would restart; needs ${n.required_cpu_cores} cores, ${n.required_memory_gib} GiB; the other nodes have ${n.survivor_free_cpu_cores} cores, ${n.survivor_free_memory_gib} GiB free.`;
}

const RATING = {
  protected: { label: 'Protected', tone: 'ok' },
  at_risk: { label: 'At risk', tone: 'warn' },
  unprotected: { label: 'Unprotected', tone: 'err' },
  unknown: { label: 'Unknown', tone: 'info' },
};
export const ratingInfo = (r) => RATING[r] || RATING.unknown;

export function protectionHeadline(report) {
  const s = report?.summary;
  if (!s) return '';
  return `${s.total} machine${s.total === 1 ? '' : 's'}: ${s.protected} protected, ${s.at_risk} at risk, ${s.unprotected} unprotected, ${s.unknown} unknown.`;
}

export const ageLabel = (h) => (h == null ? '—' : h < 48 ? `${h} h` : `${Math.round(h / 24)} d`);

const CSV_COLS = ['namespace', 'name', 'phase', 'rating', 'backup', 'last_backup', 'backup_age_hours', 'schedule', 'snapshot', 'self_healing'];

function cell(v) {
  let s = v == null ? '' : String(v);
  // A leading = + - @ would run as a formula in a spreadsheet.
  if (/^[=+\-@]/.test(s)) s = `'${s}`;
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

/** Same columns as the server's `?format=csv`. */
export function protectionCsv(report) {
  const head = ['namespace', 'machine', 'phase', 'rating', 'backup', 'last_backup', 'backup_age_hours', 'schedule', 'snapshot', 'self_healing', 'reasons'];
  const rows = (report?.machines || []).map((m) =>
    [...CSV_COLS.map((c) => m[c]), (m.reasons || []).join(' | ')].map(cell).join(','),
  );
  return `${head.join(',')}\n${rows.map((r) => `${r}\n`).join('')}`;
}

export function downloadText(filename, text, type) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  URL.revokeObjectURL(url);
}
