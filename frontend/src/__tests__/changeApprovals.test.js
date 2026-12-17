import { describe, expect, it } from 'vitest';
import {
  calendarRows, canCancel, canExecute, changeBody, changeFields, decideState, executeBody, executeConfirmText, executeFields,
  failedChecks, groupByDay, modeInfo, policyFields, rejectFields, scopeText, statusInfo, whenText, windowBody, windowFields, windowToInput,
} from '../changeApprovals.js';
import { normalizeField, validateForm } from '../dialogCore.js';

const form = (fields, values) => validateForm(fields.map(normalizeField), values);

describe('change request form', () => {
  it('needs a machine as namespace/name and a reason', () => {
    const f = changeFields();
    expect(form(f, { action: 'vm.stop', machine: 'db1', reason: 'patch' }).errors.machine).toMatch(/namespace\/name/);
    expect(form(f, { action: 'vm.stop', machine: 'prod/db1', reason: '' }).ok).toBe(false);
    expect(form(f, { action: 'vm.stop', machine: 'prod/db1', reason: 'kernel update', expiry_hours: '72' }).ok).toBe(true);
    expect(form(f, { action: 'vm.stop', machine: 'prod/db1', reason: 'kernel update', expiry_hours: '0' }).ok).toBe(false);
    expect(form(f, { action: 'vm.stop', machine: 'prod/db1', reason: 'kernel update', planned_start: 'tomorrow' }).ok).toBe(false);
  });

  it('builds the API body, adding the node only for a migration', () => {
    const base = { machine: 'prod/db1', reason: ' kernel update ', target_node: 'n2', expiry_hours: '24', planned_start: '', planned_end: '' };
    expect(changeBody({ ...base, action: 'vm.stop' })).toEqual({ action: 'vm.stop', namespace: 'prod', name: 'db1', reason: 'kernel update', expiryHours: 24 });
    expect(changeBody({ ...base, action: 'vm.migrate' }).targetNode).toBe('n2');
    expect(changeBody({ ...base, action: 'vm.stop', planned_start: '2026-02-01T22:00:00Z', planned_end: '2026-02-01T23:00:00Z' }).plannedEnd).toBe('2026-02-01T23:00:00Z');
  });
});

describe('who may decide', () => {
  const req = { status: 'pending', requestedBy: 'alice' };
  it('never the requester, and only an admin', () => {
    expect(decideState(req, 'alice', true).ok).toBe(false);
    expect(decideState(req, 'alice', true).why).toMatch(/different/);
    expect(decideState(req, 'bob', false).ok).toBe(false);
    expect(decideState(req, 'bob', true).ok).toBe(true);
    expect(decideState({ ...req, status: 'approved' }, 'bob', true).ok).toBe(false);
  });
  it('runs only approved requests, for admins', () => {
    expect(canExecute({ status: 'approved' }, true)).toBe(true);
    expect(canExecute({ status: 'approved' }, false)).toBe(false);
    expect(canExecute({ status: 'pending' }, true)).toBe(false);
  });
  it('lets the requester or an admin cancel an open request', () => {
    expect(canCancel(req, 'alice', false)).toBe(true);
    expect(canCancel(req, 'bob', false)).toBe(false);
    expect(canCancel(req, 'bob', true)).toBe(true);
    expect(canCancel({ ...req, status: 'executed' }, 'alice', true)).toBe(false);
  });
});

describe('execute and reject forms', () => {
  it('needs the typed confirmation', () => {
    const f = executeFields('cr-1');
    expect(executeConfirmText('cr-1')).toBe('EXECUTE cr-1');
    expect(form(f, { confirm: 'execute cr-1' }).ok).toBe(false);
    expect(form(f, { confirm: ' EXECUTE cr-1 ' }).ok).toBe(true);
    expect(executeBody({ confirm: ' EXECUTE cr-1 ' })).toEqual({ dryRun: false, confirm: 'EXECUTE cr-1' });
  });
  it('wants a reason to reject', () => {
    expect(form(rejectFields(), { comment: '' }).ok).toBe(false);
    expect(form(rejectFields(), { comment: 'not this week' }).ok).toBe(true);
  });
  it('lists only the failed re-checks', () => {
    expect(failedChecks({ checks: [{ ok: true, detail: 'a' }, { ok: false, detail: 'b' }] })).toEqual(['b']);
    expect(failedChecks(null)).toEqual([]);
  });
  it('labels statuses', () => {
    expect(statusInfo('pending').tone).toBe('warn');
    expect(statusInfo('executed').tone).toBe('ok');
    expect(statusInfo('what').label).toBe('what');
  });
});

describe('maintenance window form', () => {
  it('validates the name, time and days', () => {
    const f = windowFields();
    const ok = { name: 'sat-night', kind: 'recurring', timezone: 'Asia/Kolkata', days: 'sat', start_time: '22:00', duration_minutes: '120' };
    expect(form(f, ok).ok).toBe(true);
    expect(form(f, { ...ok, name: 'Bad Name' }).ok).toBe(false);
    expect(form(f, { ...ok, days: 'funday' }).ok).toBe(false);
    expect(form(f, { ...ok, start_time: '25:00' }).ok).toBe(false);
    expect(form(f, { ...ok, duration_minutes: '0' }).ok).toBe(false);
    expect(form(f, { ...ok, labels: 'tier' }).ok).toBe(false);
    expect(form(f, { ...ok, labels: 'tier=db' }).ok).toBe(true);
  });
  it('builds a recurring or a one-off body with scope', () => {
    const rec = windowBody({
      name: 'w', kind: 'recurring', timezone: 'UTC', days: 'Sat, sun', start_time: '22:00', duration_minutes: '60',
      namespaces: 'prod, dev', labels: 'tier=db', nodes: '', description: '',
    });
    expect(rec).toMatchObject({ days: ['sat', 'sun'], startTime: '22:00', durationMinutes: 60 });
    expect(rec.scope).toEqual({ namespaces: ['prod', 'dev'], labels: { tier: 'db' }, nodes: [] });
    const one = windowBody({ name: 'w', kind: 'oneoff', timezone: 'Europe/Berlin', starts_at: '2026-02-01T22:00', ends_at: '2026-02-02T02:00' });
    expect(one).toMatchObject({ startsAt: '2026-02-01T22:00', endsAt: '2026-02-02T02:00' });
    expect(one.startTime).toBeUndefined();
  });
  it('describes scope and time', () => {
    expect(scopeText({ namespaces: [], labels: {}, nodes: [] })).toBe('Everything');
    expect(scopeText({ namespaces: ['prod'], labels: { tier: 'db' }, nodes: ['n1'] })).toBe('namespaces prod; nodes n1; tier=db');
    expect(whenText({ kind: 'recurring', days: ['sat'], startTime: '22:00', timezone: 'UTC', durationMinutes: 150 })).toBe('sat at 22:00 (UTC) for 2h30m');
    expect(whenText({ kind: 'recurring', days: [], startTime: '01:00', timezone: 'UTC', durationMinutes: 30 })).toMatch(/^every day/);
  });
});

describe('calendar list', () => {
  const row = (name, next, openNow = false) => ({ window: { name }, openNow, next: next ? { startsAt: next } : null });
  it('puts open windows first, then the soonest, then those that never open', () => {
    const rows = calendarRows([row('c', null), row('b', '2026-03-02T10:00:00Z'), row('a', '2026-03-01T10:00:00Z'), row('open', '2026-03-09T10:00:00Z', true)]);
    expect(rows.map((r) => r.window.name)).toEqual(['open', 'a', 'b', 'c']);
  });
  it('groups upcoming openings by day', () => {
    const g = groupByDay([row('a', '2026-03-01T10:00:00Z'), row('b', '2026-03-01T12:00:00Z'), row('c', '2026-03-02T10:00:00Z')], 'en-US');
    expect(g.length).toBe(2);
    expect(g[0].rows.length).toBe(2);
  });
  it('explains the policy', () => {
    expect(modeInfo('enforce').tone).toBe('warn');
    expect(modeInfo('advisory').label).toBe('Advisory');
    expect(form(policyFields('enforce'), { confirm: 'enforce' }).ok).toBe(false);
    expect(form(policyFields('enforce'), { confirm: 'ENFORCE' }).ok).toBe(true);
  });
});

describe('editing a stored window', () => {
  it('sends only the fields the API accepts', () => {
    const w = { name: 'w', description: '', kind: 'recurring', enabled: true, timezone: 'UTC', days: ['sat'], startTime: '22:00', durationMinutes: 60, startsAt: '', endsAt: '', scope: {}, createdBy: 'a', createdAt: 'x', updatedAt: 'y' };
    const body = windowToInput(w, false);
    expect(body.enabled).toBe(false);
    expect(body.createdBy).toBeUndefined();
    expect(body.startsAt).toBeUndefined();
    expect(windowToInput({ ...w, kind: 'oneoff', startsAt: 'a', endsAt: 'b' }).startTime).toBeUndefined();
  });
});
