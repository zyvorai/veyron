import { useEffect, useState } from 'react';
import { Download, Copy } from 'lucide-react';
import { api } from './api.js';
import { Band, Note, run } from './insights.jsx';
import { bundleText, exportSummary, exportableNamespaces } from './gitopsExport.js';

function saveBlob(name, blob) {
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  URL.revokeObjectURL(url);
}

/** GitOps page band: export a namespace's Kairon Machines as a Kustomize tree. */
export function MachineExportBand({ showToast }) {
  const [namespaces, setNamespaces] = useState([]);
  const [ns, setNs] = useState('');
  const [keepNode, setKeepNode] = useState(false);
  const [result, setResult] = useState(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    api
      .listNamespaces()
      .then((l) => {
        const names = exportableNamespaces(l.map((n) => (typeof n === 'string' ? n : n.name || n.metadata?.name)));
        setNamespaces(names);
        setNs((cur) => cur || names.find((n) => n === 'default') || names[0] || '');
      })
      .catch(() => {});
  }, []);

  async function preview() {
    setBusy(true);
    await run(showToast, async () => setResult(await api.gitopsExport(ns, { keepNode })));
    setBusy(false);
  }

  async function download() {
    setBusy(true);
    await run(showToast, async () => saveBlob(`${ns}-machines.tar`, await api.gitopsExportTar(ns, { keepNode })), `Exported ${ns}`);
    setBusy(false);
  }

  return (
    <Band
      kicker="Export"
      title="Machines as manifests"
      lede="Download a namespace's Machines as a Kustomize tree to commit to Git. Status, UIDs, resource versions and node placement are stripped, so applying the files recreates each Machine."
      actions={
        <>
          <button type="button" className="btn sm secondary" disabled={!ns || busy} onClick={preview}>
            Preview
          </button>
          <button type="button" className="btn sm secondary" disabled={!ns || busy} onClick={download}>
            <Download size={12} /> Download .tar
          </button>
        </>
      }
    >
      <div className="rows">
        <button type="button" disabled>
          <b>Namespace</b>
          <span className="why">
            <select className="gx-select" value={ns} onChange={(e) => setNs(e.target.value)} aria-label="Namespace to export">
              {namespaces.map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          </span>
        </button>
        <button type="button" disabled>
          <b>Keep node pinning</b>
          <span className="why">
            <label>
              <input className="gx-check" type="checkbox" checked={keepNode} onChange={(e) => setKeepNode(e.target.checked)} /> include spec.nodeName
            </label>
          </span>
        </button>
      </div>
      {result && (
        <>
          <Note warn={result.warnings?.length > 0}>{exportSummary(result)}</Note>
          {(result.warnings || []).map((w, i) => (
            <Note warn key={i}>
              {w.name}: {w.warning}
            </Note>
          ))}
          <div className="insight-acts">
            <button
              type="button"
              className="btn sm secondary"
              onClick={() => navigator.clipboard?.writeText(bundleText(result.files)).then(() => showToast?.('Copied'))}
            >
              <Copy size={12} /> Copy all
            </button>
          </div>
          <pre className="insight-pre">{bundleText(result.files).slice(0, 20000)}</pre>
        </>
      )}
    </Band>
  );
}
