import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { ListEmpty, ListSummary, ListToolbar, emptyHint } from '../ListChrome.jsx';
import { RES_META } from '../resources.js';
import { scheduleNote, schedulesBlocked } from '../snapshotCaps.js';

const render = (c, props) => renderToStaticMarkup(createElement(c, props));
const bar = { title: 'Snapshot schedules', search: 'Search', query: '', view: 'list', onQuery() {}, onView() {} };

describe('list page header', () => {
  it('has the title once and one New across toolbar, summary and empty state', () => {
    const html = render(ListToolbar, { ...bar, onNew() {} })
      + render(ListSummary, { blurb: 'Recurring VM snapshots on a cron.', metrics: [[0, 'schedules']], loaded: true, query: '' })
      + render(ListEmpty, { tone: 'sky', title: 'No snapshot schedules.', hint: 'Use New to add one.' });
    expect(html.match(/<h[1-6][ >]/g)).toEqual(['<h1 ']);
    expect(html.match(/Snapshot schedules/g)).toHaveLength(1);
    expect(html.match(/>New<\/button>/g)).toHaveLength(1);
    expect(html.match(/class="(btn primary|pill)/g)).toHaveLength(1);
  });
  it('offers no New to someone who cannot create', () => {
    expect(render(ListToolbar, bar)).not.toContain('>New<');
  });
  it('keeps the numbers, unknown until loaded, and the match count', () => {
    const html = render(ListSummary, { blurb: 'b', metrics: [[3, 'need a look', true]], loaded: false, query: 'web', matches: 1 });
    expect(html).toContain('<b>—</b><span>need a look</span>');
    expect(html).toContain('<b>1</b><span>match “web”</span>');
  });
});

describe('empty list hint', () => {
  const base = { loaded: true, query: '', page: 'schedules', canNew: true };
  it('points at the toolbar New only when there is one', () => {
    expect(emptyHint(base)).toBe('Use New to add one.');
    const backups = emptyHint({ ...base, page: 'backups', own: RES_META.backups.emptyHint });
    expect(backups.match(/Use New/g)).toHaveLength(1);
    expect(emptyHint({ ...base, canNew: false })).toBe('');
    expect(emptyHint({ ...base, canNew: false, own: 'Nothing is orphaned.' })).toBe('Nothing is orphaned.');
  });
  it('explains loading, searching and hidden pods first', () => {
    expect(emptyHint({ ...base, loaded: false })).toContain('Fetching');
    expect(emptyHint({ ...base, query: 'x' })).toContain('different search');
    expect(emptyHint({ ...base, page: 'pods', includeCompleted: false })).toContain('Include completed');
  });
});

describe('schedules that cannot run', () => {
  it('are blocked exactly when the note says so', () => {
    const off = { kairon: true, cluster: { csi_snapshots: { available: false } } };
    expect(schedulesBlocked(off)).toBe(true);
    expect(scheduleNote(off)).toContain('cannot run here');
    expect(schedulesBlocked({ cluster: { csi_snapshots: { available: true } } })).toBe(false);
    expect(schedulesBlocked(null)).toBe(false);
  });
});
