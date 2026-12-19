// Pure helpers for the Fleet page: what each column says and the numbers in the summary band.

const CLOUDS = { aws: 'AWS', gcp: 'Google Cloud', azure: 'Azure', mixed: 'Mixed' };

/** Display name of a cloud id; anything the API could not tell is "Unknown". */
export const cloudLabel = (c) => CLOUDS[c] || 'Unknown';

/** "c8i.large ×3, m8i.large" (most nodes first), or an em dash when no node names a type. */
export function instanceText(types) {
  const e = Object.entries(types || {}).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  if (!e.length) return '—';
  return e.map(([t, n]) => (n > 1 ? `${t} ×${n}` : t)).join(', ');
}

/** Region text: the one region, "multiple (a, b)" or "unknown". */
export function regionText(c) {
  if (c.region === 'multiple') return `multiple (${(c.regions || []).join(', ')})`;
  return c.region && c.region !== 'unknown' ? c.region : 'unknown';
}

export function fleetRows(clusters) {
  return (clusters || []).map((c) => ({
    id: c.context || c.name,
    name: c.name,
    status: c.reachable ? 'Reachable' : 'Unreachable',
    version: c.reachable ? c.version || '—' : '—',
    nodes: c.reachable ? `${c.node_count ?? 0}${c.nodes_truncated ? '+' : ''}` : '—',
    cloud: cloudLabel(c.cloud),
    region: regionText(c),
    zones: (c.zones || []).join(', ') || '—',
    types: instanceText(c.instance_types),
    active: c.active ? 'Yes' : '—',
  }));
}

export function fleetSummary(clusters) {
  const list = clusters || [];
  const up = list.filter((c) => c.reachable);
  return {
    clusters: list.length,
    reachable: up.length,
    unreachable: list.length - up.length,
    nodes: up.reduce((n, c) => n + (c.node_count || 0), 0),
  };
}

/** One line per unreachable cluster, with the reason the API gave. */
export function fleetProblems(clusters) {
  return (clusters || []).filter((c) => !c.reachable).map((c) => `${c.name}: ${c.error || 'not reachable'}`);
}

/** The line under the table about how fresh the data is. */
export function freshness(d) {
  if (!d || !d.generated_at) return '';
  const age = d.cached ? ` Cached for up to ${d.cache_ttl_secs || 30} seconds.` : '';
  return `Read ${new Date(d.generated_at).toLocaleTimeString()}.${age}`;
}
