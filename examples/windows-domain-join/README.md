# Windows domain join (Secret refs)

Example Secrets (`secrets.yaml`) that keep Windows setup passwords out of VM specs.

**Not a working domain join:** the `VeyronVM` CRD has `userDataSecretRef`, `windows.sysprepSecretRef` and
`windows.domainJoinSecretRef` fields, but nothing in this repository renders a domain join from these Secrets. On the
Kairon engine, `POST /api/v1/vms` refuses `sysprep_secret` and `sysprep_config_map` (`422 SYSPREP_UNSUPPORTED`): put
your `autounattend.xml`, including any `<Identification>` block, in the image or installation media. See
[Unattended setup and domain join](../../docs/windows.md#unattended-setup-and-domain-join).

## Apply

```bash
kubectl apply -f secrets.yaml
```

Replace the placeholder values first. CRD definitions: [operator/config/crd/bases](../../operator/config/crd/bases).

## Related

- Windows production runbook: [docs/windows.md](../../docs/windows.md)
- Built-in blueprints: `veyron blueprints --tag windows` (`windows-jumpbox`, `windows-ad`, `windows-ad-member`, `windows-rds`, `windows-iis`, `windows-sql`, `windows-dev`)
