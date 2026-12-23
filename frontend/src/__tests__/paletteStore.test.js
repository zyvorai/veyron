import { describe, expect, it } from 'vitest';
import { MAX_PINS, MAX_RECENT, idleList, isPinnable, loadPins, loadRecent, pushRecent, togglePin } from '../paletteStore.js';

const mem = (init = {}) => {
  const m = { ...init };
  return { getItem: (k) => (k in m ? m[k] : null), setItem: (k, v) => { m[k] = String(v); }, m };
};

describe('palette pins and recents', () => {
  it('reads nothing, junk and non-arrays as an empty list', () => {
    expect(loadPins(mem())).toEqual([]);
    expect(loadPins(mem({ veyron_palette_pins: '{bad' }))).toEqual([]);
    expect(loadPins(mem({ veyron_palette_pins: '{"a":1}' }))).toEqual([]);
    expect(loadRecent(mem({ veyron_palette_recent: '["page:vms",3,null]' }))).toEqual(['page:vms']);
  });

  it('only pages, resources, console and palette actions can be pinned', () => {
    for (const k of ['page:vms', 'res:vms:ns/web-01', 'console:ns/web-01', 'act:new']) expect(isPinnable(k)).toBe(true);
    for (const k of ['ask:find', 'found:head', 'remote:vms:x', '', undefined]) expect(isPinnable(k)).toBe(false);
  });

  it('pins in the order given and unpins on a second toggle', () => {
    const s = mem();
    expect(togglePin('res:vms:a', s).pins).toEqual(['res:vms:a']);
    expect(togglePin('page:apps', s).pins).toEqual(['res:vms:a', 'page:apps']);
    expect(togglePin('res:vms:a', s).pins).toEqual(['page:apps']);
    expect(loadPins(s)).toEqual(['page:apps']);
  });

  it('refuses a new pin at the cap instead of dropping an old one', () => {
    const s = mem();
    for (let i = 0; i < MAX_PINS; i++) togglePin(`res:vms:${i}`, s);
    const r = togglePin('res:vms:extra', s);
    expect(r.full).toBe(true);
    expect(loadPins(s)).toHaveLength(MAX_PINS);
    expect(loadPins(s)).not.toContain('res:vms:extra');
    // unpinning still works at the cap
    expect(togglePin('res:vms:0', s).full).toBe(false);
  });

  it('does not pin things that cannot be looked up again', () => {
    const s = mem();
    expect(togglePin('ask:ai', s).pins).toEqual([]);
  });

  it('keeps recents most-recent-first, de-duplicated and capped', () => {
    const s = mem();
    for (let i = 0; i < MAX_RECENT + 3; i++) pushRecent(`res:vms:${i}`, s);
    pushRecent('res:vms:5', s);
    const r = loadRecent(s);
    expect(r[0]).toBe('res:vms:5');
    expect(r).toHaveLength(MAX_RECENT);
    expect(new Set(r).size).toBe(r.length);
  });

  it('does not record search-only items as recents', () => {
    const s = mem();
    pushRecent('found:12', s);
    pushRecent('remote:vms:x', s);
    expect(loadRecent(s)).toEqual([]);
  });

  it('survives storage that throws', () => {
    const bad = { getItem: () => { throw new Error('denied'); }, setItem: () => { throw new Error('full'); } };
    expect(loadPins(bad)).toEqual([]);
    expect(() => togglePin('page:vms', bad)).not.toThrow();
    expect(() => pushRecent('page:vms', bad)).not.toThrow();
  });

  describe('idle list', () => {
    const items = [
      { key: 'act:new', group: 'Actions', label: 'Create' },
      { key: 'page:vms', group: 'Pages', label: 'Machines' },
      { key: 'page:apps', group: 'Pages', label: 'Apps' },
      { key: 'res:vms:a', group: 'Machines', label: 'web-01' },
      { key: 'res:vms:b', group: 'Machines', label: 'db-01' },
    ];
    const keysByGroup = (l) => l.map((x) => `${x.group}:${x.key}`);

    it('puts pins first, then recents that are not pinned, then the starters once', () => {
      const l = idleList(items, { pins: ['res:vms:b', 'page:apps'], recent: ['res:vms:a', 'page:apps', 'res:vms:b'] });
      expect(keysByGroup(l)).toEqual([
        'Pinned:res:vms:b', 'Pinned:page:apps', 'Recent:res:vms:a', 'Actions:act:new', 'Pages:page:vms',
      ]);
    });

    it('skips pins and recents that no longer exist', () => {
      const l = idleList(items, { pins: ['res:vms:gone'], recent: ['res:vms:also-gone'] });
      expect(l.some((x) => x.group === 'Pinned' || x.group === 'Recent')).toBe(false);
      expect(l.map((x) => x.key)).toEqual(['act:new', 'page:vms', 'page:apps']);
    });

    it('does not mutate the items it is given', () => {
      idleList(items, { pins: ['res:vms:a'] });
      expect(items[3].group).toBe('Machines');
    });
  });
});
