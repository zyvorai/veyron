// Machine groups: a named set of machines (a label selector and/or names) with bulk actions, and the
// side-by-side machine compare. Not the user groups on the Tenants page.

export const GROUP_NOTE =
  'A machine group is the machines in one namespace that carry every label of the selector, plus any you name. '
  + 'Actions show a plan first and change nothing until you confirm. Stop, restart and delete need the group name typed. '
  + 'Delete skips machines labelled veyron.io/protected.';

export const ACTIONS = [
  { value: 'start', label: 'Start', verb: 'Start' },
  { value: 'snapshot', label: 'Snapshot', verb: 'Snapshot' },
  { value: 'stop', label: 'Stop', verb: 'Stop' },
  { value: 'restart', label: 'Restart', verb: 'Restart' },
  { value: 'delete', label: 'Delete machines', verb: 'Delete' },
];

/** Stop, restart and delete interrupt or remove what runs: the group name must be typed. */
export const DESTRUCTIVE = new Set(['stop', 'restart', 'delete']);

const NAME = /^[a-z0-9]([a-z0-9.-]{0,38}[a-z0-9])?$/;
export const nameError = (v) => (NAME.test(String(v).trim()) ? null : 'Use 1-40 lowercase letters, digits, "-" or ".", not at the ends');
const DNS = /^[a-z0-9]([a-z0-9.-]{0,61}[a-z0-9])?$/;
const nsError = (v) => (DNS.test(String(v).trim()) && String(v).trim() !== 'all' ? null : 'One namespace, such as prod');

export const splitList = (v) => String(v || '').split(',').map((s) => s.trim()).filter(Boolean);

/** `tier=web, env=prod` to `{ tier: 'web', env: 'prod' }`. */
export function parseSelector(text) {
  const out = {};
  for (const part of splitList(text)) {
    const [k, ...rest] = part.split('=');
    out[k.trim()] = rest.join('=').trim();
  }
  return out;
}

export const selectorText = (sel) => Object.entries(sel || {}).map(([k, v]) => `${k}=${v}`).join(', ');

const selectorError = (v) => {
  const parts = splitList(v);
  return parts.every((p) => /^[A-Za-z0-9._/-]+(=[A-Za-z0-9._/-]*)?$/.test(p)) ? null : 'Labels such as tier=web, env=prod';
};

export function groupFields(defaults = {}) {
  return [
    { name: 'name', label: 'Group name', defaultValue: defaults.name, validate: nameError },
    { name: 'namespace', label: 'Namespace of the machines', defaultValue: defaults.namespace, validate: nsError },
    { name: 'selector', label: 'Label selector (optional, e.g. tier=web, env=prod)', defaultValue: defaults.selector, required: false, validate: selectorError },
    { name: 'names', label: 'Machine names (optional, comma-separated)', defaultValue: defaults.names, required: false },
    { name: 'concurrency', label: 'Machines to act on at once (1 to 16)', defaultValue: defaults.concurrency || 4, validate: (v) => (/^\d+$/.test(String(v)) && v >= 1 && v <= 16 ? null : '1 to 16') },
    { name: 'description', label: 'Description (optional)', defaultValue: defaults.description, required: false },
  ];
}

/** Request body for POST/PUT /machine-groups. */
export function groupBody(form) {
  return {
    name: String(form.name).trim(),
    namespace: String(form.namespace).trim(),
    selector: parseSelector(form.selector),
    names: splitList(form.names),
    description: String(form.description || '').trim(),
    concurrency: Number(form.concurrency) || 4,
  };
}

/** One table row for a group. */
export function mapGroup(g) {
  return {
    id: g.name,
    name: g.name,
    status: 'Ready',
    ns: g.namespace,
    namespace: g.namespace,
    selector: selectorText(g.selector) || '—',
    machines: (g.names || []).join(', ') || '—',
    concurrency: g.concurrency,
    description: g.description || '—',
    raw: g,
  };
}

const OUTCOME_WORD = { planned: 'would run', skipped: 'skipped', ok: 'done', 'in-progress': 'running', failed: 'FAILED' };

/** The plan or result as lines for a dialog. */
export function reportLines(report, limit = 12) {
  const lines = (report?.results || []).map((r) => `${r.name}: ${OUTCOME_WORD[r.outcome] || r.outcome}${r.message ? ` (${r.message})` : ''}`);
  const shown = lines.slice(0, limit);
  if (lines.length > limit) shown.push(`…and ${lines.length - limit} more`);
  return shown;
}

/** How many machines a dry run would act on. */
export const plannedCount = (report) => (report?.results || []).filter((r) => r.outcome === 'planned').length;

/** The one-line outcome of a real run. */
export function runSummary(report) {
  const { succeeded = 0, failed = 0, skipped = 0, total = 0 } = report || {};
  return `${report?.action}: ${succeeded} of ${total} done${failed ? `, ${failed} failed` : ''}${skipped ? `, ${skipped} skipped` : ''}`;
}

/** Heads and rows of the compare table; `diffOnly` keeps only rows that differ. */
export function compareTable(cmp, diffOnly = false) {
  const heads = ['', ...(cmp?.machines || []).map((m) => m.name)];
  const rows = [];
  for (const s of cmp?.sections || []) {
    for (const r of s.rows) {
      if (diffOnly && r.same) continue;
      rows.push({ key: `${s.title}/${r.field}`, section: s.title, field: r.field, values: r.values, same: r.same });
    }
  }
  return { heads, rows };
}

export const compareFields = (defaultNamespace = '') => [
  { name: 'namespace', label: 'Namespace', defaultValue: defaultNamespace, validate: nsError },
  { name: 'names', label: 'Two to four machine names (comma-separated, or namespace/name)', validate: (v) => (splitList(v).length >= 2 && splitList(v).length <= 4 ? null : 'Two to four names') },
];
