import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi, mapVm } from '../api.js';
import { confirmDestroy } from '../destructive.js';
import {
  ACTION_OPTIONS, extendFields, leaseBody, leaseFields, leftText, mapHealth, mapLease, needAttention, summaryText,
} from '../leases.js';
import { NAV, RES_META } from '../resources.js';

describe('lease forms', () => {
  it('offers the delete action to admins only, and checks the inputs', () => {
    expect(leaseFields({ admin: false }).map((f) => f.name)).toEqual(['namespace', 'name', 'hours']);
    expect(leaseFields({ admin: true }).map((f) => f.name)).toEqual(['namespace', 'name', 'hours', 'action']);
    const f = Object.fromEntries(leaseFields({ admin: true }).map((x) => [x.name, x]));
    expect(f.hours.validate('0')).toBeTruthy();
    expect(f.hours.validate('8')).toBeNull();
    expect(f.hours.validate('9000')).toBeTruthy();
    expect(f.namespace.validate('all')).toBeTruthy();
    expect(f.name.validate('Web 1')).toBeTruthy();
    expect(ACTION_OPTIONS.map((o) => o.value)).toEqual(['stop', 'delete']);
    expect(extendFields()[0].name).toBe('hours');
  });

  it('sends delete only together with its confirmation', () => {
    expect(leaseBody({ hours: '8' })).toEqual({ hours: 8 });
    expect(leaseBody({ hours: '8', action: 'stop' })).toEqual({ hours: 8 });
    expect(leaseBody({ hours: '2', action: 'delete' })).toEqual({ hours: 2, action: 'delete', confirmDelete: true });
  });

  it('says how long is left', () => {
    expect(leftText(null)).toBe('—');
    expect(leftText(0)).toBe('ended');
    expect(leftText(90)).toBe('1m');
    expect(leftText(3 * 3600 + 1200)).toBe('3h 20m');
    expect(leftText(2 * 86400 + 4 * 3600)).toBe('2d 4h');
  });

  it('maps a lease to a table row', () => {
    const r = mapLease({ namespace: 'dev', name: 'a', expiresAt: '2026-12-20T12:00:00Z', action: 'delete', state: 'active', secondsLeft: 7200, protected: false });
    expect(r).toMatchObject({ id: 'dev/a', status: 'Active', left: '2h 0m', then: 'Delete' });
    expect(mapLease({ namespace: 'dev', name: 'a', state: 'expired', action: 'stop', protected: true }).status).toBe('Ended');
    expect(mapLease({ namespace: 'dev', name: 'a', state: 'expired', action: 'stop', protected: true }).note).toMatch(/Protected/);
    expect(mapLease({ namespace: 'dev', name: 'a', state: 'invalid', action: 'stop' }).status).toBe('Invalid');
  });

  it('shows the lease on the machine rows and has pages for leases and health', () => {
    expect(mapVm({ name: 'a', namespace: 'dev', lease_expires_at: '2026-12-20T12:00:00Z' }, 0).lease).not.toBe('—');
    expect(mapVm({ name: 'a', namespace: 'dev' }, 0).lease).toBe('—');
    expect(RES_META.vms.cols.some((c) => c[0] === 'lease')).toBe(true);
    const keys = NAV.flatMap((g) => g.items.map((i) => i[0]));
    expect(keys).toContain('leases');
    expect(keys).toContain('mhealth');
  });
});

describe('machine health rows', () => {
  const h = (name, score, grade, reasons = []) => ({ namespace: 'dev', name, score, grade, phase: 'Running', reasons, notes: [], repairs: [] });
  it('maps rows and picks the ones that need a look, worst first', () => {
    const rows = [h('ok', 100, 'healthy'), h('bad', 35, 'unhealthy', [{ signal: 'control', points: 30, detail: 'cannot control' }]), h('meh', 70, 'degraded')].map(mapHealth);
    expect(rows[1]).toMatchObject({ status: 'Unhealthy', why: 'cannot control' });
    expect(rows[0].why).toBe('Nothing wrong found');
    expect(needAttention(rows).map((r) => r.name)).toEqual(['bad', 'meh']);
  });

  it('summarises', () => {
    expect(summaryText({ total: 3, healthy: 1, degraded: 1, unhealthy: 1, averageScore: 63 })).toBe('1 healthy, 1 degraded, 1 unhealthy of 3 (average 63)');
    expect(summaryText({ total: 0 })).toBe('No machines.');
  });
});

describe('lease calls', () => {
  it('removing a lease goes through confirmDestroy, and sets and extends use PUT and POST', async () => {
    expect(api.clearLease).toBeUndefined();
    const spy = vi.spyOn(destructiveApi, 'clearLease').mockResolvedValue({});
    expect(await confirmDestroy({ title: 't', message: 'm' }, (d) => d.clearLease('dev', 'a'), { ask: async () => false })).toBe(false);
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
    const seen = [];
    const orig = globalThis.fetch;
    globalThis.fetch = vi.fn(async (url, opts) => {
      seen.push([opts.method || 'GET', url, opts.body ? JSON.parse(opts.body) : null]);
      return { ok: true, status: 200, text: async () => '{}' };
    });
    try {
      await api.setLease('dev', 'a', { hours: 8 });
      await api.extendLease('dev', 'a', { hours: 2 });
    } finally {
      globalThis.fetch = orig;
    }
    expect(seen).toEqual([
      ['PUT', '/api/v1/machines/dev/a/lease', { hours: 8 }],
      ['POST', '/api/v1/machines/dev/a/lease/extend', { hours: 2 }],
    ]);
  });
});
