import { describe, expect, it } from 'vitest';
import {
  memLabel,
  nodeMaintenanceState,
  vmCountsByNode,
  withVmCounts,
  orderedItems,
  planSummary,
  progressPct,
  ramPct,
  rebalanceRows,
  startState,
  stateInfo,
} from '../maintenance.js';

const item = (name, action) => ({ name, namespace: 'd', action });

describe('maintenance helpers', () => {
  it('summarises a plan by action', () => {
    const s = planSummary({ items: [item('a', 'live'), item('b', 'live'), item('c', 'cold'), item('d', 'blocked'), item('e', 'stopped')] });
    expect(s).toMatchObject({ live: 2, cold: 1, blocked: 1, stopped: 1, moving: 3 });
    expect(planSummary(null).moving).toBe(0);
  });

  it('refuses to start without capacity, whatever else is ticked', () => {
    const plan = { capacity_ok: false, problems: ['not enough free memory'], items: [item('a', 'blocked')] };
    expect(startState(plan, { acceptBlocked: true })).toEqual({ ok: false, reason: 'not enough free memory' });
  });

  it('needs an explicit accept for blocked VMs', () => {
    const plan = { capacity_ok: true, items: [item('a', 'blocked'), item('b', 'live')] };
    expect(startState(plan).ok).toBe(false);
    expect(startState(plan).reason).toMatch(/1 VM cannot be moved/);
    expect(startState(plan, { acceptBlocked: true }).ok).toBe(true);
    expect(startState({ capacity_ok: true, items: [item('b', 'live')] }).ok).toBe(true);
    expect(startState(null).ok).toBe(false);
  });

  it('computes progress and RAM copy percentages', () => {
    expect(progressPct({ state: 'draining', total: 4, moved: 1 })).toBe(25);
    expect(progressPct({ state: 'drained', total: 0, moved: 0 })).toBe(100);
    expect(progressPct({ state: 'none', total: 0 })).toBe(0);
    expect(progressPct({ total: 2, moved: 5 })).toBe(100);
    expect(ramPct({ ramTotal: 200, ramTransferred: 50 })).toBe(25);
    expect(ramPct({})).toBeNull();
  });

  it('orders blocked first, stopped last', () => {
    const names = orderedItems({ items: [item('s', 'stopped'), item('l', 'live'), item('b', 'blocked'), item('c', 'cold')] }).map((i) => i.name);
    expect(names).toEqual(['b', 'l', 'c', 's']);
  });

  it('labels states and memory', () => {
    expect(stateInfo('draining').label).toBe('Evacuating');
    expect(stateInfo('weird').label).toBe('In service');
    expect(memLabel(2048)).toBe('2 GiB');
    expect(memLabel(1536)).toBe('1.5 GiB');
    expect(memLabel(512)).toBe('512 MiB');
  });

  it('uses the server state when known, cordon otherwise', () => {
    expect(nodeMaintenanceState({ cordoned: true }, { state: 'draining' })).toBe('draining');
    expect(nodeMaintenanceState({ cordoned: true }, null)).toBe('drained');
    expect(nodeMaintenanceState({ cordoned: false }, null)).toBe('none');
  });

  it('flattens a rebalance dry run into rows', () => {
    const rows = rebalanceRows({ plan: { accepted: [{ vm: 'd/a', from: 'n1', to: 'n2', reason: 'hot' }], skipped: [{ vm: 'd/b', from: 'n1', to: 'n3', reason: 'cordoned' }] } });
    expect(rows).toEqual([
      { vm: 'd/a', from: 'n1', to: 'n2', note: 'hot', ok: true },
      { vm: 'd/b', from: 'n1', to: 'n3', note: 'cordoned', ok: false },
    ]);
    expect(rebalanceRows(null)).toEqual([]);
  });
});

describe('vmCountsByNode', () => {
  it('counts machines per host', () => {
    expect(vmCountsByNode([{ node: 'a' }, { node: 'a' }, { host: 'b' }, { name: 'pending' }])).toEqual({ a: 2, b: 1 });
    expect(vmCountsByNode(undefined)).toEqual({});
  });
});

describe('withVmCounts', () => {
  it('replaces a host row VM count with the count from the VM list', () => {
    const rows = [{ name: 'n1', vms: 0 }, { name: 'n2', vms: 7 }];
    const out = withVmCounts(rows, [{ node: 'n1' }, { node: 'n1' }]);
    expect(out[0].vms).toBe(2);
    expect(out[1].vms).toBe(7);
  });
});
