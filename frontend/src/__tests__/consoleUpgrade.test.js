import { describe, expect, it, vi } from 'vitest';
import { timeUntil } from '../api.js';
import { reloadOnStaleChunk } from '../staleChunks.js';

describe('timeUntil', () => {
  it('shows the time left, not 0s, for a future expiry', () => {
    expect(timeUntil(new Date(Date.now() + 30 * 60_000).toISOString())).toBe('30m');
    expect(timeUntil(new Date(Date.now() - 1000).toISOString())).toBe('expired');
    expect(timeUntil('nonsense')).toBe('—');
  });
});

describe('reloadOnStaleChunk', () => {
  it('reloads once when a lazy chunk is gone, and not in a loop', () => {
    const store = {};
    const handlers = {};
    const win = {
      addEventListener: (name, fn) => (handlers[name] = fn),
      sessionStorage: { getItem: (k) => store[k] ?? null, setItem: (k, v) => (store[k] = v) },
      location: { reload: vi.fn() },
    };
    reloadOnStaleChunk(win);
    const event = { preventDefault: vi.fn() };
    handlers['vite:preloadError'](event);
    handlers['vite:preloadError'](event);
    expect(win.location.reload).toHaveBeenCalledTimes(1);
    expect(event.preventDefault).toHaveBeenCalledTimes(1);
  });
});
