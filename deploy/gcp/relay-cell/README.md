# Google Cloud에서 Ruca 릴레이 셀 운영하기

이 OpenTofu 구성은 운영자가 지정한 프로젝트·리전·존에 Rust 관리형 릴레이 셀 한 개를 배포합니다. Compute Engine VM이 고정 IPv4의 443 포트에서 TLS와 WebSocket을 직접 처리합니다. 배치, 호스트 소유권, 셀 간 이동은 기존 Ruca 디렉터가 관리합니다. 원본 Orca는 공개 릴레이와 비공개 운영 Terraform을 구분합니다. 이 구성은 Ruca의 Rust 이미지와 관리형 셀 계약에 맞춰 독립적으로 작성했습니다. [원본 공개 배포 범위](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/README.md#deployment-configuration) · [Ruca 셀과 디렉터 설정](../../../crates/ruca-relay-edge/README.md#multiple-relay-cells)

## 배포 입력

- 지원 리전은 `us-central1`, `asia-east2`입니다. 해당 리전의 존, 프로젝트 소유 VPC·서브넷, 허용할 IPv4 CIDR을 지정합니다. 방화벽은 셀 서비스 계정을 대상으로 443/TCP를 엽니다. 기존 VPC 방화벽 규칙도 함께 적용됩니다. VM에서 Debian 패키지 저장소, 해당 리전의 Artifact Registry, Google Secret Manager로 나갈 수 있어야 합니다.
- 프로젝트에서 Compute Engine, IAM, Secret Manager, Artifact Registry API를 활성화하고 Docker 저장소를 준비합니다. 배포 운영자에게 VM·디스크·고정 주소·VPC 방화벽·서비스 계정 생성, 서비스 계정 연결, 해당 저장소와 지정한 비밀의 IAM 멤버 관리 권한이 필요합니다. 게스트 서비스 계정은 해당 저장소의 reader와 지정한 비밀 각각의 accessor 권한을 받습니다. [VM 서비스 계정](https://docs.cloud.google.com/compute/docs/access/service-accounts) · [Secret Manager 버전 접근](https://docs.cloud.google.com/secret-manager/docs/access-secret-version)
- `packaging/build-cloud.sh`로 만든 `linux/amd64` 이미지를 운영자 저장소에 게시한 뒤 매니페스트 또는 멀티아키텍처 인덱스의 `sha256:…` 다이제스트를 준비합니다. 부트 이미지는 `debian-cloud` 프로젝트의 날짜가 고정된 Debian 12 amd64 이미지 이름을 지정합니다. [Ruca OCI 빌드](../../../crates/ruca-relay-edge/README.md#tests-and-container) · [Artifact Registry 인증](https://docs.cloud.google.com/artifact-registry/docs/docker/authentication)
- Secret Manager에 네 페이로드를 준비합니다. 호스트 발급자의 공개 ES256 JWKS, 셀마다 고유하고 디렉터와 공유하는 64자리 16진수 키, 셀 호스트 이름의 PEM 인증서 체인, 대응하는 PEM 개인 키입니다. 각 필드에는 `SECRET_NAME/versions/숫자`만 입력합니다. VM은 시작 시 자기 신원으로 해당 버전을 읽어 `/run`의 전용 파일로 제공하고, 레지스트리 로그인에는 임시 디렉터리를 씁니다. 배포 상태와 인스턴스 메타데이터에는 버전 참조와 비민감 설정이 들어갑니다.
- 디렉터가 `relay.example.org`이면 `west.relay.example.org` 같은 셀 호스트 이름을 선택합니다. 셀과 지역 프로브가 이 이름을 공유합니다. VM의 Debian CA 저장소가 신뢰하는 인증서 체인을 준비하고, 외부 DNS의 A 레코드를 배포 후 출력된 고정 주소로 연결합니다.

## 계획과 배포

OpenTofu 1.10 이상이 필요합니다. 버전 잠금 파일은 Google provider 8.12.0을 사용합니다. 예제 파일에 있는 주소·버전·다이제스트·네트워크는 테스트 값입니다. 운영 검토를 마친 입력과 상태를 접근이 제한된 운영 디렉터리에 보관합니다. 아래 경로는 저장소의 루트 기준입니다.

```sh
cd deploy/gcp/relay-cell
cp cell.tfvars.example terraform.tfvars
tofu init
tofu plan -out=cell.tfplan
tofu apply cell.tfplan
tofu output -json cell
```

`cell` 출력의 `cellId`, `cellUrl`, `region`, `probeOrigin`을 디렉터 셀 목록에 추가하고, `keyFile`에는 디렉터에 전달한 동일한 키 파일의 경로를 넣습니다. 디렉터를 다시 시작하기 전에 외부에서 셀 TLS와 두 건강 검사를 확인합니다. [디렉터 인벤토리와 드레인](../../../crates/ruca-relay-edge/README.md#multiple-relay-cells)

```sh
curl -fsS https://west.relay.example.org/health
curl -fsS https://west.relay.example.org/__health/object
```

## 상태와 복구

서비스는 UID 65532로 읽기 전용 컨테이너를 실행하며 별도 20 GiB 영구 디스크에 SQLite와 소유권 잠금을 저장합니다. 시작 시 장치 이름과 마운트를 확인합니다. 새 디스크에서는 전체가 비어 있음을 확인한 뒤 ext4를 만듭니다. 기존 ext4는 다시 마운트합니다. 읽을 수 없거나 다른 형식인 볼륨은 시작이 실패합니다. 게스트가 설치된 후 `systemctl status ruca-cell`과 `journalctl -u ruca-cell -u ruca-cell-health`에서 상태를 볼 수 있습니다. 매분 올바른 TLS 이름으로 liveness와 SQLite readiness를 모두 검사합니다. 프로세스 종료 시 systemd가 서비스를 다시 시작합니다. [GCE 영구 디스크 마운트](https://docs.cloud.google.com/compute/docs/disks/format-mount-disk-linux)

이미지 다이제스트, 인증서·키 버전 또는 게스트 구성 변경은 VM 재생성을 유도합니다. 디스크와 고정 주소는 같은 이름의 셀 업데이트 동안 유지됩니다. 재시작은 현재 WebSocket 연결을 닫습니다. 변경 전에 드레인과 복구 계획을 확인합니다. 시점 복구에는 별도 디스크 스냅샷과 실제 복원 검증이 필요합니다.

철거 시 먼저 디렉터에서 신규 배정을 차단하고 장치 이전 또는 서비스를 종료합니다. `tofu destroy`는 VM·IP·방화벽·전용 계정·IAM 바인딩을 제거합니다. 상태 디스크는 `ABANDON`으로 남고 저장 비용이 계속 발생합니다. 같은 프로젝트·존·셀을 다시 관리하려면 배포 전에 기존 디스크를 가져옵니다.

```sh
tofu import google_compute_disk.state projects/PROJECT_ID/zones/ZONE/disks/ruca-CELL_ID-state
tofu plan
```

이 배포 단위는 한 존의 셀입니다. 리전 장애 전환, DNS·인증서 발급, 디렉터 데이터베이스, Cloud Run 푸시 게이트웨이, GCS 임대와 GCE 펜싱·대상 교체 자동화는 별도로 운영합니다. [기존 셀 펜싱 절차](../../../crates/ruca-relay-edge/FENCE.md)

## 로컬 검증

아래 테스트는 공개 provider 플러그인의 스키마와 모의 provider를 사용합니다. 예제 VM, IAM 바인딩, 네트워크, 디스크 보존 정책과 금지된 입력을 검증합니다. `init`의 다운로드가 끝난 후에는 Google 자격 증명 없이 수행할 수 있습니다.

```sh
tofu init -backend=false
tofu fmt -recursive -check
tofu validate
tofu test
python3 -m unittest discover -s tests
```
