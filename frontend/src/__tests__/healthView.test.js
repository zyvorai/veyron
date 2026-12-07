import { describe, it, expect } from 'vitest';
import { sortChecks, summarize, fixOutcome, canPressFix } from '../healthView.js';

const c = (id, status) => ({ id, status });

describe('health view', () => {
  it('puts the worst first and keeps order within a status', () => {
    expect(sortChecks([c('a', 'ok'), c('b', 'fail'), c('c', 'warn'), c('d', 'fail')]).map((x) => x.id)).toEqual(['b', 'd', 'c', 'a']);
    expect(sortChecks(undefined)).toEqual([]);
  });

  it('writes one plain headline', () => {
    expect(summarize([]).tone).toBe('warn');
    expect(summarize([c('a', 'ok')])).toMatchObject({ tone: 'ok', headline: 'Everything is healthy.' });
    expect(summarize([c('a', 'warn'), c('b', 'ok')]).headline).toBe('One thing is worth a look.');
    expect(summarize([c('a', 'fail'), c('b', 'fail'), c('c', 'warn')])).toMatchObject({ tone: 'fail', headline: '2 things need fixing.' });
  });

  it('never reports a command as a success', () => {
    expect(fixOutcome({ ok: false, performed: false, command: 'sudo x', message: 'run it' }).kind).toBe('command');
    expect(fixOutcome({ ok: true, message: 'done' }).kind).toBe('done');
    expect(fixOutcome({ ok: false, message: 'nope' }).kind).toBe('error');
    expect(fixOutcome(null, new Error('boom'))).toEqual({ kind: 'error', message: 'boom' });
    expect(fixOutcome(null).kind).toBe('error');
  });

  it('safe fixes need an admin; commands are open to everyone', () => {
    expect(canPressFix('admin', { safe: true })).toBe(true);
    expect(canPressFix('write', { safe: true })).toBe(false);
    expect(canPressFix('readonly', { safe: false })).toBe(true);
    expect(canPressFix('admin', null)).toBe(false);
  });
});
