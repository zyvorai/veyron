import { useEffect, useId, useRef, useState, useSyncExternalStore, createContext, useContext } from 'react';
import { ShowCommand, CommandTray } from './CommandShown.jsx';
import { Impact } from './BlastRadius.jsx';
import { dialogs, askConfirm, askText, askForm, notice, initialValues, keyAction, trapIndex, cancelOnPageChange } from './dialogCore.js';

export { askConfirm, askText, askForm, notice };

const Ctx = createContext({ askConfirm, askText, askForm, notice });

/** Hook form of the helpers (same functions as the module-level ones). */
export function useDialogs() {
  return useContext(Ctx);
}

const FOCUSABLE = 'summary, button:not([disabled]), input:not([disabled]), textarea:not([disabled]), select:not([disabled]), [href], [tabindex]:not([tabindex="-1"])';

function DialogView({ dialog, manager }) {
  const { id, kind, spec } = dialog;
  const fields = spec.fields || [];
  const [values, setValues] = useState(() => initialValues(fields));
  const [errors, setErrors] = useState({});
  const boxRef = useRef(null);
  const cancelRef = useRef(null);
  const okRef = useRef(null);
  const uid = useId();
  const titleId = `${uid}-t`;
  const descId = `${uid}-d`;

  // Focus on open, restore on close.
  useEffect(() => {
    const prev = document.activeElement;
    const box = boxRef.current;
    const first = box?.querySelector('input, textarea, select');
    const target = first || (spec.danger ? cancelRef.current : okRef.current);
    target?.focus();
    if (first?.select) first.select();
    return () => {
      if (prev && typeof prev.focus === 'function' && document.contains(prev)) prev.focus();
    };
  }, [spec.danger]);

  const submit = () => {
    const res = manager.submit(id, values);
    if (!res.ok) {
      setErrors(res.errors);
      const bad = boxRef.current?.querySelector('[aria-invalid="true"]');
      if (bad) bad.focus();
      else {
        const name = Object.keys(res.errors)[0];
        boxRef.current?.querySelector(`[data-field="${name}"]`)?.focus();
      }
    }
  };

  const onKeyDown = (e) => {
    const act = keyAction(e.key, e.target.tagName);
    if (act === 'cancel') {
      e.preventDefault();
      e.stopPropagation();
      manager.cancel(id);
    } else if (act === 'submit') {
      e.preventDefault();
      submit();
    } else if (act === 'tab') {
      const els = [...boxRef.current.querySelectorAll(FOCUSABLE)];
      const to = trapIndex(els.indexOf(document.activeElement), els.length, e.shiftKey);
      if (to != null) {
        e.preventDefault();
        els[to].focus();
      }
    }
  };

  const showCancel = kind !== 'notice';
  return (
    <div className="scrim dlg-scrim" onMouseDown={(e) => e.target === e.currentTarget && showCancel && manager.cancel(id)}>
      <div
        ref={boxRef}
        className={`dlg ${spec.danger ? 'danger' : ''}`}
        role={spec.danger ? 'alertdialog' : 'dialog'}
        aria-modal="true"
        aria-labelledby={spec.title ? titleId : undefined}
        aria-describedby={spec.message ? descId : undefined}
        onKeyDown={onKeyDown}
      >
        <div className="dlg-body">
          {spec.title && <h2 id={titleId} className="dlg-title">{spec.title}</h2>}
          {spec.message && <p id={descId} className="dlg-msg">{spec.message}</p>}
          {spec.impact && <Impact source={spec.impact} />}
          {spec.command && <ShowCommand source={spec.command} />}
          {fields.map((f) => (
            <label key={f.name} className="dlg-field">
              {f.label && <span>{f.label}</span>}
              {f.options ? (
                <select
                  data-field={f.name}
                  value={values[f.name]}
                  aria-invalid={errors[f.name] ? 'true' : undefined}
                  onChange={(e) => {
                    setValues((v) => ({ ...v, [f.name]: e.target.value }));
                    if (errors[f.name]) setErrors((x) => ({ ...x, [f.name]: undefined }));
                  }}
                >
                  {f.options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
                </select>
              ) : (
                <input
                  data-field={f.name}
                  type={f.type}
                  value={values[f.name]}
                  placeholder={f.placeholder}
                  autoComplete={f.type === 'password' ? 'new-password' : 'off'}
                  aria-invalid={errors[f.name] ? 'true' : undefined}
                  aria-label={f.label ? undefined : spec.title || 'Value'}
                  onChange={(e) => {
                    setValues((v) => ({ ...v, [f.name]: e.target.value }));
                    if (errors[f.name]) setErrors((x) => ({ ...x, [f.name]: undefined }));
                  }}
                />
              )}
              {errors[f.name] && <small className="dlg-err" role="alert">{errors[f.name]}</small>}
            </label>
          ))}
        </div>
        <div className="dlg-foot">
          {showCancel && (
            <button type="button" ref={cancelRef} className="btn sm" onClick={() => manager.cancel(id)}>{spec.cancelLabel || 'Cancel'}</button>
          )}
          {spec.altLabel && (
            <button type="button" className="btn sm" onClick={() => manager.choose(id, 'alt')}>{spec.altLabel}</button>
          )}
          <button type="button" ref={okRef} className={`btn sm ${spec.danger ? 'danger' : 'primary'}`} onClick={submit}>{spec.confirmLabel}</button>
        </div>
      </div>
    </div>
  );
}

function DialogHost() {
  const current = useSyncExternalStore(dialogs.subscribe, dialogs.current, dialogs.current);
  useEffect(() => cancelOnPageChange(dialogs, window), []);
  return current ? <DialogView key={current.id} dialog={current} manager={dialogs} /> : null;
}

/** Mount once inside the themed `.vy` root so dialogs inherit light/dark tokens. */
export function DialogProvider({ children }) {
  return (
    <Ctx.Provider value={{ askConfirm, askText, askForm, notice }}>
      {children}
      <DialogHost />
      <CommandTray />
    </Ctx.Provider>
  );
}
