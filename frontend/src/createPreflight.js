// Create preflight: the request for POST /api/v1/vms/preflight and the plain-language summary of its answer.
// Pure functions; the server (src/api/handlers/create_preflight_core.rs) decides, this only words it.
import { buildCreateBody } from './createCommand.js';

/** Body for the preflight: only the size, disk, template and namespace the create form would send. */
export function buildPreflightBody(values, namespace) {
  const b = buildCreateBody(values);
  const out = { namespace: namespace || b.namespace };
  for (const k of ['template', 'instance_type', 'cpus', 'memory', 'disk_size']) if (b[k] !== undefined && b[k] !== '') out[k] = b[k];
  return out;
}

/** Same body twice means the same answer: a stable key to skip repeat requests. */
export const preflightKey = (body) => JSON.stringify(body, Object.keys(body).sort());

const mib = (n) => (n >= 1024 && n % 1024 === 0 ? `${n / 1024} GiB` : `${n} MiB`);

/** One quota number in the unit people read: cores, GiB, or a machine count. */
export function formatQuotaAmount(resource, v) {
  if (resource === 'cpu') return `${Math.round(v) / 1000} vCPU`;
  if (resource === 'memory') return mib(v);
  return `${v} ${v === 1 ? 'machine' : 'machines'}`;
}

export function formatCost(cost) {
  if (!cost?.available || typeof cost.monthly !== 'number') return 'No list price';
  return `about ${cost.monthly.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })} ${cost.currency || ''}/month`.replace(/ \/month$/, '/month');
}

/**
 * Lines for the panel: [{ id, tone: 'ok'|'warn'|'info', text, detail? }]. Warnings never block Create.
 * `resp` is the server's answer; null (not loaded or not allowed) gives no lines.
 */
export function summarizePreflight(resp) {
  if (!resp) return [];
  const lines = [];
  const nodes = resp.nodes;
  if (nodes == null) {
    lines.push({ id: 'nodes', tone: 'info', text: 'Node room could not be checked.' });
  } else if (nodes.length === 0) {
    lines.push({ id: 'nodes', tone: 'info', text: 'No nodes were found to check.' });
  } else {
    const fit = nodes.filter((n) => n.fits);
    if (fit.length) {
      lines.push({ id: 'nodes', tone: 'ok', text: `Fits on ${fit.length} of ${nodes.length} ${nodes.length === 1 ? 'node' : 'nodes'}.` });
    } else {
      lines.push({
        id: 'nodes',
        tone: 'warn',
        text: 'No node has room for this machine, so it would stay Pending.',
        detail: nodes.map((n) => `${n.node}: ${n.reasons.map((r) => r.message).join(' ')}`),
      });
    }
  }
  for (const q of resp.quotas || []) {
    const left = formatQuotaAmount(q.resource, q.remaining);
    lines.push(
      q.fits
        ? { id: `quota-${q.quota}-${q.resource}`, tone: 'ok', text: `Quota ${q.quota}: ${left} of ${q.resource === 'vms' ? 'machines' : q.resource} left.` }
        : { id: `quota-${q.quota}-${q.resource}`, tone: 'warn', text: q.message },
    );
  }
  lines.push({ id: 'cost', tone: 'info', text: `Cost: ${formatCost(resp.cost)}`, detail: resp.cost?.note ? [resp.cost.note] : undefined });
  return lines;
}

/** True when any line warns. */
export const hasWarning = (lines) => lines.some((l) => l.tone === 'warn');
