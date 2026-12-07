import { describe, expect, it } from 'vitest';
import { snapshotLine } from '../Protection.jsx';

describe('Protection snapshot rows', () => {
  it('shows a Failed snapshot as Failed with its reason', () => {
    expect(snapshotLine({ name: 'snap-1', ready: false, phase: 'Failed', reason: 'no VolumeSnapshotClass' })).toBe(
      'snap-1 · Failed: no VolumeSnapshotClass',
    );
  });
  it('keeps ready and pending rows plain', () => {
    expect(snapshotLine({ name: 'a', ready: true, phase: 'Ready' })).toBe('a · ready');
    expect(snapshotLine({ name: 'b', ready: false })).toBe('b · pending');
  });
});
