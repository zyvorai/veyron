import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { VmTab } from '../Inspector.jsx';
import { NetworkAccessPage } from '../NetworkAccess.jsx';
import { SettingsPage } from '../pages.jsx';
import { RES_META } from '../resources.js';

const ops = (status) => renderToStaticMarkup(createElement(VmTab, { tab: 'Ops', res: RES_META.vms, row: { name: 'a', status }, role: 'admin', live: {} }));
const button = (html, label) => html.slice(html.lastIndexOf('<button', html.indexOf(`>${label}<`)), html.indexOf(`>${label}<`));

describe('guest commands need a running machine', () => {
  it('disables them with the reason otherwise', () => {
    for (const label of ['Turn on Remote Desktop in the guest', 'Turn off Remote Desktop in the guest', 'Update software', 'Free unused disk space']) {
      expect(button(ops('Halted'), label)).toContain('disabled=""');
      expect(button(ops('Running'), label)).not.toContain('disabled=""');
    }
  });
});

describe('nothing read yet is not zero or off', () => {
  it('shows no network access counts before they are read', () => {
    expect(renderToStaticMarkup(createElement(NetworkAccessPage))).not.toMatch(/<b>0<\/b>/);
  });
  it('does not let an unread self-healing policy be flipped', () => {
    const html = renderToStaticMarkup(createElement(SettingsPage, { theme: 'dark', setTheme() {} }));
    expect(html).toMatch(/role="switch"[^>]*disabled=""/);
  });
});
