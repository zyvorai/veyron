import { describe, it, expect } from 'vitest';
import { percentText, budgetText, burnText, machinesText, scopeNote, worstBurn, breachedCount } from '../sloView.js';

const excluded = { stopped: 1, paused: 0, deleting: 0 };

describe('SLO figures', () => {
  it('shows budget as a share of the budget and says when it is overspent', () => {
    expect(budgetText(100, false)).toBe('100%');
    expect(budgetText(0, true)).toBe('0% (overspent)');
    expect(budgetText(100, true)).toBe('100% (overspent)');
  });
  it('shows a dash, not zero, for what cannot be known', () => {
    expect(budgetText(null, false)).toBe('—');
    expect(percentText(null)).toBe('—');
    expect(burnText(undefined)).toBe('—');
    expect(machinesText({})).toBe('—');
  });
  it('does not round a miss up to 100%', () => {
    expect(percentText(99.96)).toBe('99.96%');
  });
});

describe('scopeNote', () => {
  it('names what was excluded', () => {
    expect(scopeNote({ eligible_machines: 2, excluded })).toBe('Only machines that are meant to be running count. Not counted: 1 stopped.');
  });
  it('explains a missing number when nothing is eligible', () => {
    expect(scopeNote({ eligible_machines: 0, excluded })).toMatch(/cannot be measured\. Not counted: 1 stopped\./);
  });
});

describe('summary stats', () => {
  it('is null when nothing is measurable', () => {
    expect(worstBurn([{ burn_rate: null }])).toBeNull();
    expect(breachedCount([{ current: null, status: 'no_data' }])).toBeNull();
  });
  it('counts objectives below target, including at risk', () => {
    expect(breachedCount([{ current: 99.5, status: 'at_risk' }, { current: 100, status: 'met' }])).toBe(1);
    expect(breachedCount([])).toBe(0);
    expect(worstBurn([{ burn_rate: 0 }, { burn_rate: 333.33 }])).toBe(333.33);
  });
});
