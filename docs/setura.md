<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Serving Veyron through Setura

[Docs home](README.md) · [Install](install.md) · [First VM](getting-started.md) · [Operations](operations.md) · [Troubleshooting](troubleshooting.md) · [Reference](reference.md)

**Not tested live**: this was not part of the [live test](reference.md#what-has-been-tested).

[Setura](https://github.com/zyvorai/zyvor-setura-gateway) is Zyvor's own Gateway API gateway. Veyron can be served at a
hostname through it. This is **off by default**; the NodePort (`https://<server>:30151/console`) is unchanged and keeps
working when the gateway is on.

```
browser --HTTPS--> Setura (your certificate) --HTTPS, verified--> Veyron API (its own certificate)
```

This is only about reaching the console and API. Publishing a VM's SSH or RDP port through a gateway is a separate
feature (`gateway.*` in the [chart](../charts/veyron/README.md#gateway-api-expose-opt-in)).

## With the installer

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/veyron/main/scripts/install.sh \
  | sudo VEYRON_GATEWAY_HOST=veyron.example.com bash
```

It works on a new server and on one the installer already set up. Besides the normal install it:

1. Leaves an existing Setura alone (a GatewayClass with controller `zyvor.dev/setura-gateway`). If the cluster has none,
   it installs the Gateway API standard CRDs (only if there are none; v1.7.0) and Setura 0.10.0 in `setura-system`, as a
   NodePort Service on **30080** (HTTP) and **30443** (HTTPS). The `setura` program is downloaded from its GitHub release
   and checked against the release checksums.
2. Creates the ConfigMap `veyron-api-ca` from Veyron's certificate, so Setura can verify it.
3. Creates a `Gateway`, the console `HTTPRoute`, an HTTP-to-HTTPS redirect and a `BackendTLSPolicy`, and waits until
   Setura accepts them.

Point the DNS name at the server and open `https://veyron.example.com:30443/console`.

| Variable | Meaning |
|---|---|
| `VEYRON_GATEWAY_HOST` | DNS name (not an IP address). Turns the feature on. |
| `VEYRON_GATEWAY_TLS_SECRET` | `kubernetes.io/tls` Secret in `veyron-system` for browsers. Without it a self-signed one (`veyron-gateway-tls`) is made. |
| `VEYRON_GATEWAY_HTTP_PORT`, `VEYRON_GATEWAY_HTTPS_PORT` | Node ports when the installer installs Setura (30080, 30443). |
| `VEYRON_GATEWAY_PUBLIC_PORT` | HTTPS port browsers use, when the installer cannot tell (a load balancer or proxy in front). |
| `SETURA_VERSION`, `SETURA_IMAGE`, `GATEWAY_API_VERSION` | Override the pinned versions. |

Pass the same variables when you run the installer again or with `--check`. A run without them leaves the gateway
objects as they are but does not check or update them.

Your own certificate (create the Secret first; on a new server, run the installer once without it):

```bash
sudo k3s kubectl -n veyron-system create secret tls web --cert=fullchain.pem --key=privkey.pem
sudo env VEYRON_GATEWAY_HOST=veyron.example.com VEYRON_GATEWAY_TLS_SECRET=web bash scripts/install.sh
```

## With Helm

You need Setura already running (`setura gateway install --image ghcr.io/zyvorai/zyvor-setura-gateway:0.10.0 | kubectl apply -f -`,
see Setura's [install options](https://github.com/zyvorai/zyvor-setura-gateway/blob/main/docs/install-options.md)) and the
Gateway API CRDs including `BackendTLSPolicy`.

```bash
kubectl -n veyron-system create secret tls web --cert=fullchain.pem --key=privkey.pem
helm upgrade --install veyron-api charts/veyron -n veyron-system --reset-then-reuse-values \
  --set console.gateway.enabled=true \
  --set console.gateway.host=veyron.example.com \
  --set console.gateway.tlsSecretName=web
```

(Leave out `--reset-then-reuse-values`, which needs Helm 3.14 or newer, on a first install. Plain `--reuse-values` would
miss the new defaults.) All values are under `console.gateway` in
[values.yaml](../charts/veyron/values.yaml). Notes:

- The HTTPS listener is on port **443**, which Setura's Service exposes out of the box. For another
  `console.gateway.httpsPort`, add it to Setura (`setura gateway install --listener-port N` or `--expose-gateway-ports`).
- `publicHttpsPort` is the port browsers use, if it differs (a NodePort); only the redirect needs it.
- `createGateway=false` with `gatewayName` / `gatewayNamespace` / `sectionName` attaches to a Gateway you already run.
  That Gateway must allow routes from Veyron's namespace.
- Without `tlsSecretName` the chart refuses to render unless `allowPlaintext=true`.
- With `tls.existingSecret`, the chart reads that Secret (`ca.crt`, else `tls.crt`) to build the CA ConfigMap.
  `helm template` and Argo CD cannot: create the ConfigMap yourself (key `ca.crt`) and set
  `console.gateway.backendTLS.caConfigMapName`. The certificate must name `veyron-api.<namespace>.svc`
  (or set `console.gateway.backendTLS.hostname`).

## Consoles, sign-in and uploads

- VNC, serial and tunnel WebSockets need no extra setting: Setura passes `Upgrade` requests through. They still go through
  Veyron's authenticated API (console ticket and audit entry).
- The route sets **no timeouts**, and Setura has none by default. Do not add `timeouts.request` to it, or start Setura with
  `--stream-idle-timeout`, without expecting long consoles, event streams and large image uploads to be cut.
- Veyron does not check the `Origin` or `Host` header on sign-in or WebSockets, so a new hostname needs no setting. If you
  use [SSO](sso.md), register the new URL with your identity provider.

## What changes behind a gateway

- **Veyron sees Setura's address, not the browser's.** It does not trust `X-Forwarded-For` unless the gateway's address is
  listed in `VEYRON_TRUSTED_PROXIES` (and the gateway sets the header, which is not verified). Otherwise all users coming through the
  gateway share one sign-in attempt budget (30 per 5 minutes, and 10 per username): someone guessing `admin`'s
  password through the gateway can block `admin` sign-in there for a few minutes. The NodePort has its own budget.
  Audit and server logs show Setura's address; Setura's access log has the client's.
- Restarting or upgrading Setura closes open console sessions once its shutdown timeout passes.
- If Veyron's certificate is rotated, the CA ConfigMap must follow: re-run the installer with the gateway variables, or
  `helm upgrade`. Until then Setura answers `502`; it never skips verification.
- Setura 0.9.0 and 0.9.1 installed with **its Helm chart** lack the permission to read `BackendTLSPolicy`
  ([Setura changelog](https://github.com/zyvorai/zyvor-setura-gateway/blob/main/CHANGELOG.md)), so the route cannot work.
  Install Setura with `setura gateway install` instead, as the installer does.

## What this relies on in Setura (0.9.1)

| Feature | Setura source |
|---|---|
| `Gateway` HTTP/HTTPS listeners, `HTTPRoute`, `RequestRedirect` | `docs/builtin-gateway.md`, "Gateway API support" |
| `BackendTLSPolicy` with a CA from a ConfigMap; fails closed with 502 | `docs/gateway-api-1-5.md`, `internal/gateway/backendtls.go` |
| WebSocket and other `Upgrade` requests; `Host` is preserved | `docs/builtin-gateway.md`, "Honest limits"; `internal/gateway/filters.go` |
| No request or stream timeout unless configured | `docs/limits.md`, `internal/gateway/proxy.go` |
| `setura gateway install --service-type --node-port --external-traffic-policy` | `docs/install-options.md` |

No `setura.zyvor.dev/*` annotations are used.

## Check and remove

```bash
kubectl -n veyron-system get gateway,httproute,backendtlspolicy
kubectl -n veyron-system describe httproute veyron-api-console backendtlspolicy veyron-api
curl -vk --resolve veyron.example.com:30443:<server-ip> https://veyron.example.com:30443/api/v1/health
kubectl -n setura-system logs deploy/setura-gateway --tail=50
```

To turn it off: `helm upgrade ... --reset-then-reuse-values --set console.gateway.enabled=false`, or after the installer:

```bash
kubectl -n veyron-system delete gateway veyron-api
kubectl -n veyron-system delete httproute veyron-api-console veyron-api-console-redirect
kubectl -n veyron-system delete backendtlspolicy veyron-api
kubectl -n veyron-system delete configmap veyron-api-ca
```

Setura itself is left installed, because other applications may use it.
