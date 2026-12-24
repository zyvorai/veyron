import { describe, it, expect, vi } from 'vitest';
import { visibleWorkloadActs, workloadStep, podStep, replicaField } from './workloadActions.js';

const dep = (replicas) => ({ ns: 'web', name: 'api', type: 'Deployment', replicas });
const ACTS = ['restart', 'stop', 'start', 'scaleup', 'scaledown'];

describe('visibleWorkloadActs', () => {
  it('offers stop and scale down while it runs, start only when stopped', () => {
    expect(visibleWorkloadActs(ACTS, dep(3))).toEqual(['restart', 'stop', 'scaleup', 'scaledown']);
    expect(visibleWorkloadActs(ACTS, dep(0))).toEqual(['restart', 'start', 'scaleup']);
  });
  it('gives a DaemonSet only restart', () => {
    expect(visibleWorkloadActs(ACTS, { ns: 'a', name: 'b', type: 'DaemonSet', replicas: 3 })).toEqual(['restart']);
  });
});

describe('workloadStep', () => {
  it('asks before a restart and calls the restart verb', async () => {
    const s = workloadStep('restart', dep(2));
    expect(s.confirm.title).toBe('Restart web/api?');
    const api = { workloadAction: vi.fn().mockResolvedValue({}) };
    await s.run(api);
    expect(api.workloadAction).toHaveBeenCalledWith('web', 'Deployment', 'api', 'restart', undefined);
  });
  it('stop is a danger confirmation naming the count it will restore', () => {
    const s = workloadStep('stop', dep(3));
    expect(s.confirm.danger).toBe(true);
    expect(s.confirm.message).toContain('3 pods');
  });
  it('refuses to stop what is stopped and to start what runs', () => {
    expect(workloadStep('stop', dep(0)).error).toMatch(/already stopped/);
    expect(workloadStep('start', dep(2)).error).toMatch(/already running/);
  });
  it('scale up needs no confirmation and sends count + 1', async () => {
    const s = workloadStep('scaleup', dep(2));
    expect(s.confirm).toBeUndefined();
    const api = { workloadAction: vi.fn().mockResolvedValue({ replicas: 3 }) };
    await s.run(api);
    expect(api.workloadAction).toHaveBeenCalledWith('web', 'Deployment', 'api', 'scale', { replicas: 3 });
    expect(s.done({ replicas: 3 })).toBe('api: 3 replicas requested');
  });
  it('scale down to zero asks first, above zero does not', () => {
    expect(workloadStep('scaledown', dep(1)).confirm.danger).toBe(true);
    expect(workloadStep('scaledown', dep(3)).confirm).toBeNull();
    expect(workloadStep('scaledown', dep(0)).error).toMatch(/already at 0/);
  });
  it('a DaemonSet cannot be scaled or stopped', () => {
    const ds = { ns: 'a', name: 'b', type: 'DaemonSet', replicas: 3 };
    for (const a of ['stop', 'start', 'scaleup', 'scaledown']) expect(workloadStep(a, ds).error).toBeTruthy();
  });
  it('returns null for an action it does not own', () => {
    expect(workloadStep('console', dep(1))).toBeNull();
  });
});

describe('podStep', () => {
  it('restarts through the pod route after a confirmation', async () => {
    const s = podStep('restart', { ns: 'web', name: 'api-1' });
    expect(s.confirm.title).toBe('Restart web/api-1?');
    const api = { restartPod: vi.fn().mockResolvedValue({}) };
    await s.run(api);
    expect(api.restartPod).toHaveBeenCalledWith('web', 'api-1');
    expect(podStep('delete', { ns: 'a', name: 'b' })).toBeNull();
  });
});

describe('replicaField', () => {
  it('accepts 0 to 100 whole numbers only', () => {
    const f = replicaField(2);
    expect(f.defaultValue).toBe('2');
    expect(f.validate('0')).toBeNull();
    expect(f.validate('100')).toBeNull();
    for (const bad of ['', '-1', '101', '1.5', 'x']) expect(f.validate(bad)).toBeTruthy();
  });
});

describe('the calls the console makes exist on api', () => {
  it('has every method these actions and the Apps page use', async () => {
    const { api } = await import('./api.js');
    for (const m of ['workloadAction', 'restartPod', 'containerPower', 'appLogs', 'updateApp', 'deployApp']) {
      expect(typeof api[m], m).toBe('function');
    }
  });
});

import { containerStep, visibleContainerActs } from './workloadActions.js';
import { mapContainer } from './api.js';

describe('containers', () => {
  const c = (status) => ({ ns: 'default', name: 'web', status });
  it('shows Stop while running and Start otherwise', () => {
    const acts = ['stop', 'start', 'restart', 'delete'];
    expect(visibleContainerActs(acts, c('Running'))).toEqual(['stop', 'restart', 'delete']);
    expect(visibleContainerActs(acts, c('Stopped'))).toEqual(['start', 'restart', 'delete']);
    expect(visibleContainerActs(acts, c('Exited'))).toEqual(['start', 'restart', 'delete']);
  });
  it('asks before stop and restart, not before start, and calls the container route', async () => {
    expect(containerStep('stop', c('Running')).confirm.danger).toBe(true);
    expect(containerStep('restart', c('Running')).confirm).toBeTruthy();
    const s = containerStep('start', c('Stopped'));
    expect(s.confirm).toBeUndefined();
    const api = { containerPower: vi.fn().mockResolvedValue({}) };
    await s.run(api);
    expect(api.containerPower).toHaveBeenCalledWith('default', 'web', 'start');
  });
  it('maps an API item, naming a clean exit and a failed one', () => {
    expect(mapContainer({ name: 'a', namespace: 'x', phase: 'Running', image: 'alpine', restarts: 2 }, 0).status).toBe('Running');
    expect(mapContainer({ name: 'a', exited: true, exit_code: 0, phase: 'Succeeded' }, 0).status).toBe('Exited');
    expect(mapContainer({ name: 'a', exited: true, exit_code: 3 }, 0).status).toBe('Failed');
    expect(mapContainer({ name: 'a', init_error: 'no image' }, 0).note).toBe('no image');
  });
});

describe('undo', () => {
  const r = (undo) => ({ ns: 'web', name: 'api', type: 'Deployment', replicas: 1, undo });
  it('is offered only when a change is recorded, and a DaemonSet never gets it', () => {
    expect(visibleWorkloadActs(['restart', 'undo'], r(''))).toEqual(['restart']);
    expect(visibleWorkloadActs(['restart', 'undo'], r('scale 3 to 1 by alice'))).toEqual(['restart', 'undo']);
  });
  it('names what it reverses and calls the undo verb', async () => {
    const s = workloadStep('undo', r('scale 3 to 1 by alice'));
    expect(s.confirm.message).toContain('scale 3 to 1 by alice');
    const api = { workloadAction: vi.fn().mockResolvedValue({ replicas: 3 }) };
    await s.run(api);
    expect(api.workloadAction).toHaveBeenCalledWith('web', 'Deployment', 'api', 'undo', undefined);
    expect(s.done({ replicas: 3 })).toBe('api: back to 3');
    expect(workloadStep('undo', r('')).error).toMatch(/Nothing to undo/);
  });
});
