// Pure helpers for the "Export to Git" panel; the network and DOM bits live in GitopsExport.jsx.

/** One reviewable text of a Kustomize tree: each file under a `# ---- path` header. */
export function bundleText(files) {
  return (files || []).map((f) => `# ---- ${f.path}\n${f.content.endsWith('\n') ? f.content : `${f.content}\n`}`).join('\n');
}

/** Short status line for the export result. */
export function exportSummary(res) {
  if (!res) return '';
  const n = res.count ?? 0;
  const parts = [`${n} Machine${n === 1 ? '' : 's'} exported from ${res.namespace}`];
  const skipped = res.skipped?.length || 0;
  if (skipped) parts.push(`${skipped} skipped (${res.skipped.map((s) => `${s.name}: ${s.reason}`).join(', ')})`);
  const warns = res.warnings?.length || 0;
  if (warns) parts.push(`${warns} warning${warns === 1 ? '' : 's'}`);
  return parts.join(' · ');
}

/** Namespaces worth offering: drop system namespaces, keep order, no duplicates. */
export function exportableNamespaces(names) {
  const seen = new Set();
  return (names || []).filter((n) => {
    if (!n || seen.has(n) || /^(kube-|kairon-system$|veyron-system$)/.test(n)) return false;
    seen.add(n);
    return true;
  });
}
