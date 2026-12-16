import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { api, destructiveApi } from '../api.js';
import {
  canRestore, exportBody, exportFileName, isChanged, isEncrypted, itemLine, outcomeText, parseBundle,
  passphraseError, previewSummary, restoreBody,
} from '../stateBackup.js';

const bundle = { manifest: { format: 'veyron-state-backup/v1', encrypted: true, created_at: '2026-06-01T00:00:00Z', objects: [] } };

describe('state backup helpers', () => {
  it('asks for a long enough passphrase', () => {
    expect(passphraseError('short')).toMatch(/12/);
    expect(passphraseError('long enough passphrase')).toBeNull();
  });

  it('builds the export request without a passphrase unless one is given', () => {
    expect(exportBody({ includeSecrets: false })).toEqual({ include_secrets: false });
    expect(exportBody({ includeSecrets: true, passphrase: 'x'.repeat(12) })).toEqual({ include_secrets: true, passphrase: 'x'.repeat(12) });
    expect(exportFileName(bundle)).toBe('veyron-state-20260601T000000Z.json');
  });

  it('accepts only a Veyron bundle', () => {
    expect(parseBundle(JSON.stringify(bundle))).toEqual(bundle);
    expect(isEncrypted(bundle)).toBe(true);
    expect(() => parseBundle('nope')).toThrow(/not JSON/);
    expect(() => parseBundle('{"manifest":{"format":"other"}}')).toThrow(/not a Veyron/);
  });

  it('sends the preview hash and confirm only for the restore', () => {
    const pv = { preview_hash: 'abc' };
    expect(restoreBody({ bundle, overwrite: false })).toEqual({ bundle, overwrite: false });
    expect(restoreBody({ bundle, passphrase: 'p', overwrite: true, preview: pv, confirm: true })).toEqual({
      bundle, passphrase: 'p', overwrite: true, confirm: true, preview_hash: 'abc',
    });
  });

  it('says what a restore would do and refuses an empty one', () => {
    const pv = { preview_hash: 'h', counts: { create: 1, update: 2, merge: 0, unchanged: 3, skipped: 1 } };
    expect(previewSummary(pv)).toBe('1 to create, 2 to update, 0 to merge, 3 unchanged, 1 skipped. Nothing is deleted.');
    expect(canRestore(pv)).toBe(true);
    expect(canRestore({ ...pv, counts: { unchanged: 4 } })).toBe(false);
    expect(canRestore(null)).toBe(false);
    expect(itemLine({ kind: 'Secret', name: 'veyron-api-keys', action: 'merge', added: 2 })).toBe('Secret veyron-api-keys: merge (+2 records)');
    expect(outcomeText({ restored: { created: 1, failed: 2 } })).toContain('2 failed');
    expect(isChanged({ status: 409 })).toBe(true);
  });

  it('keeps the restore behind the confirmation', () => {
    expect(destructiveApi.restoreState).toBeTypeOf('function');
    expect(api.restoreState).toBeUndefined();
    expect(api.createStateBackup).toBeTypeOf('function');
    const src = readFileSync(new URL('../StateBackupBox.jsx', import.meta.url), 'utf8');
    expect(src).not.toMatch(/localStorage|sessionStorage|console\./);
  });
});
