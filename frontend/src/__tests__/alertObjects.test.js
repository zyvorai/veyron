import { describe, it, expect } from 'vitest';
import { mapAlert } from '../api.js';
import { groupFiringAlerts } from '../alertGroups.js';
import { controlFlag } from '../attention.js';
import { remedyFor } from '../remedies.js';

const raw = (name, extra = {}) => ({
  id: name,
  name: 'ControlSocketMissing',
  status: 'firing',
  message: 'QEMU control socket is missing',
  source: 'kairon-node',
  object_kind: 'Machine',
  object_name: name,
  namespace: 'default',
  needs_power_cycle: true,
  ...extra,
});

describe('alerts name their object', () => {
  const lost = mapAlert(raw('demo'), 0);
  const fixed = mapAlert(raw('qa-r1', { status: 'resolved', needs_power_cycle: false }), 1);

  it('shows which machine, and offers to open and power-cycle it', () => {
    expect(lost.about).toBe('Machine default/demo');
    expect(controlFlag(lost)).toBe('Needs power cycle');
    expect(remedyFor('Alert', lost).actions.map((a) => a.label)).toEqual(expect.arrayContaining(['Power-cycle…', 'Open demo']));
  });

  it('does not flag or count a recovered one, whatever the old event said', () => {
    expect(controlFlag(fixed)).toBe('');
    expect(remedyFor('Alert', fixed)).toBeNull();
    const groups = groupFiringAlerts([lost, fixed, mapAlert(raw('vdemo'), 2)]);
    expect(groups.map((g) => g.name)).toEqual(['ControlSocketMissing · demo', 'ControlSocketMissing · vdemo']);
  });
});
