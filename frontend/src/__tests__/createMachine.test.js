// @vitest-environment jsdom
import { createElement } from 'react';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '../api.js';
import { hostRoom, sizeFit } from '../capacity.js';
import { loginChoice } from '../loginChoice.js';
import { startingNote } from '../startingNote.js';
import { NewSheet } from '../pages.jsx';
import { Inspector } from '../Inspector.jsx';
import { RES_META } from '../resources.js';

const node = { name: 'n1', status: 'Ready', unschedulable: false, cpu_allocatable: '8', memory_allocatable: '16000000Ki' };
const KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl me@host';

describe('size fit', () => {
  const room = hostRoom([node], [
    { node: 'n1', status: 'Running', cpu: '4', memory: '8Gi' },
    { node: 'n1', status: 'Stopped', cpu: '4', memory: '8Gi' },
  ]);

  it('separates sizes no host can take from sizes that do not fit now', () => {
    expect(sizeFit(room, 2, '4Gi').level).toBe('ok');
    expect(sizeFit(room, 4, '8Gi')).toMatchObject({ level: 'now', why: expect.stringContaining('Pending') });
    expect(sizeFit(room, 8, '16Gi')).toMatchObject({ level: 'never', why: expect.stringContaining('15.2 GiB') });
    expect(sizeFit(room, 16, '8Gi').level).toBe('never');
  });

  it('says nothing without host data, and skips cordoned hosts', () => {
    expect(sizeFit([], 64, '512Gi').level).toBe('ok');
    expect(hostRoom([{ ...node, unschedulable: true }], [])).toEqual([]);
    expect(hostRoom([{ ...node, cpu_allocatable: '7800m' }], [])[0].cpu).toBe(7.8);
  });
});

describe('login choice', () => {
  const choice = (o) => loginChoice({ family: 'ubuntu', boot: 'template', hasKey: false, ...o });
  it('needs an acknowledgement only when no one could get in', () => {
    expect(choice({})).toMatchObject({ summary: 'Nobody can log in', ack: expect.stringContaining('no one') });
    expect(choice({ hasKey: true })).toMatchObject({ summary: 'SSH key', ack: '' });
    expect(choice({ boot: 'catalog' }).ack).toContain('already in this image');
    expect(choice({ boot: 'iso' })).toMatchObject({ method: 'installer', ack: '' });
    expect(choice({ family: 'windows' })).toMatchObject({ method: 'windows', ack: '' });
  });
});

describe('starting note', () => {
  const row = { status: 'Pending', age: '1m', host: 'n1', message: '' };
  it('says what the Machine shows and nothing more', () => {
    expect(startingNote(row)).toContain('Assigned to host n1');
    expect(startingNote({ ...row, host: '—' })).toContain('assign it to a host');
    expect(startingNote({ ...row, message: 'copying the disk of machine/a' })).toBe('Kairon is copying the disk of machine/a.');
    expect(startingNote({ ...row, message: '1 node(s): insufficient memory' })).toBe('');
    expect(startingNote({ ...row, status: 'Running' })).toBe('');
    expect(startingNote({ ...row, age: '9m' })).toBe('');
  });
});

describe('create-machine sheet and drawer', () => {
  let el;
  let root;
  const onCreate = vi.fn();
  beforeEach(async () => {
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    vi.spyOn(api, 'listNodes').mockResolvedValue([node]);
    vi.spyOn(api, 'listVms').mockResolvedValue([]);
    vi.spyOn(api, 'listMachineImages').mockResolvedValue([]);
    vi.spyOn(api, 'listInstanceTypes').mockResolvedValue({ items: [] });
    el = document.body.appendChild(document.createElement('div'));
    root = createRoot(el);
    await act(async () => root.render(createElement(NewSheet, {
      res: { kind: 'VirtualMachine', rows: [] }, templates: [{ name: 'ubuntu-24.04' }], storageClasses: [], onClose() {}, onCreate, user: { role: 'admin' },
    })));
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    el.remove();
    onCreate.mockReset();
    vi.restoreAllMocks();
  });

  const go = () => el.querySelector('.create-go');
  const summary = () => el.querySelector('.create-summary').textContent;
  const type = async (value) => {
    const box = el.querySelector('textarea[aria-label="SSH public key"]');
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(box, value);
      box.dispatchEvent(new Event('input', { bubbles: true }));
    });
  };

  it('does not create a machine nobody can log in to without an acknowledgement', async () => {
    expect(go().disabled).toBe(true);
    expect(summary()).toContain('Nobody can log in');
    await act(async () => el.querySelector('.create-ack input').click());
    expect(go().disabled).toBe(false);
  });

  it('creates with a key and no acknowledgement', async () => {
    await type(KEY);
    expect(el.querySelector('.create-ack')).toBeNull();
    await act(async () => go().click());
    expect(onCreate).toHaveBeenCalledWith(expect.objectContaining({ sshKey: KEY }));
  });

  it('greys out a size no host can take', () => {
    const large = [...el.querySelectorAll('.size-opt')].find((b) => b.textContent.includes('Large'));
    expect(large.disabled).toBe(true);
    expect(large.textContent).toContain('Too big for any host');
  });

  it('calls the object in the drawer a Machine', async () => {
    const row = { id: 'default/web', name: 'web', ns: 'default', status: 'Running', cpu: 2, ram: 4 };
    await act(async () => root.render(createElement(Inspector, { res: { ...RES_META.vms, rows: [row] }, row, onAct() {} })));
    expect(el.querySelector('.insp-h .kind').textContent).toMatch(/^Machine/);
  });
});
