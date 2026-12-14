import { controlFlag } from './attention.js';
import { useMemo, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import { Status, Meter } from './status.jsx';
import { absTime } from './api.js';

/** Hover text for a cell whose value may be cut off by the column width; none for meters and actions. */
export function cellTitle(col, row) {
  const [k, , t, unit] = col;
  if (t === 'meter' || t === 'act' || t === 'st') return undefined;
  const v = row[k];
  if (v == null || v === '—' || typeof v === 'object') return undefined;
  return `${v}${unit || ''}`;
}

function Cell({ col, row }) {
  const [k, , t, unit] = col;
  const v = row[k];
  if (t === 'st' && controlFlag(row)) return <><Status s={v} /> <span className="st-flag" title={row.control?.message || row.message}>{controlFlag(row)}</span></>;
  if (t === 'st') return row.reason ? <span title={row.reason}><Status s={v} /></span> : <Status s={v} />;
  if (t === 'meter') return <Meter v={v} />;
  if (t === 'act') return <span className="vt-acts">{v}</span>;
  if (k === 'name') return <span className="name">{v}</span>;
  if (k === 'age' && row.at) return <span title={absTime(row.at) || undefined}>{v ?? '—'}</span>;
  return <span className={t === 'm' ? 'mono dim' : t === 'n' ? '' : ''}>{v ?? '—'}{unit && v != null && v !== '—' ? unit : ''}</span>;
}

/** `initialSort={null}` keeps the rows in the order given (e.g. newest first) until a header is clicked. */
export function Table({ cols, rows, selected, focus, onRow, onMenu, rowAction, initialSort = { k: 'name', d: 1 } }) {
  const [sort, setSort] = useState(initialSort);
  const sorted = useMemo(() => {
    const arr = [...rows];
    if (!sort) return arr;
    arr.sort((a, b) => {
      // Relative ages ("5m ago") do not order as text; sort on the underlying time.
      const key = sort.k === 'age' && a.at !== undefined ? 'at' : sort.k;
      const av = a[key];
      const bv = b[key];
      if (av == null && bv == null) return 0;
      if (av == null) return 1;
      if (bv == null) return -1;
      return (av > bv ? 1 : av < bv ? -1 : 0) * sort.d;
    });
    return arr;
  }, [rows, sort]);

  return (
    <table className={`vt${cols.length >= 7 ? ' dense' : ''}`}>
      <thead>
        <tr>
          {cols.map((c) => (
            <th
              key={c[0]}
              className={c[2] === 'n' ? 'num' : ''}
              tabIndex={0}
              aria-sort={sort?.k === c[0] ? (sort.d > 0 ? 'ascending' : 'descending') : 'none'}
              onClick={() => setSort({ k: c[0], d: sort?.k === c[0] ? -sort.d : 1 })}
              onKeyDown={(e) => {
                if (e.key === 'Enter' || e.key === ' ') {
                  e.preventDefault();
                  setSort({ k: c[0], d: sort?.k === c[0] ? -sort.d : 1 });
                }
              }}
            >
              {c[1]}
              {sort?.k === c[0] && (
                <span className="s">
                  <ChevronDown size={11} style={{ transform: sort.d < 0 ? 'rotate(180deg)' : '' }} />
                </span>
              )}
            </th>
          ))}
          {rowAction && <th aria-label="Actions" />}
        </tr>
      </thead>
      <tbody>
        {sorted.map((r) => (
          <tr
            key={r.id}
            aria-selected={selected?.has(r.id)}
            className={focus === r.id ? 'focus' : ''}
            tabIndex={onRow ? 0 : undefined}
            onClick={(e) => onRow?.(r, e)}
            onKeyDown={(e) => {
              if (!onRow) return;
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                onRow(r, e);
              } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                e.preventDefault();
                const sib = e.key === 'ArrowDown' ? e.currentTarget.nextElementSibling : e.currentTarget.previousElementSibling;
                sib?.focus();
              }
            }}
            onContextMenu={(e) => onMenu?.(r, e)}
          >
            {cols.map((c) => (
              <td key={c[0]} className={c[2] === 'n' ? 'num' : ''} title={cellTitle(c, r)}>
                <Cell col={c} row={r} />
              </td>
            ))}
            {rowAction && (
              <td className="num">
                <button
                  className="btn sm secondary"
                  onClick={(e) => {
                    e.stopPropagation();
                    rowAction.onClick(r);
                  }}
                >
                  {rowAction.label}
                </button>
              </td>
            )}
          </tr>
        ))}
      </tbody>
    </table>
  );
}
