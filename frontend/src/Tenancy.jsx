import { useState } from 'react';
import { Plus, Trash2, UserMinus, UserPlus } from 'lucide-react';
import { api } from './api.js';
import { confirmDestroy, deletePrompt } from './destructive.js';
import { askText } from './Dialogs.jsx';
import { Band, DataTable, Note, Shell, Specs, run, useSources } from './insights.jsx';
import { automationRows, groupRows, tenantRows, tenantQuota, tenancyNote } from './tenancy.js';

const isAdmin = (user) => user?.role === 'admin';
const TEMPLATES = ['vm-provisioning', 'disaster-recovery', 'maintenance'];

/** Tenants, groups, the three roles, and stored automation rules and workflows. All of it lives in the cluster. */
export function TenancyPage({ user, showToast }) {
  const admin = isAdmin(user);
  const s = useSources({
    tenants: api.listTenants,
    groups: () => (admin ? api.listGroups() : Promise.resolve(null)),
    roles: api.listRoles,
    rules: api.listAutomationRules,
    workflows: api.listWorkflows,
  });
  const [tenant, setTenant] = useState({ id: '', owner: '', email: '' });
  const [group, setGroup] = useState({ name: '', role: '' });
  const [rule, setRule] = useState({ name: '', trigger: 'manual', cron: '' });
  const [flow, setFlow] = useState({ name: '', template: TEMPLATES[0] });

  const submit = (fn, done, reset) => async (e) => {
    e.preventDefault();
    if (await run(showToast, fn, done)) {
      reset();
      s.reload();
    }
  };
  const drop = (noun, name, call, note) =>
    confirmDestroy(deletePrompt(noun, [{ name }], { note }), async (d) => {
      if (await run(showToast, () => call(d), `${noun[0].toUpperCase()}${noun.slice(1)} ${name} deleted`)) s.reload();
    });
  const delBtn = (label, onClick) => (
    <button type="button" className="btn sm secondary" onClick={onClick}>
      <Trash2 size={12} /> {label}
    </button>
  );

  const tenants = tenantRows(s.get('tenants') || []).map((t) => ({
    ...t,
    act: admin ? delBtn('Delete', () => drop('tenant', t.name, (d) => d.deleteTenant(t.name), 'Its namespace and quota are left in place.')) : null,
  }));
  const groups = groupRows(s.get('groups') || []).map((g) => ({
    ...g,
    act: (
      <>
        <button
          type="button"
          className="btn sm secondary"
          onClick={async () => {
            const u = await askText({ title: `Add to ${g.name}`, message: 'Username of a console account', confirmLabel: 'Add' });
            if (u && (await run(showToast, () => api.addGroupMember(g.name, u.trim()), `${u.trim()} added to ${g.name}`))) s.reload();
          }}
        >
          <UserPlus size={12} /> Add member
        </button>
        <button
          type="button"
          className="btn sm secondary"
          onClick={async () => {
            const u = await askText({ title: `Remove from ${g.name}`, message: 'Username to remove', confirmLabel: 'Continue' });
            if (u) await drop('member', u.trim(), (d) => d.removeGroupMember(g.name, u.trim()), `Removed from group ${g.name}. The account is not touched.`);
          }}
        >
          <UserMinus size={12} /> Remove member
        </button>
        {delBtn('Delete', () => drop('group', g.name, (d) => d.deleteGroup(g.name), 'Its members’ accounts are not touched.'))}
      </>
    ),
  }));
  const rules = automationRows(s.get('rules') || []).map((r) => ({
    ...r,
    act: admin ? delBtn('Delete', () => drop('automation rule', r.name, (d) => d.deleteAutomationRule(r.name))) : null,
  }));
  const flows = automationRows(s.get('workflows') || []).map((w) => ({
    ...w,
    act: admin ? delBtn('Delete', () => drop('workflow', w.name, (d) => d.deleteWorkflow(w.name))) : null,
  }));

  const field = (obj, set, key, label, extra = {}) => (
    <label>
      {label}
      <input value={obj[key]} onChange={(e) => set({ ...obj, [key]: e.target.value })} {...extra} />
    </label>
  );

  return (
    <Shell kicker="Security" title="Tenants and groups" lede="Tenants, groups of console accounts, the three roles, and stored automation. Everything here is kept in the cluster." busy={s.busy} onRefresh={s.reload}>
      <Specs
        items={[
          ['Tenants', s.loaded('tenants') ? tenants.length : s.pending('tenants')],
          ['Groups', admin ? (s.loaded('groups') ? groups.length : s.pending('groups')) : 'Admin only'],
          ['Automation rules', s.loaded('rules') ? rules.length : s.pending('rules')],
          ['Workflows', s.loaded('workflows') ? flows.length : s.pending('workflows')],
        ]}
      />
      <Band wide kicker="Tenancy" title="Tenants">
        {admin && (
          <form
            className="insight-form"
            autoComplete="off"
            onSubmit={submit(() => api.createTenant(tenantQuota(tenant)), `Tenant ${tenant.id} created`, () => setTenant({ id: '', owner: '', email: '' }))}
          >
            {field(tenant, setTenant, 'id', 'Name', { required: true })}
            {field(tenant, setTenant, 'owner', 'Owner')}
            {field(tenant, setTenant, 'email', 'Owner email', { type: 'email', required: true })}
            <button type="submit" className="btn primary sm">
              <Plus size={13} /> Add tenant
            </button>
          </form>
        )}
        <Note>{tenancyNote.tenant}</Note>
        <DataTable
          cols={[['name', 'Tenant'], ['owner', 'Owner', 'm'], ['email', 'Email', 'm'], ['namespaces', 'Namespaces', 'm'], ['quota', 'Quota', 'm'], ['act', '', 'act']]}
          rows={tenants}
          loading={!s.loaded('tenants')}
          error={s.err('tenants')}
          empty="No tenants."
        />
      </Band>
      <Band wide kicker="Access" title="Groups and roles">
        <Note>{tenancyNote.roles}</Note>
        <DataTable
          cols={[['name', 'Role'], ['description', 'What it can do', 'm']]}
          rows={(s.get('roles') || []).map((r) => ({ id: r.name, name: r.name, description: r.description }))}
          loading={!s.loaded('roles')}
          error={s.err('roles')}
          empty="No roles."
        />
        {admin ? (
          <>
            <form className="insight-form" autoComplete="off" onSubmit={submit(() => api.createGroup({ name: group.name.trim(), role: group.role || undefined }), `Group ${group.name} created`, () => setGroup({ name: '', role: '' }))}>
              {field(group, setGroup, 'name', 'Group name', { required: true })}
              <label>
                Role to record
                <select value={group.role} onChange={(e) => setGroup({ ...group, role: e.target.value })}>
                  <option value="">None</option>
                  <option value="readonly">Read only</option>
                  <option value="write">Write</option>
                  <option value="admin">Admin</option>
                </select>
              </label>
              <button type="submit" className="btn primary sm">
                <Plus size={13} /> Add group
              </button>
            </form>
            <Note>{tenancyNote.group}</Note>
            <DataTable
              cols={[['name', 'Group'], ['members', 'Members', 'm'], ['role', 'Role (not applied)', 'm'], ['act', '', 'act']]}
              rows={groups}
              loading={!s.loaded('groups')}
              error={s.err('groups')}
              empty="No groups."
            />
          </>
        ) : (
          <Note>Only admins can see and manage groups.</Note>
        )}
      </Band>
      <Band wide kicker="Automation" title="Rules and workflows">
        <Note warn>{tenancyNote.engine}</Note>
        {admin && (
          <>
            <form
              className="insight-form"
              autoComplete="off"
              onSubmit={submit(
                () => api.createAutomationRule({ name: rule.name.trim(), trigger: rule.trigger, cron: rule.trigger === 'schedule' ? rule.cron : undefined, enabled: true }),
                `Rule ${rule.name} stored`,
                () => setRule({ name: '', trigger: 'manual', cron: '' }),
              )}
            >
              {field(rule, setRule, 'name', 'Rule name', { required: true })}
              <label>
                Trigger
                <select value={rule.trigger} onChange={(e) => setRule({ ...rule, trigger: e.target.value })}>
                  <option value="manual">Manual</option>
                  <option value="schedule">Schedule</option>
                </select>
              </label>
              {rule.trigger === 'schedule' && field(rule, setRule, 'cron', 'Cron (5 fields)', { required: true, placeholder: '0 3 * * *' })}
              <button type="submit" className="btn primary sm">
                <Plus size={13} /> Store rule
              </button>
            </form>
            <form className="insight-form" autoComplete="off" onSubmit={submit(() => api.createWorkflow({ name: flow.name.trim(), template: flow.template }), `Workflow ${flow.name} stored`, () => setFlow({ name: '', template: TEMPLATES[0] }))}>
              {field(flow, setFlow, 'name', 'Workflow name', { required: true })}
              <label>
                Template
                <select value={flow.template} onChange={(e) => setFlow({ ...flow, template: e.target.value })}>
                  {TEMPLATES.map((t) => (
                    <option key={t} value={t}>
                      {t}
                    </option>
                  ))}
                </select>
              </label>
              <button type="submit" className="btn primary sm">
                <Plus size={13} /> Store workflow
              </button>
            </form>
          </>
        )}
        <DataTable cols={[['name', 'Rule'], ['trigger', 'Trigger', 'm'], ['state', 'State', 'm'], ['engine', 'Engine', 'm'], ['act', '', 'act']]} rows={rules} loading={!s.loaded('rules')} error={s.err('rules')} empty="No automation rules." />
        <DataTable cols={[['name', 'Workflow'], ['template', 'Template', 'm'], ['steps', 'Steps', 'n'], ['engine', 'Engine', 'm'], ['act', '', 'act']]} rows={flows} loading={!s.loaded('workflows')} error={s.err('workflows')} empty="No stored workflows." />
      </Band>
    </Shell>
  );
}
