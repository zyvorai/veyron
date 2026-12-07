import { describe, it, expect } from 'vitest';
import {
  gatewayAvailable, gatewayActive, gatewayRouteState, gatewayProblem,
  gatewayLabel, gatewayExposeBody, gatewayUnavailableHint,
} from '../gatewayAccess.js';

const active = (route) => ({
  enabled: true, type: 'Gateway', hostname: 'vm.ns.x.io', port: 2222, route,
});

describe('gatewayAccess view-model', () => {
  it('offers the option only when the backend says available', () => {
    expect(gatewayAvailable({ gateway: { available: true, parent: 'gw/edge' } })).toBe(true);
    expect(gatewayAvailable({ gateway: { available: false, reason: 'off' } })).toBe(false);
    expect(gatewayAvailable({})).toBe(false);
    expect(gatewayAvailable(null)).toBe(false);
  });

  it('surfaces the reason when unavailable', () => {
    expect(gatewayUnavailableHint({ gateway: { available: false, reason: 'CRDs missing' } })).toBe('CRDs missing');
    expect(gatewayUnavailableHint({ gateway: { available: true } })).toBe('');
  });

  it('detects an active gateway expose', () => {
    expect(gatewayActive(active({}))).toBe(true);
    expect(gatewayActive({ enabled: true, service_type: 'ClusterIP' })).toBe(false);
  });

  it('derives route state from conditions', () => {
    expect(gatewayRouteState(active({ accepted: 'True', resolved_refs: 'True' }))).toBe('ready');
    expect(gatewayRouteState(active({ accepted: 'True', resolved_refs: 'False' }))).toBe('blocked');
    expect(gatewayRouteState(active({ accepted: null, resolved_refs: null }))).toBe('pending');
    expect(gatewayRouteState({})).toBe('pending');
  });

  it('reports the first failing condition', () => {
    const info = active({
      conditions: [
        { type: 'Accepted', status: 'True' },
        { type: 'ResolvedRefs', status: 'False', reason: 'BackendNotFound', message: 'no svc' },
      ],
    });
    expect(gatewayProblem(info)).toBe('no svc');
  });

  it('labels with endpoint and state', () => {
    expect(gatewayLabel(active({ accepted: 'True', resolved_refs: 'True' }))).toBe(
      'Gateway vm.ns.x.io:2222 (ready)',
    );
    expect(gatewayLabel({ enabled: true })).toBe('');
  });

  it('builds the PUT body', () => {
    expect(gatewayExposeBody('ssh')).toEqual({
      enabled: true, service_type: 'ClusterIP', via_gateway: true, ports: [{ port: 22, target_port: 22 }],
    });
    expect(gatewayExposeBody('rdp', 'tls')).toEqual({
      enabled: true, service_type: 'ClusterIP', via_gateway: true, gateway_route: 'tls',
    });
  });
});
