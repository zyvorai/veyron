import { describe, expect, it } from 'vitest';
import {
  actionText, basicsFields, countError, decisionSummary, mapHistory, mapPolicy, nameError, parseDays, parseWindow, percentError,
  policyBody, settingsFields,
} from '../autoscaler.js';

describe('autoscaler forms', () => {
  it('asks for the settings each target needs', () => {
    const names = (k) => settingsFields(k).map((f) => f.name);
    expect(names('MachineSet')).toEqual([
      'min_replicas', 'max_replicas', 'cpu_up', 'cpu_down', 'memory_up', 'memory_down', 'cooldown', 'max_step', 'window',
    ]);
    expect(names('Machine')).toEqual([
      'max_cpus', 'max_memory', 'cpu_up', 'cpu_down', 'memory_up', 'memory_down', 'memory_step', 'cooldown', 'max_step',
    ]);
    expect(basicsFields().map((f) => f.name)).toEqual(['kind', 'name', 'target_namespace', 'target_name', 'mode']);
    expect(basicsFields().find((f) => f.name === 'mode').defaultValue).toBe('dry-run');
  });

  it('validates names, percentages and counts', () => {
    expect(nameError('web-scale')).toBeNull();
    expect(nameError('Web')).toBeTruthy();
    expect(percentError('70')).toBeNull();
    expect(percentError('101')).toBeTruthy();
    expect(percentError('')).toBeTruthy();
    expect(countError('4')).toBeNull();
    expect(countError('-1')).toBeTruthy();
  });

  it('parses day ranges and schedule windows', () => {
    expect(parseDays('mon-fri')).toEqual(['mon', 'tue', 'wed', 'thu', 'fri']);
    expect(parseDays('sat,sun')).toEqual(['sat', 'sun']);
    expect(parseDays('fri-mon')).toBeNull();
    expect(parseWindow('name=business days=mon-fri start=08:00 end=18:00 min=4')).toEqual({
      name: 'business', days: ['mon', 'tue', 'wed', 'thu', 'fri'], start: '08:00', end: '18:00', min_replicas: 4,
    });
    expect(parseWindow('name=night start=22:00 end=06:00 max=0').max_replicas).toBe(0);
    expect(() => parseWindow('name=x start=08:00 end=09:00')).toThrow(/min=/);
    expect(() => parseWindow('name=x bogus=1')).toThrow(/unknown key/);
    expect(() => parseWindow('start=08:00 end=09:00 min=1')).toThrow(/name/);
  });

  it('builds the MachineSet and Machine request bodies and leaves blank signals out', () => {
    const basics = { kind: 'MachineSet', name: ' web ', target_namespace: 'default', target_name: 'web', mode: 'dry-run' };
    const body = policyBody(basics, {
      min_replicas: '2', max_replicas: '8', cpu_up: '70', cpu_down: '20', memory_up: '', memory_down: '', cooldown: '300', max_step: '2', window: '',
    });
    expect(body).toEqual({
      name: 'web', mode: 'dry-run', target: { kind: 'MachineSet', namespace: 'default', name: 'web' },
      cooldown_secs: 300, max_step: 2, cpu: { up_above: 70, down_below: 20 }, min_replicas: 2, max_replicas: 8,
    });
    const m = policyBody({ ...basics, kind: 'Machine', target_name: 'db', mode: 'enforce' }, {
      max_cpus: '8', max_memory: '16Gi', memory_up: '85', memory_down: '30', memory_step: '1Gi', cooldown: '600', max_step: '1', cpu_up: '', cpu_down: '',
    });
    expect(m.max_cpus).toBe(8);
    expect(m.max_memory).toBe('16Gi');
    expect(m.memory).toEqual({ up_above: 85, down_below: 30 });
    expect(m.cpu).toBeUndefined();
    expect(m.min_replicas).toBeUndefined();
    expect(m.mode).toBe('enforce');
  });
});

describe('autoscaler rows', () => {
  const policy = {
    name: 'web', mode: 'dry-run', paused: false, target: { kind: 'MachineSet', namespace: 'default', name: 'web' },
    min_replicas: 2, max_replicas: 8, cpu: { up_above: 70, down_below: 20 },
  };

  it('labels dry-run, enforcing and paused policies', () => {
    expect(mapPolicy(policy).status).toBe('Dry-run');
    expect(mapPolicy({ ...policy, mode: 'enforce' }).status).toBe('Enforcing');
    expect(mapPolicy({ ...policy, paused: true }).status).toBe('Paused');
    expect(mapPolicy(policy).bounds).toBe('2..8 replicas');
    expect(mapPolicy(policy).signals).toBe('cpu 70/20%');
    expect(mapPolicy({ ...policy, cpu: undefined, schedule: [{}] }).signals).toBe('schedule only');
  });

  it('writes actions and history in plain words', () => {
    expect(actionText({ type: 'none' })).toBe('no change');
    expect(actionText({ type: 'scale', from: 2, to: 4 })).toBe('replicas 2 to 4');
    expect(actionText({ type: 'resize', from_cpus: 2, to_cpus: 3, from_memory: '4Gi', to_memory: '5120Mi' })).toContain('2 to 3 vCPUs');
    const h = mapHistory({ at: '2026-12-16T10:00:00Z', policy: 'web', outcome: 'would-apply', action: { type: 'scale', from: 2, to: 3 }, reason: 'busy' });
    expect(h.outcome).toBe('would-apply');
    expect(h.action).toBe('replicas 2 to 3');
  });

  it('shows the numbers a decision used, or says there are none', () => {
    const s = decisionSummary({
      policy: 'web', action: { type: 'scale', from: 2, to: 3 }, reason: 'utilisation above the up threshold',
      inputs: { cooldown_remaining_secs: 0, utilisation: { cpu_percent: 82.34, memory_percent: null, machines: 2, machines_with_cpu: 2, window_hours: 1, source: 'prometheus' } },
    });
    expect(s).toContain('cpu 82.3%');
    expect(s).toContain('memory no data');
    expect(s).toContain('2/2 Machines');
    const none = decisionSummary({ policy: 'web', action: { type: 'none' }, reason: 'no utilisation: No utilisation source is configured', inputs: {} });
    expect(none).toContain('no change');
    expect(none).toContain('No utilisation source');
    expect(none).not.toContain('Measured');
  });
});
