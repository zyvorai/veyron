// What Overview lists as needing a look, each with what can be done about it from there.
import { controlFlag, isStarting, lostControl, needsLook } from './attention.js';
import { groupFiringAlerts } from './alertGroups.js';

export const HOT_PCT = 90;

const WHY = {
  Degraded: 'Needs attention',
  Provisioning: 'Still provisioning',
  Failed: 'Stopped unexpectedly — Open shows its events',
  Pending: 'Waiting for capacity',
  Cordoned: 'Cordoned for maintenance',
  NotReady: 'Host not ready',
};

const KIND = { vms: 'Machine', hosts: 'Host', pvcs: 'Volume claim', snapshots: 'Snapshot', alerts: 'Alert', pods: 'Pods' };

/** `series` with `value` added, at most `max` long. An unknown value adds nothing. */
export function appendSample(series = [], value, max = 24) {
  const n = value == null || value === '' ? NaN : Number(value);
  return Number.isFinite(n) ? [...series, n].slice(-max) : series.slice(-max);
}

/** Tooltip for a percentage bar: "CPU 41%", or "CPU unknown" when there is no reading. */
export function pctTitle(label, value) {
  return value == null || !Number.isFinite(Number(value)) ? `${label} unknown` : `${label} ${value}%`;
}

export const hotHosts = (hosts) => (hosts || []).filter((h) => (h.cpu ?? 0) >= HOT_PCT || (h.mem ?? 0) >= HOT_PCT);

/**
 * One entry per problem: `page` and `id` are what Open goes to; `fix` is set only where the console
 * has a real action for it (`uncordon` a host, `power-cycle` a machine FluxVM cannot control, or list the failed pods, which are hidden by default).
 */
export function overviewProblems(data, podSummary) {
  const item = (page, row, extra = {}) => ({
    key: `${page}-${extra.tag || ''}${row.id}`,
    page,
    id: row.id,
    kind: KIND[page],
    name: row.name,
    status: row.status,
    why: WHY[row.status] || 'Not in the requested state',
    ...extra,
  });
  const hosts = data?.hosts?.rows || [];
  const out = [
    ...(data?.vms?.rows || []).filter((v) => v.control && !lostControl(v)).map((v) =>
      item('vms', v, { tag: 'rt-', status: 'Degraded', why: `FluxVM reports: ${v.control.message}`.slice(0, 120) }),
    ),
    ...(data?.vms?.rows || []).filter(lostControl).map((v) =>
      item('vms', v, {
        tag: 'qmp-',
        status: 'Degraded',
        why: 'FluxVM lost its control connection; it needs a power cycle',
        fix: { action: 'power-cycle', label: 'Power-cycle…', ns: v.ns },
      }),
    ),
    ...(data?.vms?.rows || [])
      .filter((v) => ['Degraded', 'Provisioning', 'Failed'].includes(v.status) && !isStarting(v) && !controlFlag(v))
      .map((v) => item('vms', v)),
    ...hosts
      .filter((h) => ['Cordoned', 'NotReady'].includes(h.status))
      .map((h) => item('hosts', h, h.status === 'Cordoned' ? { fix: { action: 'uncordon', label: 'Uncordon' } } : {})),
    ...(data?.pvcs?.rows || []).filter((p) => p.status === 'Pending' && !isStarting(p)).map((p) => item('pvcs', p)),
    ...(data?.snapshots?.rows || []).filter(needsLook).map((s) => item('snapshots', s, s.reason ? { why: s.reason } : {})),
    // Firing alerts count too; before this, Overview could say "Operational" with an alert firing.
    ...groupFiringAlerts(data?.alerts?.rows).map((a) => item('alerts', a, { status: 'Degraded', why: a.why })),
    ...hotHosts(hosts).map((h) =>
      item('hosts', h, { tag: 'hot-', status: 'Warning', why: `Under pressure: CPU ${h.cpu ?? 0}% · memory ${h.mem ?? 0}%` }),
    ),
  ];
  const failed = podSummary?.failed ?? 0;
  if (failed) {
    out.push(item('pods', { id: 'failed', name: `${failed.toLocaleString()} failed pod${failed === 1 ? '' : 's'}`, status: 'Failed' }, {
      id: undefined,
      why: 'Evicted or crashed — safe to clean up',
      fix: { action: 'failed-pods', label: 'Show failed pods' },
    }));
  }
  return out;
}
