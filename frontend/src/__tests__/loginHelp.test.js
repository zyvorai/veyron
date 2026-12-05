import { describe, expect, it } from 'vitest';
import { PASSWORD_COMMANDS } from '../loginHelp.js';

describe('sign-in password commands', () => {
  it('reads the chart Secret and never contains a value', () => {
    expect(PASSWORD_COMMANDS[0].command).toBe(
      "kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo",
    );
    expect(PASSWORD_COMMANDS.map((c) => c.command).join(' ')).not.toContain('Admin@');
  });
});
