import { ChevronRight } from 'lucide-react';
import { opsGroup } from './opsGroups.js';

/** One collapsible group of the Ops tab. `id` picks the title, hint, default state and danger styling. */
export function OpsGroup({ id, children }) {
  const g = opsGroup(id);
  return (
    <details className={`ops-group${g.danger ? ' danger' : ''}`} open={g.open || undefined} data-group={id}>
      <summary>
        <ChevronRight size={14} className="ops-group-chev" aria-hidden="true" />
        <span className="ops-group-t">
          <b>{g.title}</b>
          <small>{g.hint}</small>
        </span>
      </summary>
      <div className="ops-group-body">{children}</div>
    </details>
  );
}
