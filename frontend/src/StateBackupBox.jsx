import { useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { useIsAdmin } from './roles.js';
import {
  BACKUP_NOTE, canRestore, exportBody, exportFileName, isChanged, isEncrypted, itemLine, outcomeText,
  parseBundle, passphraseError, previewSummary, restoreBody,
} from './stateBackup.js';

function download(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

const askPassphrase = (title, confirmLabel, validate) =>
  askForm({
    title,
    message: 'The passphrase is sent to Veyron for this one request and is not stored.',
    confirmLabel,
    fields: [{ name: 'passphrase', label: 'Passphrase', type: 'password', validate }],
  });

/** Download and restore Veyron's own configuration (Settings, admin only). */
export function StateBackupBox({ onToast }) {
  const admin = useIsAdmin();
  const [secrets, setSecrets] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loaded, setLoaded] = useState(null); // { bundle, passphrase, preview, name }
  const [overwrite, setOverwrite] = useState(false);

  if (!admin) {
    return (
      <div className="sbox"><div className="srow2"><small className="dim">Only an admin can back up or restore Veyron’s configuration.</small></div></div>
    );
  }

  const toast = (m, bad) => onToast?.(m, bad);

  const backup = async () => {
    let passphrase;
    if (secrets) {
      const f = await askPassphrase('Encrypt the backup', 'Download', passphraseError);
      if (!f) return;
      passphrase = f.passphrase;
    }
    setBusy(true);
    try {
      const bundle = await api.createStateBackup(exportBody({ includeSecrets: secrets, passphrase }));
      download(exportFileName(bundle), JSON.stringify(bundle, null, 2));
      const n = bundle.manifest?.objects?.length ?? 0;
      toast(`Downloaded ${n} objects${bundle.manifest?.encrypted ? ' (encrypted)' : ''}.`);
    } catch (e) {
      toast(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const doPreview = async (bundle, passphrase, ow, name) => {
    setBusy(true);
    try {
      const preview = await api.previewStateRestore(restoreBody({ bundle, passphrase, overwrite: ow }));
      setLoaded({ bundle, passphrase, preview, name });
    } catch (e) {
      setLoaded(null);
      toast(e.message || String(e), true);
    } finally {
      setBusy(false);
    }
  };

  const pick = async (ev) => {
    const file = ev.target.files?.[0];
    ev.target.value = '';
    if (!file) return;
    try {
      const bundle = parseBundle(await file.text());
      let passphrase;
      if (isEncrypted(bundle)) {
        const f = await askPassphrase('This backup is encrypted', 'Preview', null);
        if (!f) return;
        passphrase = f.passphrase;
      }
      await doPreview(bundle, passphrase, overwrite, file.name);
    } catch (e) {
      toast(e.message || String(e), true);
    }
  };

  const restore = async () => {
    const { bundle, passphrase, preview } = loaded;
    try {
      const done = await confirmDestroy(
        {
          title: 'Restore Veyron configuration?',
          message: `${previewSummary(preview)} Objects changed after the backup was taken are ${overwrite ? 'replaced' : 'skipped'}. Existing API keys keep their hashes.`,
          confirmLabel: 'Restore',
        },
        async (d) => {
          const out = await d.restoreState(restoreBody({ bundle, passphrase, overwrite, preview, confirm: true }));
          toast(outcomeText(out), (out?.restored?.failed || 0) > 0);
        },
      );
      if (done) setLoaded(null);
    } catch (e) {
      if (isChanged(e)) {
        toast('The cluster changed since the preview. Review the new preview before restoring.', true);
        await doPreview(bundle, passphrase, overwrite, loaded.name);
      } else toast(e.message || String(e), true);
    }
  };

  return (
    <div className="sbox">
      <div className="srow2"><small>{BACKUP_NOTE}</small></div>
      <div className="srow2">
        <label>
          <input type="checkbox" checked={secrets} onChange={(e) => setSecrets(e.target.checked)} /> Include Secrets (encrypted with a passphrase)
        </label>
        <span className="r">
          <button type="button" className="btn sm" disabled={busy} onClick={backup}>Download backup</button>
        </span>
      </div>
      <div className="srow2">
        <label>
          Restore from a file{' '}
          <input type="file" accept="application/json,.json" aria-label="Backup file" disabled={busy} onChange={pick} />
        </label>
        <label>
          <input type="checkbox" checked={overwrite} onChange={(e) => setOverwrite(e.target.checked)} /> Replace objects changed since the backup
        </label>
      </div>
      {loaded && (
        <div className="srow2" style={{ display: 'block' }}>
          <p><b>Preview of {loaded.name}.</b> {previewSummary(loaded.preview)} Hash <span className="mono">{loaded.preview.preview_hash.slice(0, 12)}</span>.</p>
          {loaded.preview.items.map((i) => (
            <p key={`${i.kind}/${i.name}`}><small className="mono">{itemLine(i)}</small></p>
          ))}
          <button type="button" className="btn sm" disabled={busy || !canRestore(loaded.preview)} onClick={restore}>Confirm and restore</button>{' '}
          <button type="button" className="btn sm secondary" onClick={() => setLoaded(null)}>Discard</button>
        </div>
      )}
    </div>
  );
}
