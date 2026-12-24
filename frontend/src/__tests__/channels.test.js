import { describe, expect, it } from 'vitest';
import { basicsFields, channelBody, kindFields, mapChannel, nameError, splitList, testSummary } from '../channels.js';

describe('notification channel forms', () => {
  it('asks for the settings each kind needs', () => {
    const names = (k) => kindFields(k).map((f) => f.name);
    expect(names('slack')).toEqual(['url']);
    expect(names('teams')).toEqual(['url']);
    expect(names('pagerduty')).toEqual(['routing_key', 'api_url']);
    expect(names('webhook')).toEqual(['url', 'secret']);
    expect(names('smtp')).toEqual(['host', 'port', 'security', 'username', 'password', 'from', 'to']);
    expect(kindFields('nope')).toEqual([]);
  });

  it('keeps secrets in password inputs', () => {
    const type = (k, n) => kindFields(k).find((f) => f.name === n).type;
    expect(type('slack', 'url')).toBe('password');
    expect(type('pagerduty', 'routing_key')).toBe('password');
    expect(type('smtp', 'password')).toBe('password');
    expect(type('webhook', 'secret')).toBe('password');
  });

  it('validates names, URLs and addresses', () => {
    expect(nameError('ops-chat')).toBeNull();
    expect(nameError('Ops Chat')).toBeTruthy();
    expect(nameError('-x')).toBeTruthy();
    const url = kindFields('slack')[0].validate;
    expect(url('https://hooks.slack.com/services/x')).toBeNull();
    expect(url('hooks.slack.com')).toBeTruthy();
    const to = kindFields('smtp').find((f) => f.name === 'to').validate;
    expect(to('a@x.io, b@y.io')).toBeNull();
    expect(to('a@x.io, nope')).toBeTruthy();
    expect(to('')).toBeTruthy();
    expect(basicsFields().map((f) => f.name)).toEqual(['kind', 'name', 'min_severity']);
  });

  it('builds the request body and leaves blank optional fields out', () => {
    const basics = { kind: 'smtp', name: ' ops-mail ', min_severity: 'warning' };
    const body = channelBody(basics, {
      host: 'mail.example.com', port: '', security: 'starttls', username: '', password: 'pw', from: 'v@example.com', to: 'a@x.io, b@x.io',
    });
    expect(body).toEqual({
      name: 'ops-mail', kind: 'smtp', min_severity: 'warning', host: 'mail.example.com', security: 'starttls', password: 'pw', from: 'v@example.com', to: ['a@x.io', 'b@x.io'],
    });
    expect(channelBody({ kind: 'smtp', name: 'a', min_severity: 'info' }, { port: '2525' }).port).toBe(2525);
    expect(splitList(' a, ,b ')).toEqual(['a', 'b']);
  });

  it('shows a failing channel and never a secret', () => {
    const row = mapChannel({
      name: 'chat', kind: 'slack', enabled: true, min_severity: 'info', target: 'hooks.slack.com', secret_configured: true,
      last_delivery_ok: false, last_delivery_at: '2026-12-16T10:00:00Z', last_error: 'the receiver answered HTTP 500',
    });
    expect(row.status).toBe('Failing');
    expect(row.error).toContain('500');
    expect(JSON.stringify(row)).not.toMatch(/hooks\.slack\.com\/services/);
    expect(mapChannel({ name: 'x', kind: 'smtp', enabled: false }).status).toBe('Disabled');
    expect(mapChannel({ name: 'x', kind: 'smtp', enabled: true }).last).toBe('never');
  });

  it('summarises a test result', () => {
    expect(testSummary({ channel: 'c', success: true, latency_ms: 12, detail: 'HTTP 200' })).toContain('delivered in 12 ms');
    expect(testSummary({ channel: 'c', success: false, latency_ms: 1, detail: 'boom' })).toContain('failed. boom');
  });
});

import { digestText, digestSent } from '../channels.js';

describe('daily digest text', () => {
  it('shows the subject, then a line per fact', () => {
    expect(digestText({ digest: { subject: 'S', lines: ['a', 'b'] } })).toBe('S\n\na\nb');
    expect(digestText(null)).toBe('');
  });
  it('says plainly when it went nowhere', () => {
    expect(digestSent({ sent_to: 0 })).toMatch(/no channel/);
    expect(digestSent({ sent_to: 1 })).toMatch(/1 channel\./);
    expect(digestSent({ sent_to: 2 })).toMatch(/2 channels\./);
  });
});
