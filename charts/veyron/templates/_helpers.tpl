{{/*
Expand the name of the chart.
*/}}
{{- define "veyron.name" -}}
{{- default .Chart.Name .Values.nameOverride | trunc 63 | trimSuffix "-" }}
{{- end }}

{{/*
Create a default fully qualified app name.
*/}}
{{- define "veyron.fullname" -}}
{{- if .Values.fullnameOverride }}
{{- .Values.fullnameOverride | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- $name := default .Chart.Name .Values.nameOverride }}
{{- if contains $name .Release.Name }}
{{- .Release.Name | trunc 63 | trimSuffix "-" }}
{{- else }}
{{- printf "%s-%s" .Release.Name $name | trunc 63 | trimSuffix "-" }}
{{- end }}
{{- end }}
{{- end }}

{{/*
Common labels
*/}}
{{- define "veyron.labels" -}}
helm.sh/chart: {{ include "veyron.name" . }}-{{ .Chart.Version }}
{{ include "veyron.selectorLabels" . }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end }}

{{/*
Selector labels
*/}}
{{- define "veyron.selectorLabels" -}}
app.kubernetes.io/name: veyron
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/component: api
{{- end }}

{{/*
ClusterRole name (defaults to veyron; not the Deployment name veyron-api).
*/}}
{{- define "veyron.clusterRoleName" -}}
{{- default "veyron" .Values.rbac.clusterRoleName }}
{{- end }}

{{/*
Service account name
*/}}
{{- define "veyron.serviceAccountName" -}}
{{- if .Values.serviceAccount.name }}
{{- .Values.serviceAccount.name }}
{{- else }}
{{- include "veyron.fullname" . }}
{{- end }}
{{- end }}

{{/*
API key Secret name (veyron-api-key, not veyron-api-api-key).
*/}}
{{- define "veyron.apiKeySecretName" -}}
{{- default "veyron-api-key" .Values.auth.secretName }}
{{- end }}

{{/*
Image tag
*/}}
{{/* Image tag. image.variant "cloud" selects the <tag>-cloud image (kubeconfig exec plugins); a tag that already ends in -cloud is kept. */}}
{{- define "veyron.imageTag" -}}
{{- $tag := toString (default .Chart.AppVersion .Values.image.tag) -}}
{{- $variant := default "" .Values.image.variant -}}
{{- if not (has $variant (list "" "cloud")) -}}
{{- fail (printf "image.variant must be empty or \"cloud\", got %q" $variant) -}}
{{- end -}}
{{- if and (eq $variant "cloud") (not (hasSuffix "-cloud" $tag)) -}}
{{- printf "%s-cloud" $tag -}}
{{- else -}}
{{- $tag -}}
{{- end -}}
{{- end }}

{{/* Fixed mount points (documented in the chart README). */}}
{{- define "veyron.kubeconfigDir" -}}/etc/veyron/kubeconfig{{- end }}
{{- define "veyron.caBundleDir" -}}/etc/veyron/ca-bundle{{- end }}
{{- define "veyron.extraCADir" -}}/etc/veyron/extra-ca{{- end }}

{{/* True when an extra CA bundle is configured; fails when both a ConfigMap and a Secret are named. */}}
{{- define "veyron.extraCAEnabled" -}}
{{- $cm := default "" .Values.extraCABundle.existingConfigMap -}}
{{- $sec := default "" .Values.extraCABundle.existingSecret -}}
{{- if and $cm $sec -}}
{{- fail "extraCABundle: set existingConfigMap or existingSecret, not both" -}}
{{- end -}}
{{- if or $cm $sec -}}true{{- end -}}
{{- end }}

{{/* Name of the Secret holding tls.crt / tls.key: yours (tls.existingSecret) or the chart-managed one. */}}
{{- define "veyron.tlsSecretName" -}}
{{- if .Values.tls.existingSecret -}}
{{- .Values.tls.existingSecret -}}
{{- else -}}
{{- printf "%s-tls" (include "veyron.fullname" .) -}}
{{- end -}}
{{- end -}}
