import { useCallback, useEffect, useState } from 'react';
import { api } from './api.js';
import { askForm } from './dialogCore.js';
import { confirmDestroy } from './destructive.js';
import { normRole } from './roles.js';
import { CHANNEL_NOTE, basicsFields, channelBody, kindFields, mapChannel, testSummary } from './channels.js';

/** Notification channels, above the table on the Notification channels page. Admin only. */
export function Channels({ role, onToast, onChanged }) {
  const admin = normRole(role) === 'admin';
  const [state, setState] = useState({ rows: null, error: '' });
  const [busy, setBusy] = useState('');

  const load = useCallback(async () => {
    if (!admin) return;
    try {
      const list = await api.listChannels();
      setState({ rows: list.map(mapChannel), error: '' });
    } catch (e) {
      setState({ rows: null, error: e.message || String(e) });
    }
  }, [admin]);

  useEffect(() => {
    load();
  }, [load]);

  const refresh = async () => {
    await load();
    onChanged?.();
  };

  const create = async () => {
    const basics = await askForm({ title: 'New notification channel', message: CHANNEL_NOTE, confirmLabel: 'Next', fields: basicsFields() });
    if (!basics) return;
    const form = await askForm({ title: `Settings for ${basics.name}`, confirmLabel: 'Create channel', fields: kindFields(basics.kind) });
    if (!form) return;
    try {
      await api.createChannel(channelBody(basics, form));
      await refresh();
      onToast?.(`Channel ${basics.name} created. Use Test to check it works.`);
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const test = async (c) => {
    setBusy(c.name);
    try {
      const r = await api.testChannel(c.name);
      onToast?.(testSummary(r), !r.success);
      await refresh();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    } finally {
      setBusy('');
    }
  };

  const toggle = async (c) => {
    try {
      await api.updateChannel(c.name, { enabled: !c.enabled });
      await refresh();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  const remove = async (c) => {
    try {
      const done = await confirmDestroy(
        { title: `Delete channel ${c.name}?`, message: 'Alerts stop going to it and its stored secret is removed.' },
        (d) => d.deleteChannel(c.name),
      );
      if (done) await refresh();
    } catch (e) {
      onToast?.(e.message || String(e), true);
    }
  };

  if (!admin) {
    return (
      <section className="page-snap-banner" aria-label="Notification channels">
        <div className="snap-banner info">
          <b>Notification channels</b>
          <p>Only an admin can see or change where alerts are sent.</p>
        </div>
      </section>
    );
  }
  const { rows, error } = state;
  return (
    <section className="page-snap-banner" aria-label="Notification channels">
      <div className="snap-banner info">
        <b>Notification channels</b>
        {error && <p role="alert">Couldn’t load channels. {error}</p>}
        {!error && rows === null && <p>Loading…</p>}
        {rows?.length === 0 && <p>No channels yet. {CHANNEL_NOTE}</p>}
        {rows?.map((c) => (
          <div key={c.name}>
            <p>
              <span className="mono">{c.name}</span> ({c.kind}, {c.status.toLowerCase()}, {c.minSeverity} and above) to{' '}
              <span className="mono">{c.target}</span>. Last delivery: {c.last}
              {c.secret ? '. Secret stored' : ''}
            </p>
            {c.error && <p role="alert">{c.error}</p>}
            <button type="button" className="btn sm secondary" disabled={busy === c.name} onClick={() => test(c)}>
              {busy === c.name ? 'Sending…' : 'Send test'}
            </button>{' '}
            <button type="button" className="btn sm secondary" onClick={() => toggle(c)}>
              {c.enabled ? 'Disable' : 'Enable'}
            </button>{' '}
            <button type="button" className="btn sm secondary" onClick={() => remove(c)}>
              Delete
            </button>
          </div>
        ))}
        <div className="snap-banner-acts">
          <button type="button" className="btn sm secondary" onClick={create}>
            New channel
          </button>
        </div>
      </div>
    </section>
  );
}
