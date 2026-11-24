# ruca의 남은 기능

**앱 없이 수행하는 사용자 작업 90종을 조사했습니다.** 이 가운데 0종은 전용 진입점을 찾지 못했고, 81종은 추가 구현이 필요하며, 9종은 아래에 정의한 범위로 사용할 수 있습니다. 0종은 근거가 더 필요합니다. 미제공과 일부 제공을 합치면 비앱 작업 81종에 확인된 잔여 기능이 있습니다. 공용 작업에는 CLI로 실행하는 브라우저 자동화, 원격 터미널의 모바일 스트림, 푸시 등 호스트와 클라이언트가 함께 필요한 기능을 담았습니다.

원본 Orca의 고정 커밋은 `5340578cddee`입니다. 원본 런타임의 73개 네임스페이스에 RPC 이름 1,159개가 있습니다. Rust 페어링 호스트의 분기에서 확인한 원본 이름은 82개, 동일 이름의 분기가 없는 것은 1,077개입니다. 예를 들어 원본 Git 변경 RPC를 받지 않는 호스트에서도 소유자는 로컬 Git CLI로 브랜치를 바꾸거나 병합할 수 있습니다. [고정 RPC 목록](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts) · [Rust 호스트](../crates/orca-host/README.md)

## 계산 기준

- 작업 표의 분모는 아래에 결과와 경계를 명시한 **130개 사용자 작업 묶음**입니다. 한 행은 사용자가 달성하려는 한 종류의 결과이며 여러 명령·RPC를 포함할 수 있습니다. 모든 원본 사용자 작업의 총수는 알려져 있지 않습니다.
- 표에 배정한 원본 RPC 이름은 1,159개입니다. RPC 하나는 한 행에만 배정합니다. 미확인 행과 미배정 이름을 합쳐 77개 이름의 기능 대응을 보류했습니다. 정확한 이름은 JSON의 `unassessed_method_names`에 있습니다. 전체 행 중 25개는 RPC 밖 원본 경로로 확인한 작업이며, 그중 7개가 클라우드 운영입니다.
- **비앱**은 GUI 없이 수행하는 프로젝트·호스트·서비스 작업입니다. **공용**은 CLI를 포함해 앱·장치·원격 호스트가 같은 상태 또는 표시 대상을 이용하는 작업입니다. **앱**은 창·화면 자체가 결과인 작업입니다. 판단할 근거가 부족한 이름은 별도로 보류합니다.
- **제공**은 해당 행에서 정의한 결과를 수행할 수 있다는 뜻입니다. **일부**는 지원되는 부분과 남은 부분을 함께 적습니다. **미제공**은 Rust 포크의 공개 진입점에서 그 작업을 찾지 못했다는 뜻입니다. **미확인**은 의미·옵션·호스트별 동등성을 확정할 근거가 부족한 경우입니다.
- 외부 프로그램을 임의로 실행할 수 있는 셸, 공급자의 자체 CLI나 OAuth, 선언된 이벤트 이름만으로 포크가 그 서비스를 구현했다고 세지 않습니다. 연결된 테스트는 해당 경로의 근거입니다. 이 생성기는 제품 통합 테스트를 재실행하지 않습니다.

## 실행 범위별 작업 수

| 범위 | 제공 | 일부 | 미제공 | 미확인 | 작업 수 |
| --- | --- | --- | --- | --- | --- |
| 비앱 | 9 | 81 | 0 | 0 | 90 |
| 공용 | 0 | 7 | 8 | 6 | 21 |
| 앱 | 4 | 8 | 6 | 1 | 19 |
| 미판정 | 0 | 0 | 0 | 0 | 0 |
| 합계 | 13 | 96 | 14 | 7 | 130 |

### 비앱 작업의 영역별 잔여 수

| 영역 | 조사한 비앱 작업 | 미제공 | 일부 | 미확인 |
| --- | --- | --- | --- | --- |
| 프로젝트·워크트리·파일 | 15 | 0 | 14 | 0 |
| Git과 호스팅 서비스 | 25 | 0 | 21 | 0 |
| 에이전트·터미널·봇 | 27 | 0 | 27 | 0 |
| 호스트·개발 도구·배포 | 16 | 0 | 16 | 0 |
| RPC 바깥의 클라우드 운영 | 7 | 0 | 3 | 0 |

## 기능별 판정과 근거

원본 링크는 각 행의 대표 RPC 선언이나 RPC 밖 구현을 가리킵니다. JSON에는 같은 행에 포함된 전체 이름과 Rust 근거 경로가 들어 있습니다.

### 프로젝트·워크트리·파일

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| 등록한 저장소·워크트리 목록과 경로 조회 | 비앱 | 일부 | 로컬 카탈로그와 권한에 따른 페어링 조회가 있다. 호스트 설정 목록은 등록한 로컬 항목으로 제한한다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2013) · `crates/orca-cli/tests/workflow.rs` · `crates/orca-host/tests/paired.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 로컬 Git 프로젝트 등록·해제 | 비앱 | 제공 | 기존 체크아웃의 기본 경로를 등록·해제하며 연결 워크트리를 같은 프로젝트로 묶는다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2032) · `crates/orca-cli/tests/workflow.rs` · `crates/orca-workspace/tests/local.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 일반 폴더 작업공간 관리 | 비앱 | 일부 | 일반 폴더의 보관·복원, 별명·메모·상태·고정과 선택을 저장한다. 소유자 CLI와 폴더를 명시적으로 공유한 런타임은 보관한 행을 포함한 목록과 정확한 등록 경로의 존재·이동 상태를 읽는다. 쓰기 권한을 따로 부여하면 이름·메모·상태·보관·고정·읽지 않음·정렬·최근 활동을 한 번에 수정한다. 원격 생성·삭제와 폴더 이동, 첨부·리뷰 항목 편집이 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1592) · `crates/orca-cli/tests/projects.rs` · `crates/orca-host/tests/paired/folder_workspaces.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 연결 워크트리 생성·보관·복원 | 비앱 | 일부 | 로컬 CLI로 가능하다. 원본의 전체 생성 옵션과 페어링을 통한 변경이 남아 있다. | [원본 RPC 3](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2228) · `crates/orca-cli/tests/workflow.rs` · `crates/orca-workspace/tests/local.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 저장소 복제·초기화·원격 추가와 호스트 설정 | 비앱 | 일부 | 로컬 저장소와 일반 폴더 생성, 대상 검사, HTTPS·SSH·로컬 Git 복제와 등록을 제공한다. 관리 호스트 설치·연결은 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2024) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 저장소의 sparse 프리셋·기준 ref·훅·이슈 명령 구성 | 비앱 | 일부 | 기준 ref·sparse 프리셋을 저장하고 워크트리에 적용한다. 선택한 체크아웃의 YAML 훅을 읽고 이슈 명령의 프로필·레거시·공유 소스를 구분해 편집·조회한다. 로컬 CLI는 9종의 도구·패키지 설정에서 setup·archive 후보와 지원하지 않는 필드를 추출한다. 원격 가져오기와 승인한 스크립트의 전체 실행 정책이 남아 있다. | [원본 RPC 11](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2034) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · `crates/orca-cli/tests/setup_imports.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 프로젝트 그룹과 하위 저장소 일괄 관리 | 비앱 | 일부 | 로컬 그룹 생성·중첩·이동·삭제, 일괄 수정, ignore 규칙을 적용하는 하위 저장소 스캔·선택 가져오기가 있다. 그룹에 등록한 상위 경로의 setup·archive·이슈 명령을 실행하지 않고 읽는다. 저장한 SSH 환경에 ruca가 설치돼 있으면 동일한 ignore 규칙과 상한으로 원격 하위 저장소를 찾는다. 원격 항목 일괄 등록과 그룹별 훅 실행 정책·신뢰 설정이 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2015) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 워크트리 계보·준비·종료 관리 | 비앱 | 일부 | 페어링한 런타임과 휴대폰에서 저장된 이름·고정·읽음 상태 및 활성 부모·자식 관계를 조회한다. 로컬에서는 순환을 거부하고 제거 미리보기와 HEAD 검사를 거쳐 깨끗한 연결 워크트리를 제거하고 브랜치를 보존한다. 준비된 루트 인수와 종료 훅은 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2227) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 리뷰·이슈 URL을 작업공간에 연결하고 역조회 | 비앱 | 일부 | 수동으로 연결한 리뷰·이슈 URL을 정규화하고 프로젝트·워크트리별로 검색한다. 별도 권한의 페어링 조회를 제공한다. 에이전트가 발견한 참조와 선택 상태는 남아 있다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2030) · `crates/orca-cli/tests/projects.rs` · `crates/orca-workspace/src/references.rs` · [orca-host](../crates/orca-host/README.md) |
| 작업공간 포트 검색·HTTP 확인·프로세스 종료 | 비앱 | 일부 | Unix에서 작업공간의 사용자 소유 TCP 리스너를 찾아 루프백 HTTP 상태를 확인한다. macOS·Linux는 프로세스 식별자를 고정하고 작업공간·포트를 재검사한 뒤 SIGTERM을 보낸다. Windows와 원격 포트 관리는 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2221) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 공유 파일과 폴더 탐색·읽기 | 비앱 | 일부 | 허용한 루트의 목록, 메타데이터, 크기 제한이 있는 UTF-8 미리보기를 지원한다. | [원본 RPC 3](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1564) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 새 파일·디렉터리 생성과 조건부 텍스트 저장 | 비앱 | 일부 | 별도 권한, 충돌 없는 생성, 서명 선행조건을 지원한다. 기존 파일의 대용량·바이너리 편집은 별도 작업이다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1553) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 공유 파일 복사·이름 변경·삭제와 내용 검색·감시 | 비앱 | 일부 | 허가된 루트에서 문자열·경로를 검색한다. 별도 쓰기 권한으로 같은 루트의 일반 파일을 서명 확인 후 복사·이름 변경하며 기존 목적지를 보존한다. 소유자가 선택한 디렉터리에서 페어링·SSH 구독으로 파일 생성·수정·삭제를 통지하고 같은 연결에서 구독을 해제한다. 숨김 경로와 중첩 워크트리는 제외하며 샘플 사이의 짧은 변경은 놓칠 수 있다. 재귀 복사·이동과 원격 파일 삭제가 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1552) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired/file_transfer.rs` · `crates/orca-host/tests/paired/file_watch.rs` |
| 파일 업로드·청크 저장·바이너리 전송 | 비앱 | 일부 | 별도 권한으로 바이너리를 청크 단위로 읽고 최대 50 MiB의 새 파일을 업로드한다. 같은 연결에서 순서·길이·SHA-256을 확인해 완료하거나 취소하며 기존 파일은 보존한다. 업로드 재개와 기존 파일 교체는 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1551) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 터미널 산출물·채팅 이미지·문서 미리보기 전송 | 공용 | 미제공 | 일반 파일 읽기와 별개인 산출물 경로·권한·미리보기 계약이 없다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1565) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 프로젝트·워크트리 정렬·표시·활성 상태 설정 | 공용 | 일부 | 로컬 프로젝트 정렬, 워크트리별 순서·이름·메모·고정·읽음·상태 저장과 활성 작업공간 선택을 지원한다. 원본 전체 표시 속성과 원격 동기화가 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2014) · `crates/orca-cli/tests/projects.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 워크트리 생성 전 준비와 백그라운드 활동 점검 | 비앱 | 일부 | 새 워크트리의 기준 ref·커밋을 확인하고 지정한 원격 브랜치 하나를 가져온다. Unix에서는 이 체크아웃에서 실행 중인 소유자 프로세스를 조회한다. 원본의 수면·봇 홈 반납·누락 터미널 정리는 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2230) · `crates/orca-cli/tests/workflow.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 서버 경로·문서 목록·텍스트 포맷과 열기·미리보기 | 공용 | 일부 | 허가된 워크트리의 경로 존재 확인, 재귀 파일·Markdown 문서 목록과 텍스트 미리보기를 지원한다. 서버 전체 탐색·서식 변환·UI 열기가 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1550) · [orca-host](../crates/orca-host/README.md) · `crates/orca-desktop/src/main.rs` |

### Git과 호스팅 서비스

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| Git 상태·ref·blame·이력·커밋과 작업 파일 비교 | 비앱 | 일부 | 페어링 조회는 SHA-1·SHA-256 저장소의 Git 객체 형식에 맞춰 상태·이력·파일·blame을 읽고 전체 객체 ID를 검사한다. 지정한 기준 브랜치에 없는 커밋을 페이지로 읽고 앞섬·뒤처짐, 미푸시 커밋과 제한 내 파일·줄 변경량을 표시한다. 자체 객체 저장소와 응답 크기 제한을 적용한다. 작업 파일에는 별도 파일 권한이 필요하다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1600) · `crates/orca-host/tests/git.rs` · [orca-host](../crates/orca-host/README.md) |
| 선택한 파일 스테이징·해제와 인덱스 커밋 | 비앱 | 제공 | 등록된 로컬 체크아웃에서 Git 훅과 파일별 경계를 유지한다. 별도 쓰기 권한을 가진 페어링 클라이언트도 선택한 일반 파일을 개별·일괄 스테이징 또는 해제할 수 있다. 커밋은 소유자 CLI에서 생성한다. | [원본 RPC 3](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1611) · `crates/orca-cli/src/git.rs` · `crates/orca-cli/tests/workflow.rs` · `crates/orca-host/tests/git/index_edit.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 브랜치·병합·리베이스·체리픽·되돌리기와 충돌 복구 | 비앱 | 일부 | 로컬 CLI는 고정 커밋과 충돌 후 계속·중단을 지원한다. 선택한 파일 한 개를 해결됨으로 표시하거나 파일 유지·삭제를 선택할 수 있고 다른 스테이징 항목을 보존한다. 원격 변경 RPC와 그래픽 충돌 편집기가 남아 있다. | [원본 RPC 13](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1597) · `crates/orca-cli/src/git.rs` · `crates/orca-cli/tests/workflow.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Git 원격 동기화와 포크 동기화 | 비앱 | 제공 | 등록된 Git에서 fetch·pull·push와 GitHub 포크 기본 브랜치 동기화를 제공한다. 포크는 지정한 upstream을 검사하고 fast-forward 가능한 경우 갱신한다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1621) · `crates/orca-cli/tests/git_remote.rs` · `crates/orca-cli/src/git.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| AI 커밋 메시지와 PR 필드 생성 | 비앱 | 일부 | 로컬 Ollama 모델을 찾아 스테이징한 diff의 커밋 메시지 또는 기준 ref와 HEAD 차이의 PR 제목·본문을 생성한다. 호스팅 공급자별 선택, 스트리밍·전용 취소 API가 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1606) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 변경 폐기와 위험 파일·서브모듈 점검 | 비앱 | 일부 | 로컬에서 경로별·일괄 폐기, 위험 파일 목록과 직접 서브모듈 상태를 확인한다. 원본 상세 위험 분류와 원격 변경은 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1599) · `crates/orca-cli/tests/git_remote.rs` · `crates/orca-cli/src/git.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub 이슈와 PR의 기본 조회·생성·수정·댓글·리뷰·병합 | 비앱 | 일부 | 로컬 API 명령을 제공한다. 모든 원본 필드·원격 호출 경로의 동등성은 확인되지 않았다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1644) · `crates/orca-cli/src/pull.rs` · `crates/orca-cli/src/issue.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub PR 체크·커밋 상태 확인 | 비앱 | 일부 | PR head를 고정해 체크·승인 대기·상태를 집계한다. 개별 작업 전문과 모든 원본 세부 응답은 제공 범위 밖이다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1658) · `crates/orca-cli/src/pull.rs` · `crates/orca-workspace/src/github/checks/tests.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub 리뷰어·자동 병합·체크 재실행·리뷰 상태 관리 | 비앱 | 일부 | 리뷰어 변경, 자동 병합, 검사의 재실행, 초안 상태·파일 읽음·스레드 해결·반응을 제공한다. 스택·병합 대기열과 일부 검사 상태가 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1655) · `crates/orca-cli/src/pull.rs` · `crates/orca-workspace/src/github/checks/tests.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub Projects 뷰·아이템·필드와 조직 단위 접근 | 비앱 | 일부 | 사용자·조직별 프로젝트·뷰·필드·아이템을 조회하고, 소속과 쓰기 권한을 확인해 여섯 필드 형식의 값을 수정·해제한다. GitHub Enterprise와 원본의 저장소별 이슈 유형 편집은 미검증이다. | [원본 RPC 16](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1663) · `crates/orca-cli/src/pull.rs` · `crates/orca-workspace/src/github/projects.rs` · `crates/orca-workspace/src/github/projects/edit.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 호스팅된 리뷰와 스택 리뷰 생성 | 비앱 | 일부 | 스택의 브랜치 쌍·커밋·게시 상태를 미리 확인하고 같은 원격의 두 브랜치로 GitHub PR·GitLab MR을 생성한다. 전체 스택의 일괄 생성·폴백과 교차 포크 액션이 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1771) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/pull.rs` · `crates/orca-cli/src/gitlab.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitLab 이슈·MR 조회와 논의·병합 및 파이프라인 결과 | 비앱 | 일부 | 로컬 CLI는 IID·고정 SHA 검증과 작업·트리거 상태 요약을 제공한다. 원본 작업 항목의 전체 형태는 미확인이다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1698) · `crates/orca-cli/src/gitlab.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitLab 작업 로그와 재시도, MR 리뷰어 갱신·할 일 조회 | 비앱 | 제공 | 선택한 프로젝트에서 작업 목록·로그·재시도와 MR 리뷰어 교체, 계정의 할 일 목록을 지원한다. 로그는 UTF-8 최대 8 MiB이다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1703) · `crates/orca-cli/src/gitlab.rs` · `crates/orca-workspace/src/gitlab/manage.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub·GitLab·Linear·Jira의 저장소별 계정 선택 | 비앱 | 일부 | 등록된 Git 프로젝트·연결 체크아웃이 환경 변수 참조를 선택한다. GitLab 계정은 HTTPS 호스트와 포트에 고정되며 같은 인스턴스에서 명시한 프로젝트 경로·ID도 대조한다. 원본 gh 사용자 또는 OAuth 계정 인벤토리 연동은 별도다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1651) · `crates/orca-cli/tests/accounts.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Linear 이슈·팀·프로젝트 조회, 상태·댓글 변경 | 비앱 | 일부 | CLI는 페이징·팀 상태·댓글 조회/작성을 지원한다. 원본 에이전트별 문맥·모든 필드 호환은 미검증이다. | [원본 RPC 20](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1810) · `crates/orca-cli/src/linear.rs` · `crates/orca-cli/tests/accounts.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Linear 이슈·프로젝트 생성, 관계·링크·사용자 정의 뷰 관리 | 비앱 | 일부 | 이슈·프로젝트 생성, 이슈 필드·관계·링크·댓글 변경과 저장된 뷰의 페이지 조회가 있다. 한 번에 한 계정을 사용하며 일부 속성과 뷰 편집이 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1818) · `crates/orca-cli/src/linear.rs` · `crates/orca-cli/tests/accounts.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Jira 이슈·필드·전환·담당자·우선순위·댓글 관리 | 비앱 | 일부 | 테넌트를 검증한 환경 기반 CLI를 제공한다. 지원하는 업데이트 필드와 조회 형태에 제한이 있다. | [원본 RPC 13](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1775) · `crates/orca-cli/src/jira.rs` · `crates/orca-cli/tests/accounts.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Jira 첨부 이미지·스트리밍·즐겨찾기·AI 요약 | 비앱 | 일부 | 즐겨찾기 필터 및 이슈에 속한 첨부 목록을 조회하고, 크기와 이미지 형식을 확인해 이미지를 내려받는다. 로컬 CLI는 이슈와 선택한 댓글 페이지를 JSON 줄 단위로 출력하며 유니코드를 분리하지 않는다. 페어링에서는 승인된 사이트·이슈의 REST JSON을 같은 청크로 받고 연결을 끊으면 Jira 요청도 종료한다. 원본 앱 전용 모델·첨부 참조 변환과 AI 요약은 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1776) · `crates/orca-cli/src/jira.rs` · `crates/orca-cli/tests/accounts.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 외부 서비스 인증 진단·대상 선택과 OAuth 연동 | 비앱 | 일부 | 선택된 네 서비스 계정으로 연결을 실제 요청해 확인할 수 있다. 대화형 OAuth 교환·갱신이 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1702) · `crates/orca-cli/tests/accounts.rs` · `crates/orca-cli/src/jira.rs` · `crates/orca-cli/src/linear.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Git 일괄 스테이징과 작업 중 상태 조회 | 비앱 | 일부 | 지정 경로들을 함께 스테이징·해제하고 로컬·페어링·SSH에서 워크트리별 Git 변경 진행 여부와 실제 병합·리베이스·체리픽·되돌리기 충돌을 조회한다. 로컬에서는 파일 목록 없이 추적 파일 또는 전체 변경을 Git 인덱스에 적용한다. 원격에서는 소유자가 허용한 일반 파일 128개까지 지정할 수 있다. 원격 전체 변경 스테이징과 원본 공유 링크 제외 설정은 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1604) · `crates/orca-cli/src/git.rs` · `crates/orca-cli/tests/git_remote.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 커밋·파일의 호스팅 서비스 URL 만들기 | 비앱 | 제공 | 원본이 지원하는 공개 GitHub·GitLab·Bitbucket에서 고정 커밋과 파일·줄 범위 링크를 만든다. HTTPS·SSH 별칭·SCP·단축 이름·Git 주소의 15개 입력에서 커밋·파일 결과 30개가 기준 구현과 일치했다. 체크아웃을 벗어난 경로는 거부한다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1632) · `crates/orca-cli/tests/git_remote.rs` · `crates/orca-cli/src/git.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitHub 보조 조회와 첨부 업로드 | 비앱 | 일부 | 담당자·라벨·할당량, 브랜치별 PR과 원격 파일을 조회한다. 선택한 GitHub.com 저장소에 최대 10 MiB의 이미지 파일을 올리는 소유자 CLI가 있다. 실제 계정 업로드와 기업 전용 도메인·모바일 청크 연동은 미검증이다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1650) · `crates/orca-cli/src/pull.rs` · `crates/orca-workspace/src/github/attachments.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 호스팅 서비스 통합 작업 항목 목록과 리포지터리 식별 | 비앱 | 일부 | 선택한 GitHub 저장소·GitLab 프로젝트의 이슈와 리뷰를 함께 검색·집계하고 유형별로 조회한다. 서비스 간 집계, 전체 원본 쿼리 문법과 자동 upstream 대체가 남아 있다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1647) · `crates/orca-cli/src/pull.rs` · `crates/orca-cli/src/gitlab.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| GitLab 이슈·MR 필드 수정과 담당자·라벨·할당량 조회 | 비앱 | 일부 | 이슈·MR 제목·본문·상태·라벨·담당자와 멤버·할당량을 처리한다. 숫자 ID 집합을 지정하거나 사용자명으로 담당자를 추가·제거하며, MR 초안과 리뷰 준비 상태를 바꾼다. 서비스 응답은 로컬 HTTP 시험으로 검증했고 실제 계정에서의 변경은 미검증이다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1704) · `crates/orca-cli/src/gitlab.rs` · `crates/orca-workspace/src/gitlab/manage.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| Jira 사용자·상태·요약 조회와 Linear 이슈 문맥·속성 | 비앱 | 일부 | Jira 사용자 검색·보드 상태 순서·이슈 요약, Linear 프로젝트와 이슈 조회·속성 변경을 지원한다. 전체 에이전트 문맥은 남아 있다. | [원본 RPC 14](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1784) · `crates/orca-cli/src/jira.rs` · `crates/orca-cli/src/linear.rs` · [사용 가이드](../crates/orca-cli/README.md) |

### 에이전트·터미널·봇

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| 설치된 에이전트 찾기·실행과 로컬 세션 상태 조회 | 비앱 | 일부 | 로컬 바이너리를 탐색·실행하고 PTY 기록을 읽는다. 원본 원격 탐색·리플레이 전체는 미검증이다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1136) · [orca-terminal](../crates/orca-terminal/README.md) · `crates/orca-sessions/tests/session.rs` |
| 에이전트 CLI 버전 확인·업데이트와 팀 tmux 준비 | 비앱 | 일부 | 지정한 설치 에이전트에서 제한 시간과 출력 한도를 적용해 버전을 읽는다. 공급자별 업데이트 설치와 팀 tmux 준비가 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1143) · [orca-terminal](../crates/orca-terminal/README.md) · `crates/orca-cli/src/main.rs` |
| 관리형 에이전트 개인 계정 가져오기·로그인·전환 | 비앱 | 일부 | 로컬 Codex·Claude 전용 홈을 등록하고 대화 생성 시 선택해 재시작 뒤에도 같은 계정으로 이어간다. 계정 해제는 추가 실행을 막는다. OAuth 로그인·자동 갱신·사용량 조회가 남아 있다. | [원본 RPC 47](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1089) · `crates/orca-sessions/tests/accounts.rs` · [orca-terminal](../crates/orca-terminal/README.md) |
| PTY 생성·종료·재접속, 출력 확인과 입력 | 비앱 | 일부 | 로컬 PTY를 시작·종료하고 기존 PTY에 원격 입력과 조회를 할 수 있다. 별도 권한을 받은 런타임은 고른 PTY와 살아 있는 세션 목록을 대조해 종료하며 기록을 보존한다. 원격에서도 호스트가 미리 지정한 실행 파일·인수·워크트리로 PTY를 만들고 같은 요청 UUID로 재접속해 같은 세션을 찾는다. 원격 셸·에이전트 선택과 종료한 패인의 수면·복원은 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2062) · `crates/orca-sessions/tests/session.rs` · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired/approved_terminal.rs` |
| 기존 PTY 화면 크기 조정과 실시간 출력 구독 | 비앱 | 일부 | 데스크톱 자격의 JSON 초기 화면·출력·종료 이벤트, 크기 변경을 지원한다. 원본 공유 뷰포트·리스는 별도다. | [원본 RPC 3](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2163) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 호스트에서 여러 터미널의 바이너리 출력·흐름 제어와 뷰포트 소유권 | 공용 | 미제공 | JSON 구독 및 명시적 입력까지 제공한다. 모바일 바이너리 다중화와 창별 전송 확인이 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2138) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired.rs` |
| 터미널 데몬 수용량·유실된 프로세스 인수·복구 | 비앱 | 일부 | 프로필별 PTY 한도를 저장하며 CLI·데스크톱·봇의 동시 시작에 적용한다. 시작·실행·유실 상태를 확인한다. 다른 데몬의 프로세스 인수·복구는 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2139) · `crates/orca-sessions/src/capacity.rs` · `crates/orca-sessions/tests/session.rs` · [사용 가이드](../crates/orca-sessions/README.md) |
| 구조화된 대화 생성·전송·중단·기록 확인과 공급자 세션 재개 | 비앱 | 일부 | Codex·Claude·Gemini·OpenCode 텍스트 턴을 다룬다. 각 공급자의 전체 이벤트·도구 상태를 복원하지 않는다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1151) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/import.rs` |
| 에이전트 승인·질문 응답과 대기 메시지 편집 | 비앱 | 일부 | 대기 프롬프트를 저장·수정·제거하고 검토한 개정만 전송한다. 재시도는 기존 턴을 반환한다. 공급자가 실행 도중 요청하는 도구 승인·질문 응답은 남아 있다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1150) · `crates/orca-sessions/tests/attachments.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 에이전트 첨부 파일 청크 업로드와 읽기 | 비앱 | 일부 | 채팅별 청크 업로드·재시도·해시 검증·확정·취소, 바이트·텍스트 읽기와 선택한 텍스트 첨부를 실제 프롬프트에 추가한다. 이미지 입력 어댑터와 페어링 업로드는 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1202) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/attachments.rs` |
| 기존 대화 가져오기·출처와 분기 계보 확인 | 비앱 | 일부 | Orca 저널과 지원 공급자 기록을 읽는다. 가져온 기록은 조회 전용이며 원본 도구·첨부와 모든 공급자 기록 형식은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/native-chat/agent-session-journal/database/journal-database-schema.ts) · [원본 소스 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/opencode/transcripts/opencode-session-history.ts) · `crates/orca-sessions/tests/import.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 호스트 전체 대화 전문 검색과 세션 인계 준비 | 비앱 | 일부 | SQLite 전문 검색으로 저장된 채팅을 찾고 특정 시점의 세션 인계본을 내보낸다. 모든 공급자 실행 상태의 이전은 미검증이다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1210) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/src/chat/vault.rs` |
| 활성 봇 등록과 저장 작업 실행·상태 조회 | 비앱 | 일부 | 로컬 봇 등록과 명명된 작업을 제공한다. 원본 봇 설정 전체·원격 관리 형태는 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1236) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/events.rs` |
| 달력·이벤트 자동화와 중복 방지 | 비앱 | 일부 | 시간대와 지원하는 RRULE, 명시적 이벤트, 서명된 GitHub·Slack·Linear를 지원한다. 수신 가능한 이벤트 소스와 예약 규칙에 범위가 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1226) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/events.rs` · `crates/orca-sessions/tests/slack_linear_webhooks.rs` |
| 허가된 봇 사이의 작업 인계와 결과 추적 | 비앱 | 일부 | 같은 호스트의 허가된 대상에 저장 작업 하나를 전달한다. 다단계 위임과 자유 형식 에이전트 간 요청은 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1909) · `crates/orca-sessions/tests/delegation.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 분산 오케스트레이션 연합·피어 메시지와 원격 런 제어 | 비앱 | 일부 | 허가한 발신 호스트·수신 봇 사이에서 사용자가 메시지를 보내고 받은 순번까지 확인한다. 재전송·재시작·철회 때에도 발신자와 대화별 기록을 격리한다. 원격 런 임대·중단·첨부와 원본 피어와의 통신 호환성은 남아 있다. | [원본 RPC 16](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1911) · `crates/orca-host/src/peer_mail.rs` · `crates/orca-sessions/tests/delegation.rs` · [사용 가이드](../crates/orca-host/README.md) |
| 오케스트레이션 승인 게이트·질의·응답 | 비앱 | 일부 | 저장된 로컬 태스크에 소유자 승인을 요청하고 승인·거절과 실행 결과를 기록한다. 원격 피어 게이트와 실행 중 공급자 도구 승인이 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1904) · `crates/orca-sessions/tests/delegation.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 봇 그룹·토론 스레드와 작업 항목 보드 관리 | 비앱 | 일부 | 로컬 그룹·멤버·토론 스레드와 답장, 태스크 보드의 상태·링크·스누즈를 관리한다. 호스트 간 토론과 첨부는 남아 있다. | [원본 RPC 23](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1286) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/items.rs` |
| 봇 기억 편집·되돌리기와 공유 발행 | 비앱 | 일부 | 봇 기억을 추가·수정·삭제하고 개정 이력을 조회·복원한다. 작업 실행의 프롬프트에 적용한다. 외부 공유 검토·발행은 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1320) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/src/chat/memory.rs` |
| 봇 도구 카탈로그·Composio 연결·로그인 | 비앱 | 일부 | 툴킷·도구 검색, 사용자별 비공개 연결 조회·호스팅 로그인 링크·연결 해제와 봇·사용자별 도구 선택을 제공한다. 실제 OAuth 승인, 제공자 토큰 철회와 선택한 도구 실행은 남아 있다. | [원본 RPC 35](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1248) · `crates/orca-workspace/src/composio/tests.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 조직 내 봇 채택·외부 기본 봇과 계정 권한 관리 | 비앱 | 일부 | GitHub 조직·설치·저장소와 Linear 조직·팀에 등록된 봇 및 트리거를 연결해 서명된 이벤트를 받는다. 재전송을 중복 처리하지 않고 연결을 철회하면 해당 범위의 대기 작업을 취소한다. Slack 앱 이양·공급자 OAuth·멤버 초대는 남아 있다. | [원본 RPC 24](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1233) · `crates/orca-sessions/tests/slack_linear_webhooks.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| Google Workspace에서 메일·일정·문서·시트·Drive 관리 | 비앱 | 일부 | 환경에 지정한 액세스 토큰으로 Gmail·Calendar·Drive·Docs·Sheets·연락처를 다루는 CLI가 있다. 원본의 전체 작업·대화형 OAuth·계정 갱신과 실제 테넌트 검증이 남아 있다. | [원본 RPC 48](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1281) · `crates/orca-workspace/src/google/tests.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 외부 커넥터로 회신·반응·Slack 미러 전송 | 비앱 | 일부 | 로컬 소유자는 등록된 Slack 트리거의 내부 스레드에 답글을 보내거나 반응을 추가한다. Slack 미러, 다른 커넥터 발신과 실제 테넌트 검증이 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1515) · `crates/orca-connector-wake/tests/protocol.rs` · `crates/orca-sessions/tests/slack_linear_webhooks.rs` · [사용 가이드](../crates/orca-connector-wake/README.md) |
| 웹훅 수신과 트리거 운영 | 비앱 | 일부 | 세 서비스의 서명 이벤트를 사전 등록 작업으로 전달한다. 원본 사용자 웹훅 카드·호출 기록·비밀 회전 API는 남아 있다. | [원본 RPC 11](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2202) · `crates/orca-sessions/tests/slack_linear_webhooks.rs` · `crates/orca-sessions/tests/events.rs` · [사용 가이드](../crates/orca-sessions/README.md) |
| 오케스트레이션 런·태스크와 구조화된 워커 수명 관리 | 비앱 | 일부 | 프로젝트별 런과 종속 태스크를 저장·전환하고 준비된 워커를 한 번 실행해 상태·대화·결과를 조회하거나 중단한다. 원격 임대·보유·해제 및 피어 제어는 남아 있다. | [원본 RPC 20](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1936) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/groups.rs` |
| 공유 워커 도크·승인 스트림과 참여자 공간 | 공용 | 미제공 | 로컬 PTY 입력 외에 도크·참여자·승인 구독을 다루는 원본 흐름이 없다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1908) · `crates/orca-sessions/tests/delegation.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-sessions/README.md) |
| 봇 설정 가져오기·추천·주변 탐색·정리·자동 제안 | 비앱 | 일부 | ruca 봇 프로필과 선택한 태스크를 내보내고, 해시를 확인한 미리보기에서 새 봇으로 가져온다. 외부 형식·추천·주변 탐색과 자동 정리 정책이 남아 있다. | [원본 RPC 13](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1295) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/src/chat/config.rs` |
| 봇 채팅 목록·읽음·새 작업 표시와 아바타 관리 | 공용 | 일부 | 봇 홈의 이름 있는 스레드와 로컬 채팅 이력을 조회한다. 클라이언트 간 읽음 표시와 아바타 관리가 남아 있다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1238) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/tests/items.rs` |
| 봇 인수·재실행·제안과 실행 요청의 상태 조회 | 비앱 | 일부 | 로컬 위임 요청은 UUID로 조회해 첫 턴의 완료·중단 상태와 답변을 확인한다. 대화 카드의 메시지 ID 조회, 다른 서버의 요청, 인수·재실행·제안 처리는 남아 있다. | [원본 RPC 14](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1237) · `crates/orca-sessions/tests/delegation.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 공급자 대화 옵션·모델·MCP·도구·목표·되감기 관리 | 비앱 | 일부 | 소유자는 대화별 Codex·Claude 모델과 프롬프트 목표를 저장·해제할 수 있다. 새 실행과 재개에 적용한다. 모델 목록, MCP·도구 설정과 되감기가 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1154) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-sessions/src/main.rs` |
| 에이전트 대화의 확장 세션 상태·주의 표시와 변경 구독 | 공용 | 미확인 | 기본 턴과 이력은 확인했다. 구독·재시작·시각 상태 등 각 확장 계약은 미확인이다. | [원본 RPC 28](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1141) · [orca-sessions](../crates/orca-sessions/README.md) · `crates/orca-desktop/src/main.rs` |
| 터미널 탭·색상·모드·패널 식별과 복원 | 공용 | 일부 | 기본 PTY와 화면 스냅샷이 있다. 원본 탭·패널 상태와 복원 전체는 남아 있다. | [원본 RPC 16](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2142) · `crates/orca-sessions/tests/session.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-sessions/README.md) |
| 실행 중 터미널의 에이전트·프로세스·Claude 뷰 식별 | 공용 | 미확인 | Rust는 자체 PTY를 관리한다. 원본 에이전트 감지·후킹·뷰의 개별 의미 대응은 미확인이다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1146) · [orca-terminal](../crates/orca-terminal/README.md) · `crates/orca-sessions/tests/session.rs` |

### 호스트·개발 도구·배포

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| 호스트 상태와 암호화된 페어링·릴레이 자격 연결 | 비앱 | 일부 | 초대·기기 키·자격 철회·릴레이 연결을 제공한다. 모든 등록·위임 모바일 동기화 메서드는 처리하지 않는다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1973) · `crates/orca-host/tests/paired.rs` · `crates/orca-host/tests/relayed.rs` · [orca-relay-edge](../crates/orca-relay-edge/README.md) |
| SSH 대상 선택과 WSL 게스트 접근 | 비앱 | 일부 | 저장된 이름으로 직접·OpenSSH 환경을 선택하고 고정 호스트 키 확인, 연결 설정 수정, WSL 게스트 연결을 수행한다. 터미널 출력 스트림은 연결이 끊기면 지정한 횟수 안에서 다시 인증하고 새 화면을 받는다. 보존된 PTY 출력은 바이트 위치에서 재개해 SSH 단절 중 출력도 복구한다. 보존 기간이 지난 위치는 오류로 알린다. 소유자 CLI는 등록 SSH 로그인을 사용해 원격 디렉터리를 탐색하고, 별도 권한을 받은 데스크톱은 등록 SSH 대상의 표시 목록, 저장한 접속 주소, 최근 제거한 SSH 대상 50개의 표시 이름과 WSL 가용성·배포판을 조회한다. WSL 자동 준비와 실제 Windows WSL 서비스 검증이 남아 있다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1769) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired/host_targets.rs` · `crates/orca-cli/src/main.rs` |
| 관리 런타임·서버 설치·업데이트·복구와 레시피 VM 깨우기 | 비앱 | 일부 | 지정한 게시자의 서명을 확인해 현재 플랫폼의 백엔드 10종을 설치·검사·업데이트·롤백하고 손상된 설치를 복구한다. 관리 서버의 상시 감독, 원격 업데이트와 레시피 VM 준비는 남아 있다. | [원본 RPC 12](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1854) · `crates/orca-update/tests/managed.rs` · [빌드 문서](../BUILD.md) |
| 기존 orcad 카탈로그·블롭·스냅샷의 트랜잭션 이전 | 비앱 | 일부 | 원본 v1 이전 요청을 기록한 파일의 청크·매니페스트·해시를 검사해 등록된 프로젝트·그룹·활성 폴더를 한 번만 반영하고 블롭·스냅샷을 보관한다. 진행 중인 원본 호스트와의 라이브 이전, 보관 기록의 실행 상태 복원은 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1896) · `crates/orca-workspace/tests/local.rs` · [docs](../docs/legacy-migration.md) |
| 서버 간 사용자 승인 요청과 허용 목록 | 비앱 | 일부 | 서로 키를 등록한 두 ruca 호스트는 봇·송신 세션을 지정해 소개를 주고받는다. 수신자는 한 번 승인·거절·봇별 허용과 철회를 저장한다. 원본 서버와의 요청 형식 호환성은 미검증이다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1967) · [orca-host](../crates/orca-host/README.md) · `crates/orca-host/tests/paired/introductions.rs` |
| Orca 클라우드 계정 로그인·조직 선택과 세션 구독 | 비앱 | 일부 | 운영자가 지정한 OIDC 발급자에서 기기 인증으로 로그인하고 서명한 조직 목록을 확인해 계정·조직을 선택한다. 로컬 상태 감시·취소·로그아웃을 지원한다. Orca Cloud 전용 클라이언트 등록, 원격 구독과 커넥터 권한은 남아 있다. | [원본 RPC 9](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1887) · [orca-host](../crates/orca-host/README.md) · `crates/orca-cli/tests/accounts.rs` |
| 작업공간 정리·오래된 이력 용량 확인과 회수 | 비앱 | 일부 | 보관된 Git 체크아웃의 크기와 제거 조건을 검사하고 명시한 HEAD로 제거한다. Codex 세션·보관 이력의 파일 수와 크기를 조회한다. 미저장 편집기 조합, 자동 회수·이력 삭제는 남아 있다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2213) · `crates/orca-cli/tests/projects.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 호스트 사용량 통계·메모리 진단과 환경 검사 | 비앱 | 일부 | 로컬 doctor는 OS·CPU·도구·프로필을 보고한다. 지정한 워크트리에서는 매니페스트별 필수 명령과 볼륨 여유 공간을 검사하며, 별도 권한을 준 페어링·SSH 사용자도 호스트에서 같은 항목을 진단한다. 호스트 사용량 추세·메모리 스냅샷과 정리 정책이 남아 있다. | [원본 RPC 3](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1528) · `crates/orca-cli/src/main.rs` · `crates/orca-sessions/src/main.rs` · `crates/orca-host/tests/paired/host_targets.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 관리 스킬 탐색·설치·공유와 번들 업데이트 | 비앱 | 일부 | 등록된 작업공간에서 로컬 스킬 번들을 검사·설치·갱신·제거하고 상태를 확인한다. 해시를 검사해 사용자가 편집한 파일을 보호한다. 원격 카탈로그·공유와 청크 업로드는 남아 있다. | [원본 RPC 18](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2097) · `crates/orca-cli/tests/skills.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 아티팩트 게시·공유·수정과 공유 철회 | 비앱 | 일부 | 로컬에서 스냅샷을 게시·갱신·철회하고 권한이 있는 런타임에서 목록·본문 청크를 읽는다. 익명 클라우드 링크·호스팅 렌더링·링크 만료가 남아 있다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1219) · [orca-artifacts](../crates/orca-artifacts/README.md) · [orca-host](../crates/orca-host/README.md) |
| 로컬 플러그인 설치·워커 명령·이벤트와 설정 저장 | 비앱 | 일부 | 패키지 스냅샷·상대 ES 모듈·제한된 SDK를 지원한다. 전체 Node·네트워크·파일시스템 SDK는 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1983) · `crates/orca-cli/tests/worker.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 플러그인 카탈로그 유통·동의·업데이트와 개발 수명 주기 | 비앱 | 일부 | 로컬 패키지와 설치된 워커를 검사하고 검토한 SHA-256으로 재활성화한다. 원격 카탈로그 배포, 공급자 업데이트와 전체 개발 호스트는 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1979) · `crates/orca-cli/tests/worker.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 서명 업데이트 확인·다운로드와 설치 | 비앱 | 일부 | 관리자 피드에서 매니페스트 서명과 바이트 지문을 검증한다. 자동 설치·재시작 수명 주기는 남아 있다. | [원본 RPC 4](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2197) · `crates/orca-update/tests/releases.rs` · [빌드 문서](../BUILD.md) |
| 호스트·셸·피어·원격 에이전트 진단 | 비앱 | 일부 | 로컬 OS·아키텍처·Git·OpenSSH·PowerShell·셸·설치된 에이전트를 진단한다. 직접 또는 SSH로 페어링한 런타임은 OS를 알려주고 선택적 권한으로 설치된 에이전트 ID를 조회·갱신한다. Windows 호스트의 PowerShell과 Git Bash 가용성도 페어링으로 확인한다. 다른 게스트의 자동 탐색, 프로젝트별 재정의와 상세 통계는 남아 있다. | [원본 RPC 10](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1763) · [orca-host](../crates/orca-host/README.md) · [orca-terminal](../crates/orca-terminal/README.md) |
| 런타임 자동 작업의 재개와 상태 보고 | 비앱 | 일부 | 로컬 프로필에서 예약·이벤트 자동 작업의 중단 시각을 조회하고 대기 작업을 보존한 채 재개한다. 호스트 압력·비정상 종료에 따른 자동 중단, 레거시 터미널 복원과 페어링 RPC는 남아 있다. | [원본 RPC 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2056) · `crates/orca-sessions/tests/events.rs` · `crates/orca-sessions/src/main.rs` · [사용 가이드](../crates/orca-sessions/README.md) |
| 클라이언트 이벤트·기능 광고와 앱 실행 기본설정 | 공용 | 미확인 | 페어링 상태에서 일부 기능을 광고한다. 원본 클라이언트 이벤트, 전역 실행 옵션·단축 명령 설정의 대응은 미확인이다. | [원본 RPC 11](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2058) · [orca-host](../crates/orca-host/README.md) · `crates/orca-desktop/src/main.rs` |
| 플러그인 활성 상태·다시 로드·로그 운영 | 비앱 | 일부 | 워커·테마의 활성 상태와 설정을 유지하고, 워커의 상태와 최근 실행 로그 조회·지우기, 확인한 지문으로 설치 갱신을 제공한다. 프로필 전역 스위치는 워커 명령·이벤트와 기여 테마를 함께 중지하고, 다시 켜면 기존 승인과 선택을 복원한다. 상시 호스트의 재시작과 창의 실시간 반영은 남아 있다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1989) · `crates/orca-cli/tests/worker.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |

### 앱과 호스트를 함께 쓰는 기능

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| 브라우저 자동화·페이지 타깃·탐색 스냅샷·입력·캡처 | 공용 | 미제공 | Rust 데스크톱은 별도 네이티브 WebView 창을 연다. 원본 CLI에서도 쓰는 브라우저 제어·자동화 브리지와 터널은 없다. | [원본 RPC 129](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1372) · `crates/orca-desktop/src/browser.rs` · `crates/orca-cli/src/main.rs` · [사용 가이드](../README.md) |
| 운영체제 접근성·컴퓨터 입력과 에뮬레이터 제어 | 공용 | 미제공 | 원본 CLI가 앱·창·시뮬레이터를 직접 제어한다. Rust에 대응하는 전용 제어 진입점이 없다. | [원본 RPC 36](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1499) · `crates/orca-cli/src/main.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 음성 받아쓰기·모델 다운로드와 키 관리 | 공용 | 미제공 | 원본 CLI와 앱에 연결되는 받아쓰기 스트림·모델 관리는 없다. | [원본 RPC 11](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2115) · `crates/orca-cli/src/main.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../crates/orca-cli/README.md) |
| 클립보드 이미지 업로드와 임시 파일 전송 | 공용 | 미제공 | 텍스트 파일과 별개의 이미지 업로드 시작·청크·확정 계약이 없다. | [원본 RPC 5](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1494) · [orca-host](../crates/orca-host/README.md) · `crates/orca-desktop/src/main.rs` |
| 호스트에서 모바일 릴레이 카탈로그와 웹 번들 전달 | 공용 | 일부 | 짝지은 모바일·웹은 호스트와 저장소를 조회한다. 원본 모바일 번들 청크·호스트 섹션 계약은 남아 있다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1867) · [orca-mobile](../crates/orca-mobile/README.md) · [orca-web](../crates/orca-web/README.md) · [orca-relay-edge](../crates/orca-relay-edge/README.md) |
| 푸시 기기 등록·전송·알림 이력과 데스크톱 존재 상태 | 공용 | 일부 | 독립 푸시 게이트웨이에 등록·전송 경로가 있다. 동일 이름의 앱 런타임 구독·누락 이력·데스크톱 존재 상태를 확인하지 못했다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1879) · [orca-push-gateway](../crates/orca-push-gateway/README.md) · [orca-mobile](../crates/orca-mobile/README.md) |
| 탭·패널·레이아웃의 조작과 상태 동기화 | 공용 | 일부 | 기본 데스크톱 도구 화면이 있다. 원본 CLI·다른 클라이언트의 탭 이동·창 레이아웃과 구독은 남아 있다. | [원본 RPC 26](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1803) · `crates/orca-desktop/src/main.rs` · [orca-host](../crates/orca-host/README.md) |
| 독립 데스크톱 IDE 창과 저장한 작업공간 배치 복원 | 앱 | 미제공 | 별도 WebView 창은 열 수 있다. 독립 IDE 창·패널 분할 배치·창별 레이아웃 복원은 없다. | [원본 RPC 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1521) · [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/store/workspace-layout/frames) · `crates/orca-desktop/src/main.rs` · [사용 가이드](../README.md) |
| 플러그인 패널 렌더링과 캡처 | 공용 | 미제공 | 기본 워커는 실행할 수 있다. 원본 CLI에서도 호출하는 패널 렌더·캡처는 제공하지 않는다. | [원본 RPC 7](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1993) · `crates/orca-desktop/src/main.rs` · `crates/orca-cli/tests/worker.rs` · [사용 가이드](../README.md) |
| 화면 접기·Jira 빠른 필터와 저장 필터 환경설정 | 앱 | 미확인 | 화면 상태·필터 저장 방식의 원본 대응을 판정하지 않았다. | [원본 RPC 8](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2189) · `crates/orca-desktop/src/main.rs` · [orca-mobile](../crates/orca-mobile/README.md) |
| 사이드바 세션과 원격 목록에 쓰는 작업공간·리뷰 상태 | 공용 | 미확인 | 등록 항목은 조회한다. 사이드바 데이터 조합과 호스트 상태 보고의 개별 의미 동등성은 미확인이다. | [원본 RPC 11](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2086) · `crates/orca-desktop/src/main.rs` · [orca-host](../crates/orca-host/README.md) |
| 네이티브 대화·Markdown 탭·링크 미리보기의 원본 계약 | 공용 | 미확인 | 대화 기록과 문서 읽기 기능은 있다. 원본 탭·브리지의 의미 대응은 추가 검증이 필요하다. | [원본 RPC 6](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L1853) · `crates/orca-desktop/src/main.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 편집 중인 저장하지 않은 문서의 정리 전 보고 | 공용 | 미확인 | 로컬 Git 변경은 확인할 수 있으나 원본 편집기별 미저장 버퍼 보고는 확인하지 않았다. | [원본 RPC 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/rpc-params-catalog.generated.ts#L2218) · `crates/orca-desktop/src/main.rs` · `crates/orca-cli/tests/workflow.rs` · [사용 가이드](../README.md) |

### 데스크톱·모바일·웹 화면

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| 데스크톱 파일 탐색·여러 편집 탭과 저장 충돌 처리 | 앱 | 일부 | 여러 UTF-8 버퍼·외부 수정 확인·닫기 전 저장을 지원한다. 파일당 128 KiB, 디렉터리당 512개 항목으로 제한된다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/EditorPanel.tsx) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/external-changes) · `crates/orca-desktop/src/document.rs` · `crates/orca-desktop/src/explorer.rs` · [사용 가이드](../README.md) |
| 데스크톱 노트북 셀·PDF·미디어·풍부한 Markdown 편집 보기 | 앱 | 미제공 | 호스트의 새 노트북 파일 생성은 가능하다. 데스크톱에서 전문 뷰어와 셀 편집기를 제공하지 않는다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/notebook) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/pdf) · [원본 소스 3](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/rich-markdown) · `crates/orca-desktop/src/document.rs` · `crates/orca-desktop/src/explorer.rs` · [사용 가이드](../README.md) |
| 데스크톱에서 Git 변경과 PR diff 검토 | 앱 | 일부 | 상태·패치와 열린 GitHub PR diff를 읽을 수 있다. 원본 충돌 해결·PR 다중 리뷰 화면은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/editor/conflict-review) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/pull-request-page) · `crates/orca-desktop/src/review.rs` · `crates/orca-desktop/src/pulls.rs` · [사용 가이드](../README.md) |
| 데스크톱 터미널에서 셸·에이전트 세션 사용 | 앱 | 일부 | 셸 실행·입력과 기존 세션 재접속을 제공한다. 고급 패인·표시 모드 전체를 지원하지 않는다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/terminal-pane) · `crates/orca-desktop/src/terminal_session.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 데스크톱 기본 채팅 화면 | 앱 | 일부 | Codex·Claude 대화를 생성하고 기록을 읽는다. 원본의 도구 카드·승인 UI와 전체 공급자 선택은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/native-chat) · `crates/orca-desktop/src/chat.rs` · [orca-sessions](../crates/orca-sessions/README.md) |
| 데스크톱에서 웹 페이지 열기 | 앱 | 일부 | HTTP(S) 페이지를 독립 WebView 창으로 연다. IDE 안에서 원본 페이지 탭과 프로필·탐색 상태를 다루는 기능은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/runtime/browser) · `crates/orca-desktop/src/browser.rs` · `crates/orca-desktop/src/main.rs` · [사용 가이드](../README.md) |
| 데스크톱 테마·외관 변경 | 앱 | 일부 | 테마 팩을 설치하고 팔레트를 선택해 저장한다. 원본 외관의 글꼴·창 재질·사이드바 설정 전반은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/components/settings/appearance) · `crates/orca-desktop/src/main.rs` · `crates/orca-workspace/tests/local.rs` · [사용 가이드](../README.md) |
| 데스크톱 설정에서 업데이트 확인·설치 파일 내려받기 | 앱 | 일부 | 관리자가 피드와 키를 설정하면 확인·다운로드한다. 앱 자동 설치와 재시작 화면 흐름은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/app-shell/updates) · `crates/orca-desktop/src/updates.rs` · `crates/orca-update/tests/releases.rs` · [사용 가이드](../README.md) |
| 휴대폰에서 한 호스트를 페어링하고 상태·작업공간 읽기 | 앱 | 제공 | 직접·릴레이 초대, 기기 보안 저장소, 재시도와 선택적 활동 목록을 제공한다. 한 호스트를 대상으로 정의한 작업이다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/pairing) · [원본 소스 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/host-screen/HostScreen.tsx) · [orca-mobile](../crates/orca-mobile/README.md) · `crates/orca-mobile/src/lib.rs` |
| 휴대폰에서 여러 호스트 카탈로그 선택·관리 | 앱 | 제공 | 최대 32개 호스트를 기기 보안 저장소에 보관하고 전환·이름 변경·개별 삭제한다. 예전 단일 호스트 레코드와 미완료 페어링을 이어받는다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/host-catalog/host-store.ts) · [orca-mobile](../crates/orca-mobile/README.md) · `crates/orca-mobile/src/lib.rs` |
| 휴대폰에서 원격 파일 탐색·편집·저장 | 앱 | 미제공 | 휴대폰의 공개 조작 화면에는 파일 편집기와 저장이 없다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/files/preview/MobileFilePreviewEditableSource.tsx) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/files/explorer) · [orca-mobile](../crates/orca-mobile/README.md) · `crates/orca-mobile/src/lib.rs` |
| 휴대폰에서 터미널 열기·입력·빠른 명령 실행 | 앱 | 미제공 | 휴대폰은 활동 이름·상태를 읽을 수 있다. 인터랙티브 터미널 화면과 입력은 없다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/terminal/session) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/terminal/quick-commands) · [orca-mobile](../crates/orca-mobile/README.md) · `crates/orca-mobile/src/lib.rs` |
| 휴대폰 네트워크 단절 중 채팅 보내기 예약·재전송 | 앱 | 미제공 | 페어링 중 중단된 자격 교환을 복구한다. 오프라인 채팅 보관함과 재전송 기능은 없다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/session/native-chat/composer/delivery/mobile-native-chat-offline-sends.ts) · [orca-mobile](../crates/orca-mobile/README.md) · `crates/orca-mobile/src/lib.rs` |
| 휴대폰에서 푸시 권한·기기 등록·수신 및 알림 열기 | 앱 | 미제공 | 서버에 전송 큐가 있다. Rust 모바일 앱의 운영체제 푸시 등록·수신 UI는 없다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/notifications/push-registration.ts) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/mobile/src/notifications/foreground-delivery) · [orca-mobile](../crates/orca-mobile/README.md) · [orca-push-gateway](../crates/orca-push-gateway/README.md) |
| 웹 브라우저에서 페어링해 호스트 상태·프로젝트 조회 | 앱 | 제공 | 브라우저 탭별 암호화 세션에서 상태·프로젝트·워크트리·허가된 활동을 읽고 연결을 종료한다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/web/pairing) · [원본 소스 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/web/preload-api/workspaces/web-repositories-api.ts) · [orca-web](../crates/orca-web/README.md) · `crates/orca-web/tests/browser.mjs` |
| 웹 클라이언트에서 원격 파일 편집·저장 | 앱 | 제공 | 브라우저에서 공유 루트를 탐색하고 UTF-8 파일을 조건부 저장한다. 외부 변경 시 초안을 유지한다. 크기 제한을 넘거나 줄바꿈 형식이 섞인 파일은 미리보기로 연다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/web/preload-api/filesystem/web-file-mutation-methods.ts) · [orca-web](../crates/orca-web/README.md) · `crates/orca-web/tests/browser.mjs` |
| 웹 클라이언트에서 터미널 생성·입출력과 탭 전환 | 앱 | 일부 | 권한이 있는 기존 PTY를 선택해 화면·이력을 읽고 재접속 후 입력할 수 있다. 새 터미널 생성, 실시간 원시 에뮬레이션·크기 조정과 동기화된 탭이 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/runtime/hosted-terminals/creation) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/src/renderer/src/runtime/web-session-tabs-sync) · [orca-web](../crates/orca-web/README.md) · `crates/orca-web/tests/browser.mjs` |

### RPC 바깥의 클라우드 운영

| 사용자 작업 | 범위 | 판정 | 가능한 일과 잔여 기능 | 근거 |
| --- | --- | --- | --- | --- |
| TLS 인그레스에서 HTTP·WebSocket을 서명해 프록시 | 비앱 | 제공 | HTTP/1.1과 WebSocket, TLS 재로드, 드레인과 서명된 원본 IP 전달을 제공한다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay-ingress/src) · [orca-relay-ingress](../crates/orca-relay-ingress/README.md) |
| 릴레이 디렉터의 셀 배정·자격 조회와 드레인 | 비앱 | 제공 | 관리 셀 재시작·등록·초대 라우팅과 기존 배정 유지를 테스트한다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay/src/assignment) · [orca-relay-edge](../crates/orca-relay-edge/README.md) · `crates/orca-host/tests/relayed.rs` |
| 정지한 셀을 펜싱하고 자격 증명과 배정을 이전 | 비앱 | 제공 | 오프라인 셀 퇴역 영수증과 승인을 사용한다. 활성 연결의 생존 이전과 분리된 작업이다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay-fence-broker/src) · [orca-relay-edge](../crates/orca-relay-edge/FENCE.md) · [orca-relay-edge](../crates/orca-relay-edge/README.md) |
| 독립 푸시 큐와 머신 깨우기 서비스 운용 | 비앱 | 제공 | APNs·FCM 큐, 머신 소켓과 서명된 게시자 경로를 제공한다. 실제 클라우드 계정 접근은 검증 조건 밖이다. | [원본 소스 1](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/push/src) · [원본 소스 2](https://github.com/stablyai/orca/tree/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/connector-wake/src) · [orca-push-gateway](../crates/orca-push-gateway/README.md) · `crates/orca-connector-wake/tests/protocol.rs` |
| 운영 중인 셀에서 코호트별 호스트를 점진적으로 드레인 | 비앱 | 일부 | 관리 셀에서 선택한 호스트들의 새 연결을 함께 차단하고 기존 연결 수를 조회하거나 다시 열 수 있다. 기존 연결과 초대는 유지하고 셀을 재시작해도 차단 상태가 남는다. 다른 셀로 배정·자격을 이동할 때는 원본 셀의 정지와 펜싱이 필요하다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay/src/edge-relay-evacuation.ts) · [orca-relay-edge](../crates/orca-relay-edge/README.md) · [orca-relay-edge](../crates/orca-relay-edge/FENCE.md) |
| PostgreSQL을 사용하는 다중 인스턴스 릴레이 운영 | 비앱 | 일부 | 여러 디렉터가 PostgreSQL의 동일한 호스트 소유자·셀 배정을 사용한다. PostgreSQL 17에서 동시 최초 배정, 두 디렉터의 실제 초대·자격 조회, 재시작과 다른 클러스터 거부를 검증했다. 셀의 소켓·자격은 해당 셀에 있고 데이터베이스 기반 셀 이전과 자동 리전 장애 전환은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/README.md) · [원본 소스 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay/src/database/database.ts) · [orca-relay-edge](../crates/orca-relay-edge/README.md) |
| 관리 클라우드의 인프라 제어·배포 | 비앱 | 일부 | OpenTofu로 선택한 GCE 프로젝트·존에 고정 이미지·영구 디스크·전용 계정과 TLS 검사를 갖춘 릴레이 셀을 배포할 수 있다. 모의 계획과 실제 로컬 OCI 재기동을 검증했다. 실제 GCP 배포, Cloudflare·Cloud Run과 자동 장애 전환은 남아 있다. | [원본 소스 1](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay-fence-broker/src/google-metadata.ts) · [원본 소스 2](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/cloud/apps/relay-edge/wrangler.jsonc) · [relay-cell](../deploy/gcp/relay-cell/README.md) · [orca-relay-edge](../crates/orca-relay-edge/FENCE.md) |

## 페어링 RPC 전체 집계

‘작업 판정 보류’는 미확인 행에 속하거나 작업 행에 배정되지 않은 이름 수입니다. 페어링 이름 일치 여부와 독립적으로 셉니다. 포크 고유 호스트 분기는 `activity.list`, `artifacts.readChunk`, `artifacts.show`, `ruca.jira.cancelStream`, `ruca.peerMail`, `terminal.subscribeBytes`입니다.

| 원본 네임스페이스 | 전체 이름 | 페어링 이름 있음 | 페어링 이름 없음 | 작업 판정 보류 |
| --- | --- | --- | --- | --- |
| `accounts` | 47 | 0 | 47 | 0 |
| `agent` | 5 | 0 | 5 | 0 |
| `agentActivity` | 2 | 0 | 2 | 2 |
| `agentCliUpdate` | 3 | 0 | 3 | 0 |
| `agentHooks` | 1 | 0 | 1 | 1 |
| `agentSession` | 55 | 0 | 55 | 26 |
| `agentSessionAttachment` | 6 | 0 | 6 | 0 |
| `agentTeams` | 2 | 0 | 2 | 0 |
| `aiVault` | 9 | 0 | 9 | 0 |
| `artifacts` | 7 | 1 | 6 | 0 |
| `automation` | 7 | 0 | 7 | 0 |
| `bots` | 139 | 0 | 139 | 0 |
| `browser` | 122 | 0 | 122 | 0 |
| `clipboard` | 5 | 0 | 5 | 0 |
| `computer` | 16 | 0 | 16 | 0 |
| `connector` | 6 | 0 | 6 | 0 |
| `desktop` | 1 | 0 | 1 | 0 |
| `desktopBrowserBridge` | 6 | 0 | 6 | 0 |
| `diagnostics` | 1 | 0 | 1 | 0 |
| `emulator` | 20 | 0 | 20 | 0 |
| `environment` | 1 | 1 | 0 | 0 |
| `files` | 42 | 23 | 19 | 0 |
| `folderWorkspace` | 5 | 3 | 2 | 0 |
| `git` | 47 | 18 | 29 | 0 |
| `github` | 54 | 0 | 54 | 0 |
| `gitlab` | 22 | 0 | 22 | 0 |
| `google` | 43 | 0 | 43 | 0 |
| `host` | 8 | 5 | 3 | 0 |
| `hostedReview` | 4 | 0 | 4 | 0 |
| `jira` | 28 | 2 | 26 | 0 |
| `layout` | 7 | 0 | 7 | 0 |
| `linear` | 43 | 0 | 43 | 0 |
| `linkPreview` | 1 | 0 | 1 | 1 |
| `managedRuntime` | 4 | 0 | 4 | 0 |
| `managedServer` | 7 | 0 | 7 | 0 |
| `markdown` | 2 | 0 | 2 | 2 |
| `mobileRelay` | 3 | 0 | 3 | 0 |
| `mobileWeb` | 5 | 0 | 5 | 0 |
| `nativeChat` | 3 | 0 | 3 | 3 |
| `network` | 1 | 0 | 1 | 0 |
| `notifications` | 8 | 0 | 8 | 0 |
| `orcaAccount` | 9 | 0 | 9 | 0 |
| `orcad` | 8 | 0 | 8 | 1 |
| `orchestration` | 63 | 0 | 63 | 0 |
| `pairedServerAsks` | 6 | 1 | 5 | 0 |
| `pairing` | 6 | 3 | 3 | 0 |
| `plugins` | 27 | 0 | 27 | 0 |
| `preflight` | 6 | 2 | 4 | 0 |
| `project` | 2 | 1 | 1 | 0 |
| `projectGroup` | 9 | 0 | 9 | 0 |
| `projectHostSetup` | 6 | 1 | 5 | 0 |
| `reference` | 2 | 2 | 0 | 0 |
| `repo` | 24 | 3 | 21 | 0 |
| `runtime` | 5 | 0 | 5 | 3 |
| `runtimeEnvironment` | 1 | 0 | 1 | 0 |
| `session` | 16 | 0 | 16 | 0 |
| `settings` | 8 | 0 | 8 | 8 |
| `sidebarInputs` | 10 | 0 | 10 | 10 |
| `sidebarSession` | 1 | 0 | 1 | 1 |
| `skills` | 18 | 0 | 18 | 0 |
| `speech` | 11 | 0 | 11 | 0 |
| `ssh` | 10 | 4 | 6 | 0 |
| `stats` | 1 | 0 | 1 | 0 |
| `status` | 1 | 1 | 0 | 0 |
| `terminal` | 47 | 9 | 38 | 10 |
| `terminalDaemon` | 4 | 0 | 4 | 0 |
| `ui` | 8 | 0 | 8 | 8 |
| `updater` | 4 | 0 | 4 | 0 |
| `usage` | 1 | 0 | 1 | 0 |
| `webhooks` | 11 | 0 | 11 | 0 |
| `workspaceCleanup` | 7 | 0 | 7 | 1 |
| `workspacePorts` | 5 | 0 | 5 | 0 |
| `worktree` | 24 | 2 | 22 | 0 |
| 합계 | 1159 | 82 | 1077 | 77 |

## 재현

고정 커밋의 Git 객체를 보유한 원본 체크아웃과 Python 3을 사용합니다. 원본 작업 트리의 현재 브랜치는 집계에 영향을 주지 않습니다. 다음 명령은 Rust 포크의 루트에서 실행합니다.

```sh
python3 docs/runtime-coverage.py /path/to/upstream-orca --check
python3 docs/runtime-coverage.py /path/to/upstream-orca > coverage.json
python3 docs/runtime-coverage.py /path/to/upstream-orca --markdown > docs/remaining-features.md
```

JSON의 `namespaces`에는 전체 네임스페이스 집계, `workflows`에는 행별 이름·근거, `unmatched_by_namespace`에는 페어링 이름 차이가 들어 있습니다. 도구는 원본 선언 중복, 존재하지 않는 선택자·근거 경로와 행 사이의 중복 배정을 오류로 처리합니다. 페어링 측정은 명시한 Rust 디스패처에서 문자열 비교·매치 분기로 정적으로 확인한 이름에 한정합니다. 매개변수·권한·모든 플랫폼에서의 동작 호환성은 별도 검증 대상입니다.
