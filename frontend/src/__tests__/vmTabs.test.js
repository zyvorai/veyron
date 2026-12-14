import { describe, expect, it } from 'vitest';
import { diskWarning, filesystemNote, guestProblem, guestViewModel, networkViewModel } from '../vmTabs.js';

describe('guestViewModel', () => {
  it('settles with an explanation when the agent is not enabled', () => {
    const vm = guestViewModel(
      { connected: false, agent_enabled: false, phase: 'Running', guest_os: 'ubuntu-24.04', guest_ip: '10.0.2.15' },
      { status: 'Running' },
    );
    expect(vm.connected).toBe(false);
    expect(vm.hint).toMatch(/No guest agent reported/);
    expect(vm.rows).toContainEqual(['Guest OS', 'ubuntu-24.04']);
    expect(vm.rows).toContainEqual(['Agent', 'Not enabled']);
  });
  it('says to start a stopped VM', () => {
    expect(guestViewModel({ phase: 'Stopped' }, { status: 'Stopped' }).hint).toMatch(/Start the VM/);
  });
  it('shows the probe reason and connected state', () => {
    expect(guestViewModel({ agent_enabled: true, phase: 'Running', reason: 'timeout' }).hint).toMatch(/timeout/);
    const ok = guestViewModel({ connected: true, phase: 'Running' });
    expect(ok.connected).toBe(true);
    expect(ok.hint).toBeNull();
  });
  it('turns errors into actionable problems', () => {
    expect(guestProblem({ status: 501, message: 'x' }).title).toMatch(/FluxVM guest agent/);
    expect(guestProblem(new Error('Timed out after 8s')).title).toMatch(/did not answer/);
    expect(guestProblem(null)).toBeNull();
    expect(guestViewModel({}, {}, new Error('Timed out after 8s')).problem).toBeTruthy();
  });
});

describe('networkViewModel', () => {
  const net = {
    mode: 'user',
    nat: true,
    mac: '52:54:00:00:00:01',
    guest_ip: '10.0.2.15',
    guest_ips: ['10.0.2.15'],
    node: 'n1',
    forwards: [{ host_port: 2222, guest_port: 22, protocol: 'tcp', node: 'n1' }],
    egress: { mode: 'allowlist', rule_count: 3 },
    anti_spoof: true,
    cilium_attach: false,
    extra_interfaces: 0,
  };
  it('maps mode, forwards, egress and flags', () => {
    const vm = networkViewModel(net);
    expect(vm.modeLabel).toBe('User-mode NAT');
    expect(vm.forwards[0].label).toBe('n1:2222 → guest 22');
    expect(vm.forwards[0].proto).toBe('TCP');
    expect(vm.egress).toEqual({ label: 'Allow-list', rules: 3, managed: true });
    expect(vm.flags).toEqual(['Anti-spoof']);
    expect(vm.address).toBe('10.0.2.15');
    expect(vm.natNote).toBeNull();
  });
  it('warns about NAT without a forward and handles no egress', () => {
    const vm = networkViewModel({ mode: 'user', forwards: [], egress: null });
    expect(vm.natNote).toMatch(/no port forward/);
    expect(vm.natNote).toMatch(/node’s default decides/);
    expect(vm.natNote).not.toMatch(/guest can reach out/);
    expect(vm.egress).toBeNull();
    expect(vm.address).toBeNull();
  });
  it('words outbound access from the egress setting', () => {
    const note = (egress) => networkViewModel({ mode: 'user', forwards: [], egress }).natNote;
    expect(note({ mode: 'loopback', rule_count: 0 })).toMatch(/cannot reach out/);
    expect(note({ mode: 'allowlist', rule_count: 2 })).toMatch(/only the destinations on its allow-list/);
    expect(note({ mode: 'allowlist', rule_count: 0 })).toMatch(/empty/);
    expect(note({ mode: 'audit', rule_count: 0 })).toMatch(/learning mode/);
    expect(note({ mode: 'open', rule_count: 0 })).toMatch(/is open/);
  });
  it('is null without data', () => {
    expect(networkViewModel(null)).toBeNull();
  });
});

describe('filesystemNote', () => {
  it('is quiet and explanatory without an agent, never an error string', () => {
    expect(filesystemNote({ available: false, reason: 'Resource not found' }, false)).toBe('Needs the guest agent');
    expect(filesystemNote({ available: false, needs_agent: true, reason: 'Needs the guest agent' }, true)).toBe('Needs the guest agent');
    expect(filesystemNote(null, false)).toBe('Needs the guest agent');
  });
  it('does not blame the agent when it is connected and the backend cannot list filesystems', () => {
    const reason = 'Filesystem listing is not available for Kairon machines yet. Open the Console and run df -h.';
    expect(filesystemNote({ available: false, needs_agent: false, reason }, true)).toBe(reason);
  });
  it('says to start the machine, not that it needs an agent, when the guest is stopped', () => {
    expect(filesystemNote({ available: false, needs_agent: true }, false, false)).toBe('Start the machine to read its filesystems.');
    expect(filesystemNote(null, false, false)).toMatch(/Start the machine/);
    expect(filesystemNote(null, false, true)).toBe('Needs the guest agent');
  });
  it('hides raw not-found errors even when the agent is connected', () => {
    expect(filesystemNote({ available: false, reason: 'Resource not found' }, true)).not.toMatch(/Resource not found/);
    expect(filesystemNote({ available: false, reason: 'agent timed out' }, true)).toBe('agent timed out');
  });
});

describe('diskWarning', () => {
  const row = (mountpoint, used_percent) => ({ mountpoint, used_percent });
  it('names the fullest disk at 90 percent or more', () => {
    const fs = { available: true, filesystems: [row('/', 99.3), row('/boot/efi', 6), row('/data', 93)] };
    expect(diskWarning(fs)).toMatch(/^\/ is 99% full\./);
  });
  it('stays quiet below the threshold, without data, and when listing is unavailable', () => {
    expect(diskWarning({ available: true, filesystems: [row('/', 89.9)] })).toBe('');
    expect(diskWarning({ available: true, filesystems: [] })).toBe('');
    expect(diskWarning(null)).toBe('');
    expect(diskWarning({ available: false, filesystems: [row('/', 99)] })).toBe('');
  });
  it('works from byte counts when no percentage is given', () => {
    const fs = { available: true, filesystems: [{ mountpoint: 'C:\\', used_bytes: 95, total_bytes: 100 }] };
    expect(diskWarning(fs)).toContain('95% full');
  });
});
