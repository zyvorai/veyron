import { describe, expect, it } from 'vitest';
import { chosenRules, cidrPrefix, inCidr, initialPicks, isWideRule, planSuggestion, ruleImpact, suggestionBlocker, suggestionRows } from '../networkAccess.js';

const r = (cidr, port, proto = 'tcp', note = '') => ({ cidr, proto, port, note });

describe('wide rules', () => {
  it('parses prefixes', () => {
    expect(cidrPrefix('10.0.0.0/8')).toBe(8);
    expect(cidrPrefix('1.2.3.4')).toBe(32);
    expect(cidrPrefix('nope')).toBeNaN();
  });
  it('flags wider than /16, including 0.0.0.0/0 and garbage', () => {
    expect(isWideRule(r('0.0.0.0/0'))).toBe(true);
    expect(isWideRule(r('10.0.0.0/8'))).toBe(true);
    expect(isWideRule(r('10.1.0.0/16'))).toBe(false);
    expect(isWideRule(r('1.2.3.4/32'))).toBe(false);
    expect(isWideRule(r('x'))).toBe(true);
  });
  it('inCidr', () => {
    expect(inCidr('10.1.2.3', '10.1.0.0/16')).toBe(true);
    expect(inCidr('10.2.2.3', '10.1.0.0/16')).toBe(false);
    expect(inCidr('9.9.9.9', '0.0.0.0/0')).toBe(true);
  });
});

describe('suggestionRows', () => {
  const flows = [{ dst: '93.184.216.34', port: 443, proto: 'tcp', packets: 7, audit: true }];
  it('drops loopback, existing, platform and duplicate rules, labels notes, unticks wide', () => {
    const rows = suggestionRows(
      [r('127.0.0.1/32', 80), r('10.0.0.1/32', 53), r('10.9.9.9/32', 5151), r('93.184.216.34/32', 443), r('93.184.216.34/32', 443), r('0.0.0.0/0', 443)],
      [r('10.0.0.1/32', 53)],
      [r('10.9.9.9/32', 5151)],
      flows,
    );
    expect(rows.map((x) => x.rule.cidr)).toEqual(['93.184.216.34/32', '0.0.0.0/0']);
    expect(rows[0].note).toContain('93.184.216.34:443');
    expect(rows[0].packets).toBe(7);
    expect(rows[1].wide).toBe(true);
    expect(initialPicks(rows)).toEqual({ [rows[0].key]: true, [rows[1].key]: false });
  });
  it('keeps the server note over the generated one', () => {
    expect(suggestionRows([r('1.1.1.1/32', 53, 'udp', 'dns')], [], [], [])[0].note).toBe('dns');
  });
  it('empty input gives no rows', () => {
    expect(suggestionRows([], [], [], [])).toEqual([]);
    expect(suggestionRows(undefined, undefined, undefined, undefined)).toEqual([]);
  });
});

describe('plan', () => {
  const rows = suggestionRows([r('1.1.1.1/32', 443), r('8.8.0.0/15', 443)], [], [], []);
  it('only ticked rows are applied, notes edited, mode change stated', () => {
    const picks = initialPicks(rows);
    const chosen = chosenRules(rows, picks, { [rows[0].key]: ' mirror ' });
    expect(chosen).toHaveLength(1);
    expect(chosen[0].note).toBe('mirror');
    const plan = planSuggestion({ mode: 'audit', rules: [] }, [r('10.0.0.5/32', 5151)], chosen);
    expect(plan.modeChange).toEqual({ from: 'audit', to: 'allowlist' });
    expect(plan.rules.map((x) => x.cidr)).toEqual(['10.0.0.5/32', '1.1.1.1/32']);
    expect(plan.platformAdded).toHaveLength(1);
  });
  it('no mode change when already an allow-list; nothing ticked blocks apply', () => {
    const plan = planSuggestion({ mode: 'allowlist', rules: [r('2.2.2.2/32', 1)] }, [], []);
    expect(plan.modeChange).toBeNull();
    expect(suggestionBlocker(plan)).not.toBe('');
    expect(suggestionBlocker(planSuggestion({ mode: 'audit', rules: [] }, [], []))).toBe('');
  });
  it('describes impact', () => {
    expect(ruleImpact(rows[1]).allows).toContain('addresses');
    expect(ruleImpact(rows[0]).ifUnticked).toContain('No matching flow');
  });
});
