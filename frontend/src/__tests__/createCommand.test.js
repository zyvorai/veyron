import { describe, expect, it } from 'vitest';
import { buildCreateBody, createCliCommand, createCurlCommand, shellQuote } from '../createCommand.js';

const KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl dev@laptop';
const base = { name: 'web-1', template: 'ubuntu-24.04', size: '10Gi', cpus: 4, memory: '8Gi', boot: 'template' };

describe('shellQuote', () => {
  it('leaves plain words bare and quotes the rest', () => {
    expect(shellQuote('ubuntu-24.04')).toBe('ubuntu-24.04');
    expect(shellQuote('')).toBe("''");
    expect(shellQuote('a b')).toBe("'a b'");
    expect(shellQuote('$(rm -rf /)')).toBe("'$(rm -rf /)'");
  });
  it('escapes embedded single quotes', () => {
    expect(shellQuote("it's")).toBe("'it'\\''s'");
  });
});

describe('buildCreateBody', () => {
  it('carries a first-boot cloud-config with the SSH key, the same body the create sends', () => {
    const body = buildCreateBody({ ...base, sshKey: KEY, cloudConfig: '#cloud-config\nhostname: web\n' });
    expect(body.cloud_init).toContain('hostname: web');
    expect(body.cloud_init).toContain(KEY);
    expect(body.cloud_init.match(new RegExp(KEY.split(' ')[1], 'g'))).toHaveLength(1);
    expect(createCurlCommand({ ...base, sshKey: KEY, cloudConfig: '#cloud-config\nhostname: web\n' })).toContain('hostname: web');
  });

  it('matches what the form sent before', () => {
    expect(buildCreateBody(base)).toEqual({ name: 'web-1', template: 'ubuntu-24.04', namespace: 'default', start: true, cpus: 4, memory: '8Gi' });
  });
  it('sets disk, catalog image, iso and cloud-init', () => {
    expect(buildCreateBody({ ...base, diskSize: '50Gi' }).disk_size).toBe('50Gi');
    expect(buildCreateBody({ ...base, boot: 'catalog', catalogImage: 'deb' }).image).toEqual({ name: 'deb' });
    const iso = buildCreateBody({ ...base, boot: 'iso', iso: 'win.iso', size: '60Gi' });
    expect(iso.iso).toBe('win.iso');
    expect(iso.disk_size).toBe('60Gi');
    expect(buildCreateBody({ ...base, sshKey: KEY }).cloud_init).toContain(KEY);
  });
  it('an instance type replaces cpus and memory', () => {
    const b = buildCreateBody({ ...base, instanceType: 'u1.large' });
    expect(b.instance_type).toBe('u1.large');
    expect(b.cpus).toBeUndefined();
  });
});

describe('createCliCommand', () => {
  it('uses only real flags', () => {
    expect(createCliCommand({ ...base, diskSize: '50Gi' })).toBe('veyron create web-1 --template ubuntu-24.04 --cpus 4 --memory 8Gi --disk-size 50Gi');
  });
  it('notes what has no flag', () => {
    const t = createCliCommand({ ...base, boot: 'iso', iso: 'win.iso', size: '60Gi', sshKey: KEY });
    expect(t).toMatch(/^# The install ISO "win.iso"/);
    expect(t).toContain('# The cloud-init (SSH key, first-boot config) is not included');
    expect(t).not.toContain('AAAA');
    expect(t.split('\n').pop()).toBe('veyron create web-1 --template ubuntu-24.04 --cpus 4 --memory 8Gi --disk-size 60Gi');
  });
  it('writes an instance type as its cpus and memory when known', () => {
    const v = { ...base, cpus: undefined, memory: undefined, instanceType: 'u1.large' };
    expect(createCliCommand(v, { cpus: 8, memory: '16Gi' })).toContain('--cpus 8 --memory 16Gi');
    expect(createCliCommand(v)).toContain('# Size u1.large has no CLI flag');
  });
  it('quotes a hostile value', () => {
    expect(createCliCommand({ ...base, name: "x'; rm -rf ~" })).toContain("create 'x'\\''; rm -rf ~'");
  });
});

describe('createCurlCommand', () => {
  it('posts the JSON body with placeholder credentials', () => {
    const t = createCurlCommand(base);
    expect(t).toContain('curl -sS -X POST "$VEYRON_URL/api/v1/vms"');
    expect(t).toContain('"X-API-Key: $VEYRON_API_KEY"');
    expect(t).toContain(`-d '${JSON.stringify(buildCreateBody(base))}'`);
  });
  it('escapes single quotes inside the JSON', () => {
    expect(createCurlCommand({ ...base, name: "a'b" })).toContain(`"name":"a'\\''b"`);
  });
});
