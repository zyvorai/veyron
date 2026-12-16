import { describe, expect, it } from 'vitest';
import { atRows, diffHeadline, diffRows, emptyNote, gapSegments, historyLine, secondsText, sliderBounds, stamp, unixToIso } from '../timeline.js';

const diff = {
  from_frame: '2026-12-20T10:00:00Z',
  to_frame: '2026-12-20T11:00:00Z',
  notes: [],
  machines: {
    created: [{ ns: 'prod', name: 'new', phase: 'Running', node: 'n2' }],
    deleted: [{ ns: 'prod', name: 'gone', phase: 'Running' }],
    phase_changed: [{ ns: 'prod', name: 'a', from: 'Running', to: 'Stopped' }],
    moved_node: [{ ns: 'prod', name: 'b', from: 'n1', to: 'n2' }],
    resized: [{ ns: 'prod', name: 'c', from: '2 vCPU / 4Gi', to: '4 vCPU / 4Gi' }],
    restarted: [],
  },
  nodes: { added: [], removed: [], state_changed: [{ name: 'n1', from: 'Ready', to: 'NotReady' }] },
};

describe('timeline diff wording', () => {
  it('flattens every kind of change into rows', () => {
    const rows = diffRows(diff);
    expect(rows.map((r) => r.kind)).toEqual(['Created', 'Deleted', 'Phase', 'Moved node', 'Resized', 'Node state']);
    expect(rows[2].detail).toBe('Running to Stopped');
    expect(rows[5].tone).toBe('err');
    expect(diffRows(null)).toEqual([]);
  });

  it('says which frames were compared and handles no data', () => {
    expect(diffHeadline(diff)).toBe('Compared the frames at 2026-12-20 10:00 UTC and 2026-12-20 11:00 UTC: 6 changes.');
    expect(diffHeadline({ ...diff, machines: { created: [] }, nodes: {} })).toContain('nothing changed');
    expect(diffHeadline({ notes: ['Nothing has been recorded yet.'] })).toBe('Nothing has been recorded yet.');
  });
});

describe('recording state', () => {
  it('explains an empty or short recording', () => {
    expect(emptyNote({ frames: 0, summary: 'No frames yet.' })).toBe('No frames yet.');
    expect(emptyNote({ frames: 3, history_seconds: 600, summary: '3 frame(s).' })).toBe('Short history: 3 frame(s).');
    expect(emptyNote({ frames: 900, history_seconds: 86400, summary: 'x' })).toBe('');
    expect(emptyNote(null)).toBe('');
  });

  it('places gaps on the range strip and keeps an open gap to now', () => {
    const segs = gapSegments(
      [{ from: 'a', from_unix: 150, to: 'b', to_unix: 200 }, { from: 'c', from_unix: 900, ongoing: true }],
      100, 1100, 1100,
    );
    expect(segs[0]).toMatchObject({ left: 5, width: 5 });
    expect(segs[1]).toMatchObject({ left: 80, ongoing: true });
    expect(gapSegments([], 5, 5, 5)).toEqual([]);
  });

  it('bounds the slider by the first and last frame', () => {
    expect(sliderBounds({ first_frame: '2026-12-20T10:00:00Z', last_frame: '2026-12-20T11:00:00Z' })).toEqual({ min: Date.parse('2026-12-20T10:00:00Z') / 1000, max: Date.parse('2026-12-20T11:00:00Z') / 1000 });
    expect(sliderBounds({})).toBeNull();
    expect(unixToIso(Date.parse('2026-12-20T10:00:00Z') / 1000)).toBe('2026-12-20T10:00:00Z');
  });
});

describe('history lines', () => {
  it('marks changes found after a gap', () => {
    expect(historyLine({ kind: 'phase', from: 'Running', to: 'Stopped', after_gap: false })).toBe('Phase: Running to Stopped');
    expect(historyLine({ kind: 'node', from: 'n1', to: 'n2', after_gap: true })).toContain('during a gap');
    expect(historyLine({ kind: 'appeared', to: 'Running' })).toBe('Appeared: Running');
    expect(historyLine({ kind: 'disappeared', from: 'Running' })).toBe('Disappeared: was Running');
  });

  it('formats times and machine rows', () => {
    expect(stamp('2026-12-20T03:10:00Z')).toBe('2026-12-20 03:10 UTC');
    expect(secondsText(7200)).toBe('2 hours');
    expect(atRows({ machines: [{ ns: 'p', name: 'a', phase: 'Running', cpu: '2', mem: '4Gi', health: 90 }] })[0]).toMatchObject({ id: 'p/a', node: '—', size: '2 vCPU / 4Gi', health: '90' });
  });
});
