// Generic read commands for the sign-in page: default names only, never a value.
export const PASSWORD_COMMANDS = [
  {
    where: 'Kubernetes (Helm or deploy scripts)',
    command: "kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo",
  },
  {
    where: 'Packaged binary install, in its veyron env file',
    command: 'grep VEYRON_BOOTSTRAP_ADMIN_PASSWORD veyron.env',
  },
];
