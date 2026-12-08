// How someone will get into a new machine. Veyron sets no password on any of them: Kairon's
// cloudInit has no field for one.

/** `method`: `key` (an SSH key can be pasted), `installer` or `windows`. */
export function loginChoice({ family, boot, hasKey }) {
  if (boot === 'iso') {
    return { method: 'installer', summary: 'Account made in the installer', hint: 'You create the account while installing, on the machine’s console.', ack: '' };
  }
  if (family === 'windows') {
    return {
      method: 'windows',
      summary: boot === 'catalog' ? 'Accounts in the image' : 'Not set by Veyron',
      hint: 'Veyron sets no Windows password. You can sign in only with an account that is already in the disk image or that you create in Windows Setup.',
      ack: '',
    };
  }
  const image = boot === 'catalog';
  return {
    method: 'key',
    summary: hasKey ? 'SSH key' : image ? 'Only accounts in the image' : 'Nobody can log in',
    hint: image
      ? 'A key lets you ssh in if the image runs cloud-init. Veyron sets no password.'
      : 'Cloud images have no password and Veyron sets none, so the console’s login prompt cannot be passed. A key lets you ssh in as the image’s default user.',
    ack: hasKey ? '' : image
      ? 'No SSH key: I can log in with an account that is already in this image'
      : 'No SSH key: I understand that no one will be able to log in to this machine',
  };
}
