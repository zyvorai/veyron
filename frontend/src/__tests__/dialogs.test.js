import { describe, it, expect } from 'vitest';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { dialogs, createDialogManager, keyAction, trapIndex, validateForm, normalizeField, cancelOnPageChange } from '../dialogCore.js';
import { DialogProvider, askConfirm } from '../Dialogs.jsx';

describe('dialog manager', () => {
  it('confirm resolves true on submit and false on cancel', async () => {
    const m = createDialogManager();
    const a = m.askConfirm({ title: 'Delete x?' });
    expect(m.current().kind).toBe('confirm');
    m.submit(m.current().id, {});
    expect(await a).toBe(true);
    const b = m.askConfirm({});
    m.cancel(m.current().id);
    expect(await b).toBe(false);
    expect(m.current()).toBeNull();
  });

  it('text returns the value, or null on cancel', async () => {
    const m = createDialogManager();
    const a = m.askText({ defaultValue: 'daily 02:00' });
    expect(m.current().spec.fields[0].defaultValue).toBe('daily 02:00');
    m.submit(m.current().id, { value: '7' });
    expect(await a).toBe('7');
    const b = m.askText({});
    m.cancel(m.current().id);
    expect(await b).toBeNull();
  });

  it('keeps the dialog open while validation fails', async () => {
    const m = createDialogManager();
    const a = m.askText({ type: 'password', validate: (v) => (v.length < 8 ? 'Too short' : '') });
    expect(m.current().spec.fields[0].type).toBe('password');
    const bad = m.submit(m.current().id, { value: 'abc' });
    expect(bad.ok).toBe(false);
    expect(bad.errors.value).toBe('Too short');
    expect(m.current()).not.toBeNull();
    m.submit(m.current().id, { value: 'longenough' });
    expect(await a).toBe('longenough');
  });

  it('form returns all fields; empty required field is rejected', async () => {
    const m = createDialogManager();
    const a = m.askForm({ fields: [{ name: 'ns', defaultValue: 'default' }, { name: 'vm' }] });
    expect(m.submit(m.current().id, { ns: 'default', vm: ' ' }).ok).toBe(false);
    m.submit(m.current().id, { ns: 'default', vm: 'web' });
    expect(await a).toEqual({ ns: 'default', vm: 'web' });
  });

  it('notice resolves on dismiss and queues in order', async () => {
    const m = createDialogManager();
    const n = m.notice({ message: 'hi' });
    const c = m.askConfirm({});
    expect(m.size()).toBe(2);
    m.submit(m.current().id, {});
    await n;
    expect(m.current().kind).toBe('confirm');
    m.cancel(m.current().id);
    expect(await c).toBe(false);
  });

  it('notifies subscribers', () => {
    const m = createDialogManager();
    let n = 0;
    const off = m.subscribe(() => n++);
    m.askConfirm({});
    off();
    m.cancel(m.current().id);
    expect(n).toBe(1);
  });
});

describe('keyboard logic', () => {
  it('Escape cancels, Enter submits except on buttons/textareas', () => {
    expect(keyAction('Escape', 'INPUT')).toBe('cancel');
    expect(keyAction('Enter', 'INPUT')).toBe('submit');
    expect(keyAction('Enter', 'DIV')).toBe('submit');
    expect(keyAction('Enter', 'BUTTON')).toBeNull();
    expect(keyAction('Enter', 'TEXTAREA')).toBeNull();
    expect(keyAction('Tab', 'INPUT')).toBe('tab');
    expect(keyAction('a', 'INPUT')).toBeNull();
  });

  it('traps Tab at both ends', () => {
    expect(trapIndex(2, 3, false)).toBe(0);
    expect(trapIndex(0, 3, true)).toBe(2);
    expect(trapIndex(1, 3, false)).toBeNull();
    expect(trapIndex(0, 0, false)).toBeNull();
  });

  it('validateForm honours optional fields', () => {
    const f = [normalizeField({ name: 'a', required: false })];
    expect(validateForm(f, { a: '' }).ok).toBe(true);
  });
});

describe('DialogProvider markup', () => {
  it('renders nothing when idle and an accessible dialog when open', () => {
    expect(renderToStaticMarkup(createElement(DialogProvider))).toBe('');
    const p = askConfirm({ title: 'Delete web?', message: 'Gone.', confirmLabel: 'Delete', danger: true });
    const html = renderToStaticMarkup(createElement(DialogProvider));
    expect(html).toContain('role="alertdialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('Delete web?');
    dialogs.cancel(dialogs.current().id);
    return p.then((v) => expect(v).toBe(false));
  });
});

describe('no native dialogs', () => {
  const root = join(dirname(fileURLToPath(import.meta.url)), '..');
  const files = [];
  const walk = (d) => {
    for (const f of readdirSync(d)) {
      const p = join(d, f);
      if (statSync(p).isDirectory()) {
        if (f !== '__tests__' && f !== 'assets') walk(p);
      } else if (/\.(jsx?|tsx?)$/.test(f)) files.push(p);
    }
  };
  walk(root);

  it('src has no window.prompt/confirm/alert or bare prompt(/confirm(/alert( calls', () => {
    const re = /window\.(prompt|confirm|alert)\s*\(|(^|[^.\w$])(prompt|confirm|alert)\s*\(/;
    const hits = [];
    for (const f of files) {
      readFileSync(f, 'utf8').split('\n').forEach((line, i) => {
        if (re.test(line)) hits.push(`${f}:${i + 1}: ${line.trim()}`);
      });
    }
    expect(hits).toEqual([]);
  });
});

describe('page change', () => {
  it('cancels pending questions and forms but keeps notices', async () => {
    const m = createDialogManager();
    const page = new EventTarget();
    const stop = cancelOnPageChange(m, page);
    const confirm = m.askConfirm({ title: 'Delete x?', danger: true });
    const told = m.notice({ title: 'Done' });
    const text = m.askText({ title: 'Name' });
    const form = m.askForm({ title: 'Resize', fields: [{ name: 'cpu' }] });
    page.dispatchEvent(new Event('hashchange'));
    expect(await confirm).toBe(false);
    expect(await text).toBeNull();
    expect(await form).toBeNull();
    expect(m.size()).toBe(1);
    expect(m.current().kind).toBe('notice');
    m.submit(m.current().id, {});
    await told;
    stop();
    m.askConfirm({});
    page.dispatchEvent(new Event('hashchange'));
    expect(m.size()).toBe(1);
  });
});
