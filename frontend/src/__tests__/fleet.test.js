import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { FleetPage } from '../Fleet.jsx';
import { cloudLabel, fleetProblems, fleetRows, fleetSummary, freshness, instanceText, regionText } from '../fleet.js';
import { NAV, PAGE_ORDER, pageLabel } from '../resources.js';

const eks = { name: 'prod', context: 'prod', active: true, reachable: true, version: 'v1.30.4', node_count: 3, cloud: 'aws', region: 'us-east-1', regions: ['us-east-1'], zones: ['us-east-1a', 'us-east-1b'], instance_types: { 'c8i.large': 3 } };
const down = { name: 'lab', context: 'lab', reachable: false, error: 'no answer within 5s', cloud: 'unknown', region: 'unknown', instance_types: {} };

describe('fleet helpers', () => {
  it('labels clouds and falls back to Unknown', () => {
    expect(['aws', 'gcp', 'azure', 'mixed', 'unknown', undefined, 'k3s'].map(cloudLabel)).toEqual(['AWS', 'Google Cloud', 'Azure', 'Mixed', 'Unknown', 'Unknown', 'Unknown']);
  });
  it('writes instance types and regions', () => {
    expect(instanceText({ 'm8i.large': 1, 'c8i.large': 3 })).toBe('c8i.large ×3, m8i.large');
    expect(instanceText({})).toBe('—');
    expect(regionText({ region: 'multiple', regions: ['a', 'b'] })).toBe('multiple (a, b)');
    expect(regionText({ region: 'unknown' })).toBe('unknown');
  });
  it('builds rows, with dashes for an unreachable cluster', () => {
    const [a, b] = fleetRows([eks, down]);
    expect(a).toMatchObject({ status: 'Reachable', version: 'v1.30.4', nodes: '3', cloud: 'AWS', region: 'us-east-1', active: 'Yes' });
    expect(b).toMatchObject({ status: 'Unreachable', version: '—', nodes: '—', cloud: 'Unknown', active: '—' });
    expect(fleetRows([{ ...eks, nodes_truncated: true }])[0].nodes).toBe('3+');
  });
  it('summarises and lists problems', () => {
    expect(fleetSummary([eks, down])).toEqual({ clusters: 2, reachable: 1, unreachable: 1, nodes: 3 });
    expect(fleetSummary(undefined).clusters).toBe(0);
    expect(fleetProblems([eks, down])).toEqual(['lab: no answer within 5s']);
  });
  it('says how fresh the data is', () => {
    expect(freshness(null)).toBe('');
    expect(freshness({ generated_at: '2026-12-20T10:00:00Z', cached: true, cache_ttl_secs: 30 })).toContain('Cached for up to 30 seconds');
  });
});

describe('fleet page', () => {
  it('is in the Platform menu and routable', () => {
    expect(PAGE_ORDER).toContain('fleet');
    expect(pageLabel('fleet')).toBe('Fleet');
    expect(NAV.find((g) => g.g === 'Platform').items.map(([id]) => id)).toContain('fleet');
  });
  it('renders its loading state without throwing', () => {
    const html = renderToStaticMarkup(createElement(FleetPage, { user: { role: 'readonly' }, showToast() {} }));
    expect(html).toContain('Fleet');
    expect(html.length).toBeGreaterThan(100);
  });
});
