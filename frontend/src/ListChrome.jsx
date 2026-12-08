// What every resource list page shares above its table: one title, one New, a one-line summary.
import { Search, Plus, List, LayoutGrid, X, RefreshCw } from 'lucide-react';
import { EmptyArt } from './story.jsx';

/** Sticky bar: the page's only title and its only page-level New. */
export function ListToolbar({ title, Icon, search, query, onQuery, view, onView, extra, onRefresh, busy, onNew }) {
  return (
    <div className="localnav">
      <div className="localnav-inner">
        <h1 className="localnav-title">
          {Icon && <Icon size={18} strokeWidth={1.9} />}
          {title}
        </h1>
        <label className="tsearch">
          <Search size={14} />
          <input value={query} onChange={(e) => onQuery(e.target.value)} placeholder={search} />
          {query && (
            <button type="button" onClick={() => onQuery('')} aria-label="Clear search">
              <X size={13} />
            </button>
          )}
        </label>
        <div className="seg">
          <button className="tb" aria-pressed={view === 'list'} onClick={() => onView('list')} aria-label="List view">
            <List size={15} />
          </button>
          <button className="tb" aria-pressed={view === 'grid'} onClick={() => onView('grid')} aria-label="Grid view">
            <LayoutGrid size={15} />
          </button>
        </div>
        {extra}
        <button className="tb" onClick={onRefresh} title="Refresh" aria-label="Refresh">
          <RefreshCw size={15} className={busy ? 'spin' : ''} />
        </button>
        {onNew && (
          <button className="btn primary sm" onClick={onNew}>
            <Plus size={14} />
            New
          </button>
        )}
      </div>
    </div>
  );
}

/** What the page is, and its headline numbers, in one line so the table starts near the top. */
export function ListSummary({ blurb, metrics, loaded, query, matches }) {
  return (
    <div className="res-summary">
      <p className="res-lede">{blurb}</p>
      {(metrics.length > 0 || query) && (
        <div className="res-metrics">
          {metrics.map(([n, label, warn]) => (
            <div key={label} data-warn={(warn && n > 0) || undefined}>
              <b>{loaded ? n.toLocaleString() : '—'}</b>
              <span>{label}</span>
            </div>
          ))}
          {query && (
            <div>
              <b>{matches}</b>
              <span>match “{query}”</span>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/** Nothing to list. It points at the toolbar's New instead of adding a second one. */
export function ListEmpty({ tone, title, hint }) {
  return (
    <div className="empty">
      <div>
        <EmptyArt tone={tone} />
        <b>{title}</b>
        {hint && <p className="lede">{hint}</p>}
      </div>
    </div>
  );
}

/** The sentence under an empty list's title. `canNew` is whether the toolbar offers New to this user. */
export function emptyHint({ loaded, query, atlasOff, page, includeCompleted, own, canNew }) {
  if (!loaded) return 'Fetching live data from your cluster.';
  if (query) return 'Try a different search, or clear it.';
  if (atlasOff) return 'Set VEYRON_ATLAS_URL (and VEYRON_ATLAS_TOKEN if Atlas requires auth) on the Veyron deployment to enable Ceph snapshots and off-cluster backups.';
  if (page === 'pods' && !includeCompleted) return 'Completed pods are hidden. Use “Include completed” to show them.';
  const how = !canNew
    ? ''
    : page === 'vms'
      ? 'Use New to create one from a current OS template. It takes about a minute.'
      : page === 'backups'
        ? 'Use New to back up a machine now, or add a schedule above.'
        : 'Use New to add one.';
  return [own, how].filter(Boolean).join(' ');
}
