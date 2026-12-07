// Pure helpers for the Machine YAML editor: a line diff against the loaded document and
// the summary of the server's dry-run verdict. No DOM, so vitest covers it directly.

/** Line diff (LCS). Returns [{type: 'same'|'add'|'del', text}] in document order. */
export function lineDiff(before, after) {
  const a = splitLines(before);
  const b = splitLines(after);
  // Trim the common head and tail first: most edits touch a few lines of a long file.
  let head = 0;
  while (head < a.length && head < b.length && a[head] === b[head]) head++;
  let tail = 0;
  while (tail < a.length - head && tail < b.length - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  const am = a.slice(head, a.length - tail);
  const bm = b.slice(head, b.length - tail);
  const n = am.length;
  const m = bm.length;
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      dp[i][j] = am[i] === bm[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
    }
  }
  const out = a.slice(0, head).map((text) => ({ type: 'same', text }));
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (am[i] === bm[j]) {
      out.push({ type: 'same', text: am[i] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      out.push({ type: 'del', text: am[i++] });
    } else {
      out.push({ type: 'add', text: bm[j++] });
    }
  }
  while (i < n) out.push({ type: 'del', text: am[i++] });
  while (j < m) out.push({ type: 'add', text: bm[j++] });
  for (const text of a.slice(a.length - tail)) out.push({ type: 'same', text });
  return out;
}

function splitLines(s) {
  const t = String(s ?? '').replace(/\r\n/g, '\n');
  if (t === '') return [];
  return (t.endsWith('\n') ? t.slice(0, -1) : t).split('\n');
}

export function diffStats(diff) {
  let added = 0;
  let removed = 0;
  for (const d of diff) {
    if (d.type === 'add') added++;
    else if (d.type === 'del') removed++;
  }
  return { added, removed, changed: added + removed > 0 };
}

/** Collapse long unchanged runs to `context` lines around each change; gaps become {type:'gap', skipped}. */
export function foldDiff(diff, context = 3) {
  const keep = new Array(diff.length).fill(false);
  diff.forEach((d, i) => {
    if (d.type === 'same') return;
    for (let k = Math.max(0, i - context); k <= Math.min(diff.length - 1, i + context); k++) keep[k] = true;
  });
  const out = [];
  let skipped = 0;
  diff.forEach((d, i) => {
    if (keep[i]) {
      if (skipped) out.push({ type: 'gap', skipped });
      skipped = 0;
      out.push(d);
    } else skipped++;
  });
  if (skipped && out.length) out.push({ type: 'gap', skipped });
  return out;
}

/** One-line human summary of the server's PUT /yaml response. */
export function verdictText(res) {
  if (!res) return '';
  const n = res.changes?.length || 0;
  if (res.applied) return `Applied: ${n} field${n === 1 ? '' : 's'} changed`;
  if (res.dry_run && n) return `Accepted by the API server (dry run): ${n} field${n === 1 ? '' : 's'} would change`;
  if (!n) return 'No changes';
  return res.message || '';
}

/** Render a changed value compactly for the change list. */
export function fmtValue(v) {
  if (v === null || v === undefined) return '(unset)';
  if (typeof v === 'string') return v;
  return JSON.stringify(v);
}
