import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import { loadCapabilities } from '../SnapshotBanner.jsx';
import { NewSheet } from '../pages.jsx';
import { Inspector } from '../Inspector.jsx';
import { RES_META } from '../resources.js';

const sheet = () => renderToStaticMarkup(createElement(NewSheet, {
  res: { kind: 'VirtualMachine', rows: [] }, templates: [{ name: 'ubuntu-24.04' }], storageClasses: [], onClose() {}, onCreate() {}, user: { role: 'admin' },
}));

describe('create-machine sheet', () => {
  it('says checkpoints only when CSI snapshots are unavailable', async () => {
    vi.spyOn(api, 'snapshotCapabilities').mockResolvedValue({ kairon: true, cluster: { csi_snapshots: { available: false } } });
    await loadCapabilities(true);
    expect(sheet()).toContain('checkpoints (RAM and disk) only');
  });

  it('says nothing when disk snapshots work', async () => {
    vi.spyOn(api, 'snapshotCapabilities').mockResolvedValue({ kairon: true, cluster: { csi_snapshots: { available: true } } });
    await loadCapabilities(true);
    expect(sheet()).not.toContain('checkpoints (RAM and disk) only');
  });
});

describe('create-machine sheet: login key', () => {
  it('offers to generate a key pair and still takes your own public key', () => {
    const html = sheet();
    expect(html).toContain('Generate a key pair for me');
    expect(html).toContain('Paste an SSH public key');
    expect(html).toContain('or paste your own public key');
  });

  it('shows no private key until one is generated', () => {
    expect(sheet()).not.toContain('Generated SSH key');
    expect(sheet()).not.toContain('Copy private key');
  });
});

describe('inspector with a power request in flight', () => {
  const html = (row) => renderToStaticMarkup(createElement(Inspector, { res: { ...RES_META.vms, rows: [row] }, row, onAct() {} }));
  const row = { id: 'default/web', name: 'web', ns: 'default', status: 'Running', cpu: 2, ram: 4 };
  const buttons = (markup) => markup.match(/<button[^>]*class="btn[^>]*>/g) || [];

  it('disables the power buttons and shows the progress', () => {
    const idle = buttons(html(row)).filter((b) => b.includes('disabled'));
    expect(idle).toHaveLength(0);
    const busy = html({ ...row, status: 'Pausing…', baseStatus: 'Running', powerOp: 'Pausing…' });
    expect(busy).toContain('Pausing…');
    expect(buttons(busy).filter((b) => b.includes('disabled') && b.includes('wait for it to finish')).length).toBeGreaterThanOrEqual(2);
  });
});
