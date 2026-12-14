// Pure helpers for the VM catalog (instance types) and the resize dialog.

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;
const UNITS = { Ki: 1024, Mi: MIB, Gi: GIB, Ti: 1024 ** 4, K: 1e3, M: 1e6, G: 1e9, T: 1e12 };

/** Kubernetes memory quantity ("4Gi", "512Mi", "2G", "1073741824") to bytes; NaN when unparseable. */
export function parseBytes(q) {
  const m = /^\s*(\d+(?:\.\d+)?)\s*(Ki|Mi|Gi|Ti|K|M|G|T)?\s*$/.exec(String(q ?? ''));
  if (!m) return NaN;
  return Number(m[1]) * (m[2] ? UNITS[m[2]] : 1);
}

/** Bytes as a short quantity: 8589934592 -> "8Gi", 536870912 -> "512Mi". */
export function formatQuantity(bytes) {
  if (!Number.isFinite(bytes) || bytes <= 0) return '';
  if (bytes % GIB === 0) return `${bytes / GIB}Gi`;
  return `${Math.round(bytes / MIB)}Mi`;
}

/** "2 vCPU · 8 GiB" */
export function sizeNote(cpus, memory) {
  const b = parseBytes(memory);
  const mem = !Number.isFinite(b) ? memory : b >= GIB ? `${+(b / GIB).toFixed(1)} GiB` : `${Math.round(b / MIB)} MiB`;
  return `${cpus} vCPU · ${mem}`;
}

const SERIES_LABELS = { u1: 'General purpose', m1: 'Memory optimized' };

/** Series id of a name like "u1.large"; custom types without a dot form their own "custom" group. */
export function seriesOf(it) {
  if (it.series) return it.series;
  return it.name.includes('.') ? it.name.split('.')[0] : 'custom';
}

export function seriesLabel(id) {
  return SERIES_LABELS[id] || (id === 'custom' ? 'Custom' : id);
}

/** Group instance types by series, built-in series first, sizes ascending by vCPU then memory. */
export function groupSeries(items) {
  const by = new Map();
  for (const it of items || []) {
    const id = seriesOf(it);
    if (!by.has(id)) by.set(id, []);
    by.get(id).push(it);
  }
  const rank = (id) => (id === 'custom' ? 2 : SERIES_LABELS[id] ? 0 : 1);
  return [...by.entries()]
    .map(([id, list]) => ({
      id,
      label: seriesLabel(id),
      items: list.slice().sort((a, b) => a.cpus - b.cpus || parseBytes(a.memory) - parseBytes(b.memory)),
    }))
    .sort((a, b) => rank(a.id) - rank(b.id) || a.id.localeCompare(b.id));
}

/** Body for POST /api/v1/vms: an instance type replaces the cpus/memory pair. */
export function sizeFields({ instanceType, cpus, memory }) {
  if (instanceType) return { instance_type: instanceType };
  const out = {};
  if (cpus) out.cpus = cpus;
  if (memory) out.memory = memory;
  return out;
}

/** Tile title for a catalog size: "u1.small" -> "Small"; custom names get a capital too. */
export function sizeLabel(name) {
  const part = String(name ?? '').split('.').pop();
  return part ? part.charAt(0).toUpperCase() + part.slice(1) : '';
}

/** Name line of the create summary: what was typed (even when invalid), else the suggestion. */
export function summaryName({ name, suggested, error }) {
  if (name) return { text: name, note: error ? 'Not a valid name yet' : '' };
  return { text: suggested || 'Choose a name', note: suggested ? 'Suggested name' : '' };
}
