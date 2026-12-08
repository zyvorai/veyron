// Every page component with a role check is rendered once per role: a bad name in one is a blank page.
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { SandboxesPage } from '../aipages.jsx';
import { DrPage } from '../chapters.jsx';
import { HuntingPage } from '../insights.jsx';
import { SettingsPage } from '../pages.jsx';
import { RoleContext } from '../roles.js';

describe('role-gated pages render', () => {
  for (const [name, Page] of Object.entries({ SandboxesPage, DrPage, HuntingPage, SettingsPage })) {
    for (const role of ['admin', 'write', 'readonly']) {
      it(`${name} as ${role}`, () => {
        const page = createElement(Page, { user: { role }, showToast() {}, theme: 'dark', setTheme() {} });
        expect(renderToStaticMarkup(createElement(RoleContext.Provider, { value: role }, page)).length).toBeGreaterThan(100);
      });
    }
  }
});
