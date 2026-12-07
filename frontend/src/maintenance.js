// Pure helpers for the Maintenance page (no React, no network), so they can be tested.

export const STATE_INFO = {
  none: { label: 'In service', tone: 'ok' },
  draining: { label: 'Evacuating', tone: 'info' },
  drained: { label: 'In maintenance', tone: 'warn' },
  stalled: { label: 'Needs attention', tone: 'err' },
};

export function stateInfo(state) {
  return STATE_INFO[state] || STATE_INFO.none;
}

export const ACTION_LABEL = {
  live: 'Live migrate',
  cold: 'Cold move (downtime)',
  in_flight: 'Migrating',
  stopped: 'Stopped, stays',
  blocked: 'Blocked',
};

/** Counts per action, plus how many VMs actually have to move. */
export function planSummary(plan) {
  const out = { live: 0, cold: 0, in_flight: 0, stopped: 0, blocked: 0, moving: 0 };
  for (const i of plan?.items || []) out[i.action] = (out[i.action] || 0) + 1;
  out.moving = out.live + out.cold + out.in_flight;
  return out;
}

/**
 * Whether the confirm button may be enabled, and what to tell the operator when not.
 * Mirrors the server (which re-checks): no capacity is always a stop; blocked VMs need an explicit accept.
 */
export function startState(plan, { acceptBlocked = false } = {}) {
  if (!plan) return { ok: false, reason: 'Loading the plan…' };
  if (!plan.capacity_ok) {
    return { ok: false, reason: (plan.problems && plan.problems[0]) || 'Not enough capacity on the other nodes.' };
  }
  const s = planSummary(plan);
  if (s.blocked > 0 && !acceptBlocked) {
    return { ok: false, reason: `${s.blocked} VM${s.blocked === 1 ? '' : 's'} cannot be moved. Resolve them or accept leaving them on the node.` };
  }
  return { ok: true, reason: '' };
}

/** 0-100 for the evacuation bar; an empty node is complete. */
export function progressPct(status) {
  const total = status?.total || 0;
  if (!total) return status?.state === 'none' ? 0 : 100;
  return Math.max(0, Math.min(100, Math.round(((status.moved || 0) / total) * 100)));
}

/** Percent of RAM copied for one in-flight migration, or null when Kairon has not reported it. */
export function ramPct(m) {
  if (!m?.ramTotal) return null;
  return Math.max(0, Math.min(100, Math.round(((m.ramTransferred || 0) / m.ramTotal) * 100)));
}

export function memLabel(mib) {
  const n = Number(mib) || 0;
  return n >= 1024 ? `${(n / 1024).toFixed(n % 1024 === 0 ? 0 : 1)} GiB` : `${n} MiB`;
}

/** Items the operator should read first: blocked, then moves in execution order, stopped last. */
export function orderedItems(plan) {
  const rank = { blocked: 0, in_flight: 1, live: 2, cold: 3, stopped: 4 };
  return [...(plan?.items || [])].sort((a, b) => (rank[a.action] ?? 9) - (rank[b.action] ?? 9));
}

/** Node row decoration: only nodes that can be put into maintenance or are in it. */
export function nodeMaintenanceState(node, status) {
  if (status) return status.state;
  return node?.cordoned ? 'drained' : 'none';
}

/** Rebalance preview rows from the apply (dry-run) response. */
export function rebalanceRows(resp) {
  const plan = resp?.plan || {};
  return [
    ...(plan.accepted || []).map((a) => ({ vm: a.vm, from: a.from, to: a.to, note: a.reason, ok: true })),
    ...(plan.skipped || []).map((s) => ({ vm: s.vm, from: s.from, to: s.to, note: s.reason, ok: false })),
  ];
}

export function maintenanceError(e) {
  if (e?.status === 501) return 'Maintenance and rebalancing need the Kairon backend.';
  if (e?.status === 403) return 'Admin role required.';
  return e?.message || String(e);
}

/** Machines per node name, counted from the VM list (node endpoints do not report it for every backend). */
export function vmCountsByNode(vms) {
  const out = {};
  for (const v of vms || []) {
    const node = v?.node || v?.host || v?.node_name;
    if (node) out[node] = (out[node] || 0) + 1;
  }
  return out;
}

/** Host rows with their VM count taken from the VM list (the node endpoint reports 0 on some backends). */
export function withVmCounts(rows, vms) {
  const counts = vmCountsByNode(vms);
  return (rows || []).map((r) => (counts[r.name] != null ? { ...r, vms: counts[r.name] } : r));
}
