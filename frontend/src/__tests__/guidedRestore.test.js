import { describe, expect, it } from 'vitest';
import { canConfirm, isRefused, mapRun, phaseLine, previewSummary, restoreBody, sourceOptions, wizardFields } from '../guidedRestore.js';

describe('guided restore forms', () => {
  it('offers Complete backups and ready disk snapshots, never checkpoints', () => {
    const opts = sourceOptions(
      [
        { name: 'b1', vm_name: 'web', namespace: 'ns', status: 'Succeeded' },
        { name: 'b2', vm_name: 'web', namespace: 'ns', status: 'Running' },
      ],
      [
        { name: 's1', vm_name: 'web', namespace: 'ns', kind: 'disk', ready: true },
        { name: 's2', vm_name: 'web', namespace: 'ns', kind: 'vm-state', ready: true },
        { name: 's3', vm_name: 'web', namespace: 'ns', kind: 'disk', ready: false },
      ],
    );
    expect(opts.map((o) => o.value)).toEqual(['backup|ns|b1', 'snapshot|ns|s1']);
  });

  it('builds the request body with the source namespace as the target namespace', () => {
    expect(restoreBody({ source: 'backup|ns|b1', target: ' web-copy ', start: 'yes' })).toEqual({
      source: { kind: 'backup', namespace: 'ns', name: 'b1' },
      target: { name: 'web-copy', namespace: 'ns' },
      options: { start: true },
    });
    expect(restoreBody({ source: 'snapshot|a|s', target: 'x', start: 'no' }).options.start).toBe(false);
  });

  it('validates the new machine name', () => {
    const v = wizardFields([]).find((f) => f.name === 'target').validate;
    expect(v('web-copy')).toBeNull();
    expect(v('Web_Copy')).toBeTruthy();
    expect(v('-x')).toBeTruthy();
  });

  it('only lets a preview without blockers be confirmed', () => {
    expect(canConfirm({ preview_hash: 'h', ok: true, blockers: [] })).toBe(true);
    expect(canConfirm({ preview_hash: 'h', ok: false, blockers: [{ code: 'TARGET_EXISTS' }] })).toBe(false);
    expect(canConfirm({ preview_hash: 'h', ok: true, blockers: [{ code: 'X' }] })).toBe(false);
    expect(canConfirm(null)).toBe(false);
  });

  it('recognises a refused start (409) so the wizard re-previews', () => {
    expect(isRefused({ status: 409, message: 'the restore is blocked: A Machine named x already exists' })).toBe(true);
    expect(isRefused({ status: 409, message: 'the restore preview changed since you confirmed it' })).toBe(true);
    expect(isRefused({ status: 409, message: 'restore rr-1 already ended' })).toBe(false);
    expect(isRefused({ status: 500, message: 'blocked' })).toBe(false);
  });

  it('summarises a preview with blockers and warnings counted', () => {
    const p = {
      target_namespace: 'ns',
      target_name: 'web-copy',
      machine: { vcpus: 2, memory_mib: 4096 },
      blockers: [{ code: 'A' }],
      warnings: [{ code: 'B' }, { code: 'C' }],
    };
    expect(previewSummary(p)).toBe('New machine ns/web-copy: 2 vCPU, 4096 MiB. 1 blocker, 2 warnings.');
  });

  it('maps a run and its phases', () => {
    const r = mapRun({
      id: 'rr-1',
      status: 'running',
      kind: 'backup',
      source_name: 'b1',
      target_namespace: 'ns',
      target_name: 'web-copy',
      requested_by: 'admin',
      phase: 'Restoring disks',
      phases: [{ name: 'Accepted', state: 'done', started_at: '2026-12-16T12:00:00Z', finished_at: '2026-12-16T12:00:01Z' }],
    });
    expect(r.status).toBe('Running');
    expect(r.running).toBe(true);
    expect(r.target).toBe('ns/web-copy');
    expect(r.verified).toBe('mock-only');
    expect(phaseLine(r.phases[0])).toMatch(/^Accepted: done \(/);
  });
});
