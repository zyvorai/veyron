import { Fragment, useEffect, useMemo, useRef, useState } from 'react';
import { Search, CornerDownLeft, Plus, Sun, Moon, Monitor, Terminal, ArrowRight, Sparkles, Filter, Star, Play, Square, RotateCw, Pause, Camera } from 'lucide-react';
import { api } from './api.js';
import { nextTheme } from './theme.js';
import { applyFilter, looksLikeQuestion, newRemoteHits } from './aisearch.js';
import { NAV, RES_META, CHAPTER_ICONS, pageLabel, pageBlurb } from './resources.js';
import { Status } from './status.jsx';
import { useFocusTrap } from './a11y.js';
import { PAGE_KEYWORDS, rankItems } from './searchRank.js';
import { verbItems } from './vmVerbs.js';
import { idleList, isPinnable, loadPins, loadRecent, pushRecent, togglePin } from './paletteStore.js';

const VERB_ICONS = { start: Play, stop: Square, restart: RotateCw, pause: Pause, unpause: Play, snapshot: Camera };

/** ⌘K palette: jump to pages, resources and actions. */
export function CommandPalette({ open, onClose, data, go, theme, onToggleTheme, onCreate, onConsole, onAsk, onVerb, role }) {
  const [q, setQ] = useState('');
  const [found, setFound] = useState(null);
  const [remote, setRemote] = useState([]);
  const [idx, setIdx] = useState(0);
  const [pins, setPins] = useState(() => loadPins());
  const [notice, setNotice] = useState('');
  const inputRef = useRef(null);
  const listRef = useRef(null);
  const dialogRef = useRef(null);
  useFocusTrap(dialogRef, open);

  useEffect(() => {
    if (open) {
      setQ('');
      setFound(null);
      setRemote([]);
      setIdx(0);
      setPins(loadPins());
      setNotice('');
      setTimeout(() => inputRef.current?.focus(), 10);
    }
  }, [open]);

  const items = useMemo(() => {
    const out = [];
    out.push({ key: 'act:new', group: 'Actions', label: 'Create a machine', hint: 'New VM from a template', I: Plus, run: onCreate });
    out.push({
      key: 'act:theme',
      group: 'Actions',
      label: `Theme: ${theme} (switch to ${nextTheme(theme)})`,
      hint: 'Appearance: dark, light or follow the system',
      I: theme === 'dark' ? Moon : theme === 'light' ? Sun : Monitor,
      run: onToggleTheme,
    });
    for (const g of NAV) {
      for (const [id] of g.items) {
        out.push({
          key: `page:${id}`,
          group: 'Pages',
          label: pageLabel(id),
          hint: pageBlurb(id) || g.g,
          keywords: [g.g, ...(PAGE_KEYWORDS[id] || [])],
          I: RES_META[id]?.I || CHAPTER_ICONS[id] || ArrowRight,
          run: () => go(id),
        });
      }
    }
    for (const [id, res] of Object.entries(data)) {
      for (const r of (res.rows || []).slice(0, 400)) {
        if (!r?.name) continue;
        out.push({
          key: `res:${id}:${r.id}`,
          group: res.l,
          label: r.name,
          hint: [r.ns, r.os !== '—' ? r.os : null, r.host !== '—' ? r.host : null].filter(Boolean).join(' · '),
          status: r.status,
          I: res.I,
          run: () => go(id, r.id),
        });
        if (id === 'vms' && r.status === 'Running') {
          out.push({
            key: `console:${r.id}`,
            group: 'Actions',
            label: `Open console · ${r.name}`,
            hint: 'Live screen',
            I: Terminal,
            run: () => onConsole(r),
          });
        }
      }
    }
    return out;
  }, [data, theme, go, onCreate, onToggleTheme, onConsole]);

  const results = useMemo(() => {
    const askItems = [];
    if (q.trim() && looksLikeQuestion(q)) {
      const text = q.trim().replace(/^\?\s*/, '');
      askItems.push({
        key: 'ask:find',
        group: 'Ask',
        label: `Find: ${text}`,
        hint: 'Filter what is loaded, in plain language',
        I: Filter,
        keep: true,
        run: () => runFind(text),
      });
      if (onAsk) {
        askItems.push({
          key: 'ask:ai',
          group: 'Ask',
          label: `Ask Veyron AI: ${text}`,
          hint: 'Opens the assistant (⌘J)',
          I: Sparkles,
          run: () => onAsk(text),
        });
      }
    }
    if (found) {
      const res = data[found.filter.resource];
      const head = { key: 'found:head', group: found.explanation, label: `${found.rows.length} match${found.rows.length === 1 ? '' : 'es'}`, hint: found.source === 'llm' ? 'Interpreted by the model' : 'Interpreted by rules', I: Filter };
      const rows = found.rows.slice(0, 60).map((r) => ({
        key: `found:${r.id}`,
        group: found.explanation,
        label: r.name,
        hint: [r.ns, r.os && r.os !== '—' ? r.os : null, r.host && r.host !== '—' ? r.host : null].filter(Boolean).join(' · '),
        status: r.status,
        I: res?.I || ArrowRight,
        run: () => go(found.filter.resource, r.id),
      }));
      return [...askItems, head, ...rows];
    }
    if (!q.trim()) {
      return idleList(items, { pins, recent: loadRecent() });
    }
    // Machine verbs ("restart web-01") only exist while searching, so they never crowd the starter list.
    const verbs = onVerb ? verbItems(data.vms?.rows, role, onVerb, VERB_ICONS) : [];
    const ranked = rankItems(verbs.length ? [...items, ...verbs] : items, q);
    const order = [...new Set(ranked.map((it) => it.group))];
    const grouped = order.flatMap((g) => ranked.filter((it) => it.group === g));
    const cluster = remote.map((h) => ({
      key: `remote:${h.page}:${h.id}`,
      group: 'Cluster search',
      label: h.title,
      hint: h.subtitle,
      status: h.status,
      I: data[h.page]?.I || ArrowRight,
      run: () => go(h.page, h.id),
    }));
    if (cluster.length) grouped.push(...cluster);
    return ranked.length && !looksLikeQuestion(q) ? [...grouped, ...askItems] : [...askItems, ...grouped];
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items, q, found, data, onAsk, onVerb, role, remote, pins]);

  useEffect(() => {
    setIdx(0);
    setFound(null);
  }, [q]);

  // Cross-resource server search (pods, nodes, PVCs, VMs beyond what the console has loaded).
  useEffect(() => {
    const text = q.trim();
    if (!open || text.length < 2 || looksLikeQuestion(text)) {
      setRemote([]);
      return undefined;
    }
    let cancelled = false;
    const t = setTimeout(async () => {
      try {
        const r = await api.search(text);
        if (!cancelled) setRemote(newRemoteHits(r?.results, data));
      } catch {
        if (!cancelled) setRemote([]);
      }
    }, 250);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [q, open]);

  async function runFind(text) {
    setFound({ filter: { resource: 'vms' }, rows: [], explanation: 'Searching…', source: '' });
    try {
      const r = await api.aiSearch(text);
      const rows = applyFilter(data[r.filter.resource]?.rows || [], r.filter);
      setFound({ ...r, rows });
      setIdx(1);
    } catch (e) {
      setFound({ filter: { resource: 'vms' }, rows: [], explanation: `Search failed: ${e.message}`, source: '' });
    }
  }

  useEffect(() => {
    listRef.current?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [idx]);

  if (!open) return null;

  const choose = (it) => {
    if (!it) return;
    if (it.keep) {
      it.run?.();
      return;
    }
    if (!it.run) return;
    pushRecent(it.key);
    onClose();
    it.run?.();
  };

  const pin = (it) => {
    if (!it || !isPinnable(it.key)) return;
    const r = togglePin(it.key);
    setPins(r.pins);
    setNotice(r.full ? 'Pin limit reached: unpin something first.' : '');
  };

  const onKey = (e) => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'd') {
      e.preventDefault();
      pin(results[idx]);
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      setIdx((i) => Math.min(results.length - 1, i + 1));
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      setIdx((i) => Math.max(0, i - 1));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      choose(results[idx]);
    } else if (e.key === 'Escape') {
      onClose();
    }
  };

  let lastGroup = null;
  return (
    <div className="cmdk-scrim" onMouseDown={onClose}>
      <div ref={dialogRef} className="cmdk" role="dialog" aria-modal="true" aria-label="Command palette" onMouseDown={(e) => e.stopPropagation()}>
        <label className="cmdk-input">
          <Search size={18} />
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={onKey}
            placeholder="Search, or ask: stopped windows vms with more than 8 GB"
            aria-label="Search"
          />
          <kbd>esc</kbd>
        </label>
        <div className="cmdk-list" ref={listRef} role="listbox">
          {results.length === 0 && <div className="cmdk-empty">No results for “{q}”.</div>}
          {results.map((it, i) => {
            const head = it.group !== lastGroup ? it.group : null;
            lastGroup = it.group;
            const I = it.I || ArrowRight;
            const pinnable = isPinnable(it.key);
            const pinned = pins.includes(it.key);
            return (
              <Fragment key={`${it.key}-${i}`}>
                {head && <div className="cmdk-group">{head}</div>}
                <div className="cmdk-row">
                  <button
                    type="button"
                    role="option"
                    aria-selected={i === idx}
                    className="cmdk-item"
                    onMouseMove={() => setIdx(i)}
                    onClick={() => choose(it)}
                  >
                    <span className="cmdk-ico">
                      <I size={15} strokeWidth={1.9} />
                    </span>
                    <span className="cmdk-text">
                      <b>{it.label}</b>
                      {it.hint && <small>{it.hint}</small>}
                    </span>
                    {it.status && <Status s={it.status} />}
                    {i === idx && <CornerDownLeft size={14} className="cmdk-enter" />}
                  </button>
                  {pinnable && (
                    <button
                      type="button"
                      className={`cmdk-pin${pinned ? ' on' : ''}`}
                      aria-label={`${pinned ? 'Unpin' : 'Pin'} ${it.label}`}
                      aria-pressed={pinned}
                      onClick={() => pin(it)}
                    >
                      <Star size={14} strokeWidth={1.9} fill={pinned ? 'currentColor' : 'none'} />
                    </button>
                  )}
                </div>
              </Fragment>
            );
          })}
        </div>
        {notice && (
          <div className="cmdk-notice" role="status">
            {notice}
          </div>
        )}
        <div className="cmdk-foot">
          <span>
            <kbd>↑</kbd>
            <kbd>↓</kbd> to move
          </span>
          <span>
            <kbd>↵</kbd> to open
          </span>
          <span>
            <kbd>⌘D</kbd> to pin
          </span>
          <span>
            <kbd>⌘K</kbd> anywhere
          </span>
        </div>
      </div>
    </div>
  );
}
