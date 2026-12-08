# veyron-monitoring

**See also:** [Documentation index](../../docs/README.md) in the repo root for the full doc map.

Optional **Prometheus + Grafana + Alertmanager** stack for Veyron clusters, packaged as a thin Helm umbrella over [kube-prometheus-stack](https://github.com/prometheus-community/helm-charts/tree/main/charts/kube-prometheus-stack).

## What you get

- Prometheus Operator, Prometheus, Alertmanager, Grafana (upstream chart defaults tuned for broad `ServiceMonitor` / `PrometheusRule` discovery).
- **Veyron ServiceMonitors** targeting the API (`/api/v1/health` over HTTPS) and operator (`/metrics`) in `veyron-system` (configurable).
- **Veyron PrometheusRules** (cluster hints, for example node readiness).
- **Grafana dashboard** ConfigMap (`Veyron overview`) loaded by the Grafana sidecar.

## Ports

- **Grafana** is a `NodePort` Service: port 80, node port **30080** (`kps.grafana.service`). To reach it without the node port: `kubectl -n monitoring port-forward svc/veyron-monitoring-grafana 3000:80`.
- The operator `ServiceMonitor` scrapes the port **named** `metrics` on Services labelled `app.kubernetes.io/name: veyron-operator`.

## Install

From the repository root:

```bash
./scripts/install-veyron-monitoring.sh monitoring
```

The script generates a Grafana admin password and prints it once, unless `GRAFANA_ADMIN_PASSWORD` is set. It needs a default StorageClass.

Or manually:

```bash
cd charts/veyron-monitoring
helm dependency build .
helm install veyron-monitoring . -n monitoring --create-namespace \
  --set kps.grafana.adminPassword='replace-me'
```

Override the Veyron install namespace if your API runs elsewhere:

```bash
helm upgrade --install veyron-monitoring ./charts/veyron-monitoring -n monitoring \
  --set veyron.namespace=my-veyron-ns \
  --set kps.grafana.adminPassword='replace-me'
```

## Kairon metrics

The dashboard's eBPF drop panel uses `kairon_net_drops_total` from kairon-node; it stays empty until Prometheus scrapes kairon-node. Node readiness uses kube-state-metrics, which the bundled kube-prometheus-stack provides.

## CI / packaging

Helm dependency tarballs under `charts/` are gitignored; CI and fresh clones should run `helm dependency build charts/veyron-monitoring` (the lockfile `Chart.lock` pins the dependency version).

## Disable only the upstream stack

```bash
helm upgrade veyron-monitoring ./charts/veyron-monitoring -n monitoring --set kps.enabled=false
```
