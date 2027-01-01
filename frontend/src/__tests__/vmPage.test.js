import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { Inspector } from '../Inspector.jsx';
import { VmPage } from '../VmPage.jsx';
import { RES_META } from '../resources.js';
import { VM_TABS, parseVmRoute, unknownRoute, vmHash, vmRouteFor } from '../routes.js';

const row = { id: 'default/web', name: 'web', ns: 'default', status: 'Running', cpu: 2, ram: 4, os: 'ubuntu', cdroms: [] };
const res = { ...RES_META.vms, rows: [row] };
const render = (c, props) => renderToStaticMarkup(createElement(c, props));
const page = (extra) => render(VmPage, { route: { ns: 'default', name: 'web', tab: 'Info' }, res, row, role: 'admin', loaded: true, onAct() {}, onTab() {}, ...extra });
const tabs = (html) => [...html.matchAll(/role="tab"[^>]*>([^<]+)</g)].map((m) => m[1]);
const actionRow = (html) => html.slice(html.indexOf('class="insp-acts"'));

describe('VM route', () => {
  it('round-trips every tab', () => {
    for (const tab of VM_TABS) {
      expect(parseVmRoute(vmHash('prod', 'db-1', tab))).toEqual({ ns: 'prod', name: 'db-1', tab });
    }
    expect(vmHash('prod', 'db-1')).toBe('#/vm/prod/db-1');
  });
  it('is registered, so it does not raise the unknown-page notice', () => {
    expect(unknownRoute('#/vm/default/web')).toBe('');
    expect(unknownRoute('#/vm/default/web/protection')).toBe('');
    expect(unknownRoute('#/vms')).toBe('');
  });
  it('still notices a broken one', () => {
    for (const h of ['#/vm', '#/vm/default', '#/vm/default/web/nope', '#/vm/a/b/c/d', '#/vm/%E0/web']) {
      expect(parseVmRoute(h)).toBeNull();
      expect(unknownRoute(h)).not.toBe('');
    }
  });
});

describe('opening a machine', () => {
  it('lands on Events when something is wrong with it', () => {
    for (const status of ['Failed', 'Degraded', 'Provisioning']) {
      expect(vmRouteFor('prod/db-1', status)).toEqual({ ns: 'prod', name: 'db-1', tab: 'Events' });
    }
  });
  it('lands on Info otherwise, and is not a route without a namespace', () => {
    expect(vmRouteFor('prod/db-1', 'Running').tab).toBe('Info');
    expect(vmRouteFor('prod/db-1', undefined).tab).toBe('Info');
    expect(vmRouteFor('db-1', 'Failed')).toBeNull();
  });
});

describe('VM summary panel', () => {
  const html = render(Inspector, { res, row, onAct() {} });
  it('has no tabs, and links to the full page', () => {
    expect(html).not.toContain('role="tab');
    expect(html).toContain('href="#/vm/default/web"');
    expect(html).toContain('Open full page');
  });
  it('shows three main actions, the rest behind More', () => {
    expect(actionRow(html).match(/<button/g)).toHaveLength(4);
    expect(actionRow(html)).toContain('>More</button>');
  });
  it('gives other kinds no tab strip for a single tab', () => {
    const host = { id: 'n', name: 'n', status: 'Ready' };
    expect(tabs(render(Inspector, { res: { ...RES_META.hosts, rows: [host] }, row: host, onAct() {} }))).toEqual([]);
  });
});

describe('VM full page', () => {
  it('holds what the panel held', () => {
    const html = page();
    expect(tabs(html)).toEqual(VM_TABS);
    expect(html).toContain('<h1>web</h1>');
    expect(html).toContain('2 vCPU');
    expect(html).toContain('Guest OS');
    expect(html).toContain('href="#/vms"');
    expect(actionRow(html)).toContain('Console');
  });
  it('hides Logs, YAML and Ops from readonly, also when the link names one', () => {
    const html = page({ role: 'readonly', route: { ns: 'default', name: 'web', tab: 'Ops' } });
    expect(tabs(html)).toEqual(['Info', 'Events', 'Guest', 'Network', 'Protection']);
    expect(html).toMatch(/aria-selected="true"[^>]*>Info</);
  });
  it('says loading, failed or gone instead of showing an empty machine', () => {
    expect(page({ row: undefined, loaded: false })).toContain('Loading…');
    expect(page({ row: undefined, loaded: false, loadError: 'boom' })).toContain('boom');
    expect(page({ row: undefined })).toContain('No machine default/web.');
  });
});

describe('side panel links', () => {
  const panel = (res, row) => renderToStaticMarkup(createElement(Inspector, { res, row, role: 'admin' }));

  it('keeps "Open full page" in the sticky header, above the facts', () => {
    const html = panel(RES_META.vms, { id: 'default/web', name: 'web', ns: 'default', status: 'Running' });
    expect(html.indexOf('Open full page')).toBeLessThan(html.indexOf('class="spark'));
    expect(html.indexOf('insp-h')).toBeLessThan(html.indexOf('Open full page'));
  });

  it('gives a failed snapshot a way forward and no restore', () => {
    const html = panel(RES_META.snapshots, { id: 'default/s1', name: 's1', ns: 'default', vm: 'web', status: 'Failed', reason: 'disk full' });
    expect(html).toContain('disk full');
    expect(html).toContain('#/vm/default/web/protection');
    expect(html).toContain('Take a new one from web');
    expect(html).toMatch(/disabled=""[^>]*title="Only a Ready snapshot can be restored"|title="Only a Ready snapshot can be restored"[^>]*disabled=""/);
  });
});
