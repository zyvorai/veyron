# Veyron Helm chart

> **Image.** The `ghcr.io/zyvorai/veyron` package is public, so no pull Secret is needed. To use your own registry
> (`--set image.repository=...`, plus `imagePullSecrets` if it needs a login); see [docs/deploy.md](../../docs/deploy.md#container-image). `image.tag` defaults to
> the chart's `appVersion`.
> `0.8.0` and older lack the 0.8.1 security fix ([published versions](../../docs/install.md#published-versions)).
> There is no default password: a first install generates a random console password and API key unless you set
> `auth.adminPassword` / `auth.apiKey`. Read the password of the `admin` user with
> `kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo`.

Installs the Veyron API and console (HTTPS, `/console`, `/api/v1` and the `/api/v1/veyron` alias):

```bash
helm install veyron ./charts/veyron \
  -n veyron-system --create-namespace \
  --set image.repository=registry.example.com/veyron --set image.tag=0.8.1 \
  --set auth.apiKey='your-key-here' --set auth.adminPassword='your-console-password'
```

`make helm-veyron-validate` runs `helm template` on this chart (a local check; CI only templates the monitoring chart).

## Resource names

| Kind | Name |
|------|------|
| Namespace | `veyron-system` (release namespace) |
| Deployment / Service | `veyron-api` |
| ServiceAccount | `veyron` |
| ClusterRole | `veyron` |
| API key Secret | `veyron-api-key` (`api-key`, `admin-password`, `jwt-secret`, `jwt-issuer`) |
| Image store PVC | `veyron-api-image-store` (kept on uninstall) |

## Values

| Value | Default | Notes |
|---|---|---|
| `image.repository`, `image.tag`, `image.pullPolicy` | `ghcr.io/zyvorai/veyron`, `appVersion`, `IfNotPresent` | See the note above. `imagePullSecrets` only for a private mirror |
| `replicaCount` | `1` | Console tickets, rate limits and the login limiter live in each pod's memory; use session affinity before raising it |
| `service.type`, `service.port`, `service.nodePort` | `NodePort`, `5151`, `30151` | `VEYRON_API_NODE_PORT` follows `nodePort` |
| `service.annotations`, `service.externalTrafficPolicy`, `service.loadBalancerSourceRanges` | `{}`, `""`, `[]` | Cloud load balancer settings; the source ranges apply to `type: LoadBalancer` only ([docs/cloud-deployment.md](../../docs/cloud-deployment.md)) |
| `ingress.enabled`, `className`, `annotations`, `hosts`, `tls` | `false`, `""`, `{}`, `[]`, `[]` | Optional Ingress to the Service. The API serves HTTPS, so ingress-nginx needs `nginx.ingress.kubernetes.io/backend-protocol: "HTTPS"`. `hosts` is required when enabled |
| `api.clusterDns` | `""` | `VEYRON_CLUSTER_DNS`. Empty: the chart omits it and the API uses the pod's resolv.conf nameserver, falling back to the k3s `10.43.0.10` |
| `image.variant` | `""` | `cloud` selects `<tag>-cloud`: plain image plus `aws-iam-authenticator`, `gke-gcloud-auth-plugin` and `kubelogin` for exec-plugin kubeconfigs. A tag ending in `-cloud` works too. Images are multi-arch (amd64, arm64) |
| `kubeconfig.existingSecret`, `kubeconfig.key` | `""`, `config` | Secret with a kubeconfig for further clusters, mounted read-only at `/etc/veyron/kubeconfig`; `KUBECONFIG=/etc/veyron/kubeconfig/<key>`; `HOME=/tmp` (emptyDir) for plugin caches. See [docs/cloud-deployment.md](../../docs/cloud-deployment.md) |
| `extraCABundle.existingConfigMap` / `existingSecret`, `extraCABundle.key` | `""`, `""`, `ca.crt` | PEM bundle for a private CA (not both). An init container joins it with the system roots into `/etc/veyron/ca-bundle/ca-bundle.crt` and `SSL_CERT_FILE` points there |
| `api.host`, `api.port` | `0.0.0.0`, `5151` | Passed to `veyron api-serve` |
| `api.namespace` | `default` | Sets `VEYRON_NAMESPACE`: where the `veyron-users` Secret and the SOC and settings ConfigMaps live (not the release namespace) |
| `tls.enabled`, `tls.autoGenerate`, `tls.existingSecret` | `true`, `true`, `""` | The generated certificate is self-signed and created once in Secret `<release>-tls` (reused on `helm upgrade` through `lookup`, kept on uninstall; delete it to rotate). Set `existingSecret` (`tls.crt`, `tls.key`) for a real one. `tls.extraSANs` adds names or IPs (e.g. the node IP) |
| `auth.apiKey` | random | Primary key, role `admin` (`VEYRON_API_KEY`). Kept from an existing Secret on upgrade |
| `auth.adminUser`, `auth.adminPassword` | `admin`, random | Console bootstrap account. `auth.bootstrapAdminSync` (`"1"`) resets its password from the Secret on every start |
| `auth.labDefaultCredentials` | `false` | Labs only: a first install uses the well-known `Admin@321` for an empty `apiKey` / `adminPassword` |
| `auth.jwtSecret`, `auth.jwtIssuer` | random 64 characters, `veyron` | Session-token signing. The random secret is kept across upgrades |
| `auth.additionalKeys` | `""` | `VEYRON_API_KEYS`: `name:key:role,...` ([docs/api.md](../../docs/api.md#keys)) |
| `auth.secretName` | `veyron-api-key` | |
| `rateLimit.trustedProxies` | `""` | `VEYRON_TRUSTED_PROXIES`: IPs or CIDRs (list or comma-separated) of the ingress or proxy in front of the pod. Only from those peers is `X-Forwarded-For` read (right-most untrusted entry); empty keeps the peer IP |
| `rateLimit.perMinute` | `600` | `--rate-limit`, per client (peer IP + credential); `0` disables. One console session on its heaviest page makes about 70 requests a minute |
| `imageStore.persistence`, `size`, `storageClass`, `existingClaim` | `true`, `50Gi`, `""`, `""` | Kairon image uploads. Without persistence an `emptyDir` loses uploads on restart |
| `networkPolicy.enabled`, `networkPolicy.extraEgress` | `true`, `[]` | Ingress: the API port. Egress: DNS and the Kubernetes API (443, 6443) only, plus any `extraEgress` rules (standard `NetworkPolicyEgressRule` entries). See below |
| `podDisruptionBudget` | enabled, `maxUnavailable: 1` | |
| `rbac.create`, `rbac.clusterRoleName` | `true`, `veyron` | Keep in step with `deploy/k8s.yaml` |
| `kaironConsole.enabled` | `false` | Console, logs and snapshots in one switch: links Kairon's relay key and allows port 8090. Kairon needs `console.enabled=true`; firewall 8090 from outside the cluster |
| `integrations.*` | empty | Prometheus, OpenCost, Trivy, Loki, Jaeger/Tempo, Alertmanager, Argo CD, Netra, Paqtra URLs and credentials; `integrations.existingSecret` is loaded as `envFrom` |
| `oidc.*`, `oidc.existingSecret` | empty | Single sign-on ([docs/sso.md](../../docs/sso.md)). Setting `oidc.existingSecret` makes the chart ignore the other `oidc.*` values, so that Secret must hold every `VEYRON_OIDC_*` key. `oidc.redirectUris` (list) becomes `VEYRON_OIDC_REDIRECT_URIS`; the older single `oidc.redirectUri` still works and is used as a one-entry list when `redirectUris` is empty. There is no value for `VEYRON_OIDC_AUDIENCE` or `_USERINFO_URL`; put them in a Secret named in `integrations.existingSecret` |
| `kaironRelay.secretName`, `kaironRelay.clusters` | `""`, `{}` | Per-cluster relay overrides keyed by kubeconfig context name: `urlTemplate`, `tokenSecretKey`, `caSecretKey`, `tlsInsecure`. Token and CA are keys of the Secret `kaironRelay.secretName` (you create it) mounted as files. Unlisted clusters keep the single `VEYRON_KAIRON_NODE_URL` / token pair. See [cloud-deployment.md](../../docs/cloud-deployment.md#the-kairon-relay-across-subnets-vpcs-and-peering) |
| `ai.url`, `apiKey`, `model`, `mode`, `maxToolRounds`, `timeoutSecs`, `rateLimitPerMin` | `""`, `""`, `gpt-4o-mini`, `""`, `2`, `30`, `20` | `VEYRON_AI_*`. `maxToolRounds` and `timeoutSecs` replace the code defaults (8 and 6 rounds; 300 s for an in-cluster model) while non-zero; set them to `0` to leave the variables unset |
| `extraEnv`, `extraEnvFrom` | `[]` | Extra container environment (standard `EnvVar` entries, so `valueFrom` works) and `envFrom` sources (`secretRef` / `configMapRef`), for settings that have no value of their own |
| `topologySpreadConstraints`, `priorityClassName` | `[]`, `""` | Standard Kubernetes pod spec fields. A constraint without a `labelSelector` gets the pod's own selector labels filled in, so `maxSkew`, `topologyKey` and `whenUnsatisfiable` are enough. Only useful with `replicaCount` above 1. The PriorityClass must already exist |
| `podAnnotations`, `podLabels` | `{}`, `{}` | Extra annotations and labels on the API pod (sidecar injection opt-out, cost allocation, policy engines). The chart's `app.kubernetes.io/*` selector labels always win over a `podLabels` key of the same name |
| `resources`, `nodeSelector`, `tolerations`, `affinity`, `serviceAccount.*` | | Standard. `serviceAccount.annotations` carries IRSA / GKE / Azure Workload Identity annotations |

Cloud examples (unverified on a cloud; `helm lint` and `helm template` only): `examples/values-eks.yaml`, `values-gke.yaml`,
`values-aks.yaml`. The examples pin `0.8.1` with `image.variant: cloud` (the `0.8.1-cloud` image). The images are multi-arch, so the examples carry no `kubernetes.io/arch` selector.

## What the chart does not set up

- **The kairon-node relay.** `deploy/k8s.yaml` loads an optional `veyron-kairon` Secret; this chart does not. Put
  `VEYRON_KAIRON_NODE_URL` (for example `http://{node_ip}:8090`), `KAIRON_NODE_CONSOLE_TOKEN` and, for a self-signed
  relay, `VEYRON_KAIRON_NODE_TLS_INSECURE=1` in a Secret and name it in `integrations.existingSecret`. Without them
  consoles, guest exec, logs and VM-state snapshots do not work on Kairon.
- **Other settings with no value**: `VEYRON_PUBLIC_HOST`, `VEYRON_OIDC_AUDIENCE`, `VEYRON_IMAGE_STORE_MAX_BYTES`,
  `VEYRON_WS_METRICS_MAX`, `VEYRON_CORS_ORIGINS` and the SIEM variables ([docs/soc.md](../../docs/soc.md)) travel the same
  way (`integrations.existingSecret` or `oidc.existingSecret`), or set them one by one with `extraEnv`, for example
  `--set 'extraEnv[0].name=VEYRON_PUBLIC_HOST' --set 'extraEnv[0].value=veyron.example.com'`.
- **Egress for those calls.** With the default NetworkPolicy the pod cannot reach the relay (8090), Prometheus, an
  LLM endpoint or Netra. Allow them with `networkPolicy.extraEgress`, add a separate policy, or set
  `networkPolicy.enabled=false`. Example values file:

  ```yaml
  networkPolicy:
    extraEgress:
      - to:
          - namespaceSelector:
              matchLabels: {kubernetes.io/metadata.name: monitoring}
        ports:
          - {port: 9090, protocol: TCP}
  ```
- **The HTTP-to-HTTPS redirect listener** (port 5150 in `deploy/k8s.yaml`) is not exposed by the Service.

## Environment

The chart sets `VEYRON_API_KEY` from the `veyron-api-key` Secret (key `api-key`). Everything else listed above is
optional environment on the same container.

## Gateway API expose (opt-in)

Off by default; the Service-based SSH/RDP expose is unchanged. Enable with:

```yaml
gateway:
  enabled: true
  parentRef: {name: edge, namespace: gateway-system, sectionName: tcp}
  hostnameSuffix: vm.example.com   # advertised as <vm>.<ns>.vm.example.com; required for TLS routes
```

The console then offers **Via gateway** on the SSH/RDP rows. Veyron merge-patches `spec.access.gateway` on the
Machine (the Kairon controller owns the route and needs `machineGateway.enabled`) and reads
`status.access.gateway[]` and the `GatewayReady` condition. Requires the Gateway API experimental-channel CRDs and a
controller that Accepts the parent Gateway; otherwise the API answers 501/409 with the fix.
RBAC for `tcproutes`/`tlsroutes`/`httproutes` (and read on `gateways`) is rendered only when enabled.

VNC and the serial console never get a raw route: they stay behind Veyron's
authenticated API so every session needs a console ticket and lands in the audit log.

## Console through Setura (opt-in)

Off by default. `console.gateway.enabled=true` with `console.gateway.host` and `console.gateway.tlsSecretName` serves the
console and API (including console WebSockets) through Zyvor's Setura gateway, with a `BackendTLSPolicy` that verifies
Veyron's certificate. See [docs/setura.md](../../docs/setura.md).
