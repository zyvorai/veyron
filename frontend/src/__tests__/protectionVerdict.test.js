import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { bannerModel, protectionVerdict } from '../snapshotCaps.js';
import { ProtectionDetails, ProtectionVerdict } from '../Protection.jsx';

const ok = { available: true, reason: 'works', missing: [] };
const no = (...missing) => ({ available: false, reason: `needs ${missing.join(', ')}`, missing });
/** The server's "could not read": unavailable with nothing named as missing. */
const unread = { available: false, reason: 'could not read the snapshot components', missing: [] };
const caps = (checkpoints, csi, mechanism) => ({
  kairon: true,
  cluster: { csi_snapshots: csi, checkpoints: ok },
  machines: [{ namespace: 'default', name: 'web', mechanism, checkpoints, csi_snapshots: csi }],
  fix: { snippet: 'kubectl apply -k x', note: 'note' },
});
const verdict = (...a) => protectionVerdict(caps(...a), 'default', 'web');

describe('protection verdict', () => {
  it('follows the capability data', () => {
    expect(verdict(ok, ok, 'disk')).toMatchObject({ title: 'Checkpoints and disk snapshots both work', action: 'Take disk snapshot', tone: 'ok' });
    expect(verdict(ok, no('snapshot-controller'), 'checkpoint')).toMatchObject({ title: "Checkpoints work, disk snapshots don't", action: 'Take checkpoint' });
    expect(verdict(no('QEMU or Cloud Hypervisor backend'), ok, 'disk').title).toBe("Disk snapshots work, checkpoints don't");
    expect(verdict(no('Running or Paused Machine'), no('VolumeSnapshot CRDs'), 'none')).toMatchObject({
      title: 'No snapshot can be taken right now', hint: 'Start the machine to take a checkpoint.', action: 'Take snapshot', tone: 'warn',
    });
  });

  it('never turns "could not read" into "does not work"', () => {
    expect(verdict(ok, unread, 'checkpoint')).toMatchObject({ disk: 'unknown', title: 'Checkpoints work; disk snapshots are unconfirmed' });
    expect(verdict(no('Running or Paused Machine'), unread, 'none').title).toBe("Checkpoints don't work; disk snapshots are unconfirmed");
  });

  it('says unknown when there is no data', () => {
    expect(protectionVerdict(null, 'default', 'web').title).toBe('Checking what snapshots work…');
    expect(protectionVerdict(null, 'default', 'web', { failed: true }).title).toBe('Snapshot support is unknown');
    expect(protectionVerdict(caps(ok, ok, 'disk'), 'default', 'other')).toMatchObject({ checkpoint: 'unknown', disk: 'unknown', action: 'Take snapshot' });
    expect(verdict(undefined, undefined, undefined).title).toBe('Snapshot support is unknown');
  });
});

describe('protection tab layout', () => {
  const data = caps(ok, no('VolumeSnapshot CRDs'), 'checkpoint');
  const v = protectionVerdict(data, 'default', 'web');

  it('leads with the verdict and its action, without the technical text', () => {
    const html = renderToStaticMarkup(createElement(ProtectionVerdict, { verdict: v, canWrite: true }));
    expect(html).toContain('Take checkpoint');
    expect(html).not.toContain('VolumeSnapshot CRDs');
    expect(html).not.toContain('kubectl');
    expect(renderToStaticMarkup(createElement(ProtectionVerdict, { verdict: v, canWrite: false }))).not.toContain('<button');
  });

  it('keeps reasons and install commands under a collapsed Details', () => {
    const html = renderToStaticMarkup(createElement(ProtectionDetails, { verdict: v, banner: bannerModel(data, { ns: 'default', name: 'web' }) }));
    expect(html).toMatch(/^<details class="prot-details"><summary>Details<\/summary>/);
    expect(html).toContain('needs VolumeSnapshot CRDs');
    expect(html).toContain('kubectl apply -k x');
  });
});
