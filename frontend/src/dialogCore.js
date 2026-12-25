// Pure, framework-free state for the in-app dialogs. The React host (Dialogs.jsx) is a thin view over this,
// and event handlers anywhere can call the module-level helpers without being React components.

let nextId = 1;

/** What each kind resolves to when the user cancels (Escape, Cancel button, scrim click). */
export function cancelResult(kind) {
  if (kind === 'confirm') return false;
  if (kind === 'notice') return undefined;
  return null; // text / form
}

/** Normalises a field spec; `validate(value)` returns an error string, or a falsy value when fine. */
export function normalizeField(f, i = 0) {
  return {
    name: f.name ?? `f${i}`,
    label: f.label ?? '',
    type: f.type || 'text',
    defaultValue: f.defaultValue == null ? '' : String(f.defaultValue),
    placeholder: f.placeholder || '',
    validate: typeof f.validate === 'function' ? f.validate : null,
    required: f.required !== false,
    options: Array.isArray(f.options) ? f.options : null,
  };
}

export function initialValues(fields) {
  return Object.fromEntries(fields.map((f) => [f.name, f.defaultValue]));
}

/** Validates every field; returns { ok, errors } with errors keyed by field name. */
export function validateForm(fields, values) {
  const errors = {};
  for (const f of fields) {
    const v = values[f.name] ?? '';
    if (f.required && !String(v).trim()) {
      errors[f.name] = 'Required';
      continue;
    }
    const msg = f.validate ? f.validate(v) : null;
    if (msg) errors[f.name] = String(msg);
  }
  return { ok: Object.keys(errors).length === 0, errors };
}

/**
 * Maps a key press to a dialog action. Enter is left alone on buttons (it activates the focused one)
 * and in textareas; Escape always cancels.
 */
export function keyAction(key, targetTag = '') {
  if (key === 'Escape') return 'cancel';
  if (key === 'Enter') {
    const t = String(targetTag).toUpperCase();
    return t === 'BUTTON' || t === 'TEXTAREA' || t === 'A' || t === 'SUMMARY' ? null : 'submit';
  }
  if (key === 'Tab') return 'tab';
  return null;
}

/** Index to focus next when Tab is trapped inside `count` focusable elements; null = let the browser decide. */
export function trapIndex(index, count, shift) {
  if (count <= 0) return null;
  if (shift) return index <= 0 ? count - 1 : null;
  return index >= count - 1 ? 0 : null;
}

/**
 * A question belongs to the page it was asked on: Back, Forward, a link or an edited address cancels it.
 * Returns the function that stops listening.
 */
export function cancelOnPageChange(manager, target) {
  const onChange = () => manager.cancelQuestions();
  target.addEventListener('hashchange', onChange);
  return () => target.removeEventListener('hashchange', onChange);
}

export function createDialogManager() {
  let queue = [];
  const listeners = new Set();
  const emit = () => listeners.forEach((l) => l());

  const open = (kind, spec) =>
    new Promise((resolve) => {
      queue = [...queue, { id: nextId++, kind, spec, resolve }];
      emit();
    });

  const settle = (id, value) => {
    const d = queue.find((x) => x.id === id);
    if (!d) return false;
    queue = queue.filter((x) => x.id !== id);
    d.resolve(value);
    emit();
    return true;
  };

  /** Resolves the front dialog with its cancel result. */
  const cancel = (id) => {
    const d = queue.find((x) => x.id === id);
    return d ? settle(id, cancelResult(d.kind)) : false;
  };

  /** Submits a form/text dialog; returns { ok, errors }. Invalid input leaves the dialog open. */
  const submit = (id, values) => {
    const d = queue.find((x) => x.id === id);
    if (!d) return { ok: false, errors: {} };
    if (d.kind === 'confirm') return { ok: settle(id, true), errors: {} };
    if (d.kind === 'notice') return { ok: settle(id, undefined), errors: {} };
    const fields = d.spec.fields;
    const res = validateForm(fields, values);
    if (!res.ok) return res;
    const out = d.kind === 'text' ? String(values[fields[0].name]) : Object.fromEntries(fields.map((f) => [f.name, String(values[f.name] ?? '')]));
    settle(id, out);
    return res;
  };

  /** Resolves a confirm with its third choice (`altLabel`); other kinds ignore it. */
  const choose = (id, value) => {
    const d = queue.find((x) => x.id === id);
    return d && d.kind === 'confirm' && d.spec.altLabel ? settle(id, value) : false;
  };

  /** Cancels every pending question and form, queued ones too. Notices stay: they report what already happened. */
  const cancelQuestions = () => queue.filter((d) => d.kind !== 'notice').forEach((d) => cancel(d.id));

  return {
    cancelQuestions,
    current: () => queue[0] || null,
    size: () => queue.length,
    subscribe: (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    cancel,
    submit,
    choose,
    // `command` is the kubectl equivalent (or a function that fetches it); the dialog offers to show it.
    // `impact` fetches what the action would affect; the dialog shows it.
    askConfirm: ({ title = 'Are you sure?', message = '', confirmLabel = 'OK', cancelLabel = 'Cancel', danger = false, altLabel = '', command, impact } = {}) =>
      open('confirm', { title, message, confirmLabel, cancelLabel, danger, altLabel, ...(command ? { command } : {}), ...(impact ? { impact } : {}) }),
    askText: ({ title = '', message = '', defaultValue = '', placeholder = '', validate, confirmLabel = 'OK', type = 'text', required = true } = {}) =>
      open('text', {
        title,
        message,
        confirmLabel,
        cancelLabel: 'Cancel',
        danger: false,
        fields: [normalizeField({ name: 'value', defaultValue, placeholder, validate, type, required })],
      }),
    askForm: ({ title = '', message = '', fields = [], confirmLabel = 'OK' } = {}) =>
      open('form', { title, message, confirmLabel, cancelLabel: 'Cancel', danger: false, fields: fields.map(normalizeField) }),
    notice: ({ title = '', message = '', confirmLabel = 'OK' } = {}) =>
      open('notice', { title, message, confirmLabel, danger: false }),
  };
}

/** The app-wide singleton, so non-component code can `await askConfirm(...)`. */
export const dialogs = createDialogManager();
export const askConfirm = (o) => dialogs.askConfirm(o);
export const askText = (o) => dialogs.askText(o);
export const askForm = (o) => dialogs.askForm(o);
export const notice = (o) => dialogs.notice(o);
