// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

/** Smallest root disk the wizard will ask for; a container disk image alone is about 2.5 GB. */
export const MIN_DISK_GIB = 4;
export const MAX_DISK_GIB = 4096;

/**
 * The create wizard's root disk field. Only a template boot sizes its own disk: a catalog image
 * clone must match its source and an ISO install has its own size. An empty field means "the
 * template's default", so nothing is sent and the server decides.
 */
export function diskChoice({ boot, input, templateGb }) {
  const show = boot === 'template';
  const text = String(input ?? '').trim();
  const fallback = Number(templateGb) > 0 ? Number(templateGb) : 20;
  if (!show || text === '') {
    return { show, diskSize: undefined, error: '', placeholder: String(fallback), fallback };
  }
  const n = Number(text);
  if (!/^\d+$/.test(text) || n < MIN_DISK_GIB || n > MAX_DISK_GIB) {
    return {
      show,
      diskSize: undefined,
      error: `Use a whole number of GiB from ${MIN_DISK_GIB} to ${MAX_DISK_GIB}.`,
      placeholder: String(fallback),
      fallback,
    };
  }
  return { show, diskSize: `${n}Gi`, error: '', placeholder: String(fallback), fallback };
}
