// Layout of the machine Ops tab: what the groups are called, in what order, and the plain words
// used for controls whose product names would not mean much to a first-time user.

/** Destructive controls come last, so a routine visit never lands next to one. */
export const OPS_GROUPS = [
  { id: 'power', title: 'Power', hint: 'Start, stop and restart are the buttons at the top. Here you can switch the machine off automatically.', open: true },
  { id: 'resize', title: 'Resize', hint: 'Give the machine more or fewer vCPUs and memory.', open: true },
  { id: 'access', title: 'Access', hint: 'How people connect to the machine: SSH and Remote Desktop.', open: true },
  { id: 'guest', title: 'Guest', hint: 'Actions inside the machine\'s operating system. Most need it to be running.', open: false },
  { id: 'advanced', title: 'Advanced', hint: 'Disks, migrations, placement, network rules and diagnostics. Most people never need these.', open: false },
  { id: 'danger', title: 'Danger zone', hint: 'These interrupt the machine or remove something. Each one asks you to confirm first.', open: false, danger: true },
];

export const opsGroup = (id) => OPS_GROUPS.find((g) => g.id === id);

/** Plain label and one-line hint per control. Atlas is a product name users meet elsewhere, so it stays. */
export const OPS_LABELS = {
  ssh: { label: 'SSH', hint: 'Command-line login' },
  rdp: { label: 'Remote Desktop (RDP)', hint: 'Windows desktop login' },
  rdpGuestOn: { label: 'Turn on Remote Desktop in the guest', hint: 'Starts the RDP service inside the machine' },
  rdpGuestOff: { label: 'Turn off Remote Desktop in the guest', hint: 'Stops the RDP service inside the machine' },
  patch: { label: 'Update software', hint: 'Takes a snapshot, then upgrades every package in the guest' },
  guestReboot: { label: 'Restart the guest OS', hint: 'The machine keeps running; only its operating system restarts' },
  reclaim: { label: 'Free unused disk space', hint: 'Runs fstrim so blocks the guest no longer uses go back to storage' },
  atlasSnap: { label: 'Atlas Ceph snapshot', hint: 'A storage-level snapshot taken through Atlas' },
  hotplug: { label: 'Change size without a restart', hint: 'Set vCPU sockets and memory on the running machine' },
  lifecycle: { label: 'Automatic power-off', hint: 'Suspend when idle, or expire after a maximum age' },
  forkPlan: { label: 'Preview a live copy', hint: 'Check whether a running copy (a fork) of this machine would be accepted, and what it would use' },
  placement: { label: 'Where it may run', hint: 'Limit which nodes can run this machine. Rules are written as JSON' },
  netPolicy: { label: 'Outbound allow-list', hint: 'Only the addresses listed here can be reached from the machine' },
  netPolicyRemove: { label: 'Remove outbound allow-list', hint: 'The machine can reach any address again' },
  egress: { label: 'Test outbound access', hint: 'Would this machine be able to reach an address?' },
};

export const opsLabel = (key) => OPS_LABELS[key]?.label ?? key;
export const opsHint = (key) => OPS_LABELS[key]?.hint ?? '';
