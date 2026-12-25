# Uninstall Veyron

Remove Veyron installed by the script, Helm or as a local binary.

[Back to the README](../README.md)

Delete the VMs you created through Veyron first; they are Kairon `Machine`s and are not removed with Veyron. For an install made by `deploy-remote.sh`:

```bash
kubectl delete namespace veyron-system          # also deletes the image-store PVC and its uploads
kubectl delete clusterrole veyron veyron-operator
kubectl delete clusterrolebinding veyron veyron-operator
kubectl get crd -o name | grep '\.veyron\.io$' | xargs -r kubectl delete
```

The script also leaves the built images and a source copy in `~/.deployment/veyron` on the node, the credentials file `~/.config/veyron/hosts/<host>.env` on the machine that ran it, and, on Cilium clusters, the egress policies from `deploy/k8s/bootstrap/`. For a Helm install use `helm uninstall veyron -n veyron-system` (the image-store PVC is kept). For a local binary, stop it and delete the checkout. Kairon and FluxVM stay installed.
