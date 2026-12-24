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

// ── What-if capacity planner ────────────────────────────────────────

const MAX_COUNT = 500;

/**
 * The request body for POST /capacity/what-if from the form fields, or `{ error }`.
 * `form`: { source: 'none'|'template'|'custom', template, cpu, memoryGib, diskGib, count, nodeAction: 'none'|'drain'|'cordon', node }.
 */
export function buildWhatIfBody(form) {
  const body = {};
  const num = (v) => (v === '' || v == null ? NaN : Number(v));
  if (form.source && form.source !== 'none') {
    const count = form.count === '' || form.count == null ? 1 : Number(form.count);
    if (!Number.isInteger(count) || count < 0 || count > MAX_COUNT) return { error: `Count must be a whole number from 0 to ${MAX_COUNT}.` };
    if (form.source === 'template') {
      const template = (form.template || '').trim();
      if (!template) return { error: 'Name a template.' };
      body.additions = [{ template, count }];
    } else {
      const cpu = num(form.cpu);
      const memory = num(form.memoryGib);
      if (!Number.isInteger(cpu) || cpu < 1) return { error: 'vCPUs must be a whole number of at least 1.' };
      if (!Number.isFinite(memory) || memory <= 0) return { error: 'Memory must be more than 0 GiB.' };
      const add = { cpu, memory_gib: memory, count };
      if (form.diskGib !== '' && form.diskGib != null) {
        const disk = num(form.diskGib);
        if (!Number.isFinite(disk) || disk < 0) return { error: 'Disk must be 0 GiB or more.' };
        add.disk_gib = disk;
      }
      body.additions = [add];
    }
  }
  if (form.nodeAction === 'drain' || form.nodeAction === 'cordon') {
    if (!form.node) return { error: `Choose the node to ${form.nodeAction}.` };
    body[form.nodeAction] = [form.node];
  }
  if (!body.additions && !body.drain && !body.cordon) return { error: 'Add machines, or choose a node to drain or cordon.' };
  return { body };
}

/** Headline and tone for a what-if answer. */
export function whatIfHeadline(r) {
  if (!r) return { text: '', tone: 'info' };
  return { text: r.summary, tone: r.fits ? (r.n_plus_1_after?.holds ? 'ok' : 'warn') : 'err' };
}

/** Every machine that did not fit or move, with the reason, for the table. */
export function blockedRows(r) {
  const rows = [];
  for (const m of r?.drain?.machines || []) {
    if (m.verdict === 'blocked') rows.push({ key: `d/${m.namespace}/${m.name}`, what: `${m.namespace}/${m.name} (drain)`, reason: reasonLabel(m.reason_code), detail: m.reason });
  }
  for (const m of r?.additions?.machines || []) {
    if (m.verdict === 'blocked') rows.push({ key: `a/${m.name}`, what: `${m.name} (new)`, reason: reasonLabel(m.reason_code), detail: m.reason });
  }
  return rows;
}

/** One line about the monthly cost; never states a figure the server did not give. */
export function costLine(cost) {
  if (!cost) return '';
  if (cost.status !== 'priced') return 'Monthly cost: no list price.';
  const cur = cost.currency || '';
  const fmt = (v) => `${v.toFixed(2)} ${cur}`.trim();
  if (cost.requested_monthly === cost.placed_monthly) return `Monthly cost: ${fmt(cost.requested_monthly)}.`;
  return `Monthly cost: ${fmt(cost.placed_monthly)} for the machines that fit, ${fmt(cost.requested_monthly)} for all requested.`;
}

/** N+1 before and after, in words. */
export function nPlusOneLine(r) {
  if (!r) return '';
  const word = (b) => (b ? 'holds' : 'does not hold');
  const after = r.n_plus_1_after || {};
  const risk = after.at_risk_nodes?.length ? ` Losing ${after.at_risk_nodes.join(', ')} would strand machines.` : '';
  return `N+1 ${word(r.n_plus_1_before)} now and ${word(after.holds)} after the change.${risk}`;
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
