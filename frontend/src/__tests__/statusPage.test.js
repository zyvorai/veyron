import { describe, expect, it, vi } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { confirmDestroy } from '../destructive.js';
import {
  componentFields, componentFromForm, draftBody, draftFromPage, draftProblem, emptyDraft, incidentFields, incidentFromForm,
  overrideBody, overrideFields, overrideText, previewHeadline, publishPrompt, resolveAffected, sameDraft, slugId, sourceText, statusInfo,
} from '../statusPage.js';

const page = {
  enabled: false,
  title: 'Acme status',
  description: 'Live',
  components: [
    { id: 'website', name: 'Website', source: { kind: 'machine', namespace: 'prod', name: 'web-1' }, exposeSource: false, override: { status: 'maintenance', reason: 'upgrade', by: 'alice', at: 'T', expiresAt: null } },
    { id: 'database', name: 'Database', source: { kind: 'group', namespace: '', name: 'dbs' }, exposeSource: true },
  ],
  incidents: [{ id: 'inc-1', title: 'Slow', body: 'Looking', status: 'investigating', componentIds: ['website'], createdAt: 'x', createdBy: 'a', updatedAt: 'y', updatedBy: 'a' }],
  revision: 3,
};

describe('status page draft', () => {
  it('takes only the editable part of a stored page and sends only that back', () => {
    const d = draftFromPage(page);
    expect(Object.keys(d)).toEqual(['title', 'description', 'components', 'incidents']);
    const body = draftBody(d);
    const json = JSON.stringify(body);
    // The server owns overrides, stamps and the published flag: none of them is in what is sent.
    for (const k of ['override', 'reason', 'by', 'enabled', 'revision', 'createdBy', 'publishedAt']) expect(json).not.toContain(`"${k}"`);
    expect(body.components[1].exposeSource).toBe(true);
    expect(sameDraft(d, draftFromPage(page))).toBe(true);
    const changed = { ...d, title: 'Other' };
    expect(sameDraft(changed, draftFromPage(page))).toBe(false);
    expect(draftFromPage(null)).toEqual(emptyDraft());
  });

  it('says what stops a save', () => {
    expect(draftProblem(emptyDraft())).toMatch(/title/);
    expect(draftProblem({ ...emptyDraft(), title: 'T' })).toMatch(/component/);
    expect(draftProblem(draftFromPage(page))).toBeNull();
  });

  it('only a machine source keeps its namespace', () => {
    const c = componentFromForm({ name: ' Site ', kind: 'group', namespace: 'junk', source: 'web', expose: 'no' });
    expect(c).toMatchObject({ id: 'site', name: 'Site', source: { kind: 'group', namespace: '', name: 'web' }, exposeSource: false });
    expect(() => componentFromForm({ name: 'x', kind: 'machine', namespace: ' ', source: 'a', expose: 'no' })).toThrow(/namespace/);
    const m = componentFromForm({ name: 'x', kind: 'machine', namespace: 'prod', source: 'a', expose: 'yes' });
    expect(m.exposeSource).toBe(true);
    expect(draftBody({ ...emptyDraft(), components: [m] }).components[0].source).toEqual({ kind: 'machine', namespace: 'prod', name: 'a' });
    expect(sourceText(m)).toBe('machine prod/a');
    expect(sourceText(c)).toBe('group web');
  });

  it('derives the same component id as the server and keeps an existing one', () => {
    expect(slugId('My Web Site!')).toBe('my-web-site');
    expect(slugId('!!!')).toBe('component');
    expect(componentFromForm({ name: 'Renamed', kind: 'group', source: 'g', expose: 'no' }, { id: 'website' }).id).toBe('website');
  });

  it('points incidents at components by public name, and refuses a name that matches nothing', () => {
    const comps = draftFromPage(page).components;
    expect(resolveAffected('website, DATABASE', comps)).toEqual(['website', 'database']);
    expect(resolveAffected('', comps)).toEqual([]);
    expect(() => resolveAffected('nope', comps)).toThrow(/nope/);
    const inc = draftFromPage(page).incidents[0];
    const fields = incidentFields(inc, comps);
    expect(fields.find((f) => f.name === 'affects').defaultValue).toBe('Website');
    const form = Object.fromEntries(fields.map((f) => [f.name, f.defaultValue]));
    expect(incidentFromForm(form, inc, comps)).toMatchObject({ id: 'inc-1', title: 'Slow', componentIds: ['website'] });
    expect(componentFields().map((f) => f.name)).toEqual(['name', 'kind', 'namespace', 'source', 'expose']);
  });
});

describe('status page overrides and preview', () => {
  it('builds the override body and shows who set it', () => {
    const form = { status: 'major_outage', reason: ' DB down ', minutes: '30' };
    expect(overrideBody(form)).toEqual({ status: 'major_outage', reason: 'DB down', expiresInMinutes: 30 });
    expect(overrideBody({ ...form, minutes: '' }).expiresInMinutes).toBeNull();
    expect(overrideFields().find((f) => f.name === 'minutes').validate('x')).toBeTruthy();
    expect(overrideFields().find((f) => f.name === 'minutes').validate('')).toBeNull();
    expect(overrideText(page.components[0].override)).toContain('by alice');
    expect(overrideText(null)).toBe('');
  });

  it('shows warnings in the publish question and asks for the title', () => {
    const p = publishPrompt({ warnings: ['Incident text contains an IP address'] }, 'Acme status');
    expect(p.message).toContain('Warning: Incident text contains an IP address');
    expect(p.message).toContain('Type the page title');
    expect(previewHeadline({ public: { title: 'T', overall: 'degraded', components: [1, 2] } })).toBe('T: Degraded performance, 2 components');
    expect(statusInfo('nonsense').label).toBe('Status unavailable');
  });
});

describe('status page API calls', () => {
  const calls = [];
  const spy = () => vi.spyOn(globalThis, 'fetch').mockImplementation((url, opts) => {
    calls.push([String(url).replace(/^.*\/api\/v1/, ''), opts?.method || 'GET', opts?.body]);
    return Promise.resolve(new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } }));
  });

  it('uses the admin routes and previews a draft without saving it', async () => {
    const f = spy();
    calls.length = 0;
    await api.statusPage();
    await api.saveStatusPage({ title: 'T' });
    await api.previewStatusPage({ title: 'T' });
    await api.previewStatusPage(null);
    await api.unpublishStatusPage();
    await api.setStatusOverride('web site', { status: 'maintenance' });
    expect(calls.map((c) => `${c[1]} ${c[0]}`)).toEqual([
      'GET /status-page', 'PUT /status-page', 'POST /status-page/preview', 'POST /status-page/preview', 'POST /status-page/unpublish',
      'PUT /status-page/components/web%20site/override',
    ]);
    expect(JSON.parse(calls[2][2])).toEqual({ draft: { title: 'T' } });
    expect(JSON.parse(calls[3][2])).toEqual({});
    f.mockRestore();
  });

  it('publishing goes through confirmDestroy only and nothing is sent when the user says no', async () => {
    const f = spy();
    calls.length = 0;
    expect(Object.keys(api)).not.toContain('publishStatusPage');
    const no = vi.fn().mockResolvedValue(false);
    expect(await confirmDestroy({ title: 't', message: 'm' }, (d) => d.publishStatusPage('h', 'T'), { ask: no })).toBe(false);
    expect(calls).toEqual([]);
    await destructiveApi.publishStatusPage('abc', 'Acme status');
    await destructiveApi.clearStatusOverride('web');
    expect(Object.keys(api)).not.toContain('clearStatusOverride');
    expect(calls[0][0]).toBe('/status-page/publish');
    expect(JSON.parse(calls[0][2])).toEqual({ planHash: 'abc', confirm: 'Acme status' });
    expect(calls[1].slice(0, 2)).toEqual(['/status-page/components/web/override', 'DELETE']);
    f.mockRestore();
  });
});
