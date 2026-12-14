import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { MemoryCard } from '../Inspector.jsx';

const html = (props) => renderToStaticMarkup(createElement(MemoryCard, props));

describe('inspector memory card', () => {
  it('shows the host footprint as host memory, even above the guest size, and never as a percentage', () => {
    const out = html({ ram: 1, metrics: { memory_usage_percent: null, host_memory_bytes: 1664 * 1024 * 1024, memory_size_bytes: 1024 ** 3 } });
    expect(out).toContain('1 GiB');
    expect(out).toContain('1.6 GiB held on host');
    expect(out).toContain('Guest usage not reported');
    expect(out).not.toContain('%');
  });

  it('does not report a held figure for a stopped machine', () => {
    const out = html({ ram: 4, metrics: { host_memory_bytes: 1664 * 1024 * 1024 }, stopped: true });
    expect(out).toContain('Not running');
    expect(out).not.toContain('held on host');
    expect(out).not.toContain('Guest usage not reported');
  });

  it('says so when there is no host reading', () => {
    expect(html({ ram: 1, metrics: null })).toContain('No host reading');
  });
});
