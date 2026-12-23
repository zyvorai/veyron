import { describe, expect, it } from 'vitest';
import { connectModel, guestReadiness, nodeAddress, templateLoginUser, WAIT_LIMIT_MS } from '../connect.js';
import { mapNode, mapTemplate } from '../api.js';

const fwd = { enabled: true, service_type: 'HostPort', node: 'n1', ports: [{ node_port: 2230 }] };
const nodes = [{ name: 'n1', address: '10.0.0.5' }, { name: 'n2' }];

describe('connectModel', () => {
  it('builds command and config from real parts', () => {
    const m = connectModel({ name: 'web', expose: fwd, nodes, user: 'ubuntu' });
    expect(m.complete).toBe(true);
    expect(m.sshCommand).toBe('ssh -p 2230 ubuntu@10.0.0.5');
    expect(m.configBlock).toContain('HostName 10.0.0.5');
    expect(m.configBlock).toContain('Port 2230');
    expect(m.configBlock).toContain('User ubuntu');
  });
  it('prefers the machine user and falls back to the create response port', () => {
    const m = connectModel({ name: 'web', expose: { node: 'n1', ssh_user: 'ops' }, created: { data: { ssh_port: 2231 } }, nodes, user: 'ubuntu' });
    expect(m.port).toBe(2231);
    expect(m.user).toBe('ops');
  });
  it('says plainly when the address is unknown, never guessing', () => {
    const m = connectModel({ name: 'web', expose: { ...fwd, node: 'n2' }, nodes, user: 'ubuntu' });
    expect(m.complete).toBe(false);
    expect(m.missing).toContain('address');
    expect(m.notes.join(' ')).toMatch(/not known/);
    expect(m.sshCommand).toContain('<node address>');
  });
  it('reports no forward and unknown user', () => {
    const m = connectModel({ name: 'web', expose: null, nodes: null });
    expect(m.missing).toEqual(['port', 'address', 'user']);
  });
});

describe('lookups', () => {
  it('finds node address and template user', () => {
    expect(nodeAddress(nodes, 'n1')).toBe('10.0.0.5');
    expect(nodeAddress(nodes, 'zz')).toBe('');
    expect(templateLoginUser([{ name: 'ubuntu-24.04', loginUser: 'ubuntu' }], 'ubuntu-24.04')).toBe('ubuntu');
    expect(templateLoginUser([], 'x')).toBe('');
  });
  it('maps the API fields', () => {
    expect(mapNode({ name: 'n1', address: '10.0.0.5' }, 0).address).toBe('10.0.0.5');
    expect(mapTemplate({ name: 't', login_user: 'ubuntu' }, 0).loginUser).toBe('ubuntu');
  });
});

describe('guestReadiness', () => {
  it('is null unless running', () => expect(guestReadiness({ status: 'Stopped', guest: {} })).toBeNull());
  it('ready when the agent answers', () => expect(guestReadiness({ status: 'Running', guest: { connected: true } }).kind).toBe('ready'));
  it('waiting, then late, when it does not', () => {
    const g = { connected: false, agent_enabled: true };
    expect(guestReadiness({ status: 'Running', guest: g, waitedMs: 1000 }).kind).toBe('waiting');
    expect(guestReadiness({ status: 'Running', guest: g, waitedMs: WAIT_LIMIT_MS }).kind).toBe('late');
  });
  it('gives no signal when the agent is off or unreadable', () => {
    expect(guestReadiness({ status: 'Running', guest: { agent_enabled: false } }).kind).toBe('nosignal');
    expect(guestReadiness({ status: 'Running', guest: null }).kind).toBe('unknown');
  });
});
