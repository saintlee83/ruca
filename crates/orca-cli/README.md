# 앱 없이 사용하는 Orca CLI

`cargo headless-release`로 만든 `orca`, `orca-host`, `orca-remote`, `orca-session`을 사용합니다. 로컬 테스트용 프로필은 `ORCA_RUST_HOME`에 별도의 절대 경로를 지정합니다. Git 명령의 기본 작업공간은 현재 디렉터리를 포함하는 등록된 워크트리입니다. [프로필과 빌드](../../BUILD.md)

## Git 인덱스와 커밋

```sh
orca repo add --path .
orca git status
orca git diff
orca git branches
orca git history --limit 20 --path src/main.rs
orca git blame src/main.rs --start 10 --end 15
orca git commit-diff "$COMMIT_SHA" --path src/main.rs
orca git stage -- 'src/array[1].rs' README.md
orca git diff --staged
orca git unstage -- README.md
orca git commit -m 'Handle an empty array'
```

경로는 워크트리 루트 기준이며 대괄호와 별표도 파일 이름으로 취급합니다. 다른 등록 경로를 선택할 때는 `--worktree <경로>`를 지정합니다. 커밋은 현재 인덱스와 저장소의 Git 훅·서명 설정을 사용합니다. 여러 줄 메시지는 `-F <파일>` 또는 `-F -`로 전달합니다.

## 로컬 브랜치와 충돌 해결

`--worktree`로 등록된 체크아웃을 지정합니다. 생략하면 현재 프로젝트를 사용합니다. 브랜치를 만들거나 fast-forward, cherry-pick, revert를 실행할 때에는 전체 커밋 ID를 전달합니다. `--json`은 결과 커밋 ID를 돌려줍니다.

```sh
orca git branch-create review --start "$base_oid"
orca git switch review
orca git fast-forward "$tip_oid"
orca git merge "$tip_oid"
orca git rebase "$new_base_oid"
orca git cherry-pick "$change_oid"
orca git revert "$change_oid"
orca git detach "$base_oid"
```

충돌이 나면 Git이 작업 파일과 인덱스에 충돌을 기록합니다. 수정한 파일을 `orca git stage <경로>`로 스테이징하고 `orca git sequencer cherry-pick continue`로 마무리합니다. 중단하려면 `orca git sequencer cherry-pick abort`를 사용합니다. 작업에 따라 `sequencer` 뒤에 `merge`, `rebase`, `cherry-pick`, `revert`를 지정합니다. 일반 Git의 로컬 변경 보호, 워크트리 점유 검사, 훅과 서명 설정이 적용됩니다.

## API 계정 선택

`orca account`는 Rust 프로필에서 GitHub, GitLab, Linear, Jira의 기본 계정을 서비스별로 선택합니다. `--token-env` 등에는 현재 프로세스가 읽을 **환경 변수 이름**을 지정합니다. 자격 증명은 API 요청 시 그 변수에서 읽으며 프로필 파일에는 변수 이름과 선택만 저장합니다.

```sh
orca account set github work --token-env WORK_GITHUB_TOKEN
orca account select github work
orca pr list
orca account set gitlab personal --token-env PERSONAL_GITLAB_TOKEN
orca account set linear work --token-env WORK_LINEAR_KEY
orca account set jira work --token-env WORK_JIRA_TOKEN --email-env WORK_JIRA_EMAIL --site-env WORK_JIRA_SITE
orca account list --json
orca account select jira work
orca jira connection
orca account select github --default
orca account remove github work
```

선택한 계정의 변수가 누락되었거나 제어 문자를 포함하면 요청이 중단됩니다. Jira는 선택한 계정의 사이트·이메일·토큰을 함께 사용하며, Cloud ID를 쓰는 계정은 `--cloud-id-env`로 등록합니다. 계정을 등록만 하면 기존 기본값을 유지합니다. `select SERVICE --default`로 해당 서비스의 표준 환경으로 돌아갑니다. 선택된 계정을 삭제하려면 먼저 다른 계정이나 기본 환경을 선택합니다.

등록된 Git 저장소에는 서비스별 계정을 지정할 수 있습니다. `--repo`에는 등록한 기본 체크아웃 경로를 사용합니다. 연결 워크트리와 그 하위 디렉터리는 같은 지정을 사용합니다. 별개의 중첩 Git 저장소는 자체 계정을 선택합니다.

```sh
orca account select github work --repo /projects/team
orca account select jira work --repo /projects/team
orca account list github --json
orca pr list --worktree /projects/team-review
orca jira connection --worktree /projects/team-review
orca linear team list --worktree /projects/team-review
orca account select github --default --repo /projects/team
```

GitHub PR·이슈와 GitLab 명령은 선택한 워크트리의 계정을 사용합니다. Linear·Jira는 현재 디렉터리의 저장소를 확인하며, `--worktree`로 다른 등록 체크아웃을 선택할 수 있습니다. 계정 선택 순서는 저장소 지정, 서비스의 프로필 기본 계정, 표준 환경 변수 순입니다. 선택된 계정의 환경 변수가 누락되면 요청이 실패합니다. `account list`의 `repositories`에는 저장소 경로와 지정한 계정 이름이 표시됩니다. `--default --repo PATH`는 저장소 지정을 해제합니다. 사용 중인 계정을 삭제하려면 해당 지정을 먼저 해제해야 합니다. `repo remove`는 그 저장소의 모든 서비스 지정을 함께 삭제합니다.

## GitHub PR 생성, 리뷰와 병합

```sh
orca pr list
orca pr create --base main --head feature/build --title 'Build headless tools' --body-file pr.md --draft
orca pr show 42 --json
orca pr checks 42 --commit "$PR_HEAD_SHA" --json
orca pr edit 42 --title 'Build and test headless tools'
orca pr diff 42
orca pr reviews 42 --page 1
orca pr comments 42 --json
orca pr review 42 request-changes --commit "$PR_HEAD_SHA" --body-file review.md
orca pr comment 42 --commit "$PR_HEAD_SHA" --path src/lib.rs --start-line 12 --line 15 --body-file note.md
orca pr reply 42 123456 --body '다음 커밋에서 반영하겠습니다.'
```

`orca pr close 42`와 `orca pr reopen 42`로 열린 상태를 변경합니다. `orca pr merge 42 --commit "$PR_HEAD_SHA" --method squash`는 검토한 커밋을 지정해 일반 PR을 병합합니다. `show --json`의 `head.sha`에서 해당 값을 확인합니다. 병합 방식은 `merge`, `squash`, `rebase`입니다. [GitHub PR API](https://docs.github.com/en/rest/pulls/pulls)

리뷰·댓글·답글은 선택한 GitHub.com origin의 PR에 게시됩니다. 리뷰 종류는 `approve`, `comment`, `request-changes`입니다. 인라인 댓글에는 대상 커밋의 전체 SHA와 diff의 파일 경로·줄 번호를 지정합니다. 삭제된 줄은 `--left`를 사용합니다. GitHub가 발급한 최상위 인라인 댓글 ID로 답글을 답니다. 리뷰·댓글 목록은 페이지당 최대 100개입니다. 인증은 해당 저장소 권한이 있는 `GH_TOKEN` 또는 `GITHUB_TOKEN`을 사용합니다. [GitHub 리뷰](https://docs.github.com/en/rest/pulls/reviews) · [GitHub 인라인 댓글](https://docs.github.com/en/rest/pulls/comments)

`orca pr checks PR번호`는 조회를 시작할 때 PR의 head SHA를 확인하고, 같은 커밋의 체크 실행·기존 커밋 상태·실행이 없는 승인 대기 체크 스위트를 읽습니다. 같은 이름의 체크 실행과 커밋 상태는 `kind`와 숫자 ID로 구분합니다. JSON에는 커밋 SHA, 개별 결과, 통과·실패·대기·중립 건수가 들어갑니다. 조회 도중 PR의 head가 바뀌거나 페이지 건수가 맞지 않으면 새 조회가 필요합니다. 선택한 계정에는 해당 저장소의 PR, 체크 및 커밋 상태 읽기 권한이 필요합니다. 각 API 목록은 100개씩 최대 1,000개까지 읽습니다. [GitHub 체크 실행](https://docs.github.com/en/rest/checks/runs#list-check-runs-for-a-git-reference) · [커밋 상태](https://docs.github.com/en/rest/commits/statuses#get-the-combined-status-for-a-specific-reference) · [체크 스위트](https://docs.github.com/en/rest/checks/suites#list-check-suites-for-a-git-reference)

## GitHub 이슈

```sh
orca issue list --state open --limit 25 --json
orca issue show 12
orca issue create --title 'Cache empty builds' --body-file issue.md
orca issue edit 12 --title 'Cache empty release builds'
orca issue comments 12 --page 2
orca issue comment 12 --body-file comment.md
orca issue close 12
orca issue reopen 12
```

PR 명령과 같은 등록 워크트리와 GitHub 인증을 사용합니다. 목록은 GitHub가 준 한 페이지에서 이슈만 반환합니다. PR이 섞인 페이지에서는 항목 수가 `--limit`보다 작을 수 있습니다. JSON의 `nextPage`로 다음 페이지를 확인합니다. 수정이나 댓글 작성 전에 대상 번호가 실제 이슈인지 확인합니다. [GitHub 이슈 API](https://docs.github.com/en/rest/issues/issues) · [이슈 댓글 API](https://docs.github.com/en/rest/issues/comments)

## Linear

선택한 계정 또는 기본 환경의 `LINEAR_API_KEY`로 연결합니다. 이슈 키·UUID·Linear 이슈 URL로 조회할 수 있습니다.

```sh
orca linear issue ENG-23 --comments
orca linear list --filter assigned --team ENG --limit 25 --json
orca linear search 'build failure'
orca linear team list
orca linear team states --team ENG
orca linear team members --team ENG
orca linear team labels --team ENG
orca linear project list --query Backend
orca linear status set ENG-23 --to 'In Progress'
orca linear comment add ENG-23 --body-file comment.md --write-id "$COMMENT_UUID"
orca linear comment edit "$COMMENT_UUID" --body-file revised.md
```

목록·검색은 이전 응답의 `endCursor`를 `--cursor`로 전달해 이어 읽습니다. 상태 이름은 해당 이슈의 팀에서 하나로 결정돼야 합니다. 댓글에 답할 때는 `--reply-to <댓글 UUID>`를 지정합니다. 댓글 작성에 고정한 `--write-id`를 재사용하면 응답이 유실되었을 때 이슈·부모·본문을 대조해 기존 댓글을 확인할 수 있습니다. [Linear GraphQL API](https://linear.app/developers/graphql)

## 실행형 플러그인

```sh
orca plugin worker install --path /path/to/hello-orca
orca plugin worker show hello-orca
orca plugin worker show hello-orca --snapshot
orca plugin worker run hello-orca hello-ping
orca plugin worker list
orca plugin worker remove hello-orca
```

설치는 v2 `orca-plugin.json`의 `execution: trusted-worker`를 확인하고 패키지 안의 UTF-8 `.js`·`.mjs` 모듈을 프로필에 저장합니다. 결과의 `snapshotId`는 직렬화한 매니페스트와 모듈 경로·내용의 SHA-256 식별자입니다. 원본 폴더를 옮기거나 수정해도 실행에는 설치한 버전을 사용합니다. 변경 사항은 같은 경로에서 다시 설치하면 적용되며 저장한 키·값도 유지됩니다. 이전 버전에서 설치한 단일 파일 워커도 바로 실행할 수 있습니다. 이 워커의 `snapshotId`는 재설치할 때 발급됩니다.

정적 `import`·`export … from`과 동적 `import()`는 현재 모듈의 `./` 또는 `../` 상대 경로로 패키지 안에서만 연결합니다. 확장자를 생략하면 `.js`, `.mjs`, `/index.js`, `/index.mjs` 순서로 찾습니다. 설치 시 QuickJS가 진입점의 정적 의존성을 컴파일합니다. 동적으로만 불러오는 모듈은 처음 사용할 때 컴파일합니다. 배포하려는 TypeScript 소스는 미리 JavaScript로 변환하세요. 숨김 항목과 `node_modules`는 수집에서 제외하며, 패키지 루트와 수집 대상에는 심볼릭 링크를 사용할 수 없습니다. 모듈은 최대 128개, 파일당 1 MiB, 합계 4 MiB입니다. 디렉터리 순회는 깊이 24단계와 항목 2,048개로 제한됩니다.

명령을 실행할 때 Rust 호스트가 QuickJS를 시작합니다. `--args`에는 JSON을 받을 수 있습니다. `workspace:read`는 등록 프로젝트·워크트리 목록 조회, `storage:own`은 플러그인의 영구 키·값 저장소를 허용합니다. 명령 실패 시 저장소 변경을 되돌립니다. 제거하면 해당 플러그인의 상태도 삭제됩니다.

워커가 `settings:own` 권한을 선언하면 `orca.settings.get()`과 `set(key, value)`로 설정을 읽고 저장합니다. `contributes.settings`에 선언한 키에는 매니페스트의 기본값, 자료형, 열거 값, 숫자 범위, 문자열 길이를 적용합니다. 운영자도 CLI에서 선언된 키를 조회·변경·복원할 수 있습니다.

```sh
orca plugin worker setting hello-worker-panel
orca plugin worker setting hello-worker-panel suggestionOrder --value '"reversed"'
orca plugin worker setting hello-worker-panel suggestionOrder --reset
```

설정은 플러그인별로 일반 저장소와 별도로 보관합니다. 같은 플러그인을 재설치하면 설정이 유지되고, 실패한 워커 호출은 설정과 저장소의 변경을 함께 되돌립니다. 워커가 직접 저장한 미선언 키는 워커 내부에서 읽을 수 있습니다. `settings.onDidChange`와 `storage.onDidChange`는 같은 실행 중 발생한 변경을 전달합니다.

매니페스트에 선언한 이벤트는 `orca plugin worker emit <플러그인> <이벤트> --payload '<JSON>'`으로 전달할 수 있습니다. `orca worktree create`는 워크트리가 생성된 뒤 권한을 가진 구독자에게 `workspace.created`를 전달합니다. 실행 시간은 호출당 2초, QuickJS 힙은 48 MiB, 저장소는 플러그인당 5 MiB입니다. 헤드리스 SDK가 제공하는 메서드는 `sdk.host.has`로 확인할 수 있습니다. Node.js 모듈, 네트워크, 파일시스템과 UI 패널을 요구하는 플러그인은 추가 이식이 필요합니다.

원격 파일·터미널은 호스트의 공유 옵션을, 대화·예약·이벤트 트리거는 세션 CLI를 사용합니다. [원격 호스트](../orca-host/README.md) · [세션과 봇](../orca-sessions/README.md)

## Jira Cloud

한 프로세스에서 한 Jira Cloud 사이트를 사용합니다. `JIRA_SITE`에 `https://<tenant>.atlassian.net`, `JIRA_EMAIL`과 `JIRA_API_TOKEN`에 Atlassian 계정 이메일과 API 토큰을 설정하세요. 범위를 지정해 발급한 토큰에는 `JIRA_CLOUD_ID`도 설정합니다. CLI가 사이트에서 Cloud ID를 확인한 뒤 Atlassian 게이트웨이로 인증 요청을 보냅니다. `--site`로 구성한 사이트와 명령의 대상이 일치하는지 확인할 수 있습니다. [Atlassian API 토큰](https://support.atlassian.com/atlassian-account/docs/manage-api-tokens-for-your-atlassian-account/)

```sh
orca jira connection --json
orca jira list --filter assigned --limit 20 --json
orca jira search 'project = ENG ORDER BY updated DESC'
orca jira project list
orca jira project types --project ENG
orca jira project fields --project ENG --type 10001
orca jira create --project ENG --type 10001 --title '로그인 오류' --body-file details.txt
orca jira issue ENG-123 --json
orca jira status list ENG-123
orca jira status set ENG-123 --to 'In Progress'
orca jira assignee list ENG-123 --query kim
orca jira assignee set ENG-123 --to-id "$JIRA_ACCOUNT_ID"
orca jira priority list
orca jira priority set ENG-123 --to-id 2
orca jira comment list ENG-123
orca jira comment add ENG-123 --body-file -
orca jira label add ENG-123 --label backend --label urgent
```

목록 필터는 `assigned`, `reported`, `done`, `all`입니다. `all`은 접근 가능한 프로젝트의 미완료 이슈를 조회합니다. 이슈 목록과 JQL 검색은 응답의 `nextPageToken`을 `--cursor`에 전달해 다음 페이지를 읽습니다. 프로젝트·메타데이터·댓글·사용자·우선순위 목록은 `--start`와 `--limit`을 사용합니다. `--json`은 `result` 아래에 Jira 응답을 담습니다. [Jira Cloud 이슈 검색](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-search/)

생성 시 `--fields-json`으로 사이트별 추가 필드를 전달합니다. 계정 ID 또는 계정 ID 배열을 담은 항목은 `--user-field <필드 이름>`으로 지정하세요. 본문은 최대 64 KiB이며 줄 단위의 일반 텍스트를 Atlassian Document Format 문단으로 저장합니다. `status set --to-id`로 전환 ID를 직접 고를 수 있습니다. 담당자와 우선순위는 `clear`로 지웁니다. `label add`와 `label rm`은 지정한 항목만 수정합니다. `label set`은 목록 전체를 교체합니다.

필드 변경과 상태 전환은 Jira에서 변경된 값을 다시 읽어 확인합니다. 이슈와 댓글 작성은 발급된 ID를 반환합니다. 전송 중 연결이 끊기거나 응답에서 변경을 확인할 수 없으면 명령이 실패합니다. 같은 쓰기를 다시 실행하기 전에 Jira에서 결과를 확인하세요. [Jira Cloud 이슈 API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/)

## GitLab 이슈와 병합 요청

`orca gitlab`은 선택한 등록 Git 작업 트리의 `origin`에서 GitLab.com 그룹/하위 그룹과 프로젝트를 읽습니다. 기본 작업 트리는 현재 디렉터리이며 `--worktree PATH`로 선택할 수 있습니다. 공개 API는 익명으로 조회할 수 있습니다. 비공개 프로젝트 조회와 쓰기에는 해당 작업 권한이 있는 `GITLAB_TOKEN` 환경 변수를 사용합니다.

```sh
orca gitlab issue list --state opened --page 1 --limit 20 --json
orca gitlab issue show '#42'
orca gitlab issue create --title '빌드 수정' --body-file ./description.md
orca gitlab issue comment '#42' --body-file -
orca gitlab issue discussions '#42' --page 1

orca gitlab mr list --state merged --search release
orca gitlab mr show '!37'
orca gitlab mr comment '!37' --body-file ./comment.md
orca gitlab mr discussions '!37' --page 1
orca gitlab mr discuss '!37' --body-file ./discussion.md
orca gitlab mr inline '!37' --base-sha "$base" --start-sha "$start" --head-sha "$head" \
    --path src/lib.rs --line 12 --body-file ./review.md
orca gitlab mr reply '!37' "$discussion_id" --body-file ./reply.md
orca gitlab mr resolve '!37' "$discussion_id"
orca gitlab mr merge '!37' --sha "$head" --squash
```

`orca gitlab mr pipeline 42 --sha "$MR_HEAD_SHA" --json`은 현재 MR에서 선택한 파이프라인의 결과와 작업·트리거 상태를 반환합니다. `mr checks`도 같은 명령입니다. 소스 프로젝트에서 실행한 포크 파이프라인은 MR이 지정한 프로젝트 ID에서 조회합니다. 병합 결과나 병합 열차에서 생성된 커밋은 `headSha`와 `pipeline.sha`로 구별됩니다. 작업에는 GitLab 상태와 `allowFailure`가 포함되고, 트리거에는 하위 파이프라인의 ID와 상태가 표시됩니다. 하위 파이프라인의 개별 작업과 로그는 조회하지 않습니다. 작업과 트리거는 각각 최대 1,000개까지 조회합니다. 조회 도중 MR의 head나 선택된 파이프라인이 바뀌면 새 조회가 필요합니다. [GitLab 파이프라인 API](https://docs.gitlab.com/api/pipelines/) · [GitLab 작업 API](https://docs.gitlab.com/api/jobs/)

이슈와 병합 요청은 해당 프로젝트의 `iid`로 선택합니다. 같은 프로젝트의 HTTPS 이슈·work_items·merge_requests 링크도 사용할 수 있습니다. 목록과 토론 페이지는 `items`, `nextPage`, 그리고 GitLab이 제공한 `totalCount`와 `totalPages`를 반환합니다. 기본 20건, 최대 100건입니다. 페이지 헤더가 없을 때 가득 찬 페이지의 다음 번호를 제시합니다. 토론에는 GitLab 원본의 문자열 `id`와 개별 `notes`가 들어 있습니다. 답글과 해결에는 토론 ID를 사용하고 `--unresolve`로 토론을 다시 엽니다. [GitLab 토론 API](https://docs.gitlab.com/api/discussions/)

줄 리뷰에는 `mr show`의 `diff_refs.base_sha`, `start_sha`, `head_sha` 세 값과 새 파일의 줄 번호를 전달합니다. 이름이 바뀐 파일에는 `--old-path`를 사용할 수 있습니다. 병합은 소스 커밋 SHA를 필수로 보내며, 소스 브랜치가 움직여 GitLab이 충돌을 반환하면 종료합니다. `--squash`는 squash를 요청하고 기본 병합 방식은 GitLab 프로젝트 설정을 따릅니다. 자체 호스팅, 별도 리베이스, 자동 병합 예약은 이 명령의 지원 범위 밖입니다. 요청 본문은 항목당 64 KiB, 응답은 8 MiB이며, 변경 요청을 자동 재시도하거나 다른 URL로 리디렉션하지 않습니다. [GitLab 병합 요청 API](https://docs.gitlab.com/api/merge_requests/)
