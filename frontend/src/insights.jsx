import { SetupSteps } from './SetupSteps.jsx';
import { AccessReviewPanel, ApiKeysPanel } from './ApiOnlyPanels.jsx';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { Search, Trash2, Play, KeyRound, Download, RefreshCw, Plus } from 'lucide-react';
import {
  api, money, relTime, tidyEventMessage, mapRole, mapBinding, mapUser, mapCiliumPolicy,
} from './api.js';
import { Table } from './Table.jsx';
import { confirmDestroy, deletePrompt } from './destructive.js';
import { PageHero } from './PageHero.jsx';
import { MachineExportBand } from './GitopsExport.jsx';
import { askConfirm, askText } from './Dialogs.jsx';
import { statText, anyPending, applicableAverage } from './loadingState.js';
import { percentText, budgetText, burnText, machinesText, scopeNote, worstBurn, breachedCount } from './sloView.js';
import { useCanMutate } from './roles.js';
import {
  GROUPS, SCOPES, groupBy, budgetBody, findingRows, chargebackRows, utilisationNotice, thresholdsText, scopeLabel,
} from './costOps.js';

/** Loads every source independently so one slow or failing endpoint never blanks the page. */
export function useSources(sources) {
  const [state, setState] = useState({});
  const [busy, setBusy] = useState(false);
  // `{ quiet: true }` is for polling: no spinner, and a failed read keeps what is shown.
  const reload = useCallback(async (opts) => {
    const quiet = opts?.quiet === true;
    if (!quiet) setBusy(true);
    await Promise.all(
      Object.entries(sources).map(async ([k, fn]) => {
        try {
          const v = await fn();
          setState((s) => ({ ...s, [k]: { v } }));
        } catch (e) {
          if (!quiet) setState((s) => ({ ...s, [k]: { err: e.message || String(e) } }));
        }
      }),
    );
    if (!quiet) setBusy(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useEffect(() => {
    reload();
  }, [reload]);
  const get = (k) => state[k]?.v;
  const err = (k) => state[k]?.err;
  const loaded = (k) => k in state && !('err' in state[k]);
  const pending = (k) => (err(k) ? '—' : '…');
  /** True until every named source has answered (value or error): feeds `<Specs loading>`. */
  const loading = (...keys) => anyPending(state, keys);
  return { get, err, loaded, pending, loading, busy, reload };
}

export function Shell({ kicker, title, lede, busy, onRefresh, children }) {
  return (
    <div className="chapter-page insight-page">
      <PageHero kicker={kicker} title={title} lede={lede} onRefresh={onRefresh} busy={busy} />
      {children}
    </div>
  );
}

/** Stat band. `loading` shows a shimmering '—' in place of every value (never a fake zero). */
export function Specs({ items, loading }) {
  return (
    <section className="apple-band-paper">
      <div className="specs" aria-busy={loading || undefined}>
        {items.map(([label, value, warn]) => (
          <div key={label} data-warn={!loading && warn ? true : undefined} data-loading={loading || undefined}>
            <b>{statText(value, loading)}</b>
            <span>{label}</span>
          </div>
        ))}
      </div>
    </section>
  );
}

/** `wide` bands span the full page; plain bands pair up side by side on wide screens. */
export function Band({ kicker, title, lede, wide, actions, children }) {
  return (
    <section className={wide ? 'insight-band' : 'apple-band'}>
      <div className="apple-chapter insight-chapter">
        {kicker && <div className="kicker">{kicker}</div>}
        <div className="insight-head">
          <h2>{title}</h2>
          {actions && <div className="insight-acts">{actions}</div>}
        </div>
        {lede && <p className="insight-lede">{lede}</p>}
        {children}
      </div>
    </section>
  );
}

export function Note({ children, warn }) {
  return <p className={`insight-note${warn ? ' warn' : ''}`}>{children}</p>;
}

export function DataTable({ cols, rows, empty, loading, error, filter, limit = 50, chrono }) {
  const [q, setQ] = useState('');
  const [all, setAll] = useState(false);
  const shown = useMemo(() => {
    const list = rows || [];
    if (!q) return list;
    const needle = q.toLowerCase();
    return list.filter((r) =>
      Object.values(r).some((v) => (typeof v === 'string' || typeof v === 'number') && String(v).toLowerCase().includes(needle)),
    );
  }, [rows, q]);
  if (error) return <div className="ops-err">{error}</div>;
  if (loading) return <Note>Loading…</Note>;
  return (
    <>
      {filter && (rows || []).length > 8 && (
        <label className="tsearch insight-filter">
          <Search size={14} />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={filter} />
        </label>
      )}
      {shown.length === 0 ? (
        <Note>{q ? 'Nothing matches.' : empty}</Note>
      ) : (
        <div className="table-card">
          <Table cols={cols} rows={all ? shown : shown.slice(0, limit)} {...(chrono ? { initialSort: null } : {})} />
        </div>
      )}
      {!all && shown.length > limit && (
        <button type="button" className="btn sm secondary insight-more" onClick={() => setAll(true)}>
          Show all {shown.length}
        </button>
      )}
    </>
  );
}

const isAdmin = (user) => user?.role === 'admin';
const pct = (v) => (v == null || !Number.isFinite(Number(v)) ? '—' : `${Math.round(Number(v) * 10) / 10}%`);
const yesNo = (v) => (v == null ? '—' : v ? 'Yes' : 'No');
export const titleCase = (s) => String(s || '').replace(/[_-]+/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase());

function downloadJson(filename, data) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export async function run(showToast, fn, done) {
  try {
    await fn();
    if (done) showToast(done);
    return true;
  } catch (e) {
    showToast(e.message || String(e), true);
    return false;
  }
}

/* ───────────────────────── Operations ───────────────────────── */

/** Monthly run-rate by namespace, tenant or machine label. Loads on its own so changing the grouping never reloads the page. */
function ChargebackBand() {
  const [kind, setKind] = useState('namespace');
  const [key, setKey] = useState('');
  const [state, setState] = useState({ loading: true });
  const g = groupBy(kind, key);
  useEffect(() => {
    if (g.error) {
      setState({ hint: g.error });
      return undefined;
    }
    let live = true;
    setState({ loading: true });
    api
      .chargeback(g.value)
      .then((report) => live && setState({ report }))
      .catch((e) => live && setState({ error: e.message || String(e) }));
    return () => {
      live = false;
    };
  }, [g.value, g.error]);
  const report = state.report;
  const cur = report?.currency || 'USD';
  return (
    <Band
      wide
      kicker="Chargeback"
      title="Who the run-rate belongs to"
      lede="Monthly run-rate of running machines plus bound volumes, grouped for charging back."
    >
      <div className="insight-form">
        <label>
          Group by
          <select value={kind} onChange={(e) => setKind(e.target.value)}>
            {GROUPS.map(([v, l]) => (
              <option key={v} value={v}>
                {l}
              </option>
            ))}
          </select>
        </label>
        {kind === 'label' && (
          <label>
            Label key
            <input value={key} onChange={(e) => setKey(e.target.value)} placeholder="team" />
          </label>
        )}
      </div>
      <DataTable
        cols={[
          ['group', 'Group'],
          ['machines', 'Machines', 'm'],
          ['cpu', 'CPU', 'n'],
          ['memory', 'Memory', 'n'],
          ['storage', 'Storage', 'n'],
          ['total', 'Total', 'n'],
          ['share', 'Share', 'n'],
        ]}
        rows={chargebackRows(report, (v) => money(v, cur))}
        loading={state.loading}
        error={state.error}
        empty={state.hint || 'Nothing to charge: no priced machines or bound volumes.'}
      />
      {report && (
        <Note>
          {report.notes?.join(' ')} Basis: {report.basis}. Unit prices: {report.pricing?.source === 'configured' ? 'configured' : 'reference defaults'}.
        </Note>
      )}
    </Band>
  );
}

/** Idle machines, oversized machines and orphaned volumes, each with the evidence it rests on. */
function WasteBand({ waste }) {
  const cur = waste.get('waste')?.currency || 'USD';
  const fmt = (v) => money(v, cur);
  const cols = [
    ['kind', 'Finding'],
    ['name', 'Resource'],
    ['ns', 'Namespace', 'm'],
    ['now', 'Now', 'm'],
    ['suggested', 'Suggested', 'm'],
    ['saves', 'Saves / month', 'n'],
    ['confidence', 'Confidence', 'm'],
  ];
  const w = waste.get('waste');
  const r = waste.get('rightsizing');
  const notice = utilisationNotice(w?.utilisation);
  return (
    <>
      <Band wide kicker="Waste" title="Idle machines and orphaned volumes">
        <DataTable
          cols={cols}
          rows={findingRows(w?.findings, fmt)}
          loading={!waste.loaded('waste')}
          error={waste.err('waste')}
          empty="Nothing wasteful found."
        />
        {notice && <Note warn>{notice}</Note>}
        {w && <Note>Savings are estimates from configured unit prices, not billing.</Note>}
      </Band>
      <Band wide kicker="Rightsizing" title="Machines bigger than they need to be">
        <DataTable
          cols={cols}
          rows={findingRows((r?.findings || []).filter((f) => f.kind !== 'idle_vm'), fmt)}
          loading={!waste.loaded('rightsizing') && !waste.err('rightsizing')}
          error={waste.err('rightsizing')}
          empty="No machine is clearly oversized over the measured window."
        />
        {r && (r.notes || []).map((n) => <Note key={n}>{n}</Note>)}
      </Band>
    </>
  );
}

export function CostsPage({ user, showToast }) {
  const s = useSources({
    summary: api.costSummary,
    costs: api.costs,
    budgets: api.listBudgets,
    namespaces: api.listNamespaces,
    waste: api.costWaste,
    rightsizing: api.costRightsizing,
  });
  const summary = s.get('summary') || {};
  const cur = summary.currency || 'USD';
  const [form, setForm] = useState({ name: '', type: 'namespace', value: 'default', limit: '500', thresholds: '80, 100' });
  // Budgets set limits and fire alerts: the API makes every change Admin-only.
  const canWrite = user?.role === 'admin';

  const byType = Object.entries(summary.by_resource_type || {}).sort((a, b) => b[1] - a[1]);
  const vmRows = (s.get('costs') || []).map((c, i) => ({
    id: `${c.namespace}/${c.vm_name}/${i}`,
    name: c.vm_name,
    ns: c.namespace,
    cpu: money(c.cpu_cost, cur),
    memory: money(c.memory_cost, cur),
    storage: money(c.storage_cost, cur),
    network: money(c.network_cost, cur),
    total: money(c.total_cost, cur),
  }));
  const budgetRows = (s.get('budgets') || []).map((b) => {
    const used = b.monthly_limit ? (b.current_spend / b.monthly_limit) * 100 : 0;
    return {
      id: b.name,
      name: b.name,
      scope: scopeLabel(b.scope || (b.namespace ? `namespace:${b.namespace}` : 'all')),
      status: b.status || '—',
      spend: `${money(b.current_spend, cur)} of ${money(b.monthly_limit, cur)}`,
      used: Math.round(used),
      threshold: thresholdsText(b),
      act: canWrite ? (
        <button
          type="button"
          className="btn sm secondary"
          onClick={async () => {
            await confirmDestroy(deletePrompt('budget', [b]), async (d) => {
              if (await run(showToast, () => d.deleteBudget(b.name), `Budget ${b.name} deleted`)) s.reload();
            });
          }}
        >
          <Trash2 size={12} /> Delete
        </button>
      ) : null,
    };
  });

  const create = async (e) => {
    e.preventDefault();
    const { body, error } = budgetBody(form);
    if (error) {
      showToast(error, true);
      return;
    }
    const ok = await run(showToast, () => api.createBudget(body), `Budget ${body.name} created`);
    if (ok) {
      setForm((f) => ({ ...f, name: '' }));
      s.reload();
    }
  };

  return (
    <Shell
      kicker="Operations"
      title="Costs"
      lede="What your machines would cost over a full month as configured now, and the budgets that keep it in check."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        loading={s.loading('summary', 'costs', 'budgets')}
        items={[
          ['Monthly run-rate', s.loaded('summary') ? money(summary.total_cost, cur) : s.pending('summary')],
          ['Machines priced', s.loaded('costs') ? vmRows.length : s.pending('costs')],
          ['Budgets', s.loaded('budgets') ? budgetRows.length : s.pending('budgets')],
        ]}
      />
      <Band kicker="Breakdown" title="Where it goes">
        <Note>
          An estimate at fixed reference rates for a full month, not spend so far. Stopped machines are counted, and
          storage and network are flat assumptions. No cost history is kept, so there is no forecast or trend.
        </Note>
        <div className="rows">
          {byType.length ? (
            byType.map(([k, v]) => (
              <button type="button" key={k} disabled>
                <b>{k.length <= 3 ? k.toUpperCase() : titleCase(k)}</b>
                <span className="why">{summary.total_cost ? pct((v / summary.total_cost) * 100) : '—'} of total</span>
                <span className="mono">{money(v, cur)}</span>
              </button>
            ))
          ) : (
            <button type="button" disabled>
              <b>{s.err('summary') || (s.loaded('summary') ? 'No priced resources' : 'Loading…')}</b>
            </button>
          )}
        </div>
        {(summary.disclaimer || summary.veyron_context?.limitations) && (
          <Note>{summary.disclaimer || summary.veyron_context.limitations}</Note>
        )}
      </Band>
      <Band kicker="Budgets" title="Spending limits">
        {canWrite && (
          <form className="insight-form" onSubmit={create}>
            <label>
              Name
              <input value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} placeholder="team-dev" required />
            </label>
            <label>
              Covers
              <select value={form.type} onChange={(e) => setForm({ ...form, type: e.target.value, value: '' })}>
                {SCOPES.map(([v, l]) => (
                  <option key={v} value={v}>
                    {l}
                  </option>
                ))}
              </select>
            </label>
            {form.type === 'namespace' && (
              <label>
                Namespace
                <select value={form.value} onChange={(e) => setForm({ ...form, value: e.target.value })}>
                  <option value="">Choose…</option>
                  {(s.get('namespaces') || []).map((n) => (
                    <option key={n} value={n}>
                      {n}
                    </option>
                  ))}
                </select>
              </label>
            )}
            {(form.type === 'label' || form.type === 'tenant') && (
              <label>
                {form.type === 'label' ? 'Label (key=value)' : 'Tenant id'}
                <input
                  value={form.value}
                  onChange={(e) => setForm({ ...form, value: e.target.value })}
                  placeholder={form.type === 'label' ? 'team=red' : 'acme'}
                />
              </label>
            )}
            <label>
              Monthly limit ({cur})
              <input type="number" min="1" value={form.limit} onChange={(e) => setForm({ ...form, limit: e.target.value })} />
            </label>
            <label>
              Alert at % (once each per month)
              <input value={form.thresholds} onChange={(e) => setForm({ ...form, thresholds: e.target.value })} placeholder="80, 100" />
            </label>
            <button type="submit" className="btn primary sm">
              <Plus size={13} /> Add budget
            </button>
          </form>
        )}
        <DataTable
          cols={[
            ['name', 'Budget'],
            ['status', 'Status', 'st'],
            ['scope', 'Covers', 'm'],
            ['spend', 'Run-rate of limit', 'n'],
            ['used', 'Used', 'meter'],
            ['threshold', 'Alerts at', 'm'],
            ['act', '', 'act'],
          ]}
          rows={budgetRows}
          loading={!s.loaded('budgets')}
          error={s.err('budgets')}
          empty="No budgets yet. Add one to get warned before a namespace overspends."
        />
        <Note>
          Budgets compare the projected monthly run-rate with the limit; no spend history is kept. Each threshold alerts once a
          month. Alerts are recorded when the budgets are evaluated (veyron budget-evaluate) and go to the server log until
          notification channels are wired in.
        </Note>
      </Band>
      <ChargebackBand />
      <WasteBand waste={s} />
      <Band wide kicker="Per machine" title="Monthly cost by VM">
        <DataTable
          cols={[
            ['name', 'VM'],
            ['ns', 'Namespace', 'm'],
            ['cpu', 'CPU', 'n'],
            ['memory', 'Memory', 'n'],
            ['storage', 'Storage', 'n'],
            ['network', 'Network', 'n'],
            ['total', 'Total', 'n'],
          ]}
          rows={vmRows}
          loading={!s.loaded('costs')}
          error={s.err('costs')}
          filter="Filter machines"
          empty="No machines to price."
        />
      </Band>
    </Shell>
  );
}

export function SloPage() {
  const s = useSources({ objectives: api.sloObjectives, burn: api.sloBurnRate });
  const objectives = s.get('objectives') || [];
  const burn = s.get('burn') || [];
  const breached = breachedCount(objectives);
  const worst = worstBurn(burn);
  return (
    <Shell
      kicker="Operations"
      title="SLOs"
      lede="Availability of your machines against the target, as of right now. No availability history is recorded."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        loading={s.loading('objectives', 'burn')}
        items={[
          ['Objectives', s.loaded('objectives') ? objectives.length : s.pending('objectives')],
          ['Below target now', s.loaded('objectives') ? (breached ?? '—') : s.pending('objectives'), breached > 0],
          ['Worst burn now', s.loaded('burn') ? burnText(worst) : s.pending('burn'), worst > 1],
        ]}
      />
      <Band wide kicker="Targets" title="Objectives">
        <DataTable
          cols={[
            ['name', 'Objective'],
            ['status', 'Status', 'st'],
            ['service', 'Service', 'm'],
            ['target', 'Target', 'n'],
            ['current', 'Current', 'n'],
            ['machines', 'Running', 'n'],
            ['budget', 'Budget left', 'n'],
            ['window', 'Window', 'm'],
          ]}
          rows={objectives.map((o, i) => ({
            id: o.name || i,
            name: o.name,
            status: titleCase(o.status),
            service: o.service || '—',
            target: percentText(o.target),
            current: percentText(o.current),
            machines: machinesText(o),
            budget: budgetText(o.error_budget_remaining, o.budget_overspent),
            window: o.window || '—',
          }))}
          loading={!s.loaded('objectives')}
          error={s.err('objectives')}
          empty="No machines, so there is nothing to measure."
        />
        {objectives.map((o) => (
          <Note key={o.name}>{scopeNote(o)}</Note>
        ))}
      </Band>
      <Band
        wide
        kicker="Error budget"
        title="Burn rate"
        lede="The error budget is the unavailability the target allows. A burn rate of 1× is exactly that much; higher spends it faster. A 30-day budget, 1h or 24h burn and a run-out time need history, so they are not shown."
      >
        <DataTable
          cols={[
            ['name', 'Objective'],
            ['status', 'Status', 'st'],
            ['availability', 'Availability', 'n'],
            ['consumed', 'Budget used', 'n'],
            ['rate', 'Burn now', 'n'],
          ]}
          rows={burn.map((b, i) => ({
            id: b.slo_name || i,
            name: b.slo_name,
            status: titleCase(b.status),
            availability: percentText(b.current_availability),
            consumed: budgetText(b.budget_consumed_percent, b.budget_overspent),
            rate: burnText(b.burn_rate),
          }))}
          loading={!s.loaded('burn')}
          error={s.err('burn')}
          empty="No machines, so there is nothing to measure."
        />
      </Band>
    </Shell>
  );
}

/* ───────────────────────── Security ───────────────────────── */

export function CompliancePage() {
  const s = useSources({ status: api.complianceStatus, reports: api.complianceReports });
  const frameworks = s.get('status') || [];
  const reports = s.get('reports') || [];
  const avg = applicableAverage(frameworks);
  return (
    <Shell
      kicker="Security"
      title="Compliance"
      lede="How the cluster scores against each framework, with reports you can download."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        loading={s.loading('status')}
        items={[
          ['Average score', avg == null ? (s.loaded('status') ? 'n/a' : s.pending('status')) : `${avg}%`, avg != null && avg < 70],
          ['Frameworks', s.loaded('status') ? frameworks.length : s.pending('status')],
          ['Failing controls', s.loaded('status') ? frameworks.reduce((a, f) => a + (f.failing_controls || 0), 0) : s.pending('status'), frameworks.some((f) => f.failing_controls > 0)],
        ]}
      />
      <Band wide kicker="Frameworks" title="Scores">
        <DataTable
          cols={[
            ['name', 'Framework'],
            ['status', 'Status', 'st'],
            ['score', 'Score', 'meter'],
            ['passing', 'Passing', 'n'],
            ['failing', 'Failing', 'n'],
            ['checked', 'Checked', 'n'],
          ]}
          rows={frameworks.map((f, i) => ({
            id: f.framework || i,
            name: f.framework,
            status: f.applicable === false ? 'Not applicable' : f.data_incomplete ? 'Incomplete' : f.compliant ? 'Compliant' : 'Non-compliant',
            score: f.applicable === false ? 'n/a' : (f.score ?? 0),
            passing: f.applicable === false ? 'n/a' : `${f.passing_controls ?? 0} / ${f.total_controls ?? 0}`,
            failing: f.applicable === false ? 'n/a' : (f.failing_controls ?? 0),
            checked: relTime(f.last_checked),
          }))}
          loading={!s.loaded('status')}
          error={s.err('status')}
          empty="No frameworks evaluated."
        />
      </Band>
      <Band wide kicker="Controls" title="What was checked" lede="Controls that cannot apply on this install are listed with the reason and left out of every score.">
        <DataTable
          cols={[
            ['framework', 'Framework'],
            ['control', 'Control'],
            ['status', 'Status', 'st'],
            ['result', 'Result', 'n'],
            ['note', 'Note'],
          ]}
          rows={frameworks.flatMap((f) =>
            (f.controls || []).map((c) => ({
              id: `${f.framework}/${c.id}`,
              framework: f.framework,
              control: c.title || c.id,
              status: !c.applicable ? 'Not applicable' : c.failing_subjects?.length ? 'Failing' : 'Passing',
              result: c.applicable ? `${c.passing} / ${c.total}` : 'n/a',
              note: c.applicable ? (c.failing_subjects || []).slice(0, 3).join(', ') : c.reason || '',
            })),
          )}
          loading={!s.loaded('status')}
          error={s.err('status')}
          empty="No control detail reported."
        />
      </Band>
      <Band wide kicker="Reports" title="Download">
        <DataTable
          cols={[
            ['name', 'Report'],
            ['generated', 'Generated', 'n'],
            ['findings', 'Findings', 'n'],
            ['act', '', 'act'],
          ]}
          rows={reports.map((r, i) => ({
            id: r.id || i,
            name: r.framework || r.id,
            generated: relTime(r.generated_at),
            findings: (r.findings || []).length,
            act: (
              <button type="button" className="btn sm secondary" onClick={() => downloadJson(`${r.id || 'compliance-report'}.json`, r)}>
                <Download size={12} /> JSON
              </button>
            ),
          }))}
          loading={!s.loaded('reports')}
          error={s.err('reports')}
          empty="No reports generated."
        />
      </Band>
    </Shell>
  );
}

export function HuntingPage({ user, showToast }) {
  const canWrite = useCanMutate();
  const s = useSources({
    exporters: api.socExportStatus,
    hunts: api.socHunts,
    playbooks: api.socPlaybooks,
    surface: api.socAttackSurface,
    events: api.socEvents,
  });
  const exporters = s.get('exporters') || [];
  const huntable = exporters.filter((e) => e.configured && ['elastic', 'splunk'].includes(e.backend));
  const surface = s.get('surface') || {};
  const [hunt, setHunt] = useState({ backend: '', query: '', range: '24h' });
  const [result, setResult] = useState(null);
  const admin = isAdmin(user);

  const runHunt = async (e) => {
    e.preventDefault();
    const backend = hunt.backend || huntable[0]?.backend;
    if (!backend || !hunt.query.trim()) return;
    try {
      setResult(await api.runSocHunt({ backend, query: hunt.query.trim(), time_range: hunt.range }));
    } catch (err) {
      showToast(err.message || String(err), true);
    }
  };

  return (
    <Shell
      kicker="Security"
      title="Threat hunting"
      lede="Query your SIEM, fire response playbooks, and see which machines face the internet."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        loading={s.loading('surface', 'exporters', 'playbooks')}
        items={[
          ['Internet-facing', surface.total_internet_facing ?? s.pending('surface'), surface.total_internet_facing > 0],
          ['Average risk', surface.average_risk_score ?? s.pending('surface')],
          ['SIEM backends', s.loaded('exporters') ? `${exporters.filter((e) => e.configured).length} / ${exporters.length}` : s.pending('exporters')],
          ['Playbooks', s.loaded('playbooks') ? (s.get('playbooks') || []).length : s.pending('playbooks')],
        ]}
      />
      <Band kicker="SIEM" title="Export">
        <DataTable
          cols={[
            ['name', 'Backend'],
            ['status', 'Status', 'st'],
            ['pushed', 'Events pushed', 'n'],
            ['error', 'Last error', 'm'],
          ]}
          rows={exporters.map((e) => ({
            id: e.backend,
            name: { qradar: 'QRadar' }[e.backend] || titleCase(e.backend),
            status: !e.configured ? 'Not configured' : e.last_push_ok ? 'Healthy' : 'Configured',
            pushed: e.events_pushed ?? 0,
            error: e.last_error || '—',
          }))}
          loading={!s.loaded('exporters')}
          error={s.err('exporters')}
          empty="No exporters."
        />
        <Note>Set VEYRON_ELASTIC_*, VEYRON_SPLUNK_*, VEYRON_SENTINEL_* or VEYRON_QRADAR_* on the deployment to push detections.</Note>
        <SetupSteps name="siem" />
      </Band>
      <Band kicker="Hunts" title="Run a hunt">
        {s.err('exporters') ? (
          <div className="ops-err">{s.err('exporters')}</div>
        ) : !s.loaded('exporters') ? (
          <Note>Checking SIEM backends…</Note>
        ) : huntable.length ? (
          <form className="insight-form" onSubmit={runHunt}>
            <label>
              Backend
              <select value={hunt.backend || huntable[0].backend} onChange={(e) => setHunt({ ...hunt, backend: e.target.value })}>
                {huntable.map((e) => (
                  <option key={e.backend} value={e.backend}>
                    {titleCase(e.backend)}
                  </option>
                ))}
              </select>
            </label>
            <label className="grow">
              Query
              <input value={hunt.query} onChange={(e) => setHunt({ ...hunt, query: e.target.value })} placeholder="event.action:no-network-policy-ns" />
            </label>
            <label>
              Range
              <select value={hunt.range} onChange={(e) => setHunt({ ...hunt, range: e.target.value })}>
                {['1h', '24h', '7d', '30d'].map((r) => (
                  <option key={r}>{r}</option>
                ))}
              </select>
            </label>
            <button type="submit" className="btn primary sm" disabled={!canWrite} title={canWrite ? undefined : 'Your role can only view'}>
              <Play size={13} /> Run
            </button>
          </form>
        ) : (
          <Note>Hunts query Elastic or Splunk. Neither is configured, so hunts are unavailable.</Note>
        )}
        {result && <pre className="insight-pre">{JSON.stringify(result, null, 2).slice(0, 4000)}</pre>}
        <DataTable
          cols={[
            ['name', 'Saved hunt'],
            ['backend', 'Backend', 'm'],
            ['query', 'Query', 'm'],
          ]}
          rows={(s.get('hunts') || []).map((h) => ({ id: h.id, name: h.name, backend: h.backend, query: h.query }))}
          loading={!s.loaded('hunts')}
          error={s.err('hunts')}
          empty="No saved hunts."
        />
      </Band>
      <Band kicker="Response" title="Playbooks">
        <DataTable
          cols={[
            ['name', 'Playbook'],
            ['status', 'Status', 'st'],
            ['event', 'Fires on', 'm'],
            ['act', '', 'act'],
          ]}
          rows={(s.get('playbooks') || []).map((p) => ({
            id: p.id,
            name: p.name,
            status: p.active ? 'Active' : 'Disabled',
            event: p.event_type,
            act: admin ? (
              <button
                type="button"
                className="btn sm secondary"
                onClick={async () => {
                  if (!(await askConfirm({ title: `Trigger ${p.name}?`, message: `Trigger playbook ${p.name}? It calls its webhook now.`, confirmLabel: 'Run' }))) return;
                  await run(showToast, () => api.triggerSocPlaybook(p.id, p.event_type), `Playbook ${p.name} triggered`);
                }}
              >
                <Play size={12} /> Trigger
              </button>
            ) : null,
          }))}
          loading={!s.loaded('playbooks')}
          error={s.err('playbooks')}
          empty="No playbooks. Add a ConfigMap labelled veyron.io/type=soc-playbooks to wire a webhook."
        />
      </Band>
      <Band kicker="Exposure" title="Attack surface">
        <DataTable
          cols={[
            ['name', 'VM'],
            ['ns', 'Namespace', 'm'],
            ['type', 'Exposure', 'm'],
            ['detail', 'Detail', 'm'],
            ['risk', 'Risk', 'n'],
          ]}
          rows={(surface.assets || []).map((a, i) => ({
            id: `${a.vm_namespace}/${a.vm_name}/${i}`,
            name: a.vm_name,
            ns: a.vm_namespace,
            type: a.exposure_type,
            detail: a.detail,
            risk: a.risk_score,
          }))}
          loading={!s.loaded('surface')}
          error={s.err('surface')}
          empty="No machine is exposed outside the cluster."
        />
      </Band>
      <Band wide kicker="Stream" title="Recent security events">
        <DataTable
          cols={[
            ['when', 'When', 'n'],
            ['status', 'Severity', 'st'],
            ['name', 'Event'],
            ['target', 'Target', 'm'],
            ['outcome', 'Outcome', 'm'],
          ]}
          rows={(s.get('events') || []).map((e) => ({
            id: e.id,
            when: relTime(e.timestamp),
            status: e.severity,
            name: e.labels?.['detection.title'] || tidyEventMessage(e.message) || e.action,
            target: e.target || '—',
            outcome: e.outcome || '—',
          }))}
          loading={!s.loaded('events')}
          error={s.err('events')}
          filter="Filter events"
          chrono
          empty="No security events."
        />
      </Band>
    </Shell>
  );
}

export function UsersPage({ user, showToast }) {
  const admin = isAdmin(user);
  const s = useSources({
    users: () => (admin ? api.listUsers() : Promise.resolve(null)),
    roles: api.rbacRoles,
    bindings: api.rbacBindings,
  });
  const [form, setForm] = useState({ username: '', display: '', role: 'readonly', password: '' });

  const create = async (e) => {
    e.preventDefault();
    const username = form.username.trim();
    if (!username || form.password.length < 8) {
      showToast('Username required; password needs at least 8 characters', true);
      return;
    }
    const ok = await run(
      showToast,
      () => api.createUser({ username, password: form.password, role: form.role, display_name: form.display.trim() }),
      `User ${username} created`,
    );
    if (ok) {
      setForm({ username: '', display: '', role: 'readonly', password: '' });
      s.reload();
    }
  };

  const userRows = (s.get('users') || []).map((u) => {
    const row = mapUser(u);
    const self = row.name === user?.username;
    return {
      ...row,
      act: (
        <>
          <button
            type="button"
            className="btn sm secondary"
            onClick={async () => {
              const pw = await askText({ title: 'Set password', message: `New password for ${row.name} (8+ characters)`, type: 'password', confirmLabel: 'Set password' });
              if (!pw) return;
              if (pw.length < 8) {
                showToast('Password needs at least 8 characters', true);
                return;
              }
              await run(showToast, () => api.setUserPassword(row.name, pw), `Password for ${row.name} updated`);
            }}
          >
            <KeyRound size={12} /> Password
          </button>
          {!self && (
            <button
              type="button"
              className="btn sm secondary"
              onClick={async () => {
                await confirmDestroy(deletePrompt('user', [row], { note: 'They are signed out at once.' }), async (d) => {
                  if (await run(showToast, () => d.deleteUser(row.name), `User ${row.name} deleted`)) s.reload();
                });
              }}
            >
              <Trash2 size={12} /> Delete
            </button>
          )}
        </>
      ),
    };
  });

  return (
    <Shell
      kicker="Security"
      title="Users and roles"
      lede="Who can sign in to this console, and the Kubernetes roles behind the cluster."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        items={[
          ['Console users', admin ? (s.loaded('users') ? userRows.length : s.pending('users')) : 'Admin only'],
          ['Kubernetes roles', s.loaded('roles') ? (s.get('roles') || []).length : s.pending('roles')],
          ['Role bindings', s.loaded('bindings') ? (s.get('bindings') || []).length : s.pending('bindings')],
        ]}
      />
      <Band wide kicker="Console" title="Users">
        {admin ? (
          <>
            <form className="insight-form" onSubmit={create} autoComplete="off">
              <label>
                Username
                <input value={form.username} onChange={(e) => setForm({ ...form, username: e.target.value })} required />
              </label>
              <label>
                Display name
                <input value={form.display} onChange={(e) => setForm({ ...form, display: e.target.value })} />
              </label>
              <label>
                Role
                <select value={form.role} onChange={(e) => setForm({ ...form, role: e.target.value })}>
                  <option value="readonly">Read only</option>
                  <option value="write">Write</option>
                  <option value="admin">Admin</option>
                </select>
              </label>
              <label>
                Password
                <input type="password" autoComplete="new-password" value={form.password} onChange={(e) => setForm({ ...form, password: e.target.value })} required />
              </label>
              <button type="submit" className="btn primary sm">
                <Plus size={13} /> Add user
              </button>
            </form>
            <DataTable
              cols={[
                ['name', 'Username'],
                ['display', 'Name', 'm'],
                ['role', 'Role', 'm'],
                ['age', 'Created', 'n'],
                ['act', '', 'act'],
              ]}
              rows={userRows}
              loading={!s.loaded('users')}
              error={s.err('users')}
              empty="No console users."
            />
          </>
        ) : (
          <Note>Only admins can see and manage console users.</Note>
        )}
      </Band>
      <div className="page-pad"><ApiKeysPanel /></div>
      <div className="page-pad"><AccessReviewPanel /></div>
      <Band kicker="Kubernetes" title="Roles">
        <DataTable
          cols={[
            ['name', 'Role'],
            ['ns', 'Scope', 'm'],
            ['rules', 'Rules', 'n'],
            ['verbs', 'Verbs', 'm'],
          ]}
          rows={(s.get('roles') || []).map(mapRole)}
          loading={!s.loaded('roles')}
          error={s.err('roles')}
          filter="Filter roles"
          limit={25}
          empty="No roles."
        />
      </Band>
      <Band kicker="Kubernetes" title="Bindings">
        <DataTable
          cols={[
            ['name', 'Binding'],
            ['role', 'Role', 'm'],
            ['subjects', 'Subjects', 'm'],
          ]}
          rows={(s.get('bindings') || []).map(mapBinding)}
          loading={!s.loaded('bindings')}
          error={s.err('bindings')}
          filter="Filter bindings"
          limit={25}
          empty="No bindings."
        />
      </Band>
    </Shell>
  );
}

/* ───────────────────────── Platform ───────────────────────── */

export function GitopsPage({ user, showToast }) {
  const s = useSources({ gitops: api.gitopsStatus, catalog: api.catalogStatus });
  const g = s.get('gitops') || {};
  const c = s.get('catalog') || {};
  const [preview, setPreview] = useState(null);
  const admin = isAdmin(user);
  const missing = [...(c.missing_templates || []), ...(c.missing_profiles || [])];

  return (
    <Shell
      kicker="Platform"
      title="GitOps and catalog"
      lede="Keep the cluster in step with your repository, and the template catalog in step with this release."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        items={[
          ['GitOps', g.sync_status ? titleCase(g.sync_status) : s.pending('gitops')],
          ['Drift', s.loaded('gitops') ? yesNo(g.drift_detected) : s.pending('gitops'), !!g.drift_detected],
          ['Catalog', s.loaded('catalog') ? (c.in_sync ? 'In sync' : 'Out of sync') : s.pending('catalog'), s.loaded('catalog') && !c.in_sync],
          ['Templates', s.loaded('catalog') ? `${c.cluster_templates ?? 0} / ${c.embedded_templates ?? 0}` : s.pending('catalog')],
          ['Profiles', s.loaded('catalog') ? `${c.cluster_profiles ?? 0} / ${c.embedded_profiles ?? 0}` : s.pending('catalog')],
        ]}
      />
      <Band
        kicker="Repository"
        title="GitOps sync"
        actions={
          admin && (
            <button
              type="button"
              className="btn sm secondary"
              onClick={() => run(showToast, async () => setPreview(await api.gitopsSync({ force: false, dry_run: true })))}
            >
              <RefreshCw size={12} /> Preview sync
            </button>
          )
        }
      >
        <div className="rows">
          {[
            ['Repository', g.repo_url],
            ['Branch', g.branch],
            ['Last commit', g.last_commit],
            ['Last synced', g.last_synced ? relTime(g.last_synced) : null],
          ].map(([k, v]) => (
            <button type="button" key={k} disabled>
              <b>{k}</b>
              <span className="why mono">{v || (s.loaded('gitops') ? 'Not configured' : s.pending('gitops'))}</span>
            </button>
          ))}
        </div>
        {g.note && <Note>{g.note}</Note>}
        {preview && (
          <pre className="insight-pre">{typeof preview === 'string' ? preview : JSON.stringify(preview, null, 2).slice(0, 3000)}</pre>
        )}
      </Band>
      <MachineExportBand showToast={showToast} />
      <Band
        kicker="Catalog"
        title="Templates & profiles"
        actions={
          admin && (
            <button
              type="button"
              className="btn sm secondary"
              onClick={async () => {
                if (!(await askConfirm({ title: 'Sync the catalog?', message: 'Writes every template and profile shipped with this release to the cluster catalog, replacing entries of the same name.', confirmLabel: 'Write' }))) return;
                if (await run(showToast, () => api.catalogSync(), 'Catalog synced')) s.reload();
              }}
            >
              <RefreshCw size={12} /> Sync catalog
            </button>
          )
        }
      >
        <Note warn={s.loaded('catalog') && !c.in_sync}>{c.message || (s.err('catalog') ?? 'Loading…')}</Note>
        {missing.length > 0 && (
          <div className="rows">
            {missing.map((m) => (
              <button type="button" key={m} disabled>
                <b>{m}</b>
                <span className="why">Missing from the cluster</span>
              </button>
            ))}
          </div>
        )}
      </Band>
    </Shell>
  );
}

export function ClustersPage({ user, showToast }) {
  const s = useSources({ clusters: api.listClusters });
  const d = s.get('clusters') || {};
  const admin = isAdmin(user);
  // What a sync learned about each cluster: its summary, or why it could not be read.
  const [synced, setSynced] = useState({});
  const [syncing, setSyncing] = useState('');
  const syncOne = useCallback(async (name) => {
    try {
      const sum = await api.syncCluster(name);
      setSynced((m) => ({ ...m, [name]: { sum } }));
    } catch (e) {
      setSynced((m) => ({ ...m, [name]: { err: e.message || String(e) } }));
    }
  }, []);
  const syncAll = useCallback(
    async (names) => {
      setSyncing('all');
      await Promise.all(names.map(syncOne));
      setSyncing('');
    },
    [syncOne],
  );
  const names = (d.clusters || []).map((c) => c.name).join('|');
  useEffect(() => {
    if (names) syncAll(names.split('|'));
  }, [names, syncAll]);
  const list = (d.clusters || []).map((c) => ({ ...c, ...(synced[c.name]?.sum || {}) }));
  const switchTo = async (c) => {
    if (!(await askConfirm({ title: `Switch to ${c.name}?`, message: `Every page will show and act on ${c.name} until you switch again. The page reloads.`, confirmLabel: 'Switch' }))) return;
    if (await run(showToast, () => api.activateCluster(c.name))) window.location.reload();
  };
  return (
    <Shell kicker="Platform" title="Clusters" lede="Kubeconfig contexts this API can switch between." busy={s.busy || !!syncing} onRefresh={() => { s.reload(); }}>
      <Specs
        items={[
          ['Active context', d.current_context || (s.loaded('clusters') ? 'In-cluster' : s.pending('clusters'))],
          ['Contexts', s.loaded('clusters') ? list.length : s.pending('clusters')],
        ]}
      />
      <Band
        wide
        kicker="Contexts"
        title="Known clusters"
        actions={
          list.length > 0 && (
            <button type="button" className="btn sm secondary" disabled={!!syncing} onClick={() => syncAll(list.map((c) => c.name))}>
              <RefreshCw size={12} /> Sync all
            </button>
          )
        }
      >
        <DataTable
          cols={[
            ['name', 'Cluster'],
            ['status', 'Health', 'st'],
            ['context', 'Context', 'm'],
            ['env', 'Environment', 'm'],
            ['vms', 'VMs', 'n'],
            ['nodes', 'Nodes', 'n'],
            ['active', 'Active', 'm'],
            ['act', ''],
          ]}
          rows={list.map((c) => {
            const err = synced[c.name]?.err;
            return {
              id: c.context || c.name,
              name: c.name,
              status: err ? (/not installed/i.test(err) ? 'No Kairon' : 'Unreachable') : c.health || 'Unknown',
              context: c.context,
              env: c.environment || '—',
              vms: err ? '—' : c.vm_count ?? 0,
              nodes: err ? '—' : c.node_count ?? 0,
              active: c.is_active ? 'Yes' : '—',
              act: (
                <span>
                  <button type="button" className="btn sm secondary" disabled={!!syncing} onClick={() => syncOne(c.name)}>
                    <RefreshCw size={12} /> Sync
                  </button>{' '}
                  {admin && !c.is_active && (
                    <button type="button" className="btn sm secondary" onClick={() => switchTo(c)}>
                      Switch
                    </button>
                  )}
                </span>
              ),
            };
          })}
          loading={!s.loaded('clusters')}
          error={s.err('clusters')}
          empty="This API runs in-cluster with its service account, so there is only the local cluster."
        />
        {Object.entries(synced).filter(([, v]) => v.err).map(([name, v]) => (
          <Note key={name} warn>
            {name}: {v.err}
          </Note>
        ))}
        {d.veyron_context?.limitations && <Note>{d.veyron_context.limitations}</Note>}
      </Band>
    </Shell>
  );
}

/* ───────────────────────── Storage & network ───────────────────────── */

export function StorageHealthPage() {
  const s = useSources({ usage: api.storageUsage, pools: api.storagePools });
  const usage = s.get('usage') || [];
  const pools = s.get('pools') || [];
  const allocatedOnly = usage.length > 0 && usage.every((u) => u.usage_basis === 'pvc_allocated');
  const full = usage.filter((u) => Number(u.usage_percent) >= 90).length;
  return (
    <Shell
      kicker="Storage"
      title="Storage health"
      lede="How full every volume and storage pool is."
      busy={s.busy}
      onRefresh={s.reload}
    >
      <Specs
        items={[
          ['Pools', s.loaded('pools') ? pools.length : s.pending('pools')],
          ['Volumes', s.loaded('usage') ? usage.length : s.pending('usage')],
          [allocatedOnly ? 'Fully allocated' : '90% or fuller', s.loaded('usage') ? full : s.pending('usage'), !allocatedOnly && full > 0],
        ]}
      />
      <Band wide kicker="Pools" title="Storage classes">
        <DataTable
          cols={[
            ['name', 'Pool'],
            ['prov', 'Provisioner', 'm'],
            ['volumes', 'Volumes', 'n'],
            ['used', 'Used', 'n'],
            ['total', 'Total', 'n'],
            ['free', 'Free', 'n'],
          ]}
          rows={pools.map((p) => ({
            id: p.name,
            name: p.name,
            prov: p.provisioner || '—',
            volumes: p.volume_count ?? 0,
            used: p.used_capacity || '—',
            total: p.total_capacity || '—',
            free: !p.available_capacity || p.available_capacity === 'N/A' ? 'Not reported' : p.available_capacity,
          }))}
          loading={!s.loaded('pools')}
          error={s.err('pools')}
          empty="No storage classes."
        />
      </Band>
      <Band wide kicker="Volumes" title="Usage by claim">
        {allocatedOnly && (
          <Note>
            Prometheus isn’t connected, so usage shows space allocated to each claim, not bytes written. Set VEYRON_PROMETHEUS_URL for
            real filesystem usage.
          </Note>
        )}
        {allocatedOnly && <SetupSteps name="prometheus" />}
        <DataTable
          cols={[
            ['name', 'Claim'],
            ['ns', 'Namespace', 'm'],
            ['sc', 'Class', 'm'],
            ['vm', 'VM', 'm'],
            ['used', 'Used', 'n'],
            ['capacity', 'Capacity', 'n'],
            ['pct', 'Usage', 'meter'],
          ]}
          rows={usage.map((u) => ({
            id: `${u.namespace}/${u.pvc_name}`,
            name: u.pvc_name,
            ns: u.namespace,
            sc: u.storage_class || '—',
            vm: u.bound_to_vm || '—',
            used: u.used || '—',
            capacity: u.capacity || '—',
            pct: u.usage_percent == null ? '—' : Math.round(u.usage_percent),
          }))}
          loading={!s.loaded('usage')}
          error={s.err('usage')}
          filter="Filter claims"
          empty="No volumes."
        />
      </Band>
    </Shell>
  );
}

export function CiliumPage() {
  const s = useSources({ status: api.ciliumStatus, policies: api.ciliumPolicies, flows: api.ciliumFlows });
  const st = s.get('status') || {};
  const flows = s.get('flows') || {};
  const flowList = flows.flows || [];
  return (
    <Shell kicker="Network" title="Cilium" lede="The eBPF dataplane: agent health, network policies and recent flows." busy={s.busy} onRefresh={s.reload}>
      <Specs
        items={[
          ['Agents healthy', s.loaded('status') ? `${st.healthy_agents ?? 0} / ${st.agent_count ?? 0}` : s.pending('status'), st.healthy_agents < st.agent_count],
          ['Hubble', s.loaded('status') ? (st.hubble_enabled ? 'On' : 'Off') : s.pending('status')],
          ['Encryption', s.loaded('status') ? (st.encryption_enabled ? 'On' : 'Off') : s.pending('status')],
          ['Cluster mesh', s.loaded('status') ? (st.cluster_mesh_enabled ? 'On' : 'Off') : s.pending('status')],
          ['Denied flows', flows.denied ?? s.pending('flows'), flows.denied > 0],
        ]}
      />
      <Band wide kicker="Policies" title="Cilium network policies">
        <DataTable
          cols={[
            ['name', 'Policy'],
            ['status', 'Enforcement', 'st'],
            ['kind', 'Kind', 'm'],
            ['ns', 'Namespace', 'm'],
            ['selector', 'Applies to', 'm'],
            ['ingress', 'Ingress', 'n'],
            ['egress', 'Egress', 'n'],
          ]}
          rows={(s.get('policies') || []).map(mapCiliumPolicy)}
          loading={!s.loaded('policies')}
          error={s.err('policies')}
          filter="Filter policies"
          empty="No Cilium policies."
        />
      </Band>
      <Band wide kicker="Flows" title="Recent flows">
        <DataTable
          cols={[
            ['name', 'Source'],
            ['dest', 'Destination', 'm'],
            ['ns', 'Namespace', 'm'],
            ['proto', 'Protocol', 'm'],
            ['port', 'Port', 'n'],
            ['status', 'Verdict', 'st'],
          ]}
          rows={flowList.map((f, i) => ({
            id: i,
            name: f.source,
            dest: f.destination,
            ns: f.namespace || '—',
            proto: f.protocol || '—',
            port: f.port ?? '—',
            status: titleCase(f.verdict),
          }))}
          loading={!s.loaded('flows')}
          error={s.err('flows')}
          filter="Filter flows"
          empty="No flows recorded."
        />
        {flows.flow_source === 'kubernetes_network_policies' && (
          <Note>These flows are derived from NetworkPolicy rules, not live Hubble captures. Paqtra shows live flow history.</Note>
        )}
      </Band>
    </Shell>
  );
}
