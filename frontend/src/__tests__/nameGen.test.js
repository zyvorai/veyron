import { describe, it, expect } from 'vitest';
import { generateName, seededRng, ADJECTIVES, ANIMALS } from '../nameGen.js';
import { machineNameError } from '../machineName.js';

describe('nameGen', () => {
  it('is deterministic for the same rng', () => {
    const a = generateName({ prefix: 'web', rng: seededRng(7) });
    const b = generateName({ prefix: 'web', rng: seededRng(7) });
    expect(a).toBe(b);
    expect(a).toMatch(/^web-[a-z]+-[a-z]+$/);
  });
  it('always passes machineNameError with room to spare', () => {
    const rng = seededRng(1);
    for (let i = 0; i < 5000; i += 1) {
      const n = generateName({ prefix: ['ubuntu', 'Windows 11', '', 'x'.repeat(80), '--a--'][i % 5], rng });
      expect(machineNameError(n)).toBe('');
      expect(n.length).toBeLessThanOrEqual(50);
    }
  });
  it('avoids taken names, falling back to a suffix', () => {
    const rng = seededRng(3);
    const first = generateName({ prefix: 'a', rng: seededRng(3) });
    const second = generateName({ prefix: 'a', taken: [first], rng });
    expect(second).not.toBe(first);
    const constant = () => 0;
    const base = generateName({ prefix: 'a', rng: constant });
    const out = generateName({ prefix: 'a', taken: [base, `${base}-2`], rng: constant });
    expect(out).toBe(`${base}-3`);
    const all = new Set(ADJECTIVES.flatMap((j) => ANIMALS.map((x) => `a-${j}-${x}`)));
    const free = generateName({ prefix: 'a', taken: all, rng: seededRng(9) });
    expect(all.has(free)).toBe(false);
    expect(machineNameError(free)).toBe('');
  });
  it('handles prefixes', () => {
    expect(generateName({ prefix: 'Web Server', rng: seededRng(2) })).toMatch(/^web-server-/);
    expect(generateName({ rng: seededRng(2) })).toMatch(/^[a-z]+-[a-z]+$/);
  });
  it('has clean word lists', () => {
    for (const list of [ADJECTIVES, ANIMALS]) {
      expect(new Set(list).size).toBe(list.length);
      expect(list.length).toBeGreaterThanOrEqual(55);
      list.forEach((w) => expect(w).toMatch(/^[a-z]{2,8}$/));
    }
    expect(ADJECTIVES.filter((w) => ANIMALS.includes(w))).toEqual([]);
  });
});
