// Pure helpers for the resize dialog (mirror the server planner; the server stays the authority).

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;
const UNITS = { Ki: 1024, Mi: MIB, Gi: GIB, Ti: 1024 ** 4, K: 1e3, M: 1e6, G: 1e9, T: 1e12 };

/** Kubernetes memory quantity ("4Gi", "512Mi", "2G") to bytes; NaN when unparseable. */
export function parseBytes(q) {
  const m = /^\s*(\d+(?:\.\d+)?)\s*(Ki|Mi|Gi|Ti|K|M|G|T)?\s*$/.exec(String(q ?? ''));
  if (!m) return NaN;
  return Number(m[1]) * (m[2] ? UNITS[m[2]] : 1);
}

/**
 * Which resize modes are possible, mirroring the server's planner (the server stays the
 * authority; this only drives the dialog hint). `cur` = { cpus, memory, maxCpu, maxMemory }.
 */
export function previewResize(cur, running, target) {
  const curBytes = parseBytes(cur.memory);
  const newCpus = target.cpus ?? cur.cpus;
  const newBytes = target.memory ? parseBytes(target.memory) : curBytes;
  if (!Number.isFinite(newBytes) || newBytes < 128 * MIB) return { ok: false, reason: 'Memory must be at least 128Mi, e.g. 4Gi.' };
  if (!(newCpus >= 1 && newCpus <= 256)) return { ok: false, reason: 'vCPUs must be between 1 and 256.' };
  if (newCpus === cur.cpus && newBytes === curBytes) return { ok: false, reason: 'That is the current size.' };
  if (!running) return { ok: true, mode: 'cold', restart: false, hint: 'Stopped machine: applied immediately, no restart.' };
  let hot = true;
  let why = '';
  if (newCpus < cur.cpus || newBytes < curBytes) {
    hot = false;
    why = 'shrinking needs a restart';
  } else if (newCpus > cur.cpus && !(cur.maxCpu >= newCpus)) {
    hot = false;
    why = cur.maxCpu ? `above this machine's ${cur.maxCpu} vCPU ceiling` : 'this machine has no vCPU hot-add ceiling';
  } else if (newBytes > curBytes && !(parseBytes(cur.maxMemory) >= newBytes)) {
    hot = false;
    why = cur.maxMemory ? `above this machine's ${cur.maxMemory} memory ceiling` : 'this machine has no memory hot-add ceiling';
  }
  if (hot) return { ok: true, mode: 'hot', restart: false, hint: 'Applied live, no restart.' };
  return { ok: true, mode: 'cold', restart: true, hint: `Needs a restart (${why}). The machine is stopped, resized and started again.` };
}

/** Body for POST /vms/:ns/:name/resize. Only changed fields are sent. */
export function resizeBody(cur, target, mode) {
  const body = { mode };
  if (target.cpus && target.cpus !== cur.cpus) body.cpus = target.cpus;
  if (target.memory && parseBytes(target.memory) !== parseBytes(cur.memory)) body.memory = target.memory.trim();
  return body;
}

/**
 * Status line under the resize fields. Empty until the user changes a field: untouched fields equal
 * the current size by construction, and "That is the current size." shown unprompted reads as a stray
 * error next to unrelated controls.
 */
export function resizeNote(cur, preview, cpus, memory) {
  if (!cur || !preview) return '';
  const dirty = String(cpus) !== String(cur.cpus) || String(memory).trim() !== String(cur.memory);
  if (!dirty) return '';
  return preview.ok ? preview.hint : preview.reason;
}
