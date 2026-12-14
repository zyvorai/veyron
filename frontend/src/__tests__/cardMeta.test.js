import { describe, expect, it } from 'vitest';
import { cardMeta } from '../resources.js';

const cols = [['name', 'Name'], ['status', 'Status'], ['cpu', 'vCPU', 'n'], ['mem', 'Memory', 'n'], ['disk', 'Disk', 'n', ' GiB']];

describe('grid card summary', () => {
  it('puts the column label on a bare number but not on a value with a unit', () => {
    const m = cardMeta(cols, { cpu: '2', mem: '4 GiB', disk: 20 });
    expect(m.text).toBe('vCPU 2 · 4 GiB · 20 GiB');
  });
  it('spells every value out with its label for the hover title', () => {
    expect(cardMeta(cols, { cpu: '2', mem: '4 GiB', disk: 20 }).full).toBe('vCPU: 2 · Memory: 4 GiB · Disk: 20 GiB');
  });
  it('shows a dash, not "undefined", for a missing value', () => {
    expect(cardMeta(cols, {}).text).toBe('— · — · —');
  });
  it('labels a node card whose three columns are all plain counts', () => {
    const nodeCols = [['name', 'Name'], ['status', 'Status'], ['vms', 'Machines', 'n'], ['cpu', 'CPU', 'n'], ['mem', 'Memory', 'n']];
    expect(cardMeta(nodeCols, { vms: 1, cpu: 19, mem: 18 }).text).toBe('Machines 1 · CPU 19 · Memory 18');
  });
});
