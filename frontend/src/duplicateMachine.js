// "Duplicate this machine": a create-form draft from what the machine list knows about an existing VM.
// Never copies the SSH key, the name (suggests `<name>-copy`) or anything secret, and only fills what the
// row actually provides; `missing` lists what could not be recovered so the form can say so.

/** Whole GiB the row reports, or 0. */
function diskGib(row) {
  const n = Number(row?.disk);
  return Number.isFinite(n) && n > 0 ? Math.round(n) : 0;
}

/**
 * row: a mapped VM (name, os, cpu, ram, disk). templates: [{ name }]. presets: [{ id, cpus, memory }] (the S/M/L sizes).
 * Returns { name, template, sizeId, diskGb, copied: string[], missing: string[] }; unknown fields are undefined.
 */
export function duplicateDraft(row, templates, presets) {
  const copied = [];
  const missing = [];
  const out = { name: row?.name ? `${row.name}-copy` : '', template: undefined, sizeId: undefined, diskGb: undefined };

  const os = String(row?.os || '').trim().toLowerCase();
  const tpl = os && (templates || []).find((t) => String(t.name).toLowerCase() === os);
  if (tpl) {
    out.template = tpl.name;
    copied.push('template');
  } else {
    missing.push('template (the machine does not report a template name)');
  }

  const ram = Number(row?.ram);
  const preset = (presets || []).find((p) => p.cpus === Number(row?.cpu) && parseFloat(p.memory) === ram);
  if (preset) {
    out.sizeId = preset.id;
    copied.push('size');
  } else {
    missing.push(`size (${row?.cpu ?? '?'} vCPU, ${row?.ram ?? '?'} GiB is not one of the quick sizes)`);
  }

  const gib = out.template ? diskGib(row) : 0;
  if (gib) {
    out.diskGb = String(gib);
    copied.push('disk');
  } else {
    missing.push('disk size');
  }

  missing.push('boot source (catalog image or ISO is not reported)', 'SSH key and login settings (never copied)');
  return { ...out, copied, missing };
}

/** One sentence for the form: what was copied and what the person must check. */
export function duplicateNote(from, draft) {
  if (!draft) return '';
  const got = draft.copied.length ? `Copied ${draft.copied.join(', ')} from ${from}.` : `Nothing could be copied from ${from}.`;
  return `${got} Check: ${draft.missing.join('; ')}.`;
}
