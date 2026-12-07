// Generic read/reset commands for the sign-in page: default names only, never a value.
export const ADMIN_USER = 'admin';
export const CREDENTIALS_FILE = '/root/veyron-admin-credentials.txt';

// Run on the server by an administrator.
export const READ_PASSWORD_COMMAND =
  "sudo k3s kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo";

// Sets a new random password and prints it once.
export const RESET_PASSWORD_COMMAND =
  'curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/reset-admin-password.sh | sudo bash';

export const PACKAGED_COMMAND = 'grep VEYRON_BOOTSTRAP_ADMIN_PASSWORD veyron.env';
