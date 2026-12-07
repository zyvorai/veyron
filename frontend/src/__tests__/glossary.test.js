import { describe, it, expect } from 'vitest';
import { term, plain } from '../glossary.js';

describe('glossary', () => {
  it('translates single terms and keeps unknown ones', () => {
    expect(term('namespace')).toBe('Project');
    expect(term('PVC')).toBe('Disk');
    expect(term('widget')).toBe('widget');
    expect(term('namespace', { advanced: true })).toBe('namespace');
  });

  it('rewrites sentences and keeps capitalisation', () => {
    expect(plain('Create it in a namespace with a pvc.')).toBe('Create it in a project with a disk.');
    expect(plain('Namespaces are listed.')).toBe('Projects are listed.');
    expect(plain('The operator is in CrashLoopBackOff')).toBe('The helper service is in Keeps stopping and restarting');
  });

  it('prefers the longest phrase and respects word boundaries', () => {
    expect(plain('A persistent volume claim')).toBe('A disk');
    expect(plain('podcast nodes')).toBe('podcast servers');
  });

  it('is a no-op in advanced mode and for empty input', () => {
    expect(plain('namespace', { advanced: true })).toBe('namespace');
    expect(plain('')).toBe('');
    expect(plain(undefined)).toBe('');
  });
});

describe('component names survive the plain-language rewrite', () => {
  it.each([
    'snapshot-controller',
    'VolumeSnapshot CRDs',
    'VolumeSnapshotClass',
    'CSI snapshot support',
    'CSI driver with snapshot support',
    'snapshot controller',
    'external-snapshotter',
    'snapshot.storage.k8s.io',
    'rancher.io/local-path',
    'kube-system',
  ])('%s', (name) => {
    expect(plain(`Missing: ${name}.`)).toContain(name);
  });

  it('keeps the Health line readable and still translates ordinary words', () => {
    const line = 'Disk snapshots are not available (missing: VolumeSnapshot CRDs, snapshot-controller, CSI driver with snapshot support).';
    expect(plain(line)).toBe('Disk restore points are not available (missing: VolumeSnapshot CRDs, snapshot-controller, CSI driver with snapshot support).');
    expect(plain('Take a snapshot of the VM on this node.')).toBe('Take a restore point of the Machine on this server.');
  });
});
