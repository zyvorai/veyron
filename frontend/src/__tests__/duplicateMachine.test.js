import { describe, expect, it } from 'vitest';
import { duplicateDraft, duplicateNote } from '../duplicateMachine.js';

const presets = [
  { id: 'S', cpus: 2, memory: '4Gi' },
  { id: 'M', cpus: 4, memory: '8Gi' },
];
const templates = [{ name: 'ubuntu-24.04' }, { name: 'debian-12' }];

describe('duplicateDraft', () => {
  it('fills template, size and disk and suggests a copy name', () => {
    const d = duplicateDraft({ name: 'web', os: 'ubuntu-24.04', cpu: 4, ram: 8, disk: 40, sshKey: 'secret' }, templates, presets);
    expect(d).toMatchObject({ name: 'web-copy', template: 'ubuntu-24.04', sizeId: 'M', diskGb: '40' });
    expect(d.copied).toEqual(['template', 'size', 'disk']);
    expect(JSON.stringify(d)).not.toContain('secret');
  });
  it('fills only what is known', () => {
    const d = duplicateDraft({ name: 'x', os: 'Ubuntu 24.04 LTS', cpu: 3, ram: 6, disk: '—' }, templates, presets);
    expect(d.template).toBeUndefined();
    expect(d.sizeId).toBeUndefined();
    expect(d.diskGb).toBeUndefined();
    expect(d.copied).toEqual([]);
    expect(d.missing.join(' ')).toMatch(/boot source/);
  });
  it('never carries a disk size without a matched template', () => {
    expect(duplicateDraft({ name: 'x', os: '?', cpu: 2, ram: 4, disk: 20 }, templates, presets).diskGb).toBeUndefined();
  });
  it('says what was copied and what to check', () => {
    const d = duplicateDraft({ name: 'web', os: 'debian-12', cpu: 2, ram: 4, disk: 20 }, templates, presets);
    expect(duplicateNote('web', d)).toMatch(/^Copied template, size, disk from web\. Check: /);
  });
});
