# 기존 orcad 카탈로그를 오프라인으로 이전하기

기존 v1 카탈로그 이전에서 내보낸 RPC 요청을 파일로 보관한 경우, ruca는 저장소와 프로젝트 그룹, 활성 폴더를 로컬 프로필에 등록할 수 있습니다. 커밋에 명시된 블롭과 터미널 스크롤백 스냅샷은 바이트 단위로 검사해 같은 프로필에 보관합니다. 원본 호스트나 실행 중인 세션에 접속할 필요는 없습니다.

## 실행

```sh
ruca --json migration verify migration.jsonl
ruca --json migration apply migration.jsonl --source-root /old/work --local-root /srv/work
ruca migration list
```

`verify`는 임시 디렉터리에서 전체 입력을 재생하고, 내용의 해시와 카탈로그 구조를 검사합니다. `apply`는 로컬 경로도 확인합니다. 두 루트 옵션을 함께 주면 지정한 기존 로컬 디렉터리 아래로 경로를 변환합니다. 원본과 대상의 절대 경로가 같으면 두 옵션을 생략할 수 있습니다. 체크아웃과 폴더는 먼저 대상 컴퓨터에 준비해야 합니다. 현재 호스트가 인식하는 절대 경로 구문을 사용합니다.

`apply`는 같은 경로와 종류로 이미 등록한 프로젝트의 이름을 유지합니다. 기존 그룹 ID와 충돌하거나 프로젝트가 다른 로컬 그룹에 속해 있으면 전체 적용을 중단합니다. 새 그룹, 소속과 정렬 순서, 활성 프로젝트 및 이전 영수증은 하나의 카탈로그 변경으로 게시합니다.

## 입력 파일

UTF-8 JSONL의 각 줄에 공개 RPC 요청의 `method`와 `params`를 넣습니다. 전송하는 순서대로 요청을 모아 파일을 만드세요. 응답, 접속 토큰, 인증 헤더는 필요하지 않습니다.

| 요청 | 필요한 값 |
| --- | --- |
| `orcad.migration.stageCatalog` | 첫 요청의 `params.manifest`에 v1 원본 매니페스트와 `manifestSha256`을 포함합니다. |
| `orcad.migration.stageBlobChunk` | `migrationId`, `manifestSha256`, `blob` 설명자, `offset`, `bytesBase64`를 전달합니다. 설명자는 `blobKind`, `key`, `sha256`, `byteLength`를 담습니다. |
| `orcad.migration.stageSnapshotChunk` | 같은 이전 ID와 해시, 매니페스트에 선언된 `ref`, `offset`, `bytesBase64`를 전달합니다. |
| `orcad.migration.commitCatalog` | 마지막 요청의 `params.manifest`와 `expectedBlobs`가 전송한 내용과 일치해야 합니다. 블롭이 없는 이전은 빈 목록 또는 생략을 지원합니다. |

서로 다른 객체의 조각은 섞여 있어도 됩니다. 한 객체 안에서는 빈 구간 없이 보내야 합니다. 같은 위치로 재전송한 바이트와 기존 내용이 다르면 검증에 실패합니다. 동일한 스테이징 요청, 상태 조회 및 마지막 커밋 요청의 재시도를 처리합니다. 입력을 중간에서 끊거나 커밋 바이트가 누락되면 프로젝트와 영수증을 게시하지 않습니다. 재시작한 뒤 같은 원본 파일로 다시 `apply`할 수 있습니다.

## 결과와 범위

`ruca migration list`는 완료한 이전 ID와 아카이브 위치를 표시합니다. `RUCA_HOME`이 설정돼 있으면 아카이브는 `$RUCA_HOME/legacy-migrations/<bundleSha256>/`에 있습니다. `commit.json`에 매니페스트와 커밋 설명자가 있고, `objects/<sha256>`에 실제 내용이 있습니다. 원본 캡처는 읽기 전용으로 엽니다.

터미널 복원 힌트, 셸 기록, 에이전트 세션 레코드, 터미널 기록, 자동화 실행 기록 및 스크롤백을 보관합니다. 보관된 폴더와 매니페스트의 휴면 상태도 커밋 문서에 유지합니다. 셸 기록을 현재 셸에 반영하거나 에이전트·터미널·자동화를 재실행하는 단계와 라이브 orcad 이전 서버는 별도 기능입니다. SHA-256 검사는 원본과 수신 바이트의 일관성을 확인합니다. 원본 호스트의 신원을 확인하려면 신뢰하는 경로로 받은 매니페스트 해시와 영수증을 대조하세요.

같은 이전 ID로 동일한 데이터와 경로 매핑을 다시 적용하면 기존 영수증을 반환하고 그 뒤의 로컬 편집을 유지합니다. 다른 데이터나 매핑을 같은 ID로 제출하면 충돌을 보고합니다. 아카이브 파일 게시 직후 중단돼도 다시 실행하면 바이트를 재검사하고 카탈로그 커밋을 마칩니다.

[원본 v1 카탈로그 형식](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-manifest.ts) · [블롭 계약](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-blob-transfer.ts) · [스크롤백 계약](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/orcad-migration/orcad-migration-scrollback.ts)
