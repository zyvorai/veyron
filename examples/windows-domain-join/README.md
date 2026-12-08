# Windows domain join (Secret refs)

Example Secrets (`secrets.yaml`) that keep Windows setup passwords out of VM specs.

**Not a working domain join:** the `VeyronVM` CRD has `userDataSecretRef`, `windows.sysprepSecretRef` and
`windows.domainJoinSecretRef` fields, but nothing in this repository renders a domain join from these Secrets. On the
Kairon engine, `POST /api/v1/vms` takes `sysprep_secret`: a Secret with an `autounattend.xml` key, which you write
(including any `<Identification>` block). The `win-sysprep` Secret here has a `userdata` key, so it is not that.

## Apply

```bash
kubectl apply -f secrets.yaml
```

Replace the placeholder values first. CRD definitions: [operator/config/crd/bases](../../operator/config/crd/bases).

## Related

- Windows production runbook: [docs/windows.md](../../docs/windows.md)
- Built-in blueprints: `veyron blueprints --tag windows` (`windows-jumpbox`, `windows-ad`, `windows-ad-member`, `windows-rds`, `windows-iis`, `windows-sql`, `windows-dev`)
