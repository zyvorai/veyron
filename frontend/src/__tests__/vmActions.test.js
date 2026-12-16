import { describe, expect, it } from 'vitest';
import { consoleBlock, phaseKind, vmActions } from '../vmActions.js';

const shown = (p, f) => Object.entries(vmActions(p, f)).filter(([, v]) => v.visible).map(([k]) => k);
const enabled = (p, f) => Object.entries(vmActions(p, f)).filter(([, v]) => v.enabled).map(([k]) => k);

describe('vmActions', () => {
  it('Running: stop, restart, pause; no start/unpause', () => {
    expect(shown('Running')).toEqual(['stop', 'restart', 'pause']);
    expect(enabled('Running')).toEqual(['stop', 'restart', 'pause']);
  });
  it('Paused: unpause and stop only, never start', () => {
    const a = vmActions('Paused');
    expect(a.start.visible).toBe(false);
    expect(a.pause.visible).toBe(false);
    expect(enabled('Paused')).toEqual(['stop', 'unpause']);
    expect(a.restart.why).toMatch(/unpause/i);
  });
  it.each(['Halted', 'Stopped'])('%s: start enabled, pause/restart disabled with a reason', (p) => {
    const a = vmActions(p);
    expect(enabled(p)).toEqual(['start']);
    expect(a.stop.visible).toBe(false);
    expect(a.pause).toMatchObject({ visible: true, enabled: false });
    expect(a.pause.why).not.toBe('');
    expect(a.restart.why).not.toBe('');
  });
  it.each(['Pending', 'Starting'])('%s: stop/restart/pause disabled as busy', (p) => {
    const a = vmActions(p);
    for (const k of ['stop', 'restart', 'pause']) {
      expect(a[k].enabled).toBe(false);
      expect(a[k].why).toMatch(/busy/i);
    }
    expect(a.start.visible).toBe(false);
  });
  it('Error: can retry start or stop, cannot pause', () => {
    expect(enabled('Error')).toEqual(['start', 'stop', 'restart']);
    expect(vmActions('Error').pause.enabled).toBe(false);
  });
  it('deleting flag disables everything', () => {
    expect(enabled('Running', { deleting: true })).toEqual([]);
    expect(phaseKind('Deleting…')).toBe('deleting');
  });
});

describe('consoleBlock', () => {
  it('blocks a stopped or deleting machine, with a reason', () => {
    expect(consoleBlock('Halted')).toMatch(/start it/);
    expect(consoleBlock('Running', { deleting: true })).toMatch(/deleted/);
  });
  it('waits while a power action is in flight, instead of calling a starting machine stopped', () => {
    expect(consoleBlock('Halted', { pending: 'Starting…' })).toBe('Starting… wait for it to finish');
  });
  it('leaves Console available for running, paused, booting and error machines', () => {
    for (const p of ['Running', 'Paused', 'Starting', 'Error']) expect(consoleBlock(p)).toBe('');
  });
  it('disables Console on a machine that has not started yet, with the reason', () => {
    for (const p of ['Pending', 'Provisioning', 'Scheduling']) expect(consoleBlock(p)).toMatch(/still starting/);
  });
});
