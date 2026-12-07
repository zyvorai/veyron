import { describe, expect, it } from 'vitest';
import { createBody, parseCadence, protectionState, retentionLabel, scheduleAction, wholeNumber } from '../snapshotSchedules.js';

describe('snapshot schedule helpers', () => {
  it('parses daily, interval and cron input', () => {
    expect(parseCadence('daily 2:05').body).toEqual({ daily_at: '02:05' });
    expect(parseCadence('Daily at 23:30').body).toEqual({ daily_at: '23:30' });
    expect(parseCadence('every 6h').body).toEqual({ interval_seconds: 21600 });
    expect(parseCadence('every 30m').body).toEqual({ interval_seconds: 1800 });
    expect(parseCadence('every 2d').body).toEqual({ interval_seconds: 172800 });
    expect(parseCadence('0 2 * * *').body).toEqual({ cron: '0 2 * * *' });
  });

  it('rejects what cannot be a schedule', () => {
    expect(parseCadence('').error).toBeTruthy();
    expect(parseCadence('daily 25:00').error).toMatch(/HH:MM/);
    expect(parseCadence('every 0m').error).toMatch(/shortest/);
    expect(parseCadence('whenever').error).toMatch(/Use/);
  });

  it('builds a create body with retention', () => {
    expect(createBody({ ns: 'prod', vm: 'web', cadenceText: 'daily 02:00', keep: '7', days: '14' }).body).toEqual({
      namespace: 'prod', vm_name: 'web', daily_at: '02:00', max_snapshots: 7, retention_days: 14,
    });
    expect(createBody({ ns: 'p', vm: 'w', cadenceText: 'every 1h', keep: '', days: '0' }).body).toEqual({
      namespace: 'p', vm_name: 'w', interval_seconds: 3600, max_snapshots: 0,
    });
    expect(createBody({ ns: 'p', vm: 'w', cadenceText: 'nope', keep: '1' }).error).toBeTruthy();
    expect(wholeNumber('-3')).toBeNull();
    expect(wholeNumber(' 4 ')).toBe(4);
  });

  it('summarises protection', () => {
    expect(protectionState(null).label).toBe('Unknown');
    expect(protectionState({ protected: false, schedules: [] }).label).toBe('Not protected');
    expect(protectionState({ protected: true, schedules: [{ enabled: false }] }).label).toBe('Paused');
    expect(protectionState({ protected: true, schedules: [{ enabled: true, last_status: 'error', last_error: 'csi' }] })).toMatchObject({ label: 'Last run failed', detail: 'csi' });
    expect(protectionState({ protected: true, schedules: [{ enabled: true, last_status: 'ok', cron: 'daily at 02:00 UTC' }] })).toMatchObject({ label: 'Protected', detail: 'daily at 02:00 UTC' });
  });

  it('words retention and maps actions', () => {
    expect(retentionLabel({ max_snapshots: 7, retention_days: 14 })).toBe('keep last 7, 14 days');
    expect(retentionLabel({ retention_days: 1 })).toBe('keep 1 day');
    expect(retentionLabel({})).toBe('keep all');
    expect(scheduleAction('run')).toEqual({ method: 'POST', suffix: '/run' });
    expect(scheduleAction('pause').body).toEqual({ enabled: false });
    expect(scheduleAction('unpause').body).toEqual({ enabled: true });
    expect(scheduleAction('delete')).toBeNull();
  });
});
