import { describe, expect, it } from 'vitest';
import { diskChoice } from '../diskChoice.js';

describe('diskChoice', () => {
  it('leaves the size to the server when the field is empty', () => {
    expect(diskChoice({ boot: 'template', input: '', templateGb: 20 })).toMatchObject({ show: true, diskSize: undefined, error: '', placeholder: '20' });
  });
  it('shows the template default and falls back to 20 without one', () => {
    expect(diskChoice({ boot: 'template', input: '', templateGb: 80 }).placeholder).toBe('80');
    expect(diskChoice({ boot: 'template', input: '', templateGb: '—' }).placeholder).toBe('20');
  });
  it('sends a whole number of GiB as a Kubernetes quantity', () => {
    expect(diskChoice({ boot: 'template', input: ' 50 ', templateGb: 20 }).diskSize).toBe('50Gi');
  });
  it('rejects values that cannot be a root disk, with a message', () => {
    for (const bad of ['0', '3', '1.5', '-5', 'abc', '5000', '10Gi']) {
      const r = diskChoice({ boot: 'template', input: bad, templateGb: 20 });
      expect(r.diskSize).toBeUndefined();
      expect(r.error).toMatch(/whole number of GiB/);
    }
  });
  it('is hidden, and sends nothing, for catalog and ISO boots', () => {
    for (const boot of ['catalog', 'iso']) {
      expect(diskChoice({ boot, input: '50', templateGb: 20 })).toMatchObject({ show: false, diskSize: undefined, error: '' });
    }
  });
});
