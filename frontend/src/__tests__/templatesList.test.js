import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, mapCatalogTemplate } from '../api.js';
import { LOADERS } from '../useResources.js';

const builtin = [
  { name: 'fedora-45', cpu: 2, memory: '4Gi', disk: '20Gi', login_user: 'veyron' },
  { name: 'fedora-44', cpu: 2, memory: '4Gi', disk: '20Gi', login_user: 'veyron' },
  { name: 'ubuntu-24.04', cpu: 2, memory: '4Gi', disk: '20Gi', login_user: 'ubuntu' },
  { name: 'windows-2022', cpu: 4, memory: '8Gi', disk: '60Gi', login_user: null },
  { name: 'small', custom: true, cpu: 1, memory: '1Gi', disk: '10Gi' },
];
// A cluster catalog written before fedora-45 existed.
const catalog = [
  { name: 'fedora-44', family: 'linux', tags: ['linux'] },
  { name: 'ubuntu-24.04', family: 'linux', tags: ['linux'] },
  { name: 'windows-2022', family: 'windows', tags: ['windows'] },
];

afterEach(() => vi.restoreAllMocks());

describe('templates list', () => {
  it('still lists a built-in template the cluster catalog does not have', async () => {
    vi.spyOn(api, 'listCatalogTemplates').mockResolvedValue(catalog);
    vi.spyOn(api, 'listTemplates').mockResolvedValue(builtin);
    vi.spyOn(api, 'listCatalogProfiles').mockResolvedValue([]);
    const { rows } = await LOADERS.templates();
    const names = rows.map((r) => r.name);
    expect(names).toContain('fedora-45');
    // Name order like the rest of the list, custom templates last.
    expect(names.indexOf('fedora-45')).toBe(names.indexOf('fedora-44') + 1);
    expect(names.indexOf('small')).toBe(names.length - 1);
    expect(names.filter((n) => n === 'fedora-44')).toHaveLength(1);
    expect(names).toContain('small');
  });

  it('carries the login user into catalog rows and added built-ins', async () => {
    vi.spyOn(api, 'listCatalogTemplates').mockResolvedValue(catalog);
    vi.spyOn(api, 'listTemplates').mockResolvedValue(builtin);
    vi.spyOn(api, 'listCatalogProfiles').mockResolvedValue([]);
    const { rows } = await LOADERS.templates();
    const by = Object.fromEntries(rows.map((r) => [r.name, r]));
    expect(by['ubuntu-24.04'].loginUser).toBe('ubuntu');
    expect(by['fedora-45'].loginUser).toBe('veyron');
    expect(by['windows-2022'].loginUser).toBe('');
  });

  it('lists the built-ins when there is no catalog', async () => {
    vi.spyOn(api, 'listCatalogTemplates').mockResolvedValue([]);
    vi.spyOn(api, 'listTemplates').mockResolvedValue(builtin);
    vi.spyOn(api, 'listCatalogProfiles').mockResolvedValue([]);
    const { rows } = await LOADERS.templates();
    expect(rows.map((r) => r.name).sort()).toEqual(builtin.map((t) => t.name).sort());
  });

  it('maps no login user when the built-in row is unknown', () => {
    expect(mapCatalogTemplate({ name: 'x', family: 'linux' }, 0, {}).loginUser).toBe('');
  });
});

import { suggestError } from '../networkAccess.js';
describe('suggestError', () => {
  it('explains an unpinned eBPF map as a VM that predates enforcement', () => {
    const msg = suggestError({ status: 502 }, 'kairon-node relay returned 502: eBPF map is not pinned at /sys/fs/bpf/x');
    expect(msg).toMatch(/Restart the VM/);
    expect(msg).not.toMatch(/eBPF/);
  });
  it('keeps the other messages', () => {
    expect(suggestError({ status: 409 }, 'x')).toMatch(/not running/);
    expect(suggestError({ status: 502 }, 'boom')).toBe('Could not reach the node relay: boom');
  });
});
