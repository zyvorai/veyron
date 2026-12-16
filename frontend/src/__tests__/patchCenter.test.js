import { describe, expect, it } from 'vitest';
import {
  APPLY_NOTE, checkRows, inventoryHeadline, inventoryRows, leftOutLabel, numbersText, parseDays, patchStatusInfo, planHeadline, planRequest,
  upgradeQuery, verdictInfo,
} from '../patchCenter.js';
import { NAV, CHAPTER_PAGES, FULL_BLEED_PAGES } from '../resources.js';

const form = (over = {}) => ({ namespace: '', securityOnly: false, allowWithoutSnapshot: false, maxConcurrency: '', windowDays: '', windowStart: '', windowMinutes: '120', windowTimezone: 'UTC', ...over });

describe('patch plan request', () => {
  it('sends only what was filled in', () => {
    expect(planRequest(form())).toEqual({ security_only: false, allow_without_snapshot: false });
    expect(planRequest(form({ namespace: ' prod ', securityOnly: true, maxConcurrency: '3' }))).toEqual({
      namespace: 'prod', security_only: true, allow_without_snapshot: false, max_concurrency: 3,
    });
    expect(planRequest(form({ namespace: 'all' })).namespace).toBeUndefined();
  });

  it('builds a window hint and refuses bad ones', () => {
    const b = planRequest(form({ windowDays: 'Sat, sunday', windowStart: '02:00', windowMinutes: '90' }));
    expect(b.window).toEqual({ days: ['sat', 'sun'], start: '02:00', duration_minutes: 90, timezone: 'UTC' });
    expect(() => planRequest(form({ windowStart: '25:00' }))).toThrow(/HH:MM/);
    expect(() => planRequest(form({ windowStart: '02:00', windowMinutes: '5' }))).toThrow(/15 to 1440/);
    expect(() => planRequest(form({ maxConcurrency: '0' }))).toThrow(/1 to 20/);
    expect(() => parseDays('funday')).toThrow(/weekday/);
    expect(parseDays('')).toEqual([]);
  });
});

describe('upgrade query', () => {
  it('defaults to k3s and validates the backup age', () => {
    expect(upgradeQuery({})).toBe('component=k3s');
    expect(upgradeQuery({ component: 'kairon', target: ' v0.10.0 ', backupHours: '48' })).toBe('component=kairon&target=v0.10.0&backup_max_age_hours=48');
    expect(() => upgradeQuery({ backupHours: '0' })).toThrow(/1 to 8760/);
  });
});

describe('wording', () => {
  it('shows an unread machine as unknown and a gated one with its reason', () => {
    const status = {
      summary: { machines: 2, capable: 1, gated: 1, unknown: 1, current: 0, updates: 0, security: 0 },
      machines: [
        { namespace: 'p', name: 'a', phase: 'Running', node: 'n1', os_family: 'unknown', capable: true, patch_status: 'unknown', detail: 'never read', gated_by: [], rollback: 'disk' },
        { namespace: 'p', name: 'w', phase: 'Running', node: null, os_family: 'windows', capable: false, patch_status: 'unknown', detail: 'x', gated_by: ['Windows guest'], rollback: 'none' },
      ],
    };
    const rows = inventoryRows(status);
    expect(rows[0].state.label).toBe('Unknown');
    expect(rows[1].detail).toBe('Gated: Windows guest');
    expect(rows[1].node).toBe('—');
    expect(inventoryHeadline(status)).toMatch(/1 gated/);
    expect(patchStatusInfo('nonsense').label).toBe('Unknown');
  });

  it('names the check results and the verdict', () => {
    const report = { checks: [{ id: 'nodes_ready', title: 'Node readiness', status: 'fail', reason: '1 of 2 not Ready', numbers: { nodes: 2, not_ready: ['b'], cordoned: [] } }] };
    const [r] = checkRows(report);
    expect(r.status).toEqual({ label: 'Fail', tone: 'err' });
    expect(r.numbers).toBe('nodes: 2; not ready: b');
    expect(verdictInfo('no-go').label).toBe('No-go');
    expect(verdictInfo('incomplete').tone).toBe('warn');
    expect(numbersText(null)).toBe('');
  });

  it('keeps the plan hash short and says apply is not implemented', () => {
    expect(planHeadline({ summary: 'S.', plan_hash: 'abcdef0123456789' })).toBe('S. Plan hash abcdef012345.');
    expect(APPLY_NOTE).toMatch(/not implemented/);
    expect(leftOutLabel('unread')).toBe('Needs a check');
  });
});

describe('navigation', () => {
  it('lists Patch Center under Operations as a chapter page', () => {
    const ops = NAV.find((g) => g.g === 'Operations');
    expect(ops.items.some((i) => i[0] === 'patchcenter' && i[1] === 'Patch Center')).toBe(true);
    expect(CHAPTER_PAGES.has('patchcenter')).toBe(true);
    expect(FULL_BLEED_PAGES.has('patchcenter')).toBe(true);
  });
});
