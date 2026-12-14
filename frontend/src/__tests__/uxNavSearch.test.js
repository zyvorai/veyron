import { describe, expect, it } from 'vitest';
import { PAGE_KEYWORDS, rankItems, scoreItem } from '../searchRank.js';
import { absTime, eventTimestamp, mapClusterEvent, newestFirst } from '../api.js';
import { sizeLabel, summaryName } from '../instanceTypes.js';
import { NAV } from '../resources.js';

const page = (id, label, hint = '') => ({ key: `page:${id}`, group: 'Pages', label, hint, keywords: PAGE_KEYWORDS[id] || [] });
const res = (name, hint = '') => ({ key: `res:${name}`, group: 'Machines', label: name, hint });

describe('palette ranking', () => {
  const items = [
    page('events', 'Events', 'Recent Kubernetes events, cluster-wide.'),
    page('settings', 'Settings', 'Accounts, policy and integrations.'),
    page('pvcs', 'Volumes', 'Volumes, classes and resize.'),
    page('findings', 'Security findings', 'Configuration risks in VM specs, plus scanner CVEs when a scan ran.'),
    page('compliance', 'Compliance', 'CIS and framework scores with reports.'),
    res('fresh-1', 'ubuntu'),
  ];
  it('puts the name match first and hides fuzzy noise', () => {
    const out = rankItems(items, 'fresh').map((i) => i.label);
    expect(out).toEqual(['fresh-1']);
  });
  it('finds pages by label prefix and synonym', () => {
    expect(rankItems(items, 'event')[0].label).toBe('Events');
    expect(rankItems(items, 'setting')[0].label).toBe('Settings');
    expect(rankItems(items, 'disk')[0].label).toBe('Volumes');
  });
  it('requires every word and ranks exact above prefix', () => {
    expect(scoreItem(page('x', 'Events'), 'events audit')).toBe(0);
    expect(scoreItem(res('web'), 'web')).toBeGreaterThan(scoreItem(res('web-2'), 'web'));
  });
  it('every synonym key is a real page', () => {
    const ids = new Set(NAV.flatMap((g) => g.items.map(([id]) => id)));
    for (const id of Object.keys(PAGE_KEYWORDS)) expect(ids.has(id)).toBe(true);
  });
});

describe('event time mapping', () => {
  it('falls back through the Kubernetes fields', () => {
    expect(eventTimestamp({ timestamp: '2026-01-01T00:00:00Z' })).toBe('2026-01-01T00:00:00Z');
    expect(eventTimestamp({ timestamp: '', lastTimestamp: '2026-01-02T00:00:00Z' })).toBe('2026-01-02T00:00:00Z');
    expect(eventTimestamp({ eventTime: '2026-01-03T00:00:00Z' })).toBe('2026-01-03T00:00:00Z');
    expect(eventTimestamp({ firstTimestamp: '2026-01-04T00:00:00Z' })).toBe('2026-01-04T00:00:00Z');
    expect(eventTimestamp({ timestamp: 'garbage' })).toBe('');
  });
  it('maps and sorts newest first, undated last', () => {
    const rows = [
      mapClusterEvent({ involved_object: 'a', timestamp: '2026-01-01T00:00:00Z' }, 0),
      mapClusterEvent({ involved_object: 'b' }, 1),
      mapClusterEvent({ involved_object: 'c', eventTime: '2026-01-03T00:00:00Z' }, 2),
    ];
    expect(rows[1].age).toBe('—');
    expect(newestFirst(rows).map((r) => r.name)).toEqual(['c', 'a', 'b']);
  });
  it('formats an absolute time for hover', () => {
    expect(absTime('2026-01-02T03:04:05Z')).toBe('2026-01-02 03:04:05 UTC');
    expect(absTime('—')).toBe('');
  });
});

describe('create dialog labels', () => {
  it('capitalises size names consistently', () => {
    expect(sizeLabel('u1.small')).toBe('Small');
    expect(sizeLabel('m1.large')).toBe('Large');
    expect(sizeLabel('custom')).toBe('Custom');
  });
  it('summary shows the typed name or a placeholder', () => {
    expect(summaryName({ name: 'Bad Name', suggested: 'ubuntu-ab12', error: 'x' })).toEqual({ text: 'Bad Name', note: 'Not a valid name yet' });
    expect(summaryName({ name: '', suggested: 'ubuntu-ab12', error: '' })).toEqual({ text: 'ubuntu-ab12', note: 'Suggested name' });
    expect(summaryName({ name: '', suggested: '', error: '' }).text).toBe('Choose a name');
  });
});
