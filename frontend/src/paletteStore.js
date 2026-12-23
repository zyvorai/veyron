// Pins and recents for the ⌘K palette. Both are per browser (localStorage): a list of item keys,
// resolved against whatever the console has loaded, so a pin to a deleted machine simply drops out
// of the list and comes back if the machine does.

export const RECENT_KEY = 'veyron_palette_recent';
export const PINS_KEY = 'veyron_palette_pins';
export const MAX_RECENT = 8;
export const MAX_PINS = 12;

// Only things that can be looked up again by key: pages, resources and the palette's own actions.
const PINNABLE = /^(page|res|console|act):/;

export const isPinnable = (key) => typeof key === 'string' && PINNABLE.test(key);

function read(storage, key) {
  try {
    const v = JSON.parse(storage.getItem(key) || '[]');
    return Array.isArray(v) ? v.filter((k) => typeof k === 'string') : [];
  } catch {
    return [];
  }
}

function write(storage, key, list) {
  try {
    storage.setItem(key, JSON.stringify(list));
  } catch {
    /* storage full or unavailable: the palette still works, it just forgets */
  }
}

const store = () => (typeof localStorage === 'undefined' ? { getItem: () => null, setItem() {} } : localStorage);

export const loadRecent = (storage = store()) => read(storage, RECENT_KEY);
export const loadPins = (storage = store()) => read(storage, PINS_KEY);

/** Put `key` first in the recents (most recent first, no duplicates, capped). Returns the new list. */
export function pushRecent(key, storage = store()) {
  if (!isPinnable(key)) return loadRecent(storage);
  const next = [key, ...loadRecent(storage).filter((k) => k !== key)].slice(0, MAX_RECENT);
  write(storage, RECENT_KEY, next);
  return next;
}

/**
 * Pin `key`, or unpin it when it is already pinned. New pins go to the end so the order stays the
 * one the user built. At the cap the oldest pin is not silently dropped: the toggle is refused and
 * `full` says so, so the palette can tell the user.
 */
export function togglePin(key, storage = store()) {
  const pins = loadPins(storage);
  if (pins.includes(key)) {
    const next = pins.filter((k) => k !== key);
    write(storage, PINS_KEY, next);
    return { pins: next, full: false };
  }
  if (!isPinnable(key)) return { pins, full: false };
  if (pins.length >= MAX_PINS) return { pins, full: true };
  const next = [...pins, key];
  write(storage, PINS_KEY, next);
  return { pins: next, full: false };
}

/**
 * The palette's list before anything is typed: pinned first (in pin order), then recents that are
 * not pinned, then the usual starter actions and pages. Keys that no longer resolve are skipped.
 */
export function idleList(items, { pins = [], recent = [], limit = 14 } = {}) {
  const byKey = new Map(items.map((it) => [it.key, it]));
  const taken = new Set();
  const pick = (keys, group) =>
    keys
      .map((k) => byKey.get(k))
      .filter((it) => {
        if (!it || taken.has(it.key)) return false;
        taken.add(it.key);
        return true;
      })
      .map((it) => ({ ...it, group }));
  const pinned = pick(pins, 'Pinned');
  const recents = pick(recent, 'Recent');
  const base = items.filter((it) => (it.group === 'Actions' || it.group === 'Pages') && !taken.has(it.key)).slice(0, limit);
  return [...pinned, ...recents, ...base];
}
