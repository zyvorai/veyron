import { describe, expect, it } from 'vitest';
import { api, destructiveApi } from '../api.js';
import { applyBody, blueprintText, rollbackBody, rollbackOffer, templateBody, templateFields, exportBody, exportFields, importBody, parseBlueprintText, parseBundleText, profileBody, profileFields, sourceBody, sourceFields, trustInfo } from '../contentLibrary.js';
import { CHAPTER_PAGES, FULL_BLEED_PAGES, NAV } from '../resources.js';

describe('content library wording and bodies', () => {
  it('never words an unsigned or unknown-key bundle as trusted', () => {
    expect(trustInfo({ state: 'signed' }).trusted).toBe(true);
    expect(trustInfo({ state: 'unknown_key' }).trusted).toBe(false);
    expect(trustInfo({ state: 'unsigned' }).trusted).toBe(false);
    expect(trustInfo('git-unsigned').label).toBe('Git, unsigned');
  });

  it('parses bundles without throwing', () => {
    expect(parseBundleText('').ok).toBe(false);
    expect(parseBundleText('{oops').error).toMatch(/Not valid JSON/);
    expect(parseBundleText('[1]').ok).toBe(false);
    expect(parseBundleText('{"a":1}').ok).toBe(true);
  });

  it('only sends allow_unsigned when asked, with the typed name', () => {
    expect(importBody({ a: 1 }, false, 'x')).toEqual({ bundle: { a: 1 } });
    expect(importBody({ a: 1 }, true, ' pack ')).toEqual({ bundle: { a: 1 }, allow_unsigned: true, confirm: 'pack' });
  });

  it('applies a blueprint as a dry run unless the plan hash and name are sent', () => {
    const plan = { hash: 'abc', prefix: 'p', start: false };
    expect(applyBody('dev', plan, 'stack', false)).toEqual({ namespace: 'dev', prefix: 'p', start: false, dry_run: true });
    expect(applyBody('dev', plan, 'stack', true)).toMatchObject({ dry_run: false, plan_hash: 'abc', confirm: 'stack' });
  });

  it('allowing private git addresses needs the typed source name', () => {
    expect(sourceBody({ name: 'acme', url: 'https://g.example/r.git', ref: '', allowPrivate: '' })).toEqual({ name: 'acme', url: 'https://g.example/r.git' });
    expect(sourceBody({ name: 'acme', url: 'https://g.example/r.git', ref: 'v1', allowPrivate: 'yes' })).toMatchObject({ ref: 'v1', allow_private: true, confirm: 'acme' });
    const url = sourceFields().find((f) => f.name === 'url');
    expect(url.validate('http://x/r')).not.toBeNull();
    expect(url.validate('https://u:p@x/r')).not.toBeNull();
    expect(url.validate('https://x/r.git')).toBeNull();
  });
});

describe('content library api and navigation', () => {
  it('has the api calls, destructive ones apart', () => {
    expect(typeof api.contentDrafts).toBe('function');
    expect(typeof api.verifyBundle).toBe('function');
    for (const k of ['promoteContentDraft', 'deleteContentDraft', 'removeContentKey', 'applyBlueprint', 'deleteClusterBlueprint', 'deleteClusterProfile', 'removeGitSource']) {
      expect(typeof destructiveApi[k]).toBe('function');
    }
  });

  it('is in the nav and in the page sets it needs', () => {
    expect(NAV.find((g) => g.g === 'Compute').items.some((i) => i[0] === 'contentlibrary')).toBe(true);
    expect(CHAPTER_PAGES.has('contentlibrary')).toBe(true);
    expect(FULL_BLEED_PAGES.has('contentlibrary')).toBe(true);
  });
});

describe('profiles, blueprint editing and export', () => {
  it('builds a profile body with numbers and lists', () => {
    const f = { name: 'tiny', description: ' d ', cpu_cores: '2', cpu_sockets: '1', cpu_threads: '1', memory: '4Gi', disk_size: '20Gi', use_cases: 'a, b,,', recommended_os: '' };
    expect(profileBody(f)).toEqual({ name: 'tiny', description: 'd', cpu_cores: 2, cpu_sockets: 1, cpu_threads: 1, memory: '4Gi', disk_size: '20Gi', use_cases: ['a', 'b'], recommended_os: [] });
    expect(profileBody(f, 'fixed').name).toBe('fixed');
    const mem = profileFields().find((x) => x.name === 'memory');
    expect(mem.validate('lots')).not.toBeNull();
    expect(mem.validate('4Gi')).toBeNull();
    expect(profileFields({ name: 'x' }).some((x) => x.name === 'name')).toBe(false);
  });

  it('round-trips blueprint text and never throws on bad text', () => {
    const bp = { name: 'a', vms: [] };
    expect(parseBlueprintText(blueprintText(bp))).toEqual({ ok: true, blueprint: bp });
    expect(parseBlueprintText('{oops').ok).toBe(false);
    expect(parseBlueprintText('[]').ok).toBe(false);
  });

  it('exports by name lists and says the bundle is unsigned', () => {
    expect(exportBody({ name: ' p ', version: '1', publisher: '', blueprints: 'a, b', profiles: '' })).toEqual({ name: 'p', version: '1', blueprints: ['a', 'b'], profiles: [] });
    expect(exportBody({ name: 'p', version: '1', publisher: 'acme', blueprints: '', profiles: 'x' }).publisher).toBe('acme');
    expect(exportFields().find((f) => f.name === 'name').validate('Bad Name')).not.toBeNull();
  });
});

describe('custom templates and apply rollback', () => {
  it('builds a template body and validates the fields like the server', () => {
    expect(templateBody({ name: ' web ', description: ' d ', cpus: '2', memory: '4Gi', disk_size: '40Gi', os_type: '', tags: 'a, b' })).toEqual({ name: 'web', description: 'd', cpus: 2, memory: '4Gi', disk_size: '40Gi', tags: ['a', 'b'] });
    const f = templateFields();
    expect(f.find((x) => x.name === 'cpus').validate('0')).not.toBeNull();
    expect(f.find((x) => x.name === 'memory').validate('lots')).not.toBeNull();
    expect(f.find((x) => x.name === 'name').validate('Bad_Name')).not.toBeNull();
    expect(f.find((x) => x.name === 'disk_size').validate('40Gi')).toBeNull();
  });

  it('accepts an optional boot image that is a registry reference, never a URL or path', () => {
    const image = templateFields().find((x) => x.name === 'image');
    // the dialog treats a field as required unless it says otherwise: the optional ones must say so
    for (const n of ['image', 'os_type', 'tags']) expect(templateFields().find((x) => x.name === n).required, n).toBe(false);
    for (const ok of ['', 'quay.io/containerdisks/fedora:45', 'registry.example.com:5000/os/arch:2026.12', 'ghcr.io/acme/alpine@sha256:' + 'a'.repeat(64)]) expect(image.validate(ok), ok).toBeNull();
    for (const bad of ['https://example.com/a.qcow2', '/var/lib/a.img', 'fedora:45', 'quay.io/containerdisks/fedora', 'quay.io/a b:1']) expect(image.validate(bad), bad).not.toBeNull();
    const body = templateBody({ name: 'arch', description: 'd', cpus: '2', memory: '4Gi', disk_size: '40Gi', image: ' quay.io/x/arch:1 ' });
    expect(body.image).toBe('quay.io/x/arch:1');
    expect(templateBody({ name: 'a', description: 'd', cpus: '2', memory: '4Gi', disk_size: '40Gi', image: '' })).not.toHaveProperty('image');
  });

  it('offers a rollback only on a failed real apply, and sends hash and phrase together', () => {
    const failed = { dryRun: false, applyId: 'apl-1', rollback: { offered: true }, outcome: { created: ['x-a'], failed: [{ vm: 'x-b', reason: 'boom' }] } };
    expect(rollbackOffer(failed).id).toBe('apl-1');
    expect(rollbackOffer({ ...failed, rollback: { offered: false } })).toBeNull();
    expect(rollbackOffer({ ...failed, dryRun: true })).toBeNull();
    expect(rollbackOffer(null)).toBeNull();
    expect(rollbackBody({ hash: 'h' }, ' rollback apl-1 ')).toEqual({ plan_hash: 'h', confirm: 'rollback apl-1' });
  });

  it('keeps the destructive calls behind destructiveApi', () => {
    expect(typeof destructiveApi.deleteCustomTemplate).toBe('function');
    expect(typeof destructiveApi.rollbackBlueprintApply).toBe('function');
    expect(api.deleteCustomTemplate).toBeUndefined();
    expect(api.rollbackBlueprintApply).toBeUndefined();
    expect(typeof api.blueprintRollbackPlan).toBe('function');
  });
});
