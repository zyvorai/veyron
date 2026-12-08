import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it } from 'vitest';
import { mapFinding } from '../api.js';
import { controlFlag } from '../attention.js';
import { RES_META } from '../resources.js';
import { Table } from '../Table.jsx';

describe('compliance "What was checked" rows', () => {
  const cols = [['control', 'Control'], ['status', 'Status', 'st']];

  it('are not read as a machine runtime error because they have a control column', () => {
    for (const status of ['Passing', 'Failing', 'Not applicable']) {
      const row = { id: status, control: 'Resource limits set', status };
      expect(controlFlag(row)).toBe('');
      const html = renderToStaticMarkup(createElement(Table, { cols, rows: [row], initialSort: null }));
      expect(html).toContain(status);
      expect(html).not.toContain('Runtime error');
    }
  });

  it('still flags a machine whose control condition is set', () => {
    expect(controlFlag({ status: 'Running', control: { reason: 'RuntimeError', message: 'boom' } })).toBe('Runtime error');
  });
});

describe('security findings table', () => {
  it('claims no detection time: findings are evaluated on request', () => {
    expect(RES_META.findings.cols.map((c) => c[1])).not.toContain('Detected');
    expect(mapFinding({ id: 'SEC-0001', title: 't' }, 0)).not.toHaveProperty('age');
  });
});
