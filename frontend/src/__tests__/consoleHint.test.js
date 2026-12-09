import { describe, expect, it } from 'vitest';
import { consoleLinkProblem } from '../consoleHint.js';

const checks = (status, text) => [
  { id: 'storage', status: 'ok', plain_english: 'fine' },
  { id: 'console_link', status, plain_english: text },
];

describe('consoleLinkProblem', () => {
  it('returns the plain-English text when the link is not working', () => {
    expect(consoleLinkProblem(checks('fail', "Kairon's console key was not found."))).toBe("Kairon's console key was not found.");
    expect(consoleLinkProblem(checks('warn', ' Restart Veyron once. '))).toBe('Restart Veyron once.');
  });
  it('is empty when the link works, is missing from the list, or the answer is odd', () => {
    expect(consoleLinkProblem(checks('ok', 'Veyron can open machine screens.'))).toBe('');
    expect(consoleLinkProblem([{ id: 'storage', status: 'fail', plain_english: 'x' }])).toBe('');
    expect(consoleLinkProblem(null)).toBe('');
    expect(consoleLinkProblem({ checks: checks('fail', 'No key.') })).toBe('No key.');
  });
});
