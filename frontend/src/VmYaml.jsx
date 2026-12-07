import { useCallback, useEffect, useMemo, useState } from 'react';
import { Download, RefreshCw, CheckCircle } from 'lucide-react';
import { api } from './api.js';
import { canMutate } from './roles.js';
import { diffStats, fmtValue, foldDiff, lineDiff, verdictText } from './yamlDiff.js';

/** Inspector "YAML" tab: edit a Machine, validate it server-side, review the diff, apply. */
export function VmYaml({ row, role = 'admin', onDone }) {
  const ns = row.ns || 'default';
  const name = row.name;
  const [orig, setOrig] = useState('');
  const [text, setText] = useState('');
  const [rv, setRv] = useState('');
  const [immutable, setImmutable] = useState([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const [verdict, setVerdict] = useState(null);
  const [validatedText, setValidatedText] = useState(null);
  const editable = canMutate(role);

  const load = useCallback(async () => {
    setLoading(true);
    setErr('');
    setVerdict(null);
    setValidatedText(null);
    try {
      const d = await api.getMachineYaml(ns, name);
      setOrig(d.yaml || '');
      setText(d.yaml || '');
      setRv(d.resource_version || '');
      setImmutable(d.immutable || []);
    } catch (e) {
      setErr(e.status === 501 ? `Not available: ${e.message}` : e.message);
    } finally {
      setLoading(false);
    }
  }, [ns, name]);

  useEffect(() => {
    load();
  }, [load]);

  const diff = useMemo(() => lineDiff(orig, text), [orig, text]);
  const stats = diffStats(diff);
  const folded = useMemo(() => foldDiff(diff), [diff]);
  const validated = validatedText === text && verdict && !verdict.applied;

  async function submit(dryRun) {
    setBusy(true);
    setErr('');
    try {
      const res = await api.putMachineYaml(ns, name, { yaml: text, dry_run: dryRun, resource_version: rv });
      setVerdict(res);
      if (dryRun) setValidatedText(text);
      else {
        onDone?.(`${name} updated`);
        await load();
        setVerdict(res);
      }
    } catch (e) {
      setVerdict(null);
      setValidatedText(null);
      setErr(e.message);
    } finally {
      setBusy(false);
    }
  }

  function download() {
    const url = URL.createObjectURL(new Blob([text], { type: 'application/yaml' }));
    const a = document.createElement('a');
    a.href = url;
    a.download = `${name}.yaml`;
    a.click();
    URL.revokeObjectURL(url);
  }

  if (loading) return <div className="form"><div className="frow"><span className="mono">Loading…</span></div></div>;
  if (!orig && err) return <div className="form"><p className="yaml-msg err">{err}</p></div>;

  return (
    <div className="form yaml-tab">
      <textarea
        className="yaml-edit mono"
        value={text}
        spellCheck={false}
        readOnly={!editable}
        aria-label={`YAML for ${name}`}
        onChange={(e) => setText(e.target.value)}
      />
      {immutable.length > 0 && (
        <small className="yaml-hint">
          Fixed once created: {immutable.map((i) => i.path).join(', ')}. Server-managed fields (status, uid, resourceVersion) are not shown.
        </small>
      )}
      {verdict?.changes?.length > 0 && (
        <ul className="yaml-changes">
          {verdict.changes.map((c) => (
            <li key={c.path}>
              <b className="mono">{c.path}</b> <s>{fmtValue(c.before)}</s> → {fmtValue(c.after)}
            </li>
          ))}
        </ul>
      )}
      {stats.changed && (
        <div className="yaml-diff mono" aria-label="Diff against the live object">
          <div className="yaml-diff-h">
            Diff vs live: +{stats.added} −{stats.removed}
          </div>
          {folded.map((d, i) =>
            d.type === 'gap' ? (
              <div key={i} className="yaml-gap">⋯ {d.skipped} unchanged lines</div>
            ) : (
              <div key={i} className={`yaml-ln ${d.type}`}>
                {d.type === 'add' ? '+ ' : d.type === 'del' ? '− ' : '  '}
                {d.text}
              </div>
            ),
          )}
        </div>
      )}
      <div className="yaml-foot">
      <div className="yaml-acts">
        <button type="button" className="btn sm" onClick={load} disabled={busy}>
          <RefreshCw size={12} /> Reload
        </button>
        <button type="button" className="btn sm" onClick={download}>
          <Download size={12} /> Download
        </button>
        {editable && (
          <>
            <button type="button" className="btn sm" disabled={busy || !stats.changed} onClick={() => submit(true)}>
              Validate
            </button>
            <button type="button" className="btn sm primary" disabled={busy || !stats.changed || !validated} onClick={() => submit(false)} title={validated ? '' : 'Validate first'}>
              Apply
            </button>
          </>
        )}
      </div>
      <div className="yaml-status" role="status" aria-live="polite">
        {err && <p className="yaml-msg err">{err}</p>}
        {verdict && !err && (
          <p className="yaml-msg ok">
            <CheckCircle size={12} /> {verdictText(verdict)}
            {verdict.ignored?.length > 0 && ` · ignored: ${verdict.ignored.join(', ')}`}
          </p>
        )}
      </div>
      </div>
    </div>
  );
}
