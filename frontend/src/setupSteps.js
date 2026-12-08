// How to set up what a page says is missing. These change the Veyron release or install other software,
// which the console has no rights to do: it only shows the commands.

const helm = (flags) => `helm upgrade veyron charts/veyron -n veyron-system --reuse-values \\\n  ${flags}\nkubectl rollout status deployment/veyron-api -n veyron-system`;
const env = (...names) => `# values.yaml\nextraEnv:\n${names.map((n) => `  - name: ${n}\n    value: "..."   # keep secrets in a Secret and use valueFrom`).join('\n')}\n\nhelm upgrade veyron charts/veyron -n veyron-system --reuse-values -f values.yaml`;
const EGRESS = 'If the chart’s NetworkPolicy is on, also allow the address in networkPolicy.extraEgress.';

export const SETUP = {
  atlas: { title: 'Connect Atlas (cluster administrator)', text: `Point Veyron at a running Atlas. ${EGRESS}`, command: env('VEYRON_ATLAS_URL', 'VEYRON_ATLAS_TOKEN') },
  netra: { title: 'Connect Netra (cluster administrator)', text: `Veyron finds Netra in netra-system by itself; set the address only when it lives elsewhere. ${EGRESS}`, command: helm('--set integrations.netraUrl=https://netra.example:8443') },
  paqtra: { title: 'Connect Paqtra (cluster administrator)', text: `Veyron finds Paqtra in the paqtra namespace by itself; set the address only when it lives elsewhere. ${EGRESS}`, command: helm('--set integrations.paqtraUrl=https://paqtra.example') },
  gryvia: { title: 'Connect Gryvia (cluster administrator)', text: `Veyron finds Gryvia in gryvia-system by itself. ${EGRESS}`, command: env('VEYRON_GRYVIA_URL', 'VEYRON_GRYVIA_API_KEY') },
  prometheus: { title: 'Connect Prometheus (cluster administrator)', text: EGRESS, command: helm('--set integrations.prometheusUrl=http://prometheus.monitoring:9090') },
  siem: { title: 'Send detections to a SIEM (cluster administrator)', text: `Variables for each product are listed in docs/integrations.md. ${EGRESS}`, command: env('VEYRON_ELASTIC_URL', 'VEYRON_ELASTIC_API_KEY') },
  velero: {
    title: 'Install or repair Velero (cluster administrator)',
    text: 'Velero needs object storage and its own cluster-wide rights, so Veyron does not install it. After installing, a backup storage location must show Available.',
    command: 'velero install --provider <provider> --bucket <bucket> --secret-file ./credentials --plugins <plugin-image>\nvelero backup-location get',
  },
};
