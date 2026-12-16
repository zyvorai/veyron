// VM autoscaler: policies for a MachineSet (replicas between a minimum and a maximum) or one Machine
// (hot-add CPU and memory, never shrink). Utilisation comes from Prometheus; with none, evaluate says so.

export const AUTOSCALER_NOTE =
  'Dry-run policies only record what they would do; switch one to enforce to let it act. '
  + 'Signals are CPU and memory utilisation from Prometheus (VEYRON_PROMETHEUS_URL); schedule windows (UTC) work without it. '
  + 'A Machine is only ever grown, and only if it was created with a hot-add ceiling (maxCpu, maxMemory).';

export const KIND_OPTIONS = [
  { value: 'MachineSet', label: 'Machine set (scale replicas)' },
  { value: 'Machine', label: 'Machine (hot-add CPU and memory)' },
];

export const MODE_OPTIONS = [
  { value: 'dry-run', label: 'Dry-run (record only)' },
  { value: 'enforce', label: 'Enforce (change the cluster)' },
];

const NAME = /^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$/;
const LABEL = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/;
export const nameError = (v) => (NAME.test(String(v).trim()) ? null : 'Use 1-40 lowercase letters, digits and "-", not at the ends');
export const labelError = (v) => (LABEL.test(String(v).trim()) ? null : 'A Kubernetes name (lowercase letters, digits, "-")');
export const percentError = (v) => {
  const n = Number(v);
  return String(v).trim() !== '' && Number.isFinite(n) && n >= 0 && n <= 100 ? null : 'A percentage from 0 to 100';
};
export const countError = (v) => (/^[0-9]{1,3}$/.test(String(v).trim()) ? null : 'A whole number');
const quantityError = (v) => (/^[0-9]+(\.[0-9]+)?(Mi|Gi|Ti)$/.test(String(v).trim()) ? null : 'A size such as 8Gi');

export function basicsFields() {
  return [
    { name: 'kind', label: 'Target', options: KIND_OPTIONS, defaultValue: 'MachineSet' },
    { name: 'name', label: 'Policy name', validate: nameError },
    { name: 'target_namespace', label: 'Target namespace', defaultValue: 'default', validate: labelError },
    { name: 'target_name', label: 'Target name', validate: labelError },
    { name: 'mode', label: 'Mode', options: MODE_OPTIONS, defaultValue: 'dry-run' },
  ];
}

export function settingsFields(kind) {
  const cpu = [
    { name: 'cpu_up', label: 'Grow above CPU % (blank: no CPU signal)', required: false, validate: (v) => (String(v).trim() ? percentError(v) : null) },
    { name: 'cpu_down', label: 'Shrink below CPU % (needed with a CPU signal)', required: false, validate: (v) => (String(v).trim() ? percentError(v) : null) },
  ];
  const mem = [
    { name: 'memory_up', label: 'Grow above memory % (blank: no memory signal)', required: false, validate: (v) => (String(v).trim() ? percentError(v) : null) },
    { name: 'memory_down', label: 'Shrink below memory % (needed with a memory signal)', required: false, validate: (v) => (String(v).trim() ? percentError(v) : null) },
  ];
  const common = [
    { name: 'cooldown', label: 'Cooldown in seconds', defaultValue: '300', validate: countError },
    { name: 'max_step', label: kind === 'Machine' ? 'vCPUs added per action' : 'Replicas changed per action', defaultValue: '1', validate: countError },
  ];
  if (kind === 'Machine') {
    return [
      { name: 'max_cpus', label: 'Most vCPUs', validate: countError },
      { name: 'max_memory', label: 'Most memory (e.g. 16Gi)', validate: quantityError },
      ...cpu,
      ...mem,
      { name: 'memory_step', label: 'Memory added per action', defaultValue: '1Gi', validate: quantityError },
      ...common,
    ];
  }
  return [
    { name: 'min_replicas', label: 'Fewest replicas', validate: countError },
    { name: 'max_replicas', label: 'Most replicas', validate: countError },
    ...cpu,
    ...mem,
    ...common,
    { name: 'window', label: 'Schedule window (optional, UTC): name=business days=mon-fri start=08:00 end=18:00 min=4', required: false, validate: (v) => (String(v).trim() ? windowError(v) : null) },
  ];
}

const DAYS = ['mon', 'tue', 'wed', 'thu', 'fri', 'sat', 'sun'];

/** `mon-fri`, `sat,sun` or `mon` to day names; null when invalid. */
export function parseDays(s) {
  const out = [];
  for (const part of String(s).split(',').filter(Boolean)) {
    const [a, b] = part.split('-');
    if (b === undefined) {
      if (!DAYS.includes(a)) return null;
      out.push(a);
    } else {
      const i = DAYS.indexOf(a);
      const j = DAYS.indexOf(b);
      if (i < 0 || j < 0 || i > j) return null;
      out.push(...DAYS.slice(i, j + 1));
    }
  }
  return out;
}

/** `name=business days=mon-fri start=08:00 end=18:00 min=4 max=8` to the API's window object. */
export function parseWindow(spec) {
  const w = { name: '', days: [], start: '', end: '' };
  for (const kv of String(spec).trim().split(/\s+/)) {
    const [k, v] = kv.split('=');
    if (v === undefined) throw new Error(`"${kv}" is not key=value`);
    if (k === 'name' || k === 'start' || k === 'end') w[k] = v;
    else if (k === 'days') {
      const d = parseDays(v);
      if (!d) throw new Error(`unknown days "${v}" (use mon-fri or sat,sun)`);
      w.days = d;
    } else if (k === 'min') w.min_replicas = Number(v);
    else if (k === 'max') w.max_replicas = Number(v);
    else throw new Error(`unknown key "${k}" (name, days, start, end, min, max)`);
  }
  if (!NAME.test(w.name)) throw new Error('a window needs name=…');
  if (!/^\d\d:\d\d$/.test(w.start) || !/^\d\d:\d\d$/.test(w.end)) throw new Error('start and end are HH:MM');
  if (w.min_replicas === undefined && w.max_replicas === undefined) throw new Error('give min= (a floor) and/or max= (a ceiling)');
  return w;
}

function windowError(v) {
  try {
    parseWindow(v);
    return null;
  } catch (e) {
    return e.message;
  }
}

/** Request body for POST /autoscaler/policies. Blank optional fields are left out. */
export function policyBody(basics, form) {
  const n = (v) => Number(String(v).trim());
  const has = (v) => String(v ?? '').trim() !== '';
  const body = {
    name: basics.name.trim(),
    mode: basics.mode || 'dry-run',
    target: { kind: basics.kind, namespace: basics.target_namespace.trim(), name: basics.target_name.trim() },
    cooldown_secs: n(form.cooldown),
    max_step: n(form.max_step),
  };
  if (has(form.cpu_up) || has(form.cpu_down)) body.cpu = { up_above: n(form.cpu_up), down_below: n(form.cpu_down) };
  if (has(form.memory_up) || has(form.memory_down)) body.memory = { up_above: n(form.memory_up), down_below: n(form.memory_down) };
  if (basics.kind === 'Machine') {
    body.max_cpus = n(form.max_cpus);
    body.max_memory = String(form.max_memory).trim();
    body.memory_step = String(form.memory_step).trim();
  } else {
    body.min_replicas = n(form.min_replicas);
    body.max_replicas = n(form.max_replicas);
    if (has(form.window)) body.schedule = [parseWindow(form.window)];
  }
  return body;
}

const actionText = (a) => {
  if (!a || a.type === 'none') return 'no change';
  if (a.type === 'scale') return `replicas ${a.from} to ${a.to}`;
  return `${a.from_cpus} to ${a.to_cpus} vCPUs, ${a.from_memory} to ${a.to_memory}`;
};
export { actionText };

/** One table row for a policy. */
export function mapPolicy(p) {
  const set = p.target?.kind === 'MachineSet';
  const sig = (n, t) => (t ? `${n} ${t.up_above}/${t.down_below}%` : null);
  return {
    id: p.name,
    name: p.name,
    status: p.paused ? 'Paused' : p.mode === 'enforce' ? 'Enforcing' : 'Dry-run',
    target: `${p.target?.kind} ${p.target?.namespace}/${p.target?.name}`,
    bounds: set ? `${p.min_replicas}..${p.max_replicas} replicas` : `up to ${p.max_cpus} vCPU, ${p.max_memory}`,
    signals: [sig('cpu', p.cpu), sig('memory', p.memory)].filter(Boolean).join(', ') || (p.schedule?.length ? 'schedule only' : '—'),
    mode: p.mode,
    paused: !!p.paused,
    raw: p,
  };
}

/** One history row. */
export function mapHistory(h) {
  return {
    at: h.at ? new Date(h.at).toLocaleString() : '—',
    policy: h.policy,
    outcome: h.outcome,
    action: actionText(h.action),
    reason: h.reason || '',
  };
}

/** A dry-run decision in one or two lines, with the numbers it used. */
export function decisionSummary(d) {
  if (!d) return '';
  const u = d.inputs?.utilisation;
  const f = (v) => (v == null ? 'no data' : `${Number(v).toFixed(1)}%`);
  const nums = u ? ` Measured: cpu ${f(u.cpu_percent)}, memory ${f(u.memory_percent)} (${u.machines_with_cpu ?? 0}/${u.machines} Machines, ${u.window_hours}h, ${u.source}).` : '';
  const cool = d.inputs?.cooldown_remaining_secs ? ` Cooldown: ${d.inputs.cooldown_remaining_secs}s left.` : '';
  return `${d.policy}: ${actionText(d.action)}. ${d.reason}.${nums}${cool}`;
}
