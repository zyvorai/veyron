import { describe, expect, it, vi } from 'vitest';
import { watchDismiss } from '../dismiss.js';

function fakeDoc() {
  const handlers = {};
  return {
    handlers,
    addEventListener: (t, f) => { handlers[t] = f; },
    removeEventListener: (t) => { delete handlers[t]; },
  };
}
const key = (k) => ({ key: k, preventDefault: vi.fn(), stopPropagation: vi.fn() });

describe('popup dismissal', () => {
  const inside = {};
  const el = { contains: (t) => t === inside };

  it('closes on a press outside, not inside', () => {
    const doc = fakeDoc();
    const close = vi.fn();
    watchDismiss(doc, () => el, close);
    doc.handlers.mousedown({ target: inside });
    expect(close).not.toHaveBeenCalled();
    doc.handlers.mousedown({ target: {} });
    expect(close).toHaveBeenCalledTimes(1);
  });

  it('closes on Escape only, and consumes it', () => {
    const doc = fakeDoc();
    const close = vi.fn();
    const stop = watchDismiss(doc, () => el, close);
    doc.handlers.keydown(key('a'));
    expect(close).not.toHaveBeenCalled();
    const esc = key('Escape');
    doc.handlers.keydown(esc);
    expect(close).toHaveBeenCalledTimes(1);
    expect(esc.stopPropagation).toHaveBeenCalled();
    stop();
    expect(doc.handlers).toEqual({});
  });
});
