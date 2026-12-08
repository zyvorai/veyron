import { describe, expect, it } from 'vitest';
import {
  POWER_TIMEOUT_MS, ackOps, beginOps, decorateRows, dropOps, reconcileOps, timeoutMessage,
  failureMessage, mayOvertake,
} from '../powerOps.js';
import { remedyFor } from '../remedies.js';
import { vmActions } from '../vmActions.js';

const row = (status) => ({ id: 'default/web', name: 'web', status });
const start = (action) => beginOps(new Map(), [row('Running')], action, 1000);

describe('a power request in flight', () => {
  it('disables every power button until it finishes', () => {
    const a = vmActions('Running', { pending: 'Pausing…' });
    for (const k of ['stop', 'restart', 'pause']) {
      expect(a[k]).toMatchObject({ visible: true, enabled: false });
      expect(a[k].why).toContain('Pausing…');
    }
  });

  it('keeps Stop available during a restart, also once the machine reads halted', () => {
    for (const phase of ['Running', 'Halted']) {
      const a = vmActions(phase, { pending: 'Restarting…' });
      expect(a.stop).toMatchObject({ visible: true, enabled: true });
      expect(a.restart.enabled).toBe(false);
    }
    expect(mayOvertake('stop', 'restart')).toBe(true);
    expect(mayOvertake('start', 'restart')).toBe(false);
  });

  it('is neither done nor late while the server is still restarting', () => {
    const ops = ackOps(start('restart'), ['default/web'], 2000);
    const busy = { ...row('Running'), powerTask: { operation: 'restart', phase: 'stopping' } };
    expect(reconcileOps(ops, [busy], 3000, 2000 + POWER_TIMEOUT_MS * 2).ops).toBe(ops);
  });

  it('ends as a failure that gives the reason', () => {
    const ops = ackOps(start('restart'), ['default/web'], 2000);
    const bad = { ...row('Halted'), powerTask: { operation: 'restart', phase: 'failed', reason: 'it did not stop' } };
    const out = reconcileOps(ops, [bad], 3000, 3000);
    expect(out.ops.size).toBe(0);
    expect(failureMessage(out.failed[0])).toContain('it did not stop');
  });

  it('shows Restarting… for a restart this browser did not ask for', () => {
    const busy = { ...row('Running'), powerTask: { operation: 'restart', phase: 'stopping' } };
    expect(decorateRows([busy], new Map())[0]).toMatchObject({ status: 'Restarting…', baseStatus: 'Running' });
  });

  it('offers a one-click Start after a failed restart', () => {
    const off = { ...row('Halted'), ns: 'default', powerTask: { operation: 'restart', phase: 'failed', reason: 'why' } };
    const remedy = remedyFor('VirtualMachine', off, {});
    expect(remedy.title).toBe('Restart failed: web is OFF');
    expect(remedy.explain).toBe('why');
    expect(remedy.actions[0]).toMatchObject({ id: 'start-vm', vm: 'web' });
  });

  it('is shown as a transitional status on that machine only', () => {
    const rows = decorateRows([row('Running'), { id: 'default/db', status: 'Running' }], start('pause'));
    expect(rows[0]).toMatchObject({ status: 'Pausing…', baseStatus: 'Running', powerOp: 'Pausing…' });
    expect(rows[1].status).toBe('Running');
  });

  it('does not end before the server answers, however the list looks', () => {
    const ops = start('restart');
    expect(reconcileOps(ops, [row('Running')], 5000, 5000).ops).toBe(ops);
  });

  it('ignores a list requested before the answer (a stale Running is not a finished restart)', () => {
    const ops = ackOps(start('restart'), ['default/web'], 2000);
    expect(reconcileOps(ops, [row('Running')], 1500, 2100).ops.size).toBe(1);
    expect(reconcileOps(ops, [row('Stopped')], 2500, 2600).ops.size).toBe(1);
    const out = reconcileOps(ops, [row('Running')], 3000, 3100);
    expect(out.ops.size).toBe(0);
    expect(out.reached[0].action).toBe('restart');
  });

  it.each([['pause', 'Paused'], ['unpause', 'Running'], ['stop', 'Stopped'], ['start', 'Running']])('%s ends at %s', (action, status) => {
    const ops = ackOps(start(action), ['default/web'], 2000);
    expect(reconcileOps(ops, [row(status)], 2500, 2600).ops.size).toBe(0);
  });

  it('gives up with a message naming what the machine still reports', () => {
    const ops = ackOps(start('pause'), ['default/web'], 2000);
    const out = reconcileOps(ops, [row('Running')], 3000, 2000 + POWER_TIMEOUT_MS);
    expect(out.ops.size).toBe(0);
    expect(timeoutMessage(out.timedOut[0])).toMatch(/web .*pausing.*still reports Running/);
  });

  it('is dropped when the request fails', () => {
    expect(dropOps(start('stop'), ['default/web']).size).toBe(0);
  });
});
