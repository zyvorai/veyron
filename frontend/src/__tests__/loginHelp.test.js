import { describe, expect, it } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import {
  READ_PASSWORD_COMMAND, RESET_PASSWORD_COMMAND, CREDENTIALS_FILE, ADMIN_USER,
} from '../loginHelp.js';
import { PasswordHelpView } from '../PasswordHelp.jsx';

const html = (open) => renderToStaticMarkup(createElement(PasswordHelpView, { open, onToggle: () => {} }));
const decode = (s) => s.replace(/&#x27;/g, "'").replace(/&quot;/g, '"').replace(/&amp;/g, '&');

describe('sign-in password commands', () => {
  it('reads the Secret on the server with the exact one-liner and never contains a value', () => {
    expect(READ_PASSWORD_COMMAND).toBe(
      "sudo k3s kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo",
    );
    expect(`${READ_PASSWORD_COMMAND} ${RESET_PASSWORD_COMMAND}`).not.toContain('Admin@');
  });

  it('points at the reset script', () => {
    expect(RESET_PASSWORD_COMMAND).toContain('scripts/reset-admin-password.sh');
  });
});

describe('Where is my password? disclosure', () => {
  it('is collapsed by default, with aria-expanded wired to the panel', () => {
    const closed = html(false);
    expect(closed).toContain('Where is my password?');
    expect(closed).toMatch(/<button[^>]*aria-expanded="false"[^>]*aria-controls="([^"]+)"/);
    const id = closed.match(/aria-controls="([^"]+)"/)[1];
    expect(closed).toMatch(new RegExp(`<div id="${id.replace(/[:]/g, '[:]')}"[^>]*hidden`));
  });

  it('opens with aria-expanded true and shows all three plain-language steps', () => {
    const open = html(true);
    expect(open).toMatch(/aria-expanded="true"/);
    expect(open).not.toMatch(/ hidden=""/);
    expect(open).toContain('Just installed it?');
    expect(open).toContain(CREDENTIALS_FILE);
    expect(open).toContain(`<code>${ADMIN_USER}</code>`);
    expect(open).toContain('lets you choose your own admin password');
    expect(decode(open)).toContain(READ_PASSWORD_COMMAND);
    expect(open).toContain('Forgot it?');
    expect(decode(open)).toContain(RESET_PASSWORD_COMMAND);
  });

  it('has a Copy button for each command, as real buttons (keyboard reachable)', () => {
    const open = html(true);
    expect(open.match(/<button type="button"/g)).toHaveLength(3);
    expect(open).toContain('aria-label="Copy: Read the admin password"');
    expect(open).toContain('aria-label="Copy: Reset the admin password"');
  });
});
