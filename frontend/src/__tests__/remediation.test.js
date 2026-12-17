import { describe, expect, it } from 'vitest';
import {
  REMEDIATION_CONFIRM, REMEDIATION_NOTE, enableBody, enableFields, engineInfo, engineLine, outcomeInfo, ruleLimits, toggledRule, whyLabel,
} from '../remediation.js';
import { validateForm, normalizeField } from '../dialogCore.js';

const form = (fields, values) => validateForm(fields.map(normalizeField), values);

describe('remediation', () => {
  it('says plainly that it is mock-only', () => {
    expect(REMEDIATION_NOTE).toMatch(/Not verified on hardware/);
  });

  it('needs the typed confirmation to go live and none for a dry run', () => {
    expect(form(enableFields(), { confirm: '' }).ok).toBe(false);
    expect(form(enableFields(), { confirm: 'enable remediation' }).ok).toBe(false);
    expect(form(enableFields(), { confirm: ` ${REMEDIATION_CONFIRM} ` }).ok).toBe(true);
    expect(enableBody('live', { confirm: ` ${REMEDIATION_CONFIRM} ` })).toEqual({ mode: 'live', confirm: REMEDIATION_CONFIRM });
    expect(enableBody('dry-run')).toEqual({ mode: 'dry-run' });
  });

  it('words every engine state and outcome', () => {
    expect(engineInfo('off')).toMatchObject({ label: 'Off', tone: 'err' });
    expect(engineInfo('dry-run').tone).toBe('warn');
    expect(engineInfo('live').tone).toBe('ok');
    expect(engineInfo('tripped').label).toBe('Tripped');
    expect(engineInfo('x').label).toBe('x');
    expect(outcomeInfo('would_do').label).toBe('Would do');
    expect(outcomeInfo('skipped').tone).toBe('warn');
    expect(whyLabel('rate_global')).toBe('Hourly limit');
    expect(whyLabel('whatever')).toBe('whatever');
  });

  it('words deferred decisions and the per-rule limits', () => {
    expect(outcomeInfo('deferred')).toEqual({ label: 'Deferred', tone: 'warn' });
    expect(whyLabel('outside_window')).toBe('Outside maintenance window');
    expect(whyLabel('rate_rule')).toBe('Rule hourly limit');
    expect(ruleLimits({})).toBe('');
    expect(ruleLimits({ max_per_hour: 2, cooldown_secs: 1800, breaker_failures: 3, failures_in_a_row: 1 }))
      .toBe('2/hour, 1800s cooldown, breaker after 3 failure(s) (1 so far)');
  });

  it('flips a rule without touching the rest of it', () => {
    const rule = { name: 'a', enabled: false, trigger: { kind: 'health_below', score: 40, for_minutes: 5 }, action: { kind: 'restart' } };
    expect(toggledRule({ rule }, true)).toEqual({ ...rule, enabled: true });
  });

  it('summarises the engine in one line', () => {
    expect(engineLine({ last_tick: null, actions_last_hour: 0 })).toBe('No pass yet · 0 action(s) in the last hour.');
    expect(engineLine({ last_tick: 't', actions_last_hour: 2, awaiting_verification: 1, consecutive_failures: 2 }))
      .toBe('Last pass t · 2 action(s) in the last hour · 1 awaiting a check · 2 failure(s) in a row.');
  });
});
