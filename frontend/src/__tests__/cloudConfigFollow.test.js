// @vitest-environment jsdom
import { createElement, act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { CloudConfig } from '../CloudConfig.jsx';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;
let root, host;
afterEach(() => { act(() => root?.unmount()); host?.remove(); });

async function mount(onChange) {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => root.render(createElement(CloudConfig, { keysText: '', onChange })));
  await act(async () => host.querySelector('.cc-toggle').click());
}
const click = (label) => [...host.querySelectorAll('button')].find((b) => b.textContent.trim() === label);

describe('CloudConfig text follows the fields', () => {
  it('fills the text from a preset without a manual reset', async () => {
    const onChange = vi.fn();
    await mount(onChange);
    await act(async () => click('Install nginx').click());
    const ta = host.querySelector('textarea[aria-label="cloud-config"]');
    expect(ta.value).toContain('nginx');
    expect(onChange.mock.calls.at(-1)[0].text).toContain('nginx');
  });

  it('keeps hand edits when the fields change afterwards', async () => {
    const onChange = vi.fn();
    await mount(onChange);
    const ta = host.querySelector('textarea[aria-label="cloud-config"]');
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    await act(async () => { set.call(ta, '#cloud-config\nhostname: mine\n'); ta.dispatchEvent(new Event('input', { bubbles: true })); });
    await act(async () => click('Install nginx').click());
    expect(ta.value).toBe('#cloud-config\nhostname: mine\n');
  });
});
