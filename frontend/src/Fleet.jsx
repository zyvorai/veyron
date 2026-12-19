import { api } from './api.js';
import { Band, DataTable, Note, Shell, Specs, useSources } from './insights.jsx';
import { fleetProblems, fleetRows, fleetSummary, freshness } from './fleet.js';

/** Every cluster this API can reach, side by side: reachable, version, nodes, cloud and region. Read only. */
export function FleetPage() {
  const s = useSources({ fleet: api.fleetClusters });
  const d = s.get('fleet');
  const list = d?.clusters || [];
  const sum = fleetSummary(list);
  const loaded = s.loaded('fleet');
  return (
    <Shell
      kicker="Platform"
      title="Fleet"
      lede="Every cluster in this API's kubeconfig, with where it runs. Read only."
      busy={s.busy}
      onRefresh={() => s.reload()}
    >
      <Specs
        items={[
          ['Clusters', loaded ? sum.clusters : s.pending('fleet')],
          ['Reachable', loaded ? sum.reachable : s.pending('fleet')],
          ['Unreachable', loaded ? sum.unreachable : s.pending('fleet')],
          ['Nodes', loaded ? sum.nodes : s.pending('fleet')],
        ]}
      />
      <Band wide kicker="Clusters" title="Fleet">
        <DataTable
          cols={[
            ['name', 'Cluster'],
            ['status', 'Status', 'st'],
            ['version', 'Version', 'm'],
            ['nodes', 'Nodes', 'n'],
            ['cloud', 'Cloud', 'm'],
            ['region', 'Region', 'm'],
            ['zones', 'Zones', 'm'],
            ['types', 'Instance types', 'm'],
            ['active', 'Active', 'm'],
          ]}
          rows={fleetRows(list)}
          loading={!loaded && !s.err('fleet')}
          error={s.err('fleet')}
          empty="No clusters found. Mount a kubeconfig on the API pod to list more than the local cluster."
        />
        {fleetProblems(list).map((p) => (
          <Note key={p} warn>
            {p}
          </Note>
        ))}
        {d?.truncated && <Note warn>More contexts exist than were checked. Only the first 50 are shown.</Note>}
        <Note>
          Cloud, region and instance type come from node labels and provider IDs; a cluster that does not set them reads
          unknown. This page only reads: it does not switch clusters (use Clusters for that).
          {freshness(d) ? ` ${freshness(d)}` : ''}
        </Note>
      </Band>
    </Shell>
  );
}
