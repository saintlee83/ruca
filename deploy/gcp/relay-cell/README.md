# Run a Ruca relay cell on Google Cloud

This OpenTofu configuration deploys one managed Rust relay cell to the operator-selected project, region, and zone. A Compute Engine VM terminates TLS and handles WebSocket traffic directly on port 443 of a static IPv4 address. The existing Ruca director manages placement, host ownership, and moves between cells. Upstream Orca separates its public relay from private Terraform for production. This configuration was written independently for Ruca’s Rust image and managed-cell contract. [Upstream public deployment scope](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/README.md#deployment-configuration) · [Ruca cell and director configuration](../../../crates/ruca-relay-edge/README.md#multiple-relay-cells)

## Deployment inputs

- The supported regions are `us-central1` and `asia-east2`. Choose a zone in that region, a project-owned VPC and subnet, and allowed IPv4 CIDRs. The firewall allows TCP 443 for the cell service account. Existing VPC firewall rules still apply. The VM needs outbound access to Debian package repositories, the regional Artifact Registry, and Google Secret Manager.
- Enable the Compute Engine, IAM, Secret Manager, and Artifact Registry APIs in the project and prepare a Docker repository. The deployment operator needs permission to create VMs, disks, static addresses, VPC firewall rules, and service accounts, attach the service account, and manage IAM membership for the repository and named secrets. Grant the guest service account reader access to the repository and accessor access to each secret. [VM service accounts](https://docs.cloud.google.com/compute/docs/access/service-accounts) · [Access a Secret Manager version](https://docs.cloud.google.com/secret-manager/docs/access-secret-version)
- Publish the `linux/amd64` image built with `packaging/build-cloud.sh` to the operator’s repository and record the `sha256:…` digest of the manifest or multi-architecture index. For the boot image, specify a dated Debian 12 amd64 image name from the `debian-cloud` project. [Ruca OCI build](../../../crates/ruca-relay-edge/README.md#tests-and-container) · [Artifact Registry authentication](https://docs.cloud.google.com/artifact-registry/docs/docker/authentication)
- Prepare four Secret Manager payloads. Store the host issuer’s public ES256 JWKS, a unique 64-digit hexadecimal key for each cell shared with the director, the PEM certificate chain for the cell hostname, and the matching PEM private key. Use only the `SECRET_NAME/versions/<number>` form in each field. At startup, the VM reads those versions using its own identity and writes them to dedicated files under `/run`. Registry authentication uses a temporary directory. Deployment state and instance metadata contain version references and non-sensitive settings.
- If the director uses `relay.example.org`, choose a cell hostname such as `west.relay.example.org`. The cell and its regional probe use the same name. Prepare a certificate chain trusted by the VM’s Debian CA store and point the external DNS A record to the static address printed after deployment.

## Plan and deploy

OpenTofu 1.10 or later is required. The lock file uses Google provider 8.12.0. The example addresses, versions, digests, and networks are test values. Store reviewed production inputs and state in a restricted operations directory. The paths below are relative to the repository root.

```sh
cd deploy/gcp/relay-cell
cp cell.tfvars.example terraform.tfvars
tofu init
tofu plan -out=cell.tfplan
tofu apply cell.tfplan
tofu output -json cell
```

Add `cellId`, `cellUrl`, `region`, and `probeOrigin` from the `cell` output to the director’s cell list. Set `keyFile` to the path of the same key supplied to the director. Verify cell TLS and both health checks from outside the VM before restarting the director. [Director inventory and draining](../../../crates/ruca-relay-edge/README.md#multiple-relay-cells)

```sh
curl -fsS https://west.relay.example.org/health
curl -fsS https://west.relay.example.org/__health/object
```

## State and recovery

The service runs a read-only container as UID 65532 and stores SQLite and the ownership lock on a separate 20 GiB persistent disk. Startup checks the device name and mount. On a new disk it verifies the entire disk is empty before creating ext4. It remounts an existing ext4 volume and fails startup if the volume is unreadable or has another format. On the installed guest, check `systemctl status ruca-cell` and `journalctl -u ruca-cell -u ruca-cell-health`. The health check runs once per minute using the expected TLS name and checks liveness and SQLite readiness. Systemd restarts the service if the process exits. [Mount a GCE persistent disk](https://docs.cloud.google.com/compute/docs/disks/format-mount-disk-linux)

Changing the image digest, certificate or key version, or guest configuration recreates the VM. The disk and static address are retained across updates to a cell with the same name. A restart closes active WebSocket connections. Review the drain and recovery plan before updating. Point-in-time recovery requires a separate disk snapshot and a verified restore.

To tear down a cell, first block new assignments in the director and move devices or stop the service. `tofu destroy` removes the VM, IP address, firewall, dedicated account, and IAM bindings. The state disk uses `ABANDON` and continues to accrue storage charges. To manage the same project, zone, and cell again, import the retained disk before deploying.

```sh
tofu import google_compute_disk.state projects/PROJECT_ID/zones/ZONE/disks/ruca-CELL_ID-state
tofu plan
```

This deployment provisions one cell in one zone. Regional failover, DNS and certificate issuance, the director database, a Cloud Run push gateway, GCS leases, and GCE fencing and replacement automation are operated separately. [Existing cell fencing procedure](../../../crates/ruca-relay-edge/FENCE.md)

## Local verification

The tests below use the public provider plugin schema and a mock provider. They verify the example VM, IAM bindings, network, disk-retention policy, and disallowed inputs. They can run without Google credentials once `init` has downloaded the provider.

```sh
tofu init -backend=false
tofu fmt -recursive -check
tofu validate
tofu test
python3 -m unittest discover -s tests
```
