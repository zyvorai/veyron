// One virtual machine on its own page (`#/vm/<namespace>/<name>[/<tab>]`).
import { ChevronLeft, Sparkles } from 'lucide-react';
import { Status } from './status.jsx';
import { ActionBar, ITabs, Vitals, VmTab, useVmLive, vmTabNames, StartingNote } from './Inspector.jsx';
import { ErrorHelp, RemedyPanel } from './RemedyPanel.jsx';
import { controlFlag } from './attention.js';
import { ConnectPanel } from './ConnectPanel.jsx';
import { canMutate } from './roles.js';
import './vm-page.css';

function Missing({ title, detail, onRetry }) {
  return (
    <div className="empty">
      <div>
        <b>{title}</b>
        {detail && <p className="lede">{detail}</p>}
        <div className="acts">
          {onRetry && <button className="btn sm secondary" onClick={onRetry}>Retry</button>}
          <a className="link" href="#/vms">All virtual machines</a>
        </div>
      </div>
    </div>
  );
}

export function VmPage({ route, res, row, role, loaded, loadError, onRetry, onTab, onAct, onAskAi, onOpsDone, opError, onChanged }) {
  const live = useVmLive(res, row);
  if (!row) {
    if (loaded) return <Missing title={`No machine ${route.ns}/${route.name}.`} detail="It may have been deleted or renamed." />;
    if (loadError) return <Missing title="Couldn’t load machines." detail={loadError} onRetry={onRetry} />;
    return <Missing title="Loading…" />;
  }
  const names = vmTabNames(role);
  // A shared link may point at a tab this role does not get.
  const tab = names.includes(route.tab) ? route.tab : 'Info';
  return (
    <div className="vm-page">
      <a className="vm-back" href="#/vms"><ChevronLeft size={14} /> Machines</a>
      <header className="vm-head">
        <div className="vm-title">
          <h1>{row.name}</h1>
          <p>
            {row.ns} · <Status s={row.status} />
            {controlFlag(row) && <span className="st-flag">{controlFlag(row)}</span>}
          </p>
          {onAskAi && (
            <button type="button" className="btn sm secondary vm-ai" onClick={() => onAskAi(row)}>
              <Sparkles size={12} /> Ask AI
            </button>
          )}
        </div>
        <ActionBar res={res} row={row} role={role} onAct={onAct} shown={4} />
      </header>
      {loadError && <div className="ops-err" role="alert">Couldn’t refresh: {loadError}</div>}
      <RemedyPanel kind={res.kind} row={row} vms={res.rows} onChanged={onChanged} />
      <StartingNote row={row} />
      <ErrorHelp message={opError} ns={row.ns} name={row.name} onChanged={onChanged} />
      <Vitals row={row} live={live} />
      {tab === 'Info' && <ConnectPanel ns={row.ns} name={row.name} status={row.status} onOpenConsole={canMutate(role) ? () => onAct('console') : undefined} />}
      <ITabs names={names} tab={tab} onPick={onTab} />
      <div className="vm-body" role="tabpanel">
        <VmTab tab={tab} res={res} row={row} role={role} live={live} onOpsDone={onOpsDone} />
      </div>
    </div>
  );
}
