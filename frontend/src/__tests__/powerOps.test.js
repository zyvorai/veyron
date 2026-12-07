import { describe, expect, it } from 'vitest';
import {
  POWER_TIMEOUT_MS, ackOps, beginOps, decorateRows, dropOps, reconcileOps, timeoutMessage,
} from '../powerOps.js';
import { vmActions } from '../vmActions.js';

const row = (status) => ({ id: 'default/web', name: 'web', status });
const start = (action) => beginOps(new Map(), [row('Running')], action, 1000);

describe('a power request in flight', () => {
  it('disables every power button until it finishes', () => {
    const a = vmActions('Running', { pending: 'Restarting…' });
    for (const k of ['stop', 'restart', 'pause']) {
      expect(a[k]).toMatchObject({ visible: true, enabled: false });
      expect(a[k].why).toContain('Restarting…');
    }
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
