// "Blast radius": what a stop, scale down, restart or delete would affect, shown in the confirm dialog.
// The server writes the sentences; this asks for them and lays them out. A read that failed is shown as
// "could not check", never as nothing affected.

import { api } from './api.js';

const MAX_TARGETS = 5;

const KINDS = { pods: 'pod', vms: 'vm', containers: 'vm', pvcs: 'volume' };

/** One thing an action touches: `{ kind, ns, name, action, replicas }`. */
export function affected(kind, action, row, extra = {}) {
  return { kind, action, ns: row.ns || 'default', name: row.name, ...extra };
}

/** For a dialog's `impact`: a function that asks about every target (the first few). */
export function impactOf(targets, client = api) {
  return async () => {
    const asked = await Promise.all(
      targets.slice(0, MAX_TARGETS).map(async (t) => {
        const label = `${t.ns}/${t.name}`;
        try {
          const report = await client.blastRadius(t.ns, t.kind, t.name, t.action, { replicas: t.replicas });
          if (!Array.isArray(report?.sections)) throw new Error('the server sent no report');
          return { label, report };
        } catch (e) {
          return { label, error: e?.message || String(e) };
        }
      }),
    );
    return { asked, skipped: Math.max(0, targets.length - MAX_TARGETS) };
  };
}

/** The impact of a delete or power action on a resource page, when the page has one. */
export function pageImpact(page, action, rows, client) {
  const kind = KINDS[page];
  if (!kind || !rows.length || rows.some((r) => !r.ns || !r.name)) return undefined;
  return impactOf(rows.map((r) => affected(kind, action, r)), client);
}

/** What one section says, one line each. An empty list counts as "nothing found" only if every read worked. */
export function sectionLines(section) {
  const failed = section.could_not_check || [];
  const lines = (section.items || []).map((i) => ({ text: i.text, tone: i.warn ? 'warn' : 'info' }));
  for (const f of failed) lines.push({ text: `Could not check: ${f}`, tone: 'unknown' });
  if (!lines.length) lines.push({ text: 'None found.', tone: 'none' });
  return lines;
}
