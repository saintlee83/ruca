# 앱 없이 사용하는 ruca CLI

`cargo headless-release`로 만든 `ruca`, `ruca-host`, `ruca-remote`, `ruca-session`을 사용합니다. 로컬 테스트용 프로필은 `RUCA_HOME`에 별도의 절대 경로를 지정합니다. Git 명령의 기본 작업공간은 현재 디렉터리를 포함하는 등록된 워크트리입니다. [프로필과 빌드](../../BUILD.md)

## 프로젝트와 워크트리

`ruca repo create`는 새 디렉터리에 Git 저장소와 첫 커밋을 만듭니다. Git 작성자 이름과 이메일이 필요합니다. `--kind folder`는 일반 폴더를 만들며, `ruca repo clone`은 HTTPS·SSH URL 또는 로컬 체크아웃을 받아 새 프로젝트로 등록합니다. 같은 원본을 이미 등록한 복제 경로에 다시 지정하면 체크아웃·작업 파일·프로젝트 설정을 유지합니다. 로컬 원본은 절대 경로, 네트워크 원본은 저장한 URL과 대조합니다. 여러 origin 주소, 다른 저장소, 미등록 대상은 덮어쓰지 않습니다.

복제할 상위 경로를 지정하면 URL이나 로컬 저장소의 마지막 이름에서 `.git`을 뺀 이름을 사용합니다. `check-clone-target`은 같은 원본의 등록된 복제본을 재사용할 수 있는지 확인합니다. 이름이 겹치면 소유자나 그룹 이름을 붙인 후보를 먼저 확인하고, 이어서 2부터 21까지의 번호를 확인합니다. 등록하지 않은 기존 폴더는 비어 있어도 점유된 것으로 표시합니다. 검사와 실행 사이에 생긴 파일이나 폴더도 그대로 보존합니다.


`ruca repo default-create-parent`로 새 프로젝트의 상위 경로를 확인합니다. 기본값은 현재 호스트 사용자 홈의 `ruca/projects`입니다. `--set /absolute/path`로 프로필별 경로를 저장하고 `--reset`으로 기본값을 복원합니다. `ruca repo create --name demo`는 그 아래에 프로젝트를 생성합니다. 페어링하거나 SSH로 접속한 클라이언트는 `ruca-remote default-create-parent`로 호스트에 설정된 경로를 읽을 수 있습니다.

```sh
ruca repo check-target --path demo
ruca repo clone --url "$SOURCE" --path demo
ruca repo check-clone-target --url "$SOURCE" --destination "$HOME/projects"
ruca repo clone --url "$SOURCE" --destination "$HOME/projects" --folder-name demo-copy
ruca repo settings --repo demo set-base main
ruca repo settings --repo demo save-preset rust crates
ruca worktree create --repo demo --name review --path review --sparse-preset rust
ruca worktree metadata --worktree review --name "리뷰" --pinned true
ruca worktree activate --worktree review
ruca reference add https://github.com/example/demo/pull/7 --worktree selected
ruca reference select https://github.com/example/demo/pull/7 --worktree selected
ruca reference deselect https://github.com/example/demo/pull/7 --worktree selected
ruca reference find https://github.com/example/demo/pull/7
ruca worktree set-parent --worktree review --parent demo
ruca worktree lineage --repo demo
ruca worktree preview-removal --worktree review
ruca doctor --worktree selected
```

`ruca worktree remove --worktree <경로> --expect-head <전체 SHA>`는 미리 확인한 연결 체크아웃을 제거하고 Git 브랜치는 보존합니다. 기본 체크아웃, 분리된 HEAD, 미커밋·미추적·무시 파일 또는 하위 작업공간이 있으면 중단합니다. 폴더에 있는 파일을 유지하면서 목록에서만 숨기려면 `worktree archive`를 사용합니다.

`ruca project group scan <루트>`로 하위 저장소를 찾고 `ruca project group import --root <루트> --group <이름> <상대경로>...`로 선택한 항목을 가져옵니다. 원격 로그인에서도 ruca를 실행할 수 있으면 `ruca project group scan --environment lab -- /srv/projects`로 같은 검사를 SSH에서 수행합니다. 원격에서 찾은 경로는 `ruca project group import --environment lab --root /srv/projects --group Backend -- api jobs`로 그 SSH 로그인 계정의 Ruca 카탈로그에 등록합니다. `--group`을 생략하면 프로젝트만 등록하고, 같은 선택을 재시도하면 기존 등록과 그룹을 재사용합니다. 호스트와 키를 검증한 SSH 연결에서 루트·선택·그룹 이름은 JSON 표준 입력으로 전달합니다. 가져오기는 응답을 최대 60초 기다립니다. 응답이 끊긴 경우 같은 선택으로 재시도할 수 있습니다. 원격 CLI가 현재 루트를 다시 스캔하고 1~100개의 선택이 모두 유효할 때 카탈로그를 한 번 갱신합니다. 로컬 프로젝트 카탈로그는 그대로 유지됩니다. `ruca project group check-hooks GROUP_ID`는 지정된 그룹의 상위 폴더에서 `orca.yaml`의 setup·archive·이슈 명령을 읽습니다. 명령은 실행하지 않습니다. `group move`와 `group update-many`는 같은 로컬 카탈로그를 변경합니다. `ruca repo reorder`에는 전체 프로젝트 경로를 원하는 순서로 지정합니다.

등록한 SSH 환경에서 폴더와 숨김 파일을 보려면 `ruca environment browse lab /work --json`을 실행합니다. 경로를 생략하면 원격 홈을 조회합니다. 원격 Windows에서는 `--windows`로 PowerShell을 선택합니다. 이 명령은 저장된 SSH 로그인과 OpenSSH의 호스트 키를 사용합니다. 한 디렉터리에서 UTF-8 항목 4,096개, 응답 1 MiB까지 읽습니다. 파일 이름에 줄바꿈이 있어도 JSON 항목 하나로 전달합니다.

등록된 일반 폴더의 이름·경로·그룹·메모·고정·읽지 않음·보관 상태는 `ruca folder list --json`으로 조회합니다. 폴더를 옮기거나 지워도 등록된 행은 남습니다. 목록의 ID는 `ruca folder path-status --id "$FOLDER_ID"`, 그룹의 기본 경로는 `ruca folder path-status --group "$GROUP_ID"`로 확인합니다. 소유자는 `--path /absolute/path`로 로컬 경로를 직접 조회할 수도 있습니다. 정상 디렉터리는 `exists: true`, 사라진 경로는 `missing`, 같은 자리에 있는 일반 파일은 `not-directory`입니다. 경로가 링크로 바뀌었거나 읽을 수 없는 경우에는 `unavailable`입니다.

## Git 인덱스와 커밋

```sh
ruca repo add --path .
ruca git status
ruca git status --line-stats --ignored
ruca git status --submodule modules/example --json
ruca git status --branch-line-total-merge-base "$BASE_COMMIT" --json
ruca git mutation-in-flight
ruca git conflict-operation
ruca git diff
ruca git branches
ruca git history --limit 20 --path src/main.rs
ruca git blame src/main.rs --start 10 --end 15
ruca git commit-diff "$COMMIT_SHA" --path src/main.rs
ruca git stage -- 'src/array[1].rs' README.md
ruca git stage --scope tracked
ruca git stage --scope all
ruca git diff --staged
ruca git unstage -- README.md
ruca git commit -m 'Handle an empty array'
```

경로는 워크트리 루트 기준이며 대괄호와 별표도 파일 이름으로 취급합니다. 다른 등록 경로를 선택할 때는 `--worktree <경로>`를 지정합니다. 커밋은 현재 인덱스와 저장소의 Git 훅·서명 설정을 사용합니다. 여러 줄 메시지는 `-F <파일>` 또는 `-F -`로 전달합니다.

`ruca git fetch`, `pull --ff-only`, `push`는 등록된 저장소의 원격을 사용합니다. `fork-sync --expected-upstream OWNER/REPO`는 원본을 확인하고 포크의 기본 브랜치를 fast-forward합니다. `remote-commit-url`과 `remote-file-url`은 GitHub·GitLab·Bitbucket 공유 링크를 만듭니다. `ruca agent version <에이전트>`는 설치된 런처의 버전을 조회합니다.

## 로컬 브랜치와 충돌 해결

`--worktree`로 등록된 체크아웃을 지정합니다. 생략하면 현재 프로젝트를 사용합니다. 브랜치를 만들거나 fast-forward, cherry-pick, revert를 실행할 때에는 전체 커밋 ID를 전달합니다. `--json`은 결과 커밋 ID를 돌려줍니다.

```sh
ruca git branch-create review --start "$base_oid"
# 데스크톱 페어링에서 호스트가 --create-git-branches로 승인한 프로젝트
ruca-remote git-create-branch --environment dev --worktree /projects/example --name review/topic --start "$base_oid"
ruca-remote git-switch-branch --environment dev --worktree /projects/example --name review/topic
ruca git switch review
ruca git fast-forward "$tip_oid"
ruca git merge "$tip_oid"
ruca git rebase "$new_base_oid"
ruca git cherry-pick "$change_oid"
ruca git revert "$change_oid"
ruca git detach "$base_oid"
```

충돌이 나면 Git이 작업 파일과 인덱스에 충돌을 기록합니다. 수정한 파일을 `ruca git stage <경로>`로 스테이징하고 `ruca git sequencer cherry-pick continue`로 마무리합니다. 중단하려면 `ruca git sequencer cherry-pick abort`를 사용합니다. 작업에 따라 `sequencer` 뒤에 `merge`, `rebase`, `cherry-pick`, `revert`를 지정합니다. 일반 Git의 로컬 변경 보호, 워크트리 점유 검사, 훅과 서명 설정이 적용됩니다.

`resolve-conflict`는 지정한 파일의 현재 충돌을 확인하고 인덱스에 해결 결과를 기록합니다. 양쪽에서 수정하거나 추가한 파일은 먼저 작업 파일을 편집한 뒤 `mark_resolved`로 그 내용을 스테이징합니다. 수정과 삭제가 충돌할 때 `keep_file`은 현재 파일을 보존하고, `keep_deletion`은 그 파일을 제거하고 삭제 결정을 기록합니다. 이미 사라진 삭제 후보도 선택할 수 있습니다.

```sh
ruca git resolve-conflict --resolution mark_resolved -- 'src/merge [1].rs'
ruca git resolve-conflict --resolution keep_file -- notes.md
ruca git resolve-conflict --resolution keep_deletion -- old.md
```

각 호출은 파일 하나를 처리합니다. 다른 작업자가 해결했거나 Git 인덱스에 쓰는 중이면 현재 상태를 다시 확인합니다. 경로는 체크아웃 루트 기준이며 경로의 중간에 있는 링크, 디렉터리 자체와 서브모듈은 거부합니다. 해결할 파일을 모두 확인한 뒤 필요한 시점에 `ruca git sequencer ... continue`를 직접 실행합니다. 비정상 종료 뒤에는 쓰기 프로세스의 종료 여부와 워크트리의 `index.lock`을 확인합니다. 삭제 도중 남은 `.ruca-resolution-*/saved`는 그 파일의 복구 사본입니다. [원본 해결 선택 계약](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/source-control/listing/source-control-entry-actions.ts#L27)

`mutation-in-flight`는 같은 Ruca 프로필에서 선택한 워크트리를 변경 중인 CLI·데스크톱 명령이 있으면 `true`를 출력합니다. 여러 명령이 겹치면 마지막 명령이 끝날 때까지 유지되며 프로세스가 종료되면 OS가 잠금을 해제합니다. 별도로 시작한 Git 명령과 그 명령이 남긴 `index.lock`은 이 상태에 포함되지 않습니다. `conflict-operation`은 해당 워크트리에서 진행 중인 작업을 `merge`, `rebase`, `cherry-pick`, `revert`로 표시합니다. 해당 작업을 식별할 수 없으면 `unknown`입니다.

## Git 원격 저장소와 작업 파일

등록된 체크아웃에서 \`ruca git fetch --remote origin\`, \`ruca git pull --ff-only\`, \`ruca git push --remote origin --branch feature\`를 실행합니다. 강제 갱신은 \`--force-with-lease\`로 지정하며 마지막으로 가져온 원격 참조를 확인합니다. \`ruca git fork-sync --expected-upstream OWNER/REPO\`는 설정한 GitHub upstream을 확인하고 origin의 기본 브랜치를 fast-forward할 수 있을 때만 갱신합니다.

`ruca git remote-commit-url <커밋>`과 `ruca git remote-file-url src/lib.rs --line 12 --end-line 18`은 로컬 참조에서 GitHub·GitLab·Bitbucket 공개 원본 링크를 만듭니다. `ruca git submodule-status <경로> [--staged]`은 초기화된 서브모듈의 변경을 읽습니다. JSON의 작업 상태에는 자식 HEAD·브랜치·추적 상태가 포함되며, 부모가 가리키는 커밋 간 텍스트 변경에는 추가·삭제 줄 수가 표시됩니다. `ruca git at-risk-local-files`는 연결된 워크트리의 무시된 로컬 파일을 기본 체크아웃과 비교하며 `complete`가 검사 완료 여부를 나타냅니다. `ruca git discard -- <경로>…`는 추적 파일을 인덱스 내용으로 복원하고 지정한 미추적 파일과 디렉터리를 제거합니다. 이 제거에는 Git이 무시하는 파일도 포함됩니다.

`ruca git blame src/lib.rs`는 작업 중인 파일의 줄별 작성 정보를 표시합니다. 커밋된 HEAD를 기준으로 확인하려면 `ruca git blame src/lib.rs --committed --json`을 사용하세요. 결과에는 HEAD 원문, 커밋과 작성자, 연결된 줄 범위가 들어 있습니다. 이전 결과의 `headOid`를 `--known-head`로 전달하면 동일한 이력에서 `unchanged`를 반환합니다. 최초 커밋 전은 `unavailable`, HEAD에 없는 파일은 `untracked`이며 얕은 복제의 HEAD에는 `+shallow`가 붙습니다.


## API 계정 선택

`ruca account`는 Rust 프로필에서 GitHub, GitLab, Linear, Jira의 기본 계정을 서비스별로 선택합니다. `--token-env` 등에는 현재 프로세스가 읽을 **환경 변수 이름**을 지정합니다. 자격 증명은 API 요청 시 그 변수에서 읽으며 프로필 파일에는 변수 이름과 선택만 저장합니다.

```sh
ruca account set github work --token-env WORK_GITHUB_TOKEN
ruca account select github work
ruca pr list
ruca account set gitlab personal --token-env PERSONAL_GITLAB_TOKEN
ruca account set gitlab company --gitlab-host git.example.org:8443 --token-env COMPANY_GITLAB_TOKEN
ruca account set linear work --token-env WORK_LINEAR_KEY
ruca account set jira work --token-env WORK_JIRA_TOKEN --email-env WORK_JIRA_EMAIL --site-env WORK_JIRA_SITE
ruca account list --json
ruca account select jira work
ruca jira connection
ruca account select github --default
ruca account remove github work
```

선택한 계정의 변수가 누락되었거나 제어 문자를 포함하면 요청이 중단됩니다. Jira는 선택한 계정의 사이트·이메일·토큰을 함께 사용하며, Cloud ID를 쓰는 계정은 `--cloud-id-env`로 등록합니다. 계정을 등록만 하면 기존 기본값을 유지합니다. `select SERVICE --default`로 해당 서비스의 표준 환경으로 돌아갑니다. 선택된 계정을 삭제하려면 먼저 다른 계정이나 기본 환경을 선택합니다.

등록된 Git 저장소에는 서비스별 계정을 지정할 수 있습니다. `--repo`에는 등록한 기본 체크아웃 경로를 사용합니다. 연결 워크트리와 그 하위 디렉터리는 같은 지정을 사용합니다. 별개의 중첩 Git 저장소는 자체 계정을 선택합니다.

```sh
ruca account select github work --repo /projects/team
ruca account select jira work --repo /projects/team
ruca account list github --json
ruca pr list --worktree /projects/team-review
ruca jira connection --worktree /projects/team-review
ruca linear team list --worktree /projects/team-review
ruca account select github --default --repo /projects/team
```

GitHub PR·이슈와 GitLab 명령은 선택한 워크트리의 계정을 사용합니다. Linear·Jira는 현재 디렉터리의 저장소를 확인하며, `--worktree`로 다른 등록 체크아웃을 선택할 수 있습니다. 계정 선택 순서는 저장소 지정, 서비스의 프로필 기본 계정, 표준 환경 변수 순입니다. 선택된 계정의 환경 변수가 누락되면 요청이 실패합니다. `account list`의 `repositories`에는 저장소 경로와 지정한 계정 이름이 표시됩니다. `--default --repo PATH`는 저장소 지정을 해제합니다. 사용 중인 계정을 삭제하려면 해당 지정을 먼저 해제해야 합니다. `repo remove`는 그 저장소의 모든 서비스 지정을 함께 삭제합니다.

## 문서 게시와 공유 철회

`ruca artifact --worktree PATH publish --source-key KEY --file docs/file.md`는 등록된 작업 트리의 HTML 또는 Markdown 스냅샷을 로컬 프로필에 저장합니다. 호스트를 `--share-artifacts PATH`로 시작하면 페어링된 런타임에서 게시한 문서를 읽을 수 있습니다. `update`와 `unpublish`에는 문서 UUID와 확인한 리비전이 필요합니다. [명령 예시와 접근 범위](../orca-artifacts/README.md)

## GitHub PR 생성, 리뷰와 병합

```sh
ruca pr list
ruca pr create --base main --head feature/build --title 'Build headless tools' --body-file pr.md --draft
ruca pr show 42 --json
ruca pr checks 42 --commit "$PR_HEAD_SHA" --json
ruca pr edit 42 --title 'Build and test headless tools'
ruca pr diff 42
ruca pr reviews 42 --page 1
ruca pr comments 42 --json
ruca pr review 42 request-changes --commit "$PR_HEAD_SHA" --body-file review.md
ruca pr comment 42 --commit "$PR_HEAD_SHA" --path src/lib.rs --start-line 12 --line 15 --body-file note.md
ruca pr reply 42 123456 --body '다음 커밋에서 반영하겠습니다.'
```

`ruca pr close 42`와 `ruca pr reopen 42`로 열린 상태를 변경합니다. `ruca pr merge 42 --commit "$PR_HEAD_SHA" --method squash`는 검토한 커밋을 지정해 일반 PR을 병합합니다. `show --json`의 `head.sha`에서 해당 값을 확인합니다. 병합 방식은 `merge`, `squash`, `rebase`입니다. [GitHub PR API](https://docs.github.com/en/rest/pulls/pulls)

리뷰·댓글·답글은 선택한 GitHub.com origin의 PR에 게시됩니다. 리뷰 종류는 `approve`, `comment`, `request-changes`입니다. 인라인 댓글에는 대상 커밋의 전체 SHA와 diff의 파일 경로·줄 번호를 지정합니다. 삭제된 줄은 `--left`를 사용합니다. GitHub가 발급한 최상위 인라인 댓글 ID로 답글을 답니다. 리뷰·댓글 목록은 페이지당 최대 100개입니다. 인증은 해당 저장소 권한이 있는 `GH_TOKEN` 또는 `GITHUB_TOKEN`을 사용합니다. [GitHub 리뷰](https://docs.github.com/en/rest/pulls/reviews) · [GitHub 인라인 댓글](https://docs.github.com/en/rest/pulls/comments)

`ruca pr checks PR번호`는 조회를 시작할 때 PR의 head SHA를 확인하고, 같은 커밋의 체크 실행·기존 커밋 상태·실행이 없는 승인 대기 체크 스위트를 읽습니다. 같은 이름의 체크 실행과 커밋 상태는 `kind`와 숫자 ID로 구분합니다. JSON에는 커밋 SHA, 개별 결과, 통과·실패·대기·중립 건수가 들어갑니다. 공급자가 반환하면 시작·종료 시각과 같은 저장소의 GitHub Actions 실행 ID도 표시합니다. 조회 도중 PR의 head가 바뀌거나 페이지 건수가 맞지 않으면 새 조회가 필요합니다. 선택한 계정에는 해당 저장소의 PR, 체크 및 커밋 상태 읽기 권한이 필요합니다. 각 API 목록은 100개씩 최대 1,000개까지 읽습니다. 세분화된 토큰에 체크 API 접근 권한이 없고 Actions 읽기 권한이 있으면 같은 저장소·같은 head의 워크플로 최대 100개와 작업 최대 1,000개에서 실행 정보를 가져옵니다. [GitHub 체크 실행](https://docs.github.com/en/rest/checks/runs#list-check-runs-for-a-git-reference) · [커밋 상태](https://docs.github.com/en/rest/commits/statuses#get-the-combined-status-for-a-specific-reference) · [체크 스위트](https://docs.github.com/en/rest/checks/suites#list-check-suites-for-a-git-reference)

`ruca pr check-details 42 --check-run 123 --commit "$PR_HEAD_SHA" --json`은 선택한 GitHub 저장소·계정으로 체크의 설명, 처음 20개 주석과 GitHub Actions 작업·단계를 조회합니다. `--workflow-run ID`만 지정해도 됩니다. 두 ID를 함께 주면 같은 실행인지 확인합니다. `--check-name`과 정확히 일치하는 작업이 있으면 해당 작업만 표시합니다. 처음과 끝에 PR head를 확인하며, 전체 네트워크 요청은 25초로 제한됩니다. `--url`은 결과에 사용할 표시 주소입니다. [GitHub 체크 실행 및 주석](https://docs.github.com/en/rest/checks/runs) · [GitHub 워크플로 작업](https://docs.github.com/en/rest/actions/workflow-jobs)

첫 페이지의 작업은 최대 100개입니다. 실패·취소 등으로 끝난 작업 중 최대 5개에서 로그를 읽으며, 결과의 `logState`는 `available`, `empty`, `error`, `not_requested` 중 하나입니다. 발췌는 작업당 16 KiB 이내로 최근 200줄 또는 앞선 오류 주변과 최근 100줄을 담습니다. 로그 한 개의 다운로드 상한은 64 MiB입니다. 서명된 로그 다운로드 주소에는 GitHub API 토큰을 첨부하지 않습니다. GitHub가 저장소 확인, 체크 또는 Actions 읽기 권한을 요구할 수 있습니다. [로그 다운로드](https://docs.github.com/en/rest/actions/workflow-jobs#download-job-logs-for-a-workflow-run) · [GitHub 로그 서비스 도메인](https://docs.github.com/en/actions/reference/runners/github-hosted-runners#communication-requirements-for-github-hosted-runners)

GitHub Enterprise Server에서 체크 목록과 상세를 읽으려면 HTTPS 호스트와 전용 토큰의 환경변수 이름을 등록하고 해당 체크아웃에서 계정을 선택합니다.

```sh
ruca account set github corp --github-host git.example.org:8443 --token-env CORP_GH_TOKEN --github-log-host artifacts.example.org:9443
ruca account select github corp --repo /work/example
ruca pr checks 42 --worktree /work/example --json
ruca pr check-details 42 --worktree /work/example --check-run 123 --json
```

체크 요청은 등록한 호스트의 `/api/v3/repos/OWNER/REPO`로 향합니다. HTTPS Git origin은 호스트와 포트가 모두 일치해야 하며 SSH Git origin은 같은 서버에서 별도의 SSH 포트를 쓸 수 있습니다. `--github-log-host`는 Enterprise Actions가 서명된 로그를 별도 스토리지로 보낼 때 사용합니다. Ruca는 같은 HTTPS origin 또는 이 옵션으로 승인한 스토리지 origin으로 로그 리디렉션을 한 번 따릅니다. 새 요청에는 API 인증 헤더가 없습니다. 신뢰할 CA는 호스트 운영체제에 설치합니다. 계정에 호스트를 지정하지 않으면 GitHub.com을 선택합니다. Enterprise 지원 범위는 PR 체크 목록·상세 조회이며 갱신 요청은 매번 현재 PR head를 읽습니다. [GHES 워크플로 작업과 로그 API](https://docs.github.com/en/enterprise-server@3.20/rest/actions/workflow-jobs?apiVersion=2022-11-28) · [GHES Actions 로그 스토리지](https://docs.github.com/en/enterprise-server@3.19/admin/managing-github-actions-for-your-enterprise/getting-started-with-github-actions-for-your-enterprise/getting-started-with-github-actions-for-github-enterprise-server)



소유자는 `ruca profile github-check-refresh`로 PR 체크 타이머 설정을 확인합니다. `--cadence reduced`는 실행 중인 호스트에 곧바로 적용되며, `--reuse-seconds 30`을 함께 주면 같은 프로젝트·계정·PR의 `--reason swr` 조회가 최대 30초 동안 최근 목록을 반환합니다. 이 기간에 GitHub에서만 확인할 수 있는 접근 철회나 강제 푸시가 발생하면 다음 실시간 조회까지 알 수 없습니다. 기본값은 0초로, 매번 공급자 권한과 현재 PR head를 확인합니다. `--no-cache`와 `--user-refresh`는 공급자에게 다시 요청합니다. 상세 조회와 소유자 CLI는 계속 실시간으로 권한을 확인합니다. [페어링 호스트 설정](../orca-host/README.md#list-github-pr-checks-for-a-paired-project)

선택한 PR의 병합 대기열 상태는 다음과 같이 조회합니다.

```sh
ruca pr merge-queue 42 --worktree /work/example --commit "$PR_HEAD_SHA" --json
```

GitHub.com과 Enterprise Server에서 선택한 계정에 PR·기준 브랜치의 읽기 권한이 필요합니다. Ruca는 먼저 PR 번호와 기준 저장소·브랜치·head를 확인한 뒤 고정 GraphQL 조회에 그 값을 넘깁니다. 두 응답 사이에 PR 대상이나 head가 바뀌면 조회가 실패합니다. 결과의 `mergeQueueRequired`는 기준 브랜치에 대기열 또는 적용 중인 `MERGE_QUEUE` 규칙이 있으면 `true`입니다. 대기열이 없고 모든 규칙을 확인하면 `false`, 조회한 처음 50개 규칙이나 브랜치 정보로 판단할 수 없으면 `null`입니다. `autoMergeAllowed`, `autoMergeEnabled`, `mergeStateStatus`도 함께 표시합니다. [원본 브랜치 정책 판정](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/github/client/detect/repository-merge-metadata.ts) · [원본 PR 정보 형식](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/github/pull-requests/pull-request-types.ts)

`mergeQueueEntry`는 그 PR이 대기열에 있을 때 GitHub가 보고한 상태·순번·등록 시각·예상 대기 시간(초)을 담습니다. 대기열에 없는 PR은 `null`입니다. 서버가 GraphQL 필드를 지원하지 않거나 접근을 거부하면 호출은 실패합니다. [GitHub 병합 대기열 필드](https://docs.github.com/en/graphql/reference/pulls#mergequeueentry) · [GHES GraphQL 엔드포인트](https://docs.github.com/en/enterprise-server@3.20/graphql/guides/forming-calls-with-graphql#the-graphql-endpoint)

소유자는 등록한 GitHub 저장소에서 `ruca pr enqueue 12 --commit "$head" --worktree "$checkout"`로 해당 커밋을 대기열에 등록합니다. `ruca pr merge-queue 12 --commit "$head" --worktree "$checkout"`의 `mergeQueueEntry.id`를 확인한 뒤 `ruca pr dequeue 12 --commit "$head" --entry "$entry" --worktree "$checkout"`로 제거합니다. 두 명령은 선택 계정의 저장소 쓰기 권한, PR 번호·노드 ID·기준 브랜치·현재 head를 확인합니다. 이미 같은 head가 대기열에 있거나 제거하려는 PR이 이미 빠져 있으면 `changed: false`를 반환합니다. 등록은 GitHub에도 `expectedHeadOid`를 전송합니다. [GitHub 대기열 등록 API](https://docs.github.com/en/graphql/reference/pulls#enqueuepullrequestinput)

제거 API는 PR 노드 ID를 기준으로 처리합니다. Ruca는 요청 직전 사용자가 선택한 항목과 응답의 항목 ID·PR·head를 대조합니다. 그 사이 GitHub에서 항목이 교체될 수 있습니다. 이때나 응답 유실 시에는 결과 미확인 오류가 표시되므로 현재 대기열을 다시 조회하세요. 성공 결과의 `entryId`는 등록 또는 제거된 항목을 가리킵니다. 페어링 대기열 조회 권한은 읽기 전용입니다. [GitHub 대기열 제거 API](https://docs.github.com/en/graphql/reference/pulls#dequeuepullrequestinput)

PR 리뷰어는 GitHub 사용자 이름과 팀 슬러그로 추가하거나 해제합니다. 스레드와 반응에는 GitHub GraphQL 노드 ID를 전달합니다. CLI가 해당 노드의 PR을 확인한 뒤 변경합니다. 실패한 체크를 다시 실행할 때는 PR의 현재 head SHA와 같은 체크 스위트를 가진 워크플로를 선택합니다. 여러 잡이 같은 워크플로에 속하면 요청은 한 번입니다. 일부 재실행만 접수되면 오류에 그 목록이 표시됩니다. [GitHub 리뷰 요청 API](https://docs.github.com/en/rest/pulls/review-requests) · [GitHub Actions 재실행 API](https://docs.github.com/en/rest/actions/workflow-runs)

```sh
ruca pr reviewers 42
ruca pr request-reviewers 42 --user octocat --team backend
ruca pr remove-reviewers 42 --user octocat
ruca pr ready 42
ruca pr draft 42
ruca pr viewed 42 src/lib.rs
ruca pr thread 42 "$THREAD_NODE_ID" --reopen
ruca pr reaction 42 "$COMMENT_NODE_ID" heart
ruca pr auto-merge 42 --commit "$PR_HEAD_SHA" --method squash
ruca pr disable-auto-merge 42
ruca pr rerun-checks 42 --commit "$PR_HEAD_SHA" --failed-only
ruca pr for-branch feature/build --owner my-fork
ruca pr file 42 src/lib.rs --commit "$PR_HEAD_SHA"
```

`pr project`는 선택한 작업 트리의 계정으로 GitHub Projects v2를 조회합니다. Enterprise Server에서는 저장소에 지정한 계정의 `--github-host`와 체크아웃의 origin이 일치해야 하며, 해당 호스트의 `/api/graphql`을 사용합니다. 기본 소유자는 저장소 소유자이며 조직이나 사용자 로그인은 `--owner`로 지정합니다. `items --view`는 저장된 뷰의 필터를 읽어 서버 검색에 적용합니다. 최상위 목록은 `--cursor`로 이어 읽습니다. 아이템별 필드 값은 처음 50개이며 응답에 다음 페이지 여부를 표시합니다. [GitHub Projects GraphQL 가이드](https://docs.github.com/en/issues/planning-and-tracking-with-projects/automating-your-project/using-the-api-to-manage-projects)

```sh
ruca pr project list --owner my-org
ruca pr project show 4 --owner my-org
ruca pr project views 4 --owner my-org
ruca pr project view 4 2 --owner my-org
ruca pr project fields 4 --owner my-org
ruca pr project items 4 --owner my-org --view 2 --limit 25
ruca pr project set-field 4 ITEM_ID FIELD_ID --owner my-org --value '{"number":3.5}'
ruca pr project clear-field 4 ITEM_ID FIELD_ID --owner my-org
ruca pr project labels --worktree /projects/example
ruca pr project assignees --worktree /projects/example --seed-login current-assignee
ruca pr project issue-types --worktree /projects/example
ruca pr project set-issue-type 42 ISSUE_TYPE_ID --worktree /projects/example
ruca pr project clear-issue-type 42 --worktree /projects/example
```

Issue types are scoped to the checkout's repository and account. The list returns up to 50 IDs, names, colors and descriptions. Assignment and clearing require GitHub's `viewerCanType` permission on the selected issue. Set accepts an enabled type from that repository. Ruca verifies the repository and issue IDs, rechecks the account and origin before sending one mutation, and checks the issue type in the returned issue. A GitHub Enterprise version missing the repository issue types field returns an empty list after a separate visibility check. Authentication and permission failures remain errors. [GitHub issue objects and mutations](https://docs.github.com/en/graphql/reference/issues)


선택한 프로젝트에서 조회한 아이템 ID와 필드 ID를 사용합니다. 이 작업에는 해당 프로젝트의 쓰기 권한이 필요합니다. 변경 전에 소유자·프로젝트 번호와 두 ID의 소속을 확인합니다. `set-field`는 `text`, `number`, `date`, `singleSelectOptionId`, `multiSelectOptionIds`, `iterationId` 중 하나가 든 JSON 객체를 받습니다. 날짜 형식은 `YYYY-MM-DD`입니다. 선택 항목 ID는 `project fields`에서 확인합니다. [GitHub Projects 공식 문서](https://docs.github.com/en/graphql/reference/projects)

## GitHub 이슈

```sh
ruca issue list --state open --limit 25 --json
ruca issue show 12
ruca issue upload-attachment screenshot.png --repository OWNER/REPO
ruca issue create --title 'Cache empty builds' --body-file issue.md
ruca issue edit 12 --title 'Cache empty release builds'
ruca issue comments 12 --page 2
ruca issue comment 12 --body-file comment.md
ruca issue close 12
ruca issue reopen 12
```

PR 명령과 같은 등록 워크트리와 GitHub 인증을 사용합니다. 목록은 GitHub가 준 한 페이지에서 이슈만 반환합니다. PR이 섞인 페이지에서는 항목 수가 `--limit`보다 작을 수 있습니다. JSON의 `nextPage`로 다음 페이지를 확인합니다. 수정이나 댓글 작성 전에 대상 번호가 실제 이슈인지 확인합니다. [GitHub 이슈 API](https://docs.github.com/en/rest/issues/issues) · [이슈 댓글 API](https://docs.github.com/en/rest/issues/comments)

`ruca issue upload-attachment`는 GitHub.com에 최대 10 MiB의 PNG·JPEG·GIF·WebP·SVG 파일을 올리고 이슈나 PR 본문에 넣을 URL을 반환합니다. 기본 대상은 선택한 체크아웃의 `origin`이며, `--upstream`이나 `--repository OWNER/REPO`로 지정할 수 있습니다.

`ruca issue labels`, `assignees`, `test-connection`, `rate-limit`은 선택한 계정과 저장소의 라벨, 담당자 후보, 로그인과 API 할당량을 확인합니다. `work-item`은 이슈와 PR을 종류별로 페이지 조회하고 갱신 시각순으로 합칩니다. 검색어는 제목의 단어이며 각 종류의 GitHub 검색 결과는 처음 1,000개까지 페이지 조회할 수 있습니다. 한 소스가 실패하면 `complete`, `errors`, `counts`에 그 상태가 남습니다. [GitHub 검색 API](https://docs.github.com/en/rest/search/search)

```sh
ruca issue work-item source --upstream
ruca issue work-item count --state open --query 'build'
ruca issue work-item list --repository my-org/project --page 1 --limit 20
ruca issue work-item show 42 --kind pr
```

## Linear

선택한 계정 또는 기본 환경의 `LINEAR_API_KEY`로 연결합니다. 이슈 키·UUID·Linear 이슈 URL로 조회할 수 있습니다.

```sh
ruca linear issue ENG-23 --comments
ruca linear list --filter assigned --team ENG --limit 25 --json
ruca linear search 'build failure'
ruca linear team list
ruca linear team states --team ENG
ruca linear team members --team ENG
ruca linear team labels --team ENG
ruca linear project list --query Backend
ruca linear status set ENG-23 --to 'In Progress'
ruca linear comment add ENG-23 --body-file comment.md --write-id "$COMMENT_UUID"
ruca linear comment edit "$COMMENT_UUID" --body-file revised.md
```

목록·검색은 이전 응답의 `endCursor`를 `--cursor`로 전달해 이어 읽습니다. 상태 이름은 해당 이슈의 팀에서 하나로 결정돼야 합니다. 댓글에 답할 때는 `--reply-to <댓글 UUID>`를 지정합니다. 댓글 작성에 고정한 `--write-id`를 재사용하면 응답이 유실되었을 때 이슈·부모·본문을 대조해 기존 댓글을 확인할 수 있습니다. [Linear GraphQL API](https://linear.app/developers/graphql)

이슈 생성에는 팀 UUID, 프로젝트 생성에는 한 개 이상의 팀 UUID가 필요합니다. 생성 명령은 쓰기 UUID를 전송하고, 응답을 확인할 수 없을 때 같은 UUID의 레코드를 한 번 조회합니다. 같은 요청을 나중에 확인하려면 `--write-id`로 UUID를 지정해 두세요. 관계·댓글 삭제는 해당 이슈에 속한 레코드인지 먼저 확인합니다. 사용자 정의 뷰는 이슈와 프로젝트 유형을 구분합니다. [Linear GraphQL API](https://linear.app/developers/graphql)

```sh
ruca linear test-connection
ruca linear create --team "$TEAM_UUID" --title '빌드 수정' --priority 2 --write-id "$WRITE_UUID"
ruca linear update ENG-7 --title '릴리스 빌드 수정' --unassign
ruca linear update ENG-7 --estimate 3 --due-date 2028-02-29
ruca linear update ENG-7 --clear-estimate --clear-due-date
ruca linear project create --name '릴리스' --team "$TEAM_UUID"
ruca linear project show "$PROJECT_UUID"
ruca linear project issues "$PROJECT_UUID"
ruca linear view list issue
ruca linear view items "$VIEW_UUID" issue --limit 30
ruca linear relation add ENG-7 blocked-by ENG-8
ruca linear relation remove ENG-7 "$RELATION_UUID"
ruca linear attach-link ENG-7 https://example.org/plan --title '계획'
ruca linear comment delete ENG-7 "$COMMENT_UUID"
```

## 워크스페이스 스킬

\`ruca skills inspect <폴더>\`는 \`SKILL.md\`와 함께 배포할 파일을 읽고 \`sha256\`을 반환합니다. 아래에서 \`$new\`는 검사한 원본의 해시이고 \`$old\`는 설치 목록에 기록된 해시입니다.

\`\`\`sh
ruca skills --worktree "$repo" install ./release-notes --hash "$new"
ruca skills --worktree "$repo" list
ruca skills --worktree "$repo" update ./release-notes --hash "$new" --expected "$old"
ruca skills --worktree "$repo" remove release-notes --expected "$new"
\`\`\`

등록된 활성 워크스페이스의 \`.agents/skills/<이름>/\`이 설치 대상이며 Codex가 프로젝트 스킬을 찾는 경로입니다. 이 프로필로 설치한 항목만 갱신·제거할 수 있습니다. 두 작업 모두 대상의 파일을 다시 읽어 로컬 수정 사항이나 직접 설치한 폴더를 보존합니다. 교체 중 중단되어 이전 버전이 대기 중이면 다음 갱신·제거에서 복구를 시도합니다. 프로세스가 준비 단계에서 강제 종료되면 \`.agents/.ruca-managed-skills/\`에 비공개 임시 폴더가 남을 수 있습니다.

\`SKILL.md\`의 UTF-8 frontmatter에는 소문자 영문·숫자·하이픈으로 된 \`name\`과 \`description\`이 필요합니다. 번들은 파일당 1 MiB, 전체 4 MiB, 최대 256개 항목과 12단계의 경로를 지원합니다. 경로는 이식 가능한 ASCII 이름으로 제한하며 숨김 파일, 링크, 특수 파일과 비어 있는 하위 디렉터리는 거부합니다. 복사한 파일에는 원본의 실행 권한을 부여하지 않습니다. 설치 관리 명령은 스킬의 코드를 실행하지 않습니다.

## 실행형 플러그인

`ruca plugin system` 또는 `ruca plugin system status`는 현재 프로필의 전역 활성 상태를 표시합니다. 기존 프로필과 새 프로필의 기본값은 `enabled`입니다. `ruca plugin system disable`은 실행 중인 워커 호출이 끝날 때까지 기다리고 이후 워커 명령, 수동 이벤트와 자동 워크트리 이벤트를 중지합니다. 테마 목록은 비워지고 외관을 다시 읽으면 시스템 기본 테마가 적용됩니다. 이 상태에서 `theme reset`으로 저장된 테마 선택을 직접 지울 수 있습니다.

`ruca plugin system enable`을 실행하면 이전에 활성화된 플러그인과 저장해 둔 테마가 다시 적용됩니다. 스냅샷 승인, 개별 활성 상태, 설정과 저장소는 프로필에 남습니다. `ruca plugin status <키>`는 개별 플러그인의 설정을 표시합니다.

```sh
ruca plugin worker install --path /path/to/hello-orca
ruca plugin worker show hello-orca
ruca plugin worker show hello-orca --snapshot
ruca plugin worker run hello-orca hello-ping
ruca plugin worker list
ruca plugin worker remove hello-orca
```

설치는 v2 `orca-plugin.json`의 `execution: trusted-worker`를 확인하고 패키지 안의 UTF-8 `.js`·`.mjs` 모듈을 프로필에 저장합니다. 결과의 `snapshotId`는 직렬화한 매니페스트와 모듈 경로·내용의 SHA-256 식별자입니다. 원본 폴더를 옮기거나 수정해도 실행에는 설치한 버전을 사용합니다. 변경 사항은 같은 경로에서 다시 설치하면 적용되며 저장한 키·값도 유지됩니다. 이전 버전에서 설치한 단일 파일 워커도 바로 실행할 수 있습니다. 이 워커의 `snapshotId`는 재설치할 때 발급됩니다.

정적 `import`·`export … from`과 동적 `import()`는 현재 모듈의 `./` 또는 `../` 상대 경로로 패키지 안에서만 연결합니다. 확장자를 생략하면 `.js`, `.mjs`, `/index.js`, `/index.mjs` 순서로 찾습니다. 설치 시 QuickJS가 진입점의 정적 의존성을 컴파일합니다. 동적으로만 불러오는 모듈은 처음 사용할 때 컴파일합니다. 배포하려는 TypeScript 소스는 미리 JavaScript로 변환하세요. 숨김 항목과 `node_modules`는 수집에서 제외하며, 패키지 루트와 수집 대상에는 심볼릭 링크를 사용할 수 없습니다. 모듈은 최대 128개, 파일당 1 MiB, 합계 4 MiB입니다. 디렉터리 순회는 깊이 24단계와 항목 2,048개로 제한됩니다.

명령을 실행할 때 Rust 호스트가 QuickJS를 시작합니다. `--args`에는 JSON을 받을 수 있습니다. `workspace:read`는 등록 프로젝트·워크트리 목록 조회, `storage:own`은 플러그인의 영구 키·값 저장소를 허용합니다. 명령 실패 시 저장소 변경을 되돌립니다. 제거하면 해당 플러그인의 상태도 삭제됩니다.

워커가 `settings:own` 권한을 선언하면 `orca.settings.get()`과 `set(key, value)`로 설정을 읽고 저장합니다. `contributes.settings`에 선언한 키에는 매니페스트의 기본값, 자료형, 열거 값, 숫자 범위, 문자열 길이를 적용합니다. 운영자도 CLI에서 선언된 키를 조회·변경·복원할 수 있습니다.

```sh
ruca plugin worker setting hello-worker-panel
ruca plugin worker setting hello-worker-panel suggestionOrder --value '"reversed"'
ruca plugin worker setting hello-worker-panel suggestionOrder --reset
```

설정은 플러그인별로 일반 저장소와 별도로 보관합니다. 같은 플러그인을 재설치하면 설정이 유지되고, 실패한 워커 호출은 설정과 저장소의 변경을 함께 되돌립니다. 워커가 직접 저장한 미선언 키는 워커 내부에서 읽을 수 있습니다. `settings.onDidChange`와 `storage.onDidChange`는 같은 실행 중 발생한 변경을 전달합니다.

개별 플러그인은 설치 폴더나 설치된 키로 검사할 수 있습니다. 워커를 비활성화하면 명령 호출, 수동 이벤트와 자동 워크트리 이벤트가 모두 중단되며 저장소와 설정은 보존됩니다. 다시 활성화할 때는 설치된 매니페스트와 모듈의 해시를 확인합니다. 아래 명령의 마지막 인수에는 검사 결과의 \`approvalFingerprint\` 전체를 넣습니다. 비활성 상태에서 재설치하면 새 스냅샷도 비활성으로 유지됩니다.

\`\`\`sh
ruca plugin inspect ./hello-worker
ruca plugin disable hello-worker
ruca plugin inspect hello-worker
ruca plugin enable hello-worker --approve 'sha256:…'
\`\`\`

데이터 전용 테마 팩은 \`ruca plugin enable <키>\`로 활성화합니다. 선택한 테마를 비활성화하면 기본 테마로 돌아갑니다. 워커와 테마 팩의 키가 같으면 \`--kind worker\` 또는 \`--kind theme\`으로 대상을 지정합니다. 기존 프로필의 워커와 테마 팩은 활성 상태로 읽습니다.

설치 상태는 \`ruca plugin status <키>\`로 조회합니다. \`ruca plugin refresh <워커 키>\`는 등록된 원본 폴더에서 같은 키의 패키지를 다시 읽습니다. 활성 워커에서 소스나 권한이 변경된 경우 원본 디렉터리를 검사한 후 \`--approve <approvalFingerprint>\`를 지정합니다. 비활성 워커의 스냅샷을 갱신해도 별도로 활성화할 때까지 호출할 수 없습니다.

\`ruca plugin logs <워커 키>\`는 선언된 명령·이벤트 이름, 실행 시각, 성공·실패·비활성 결과를 최신 200건까지 순서대로 반환합니다. 다음 조회에 \`--after <cursor>\`를 전달하면 이후 기록을 받을 수 있으며 \`--clear\`는 해당 워커의 기록을 지웁니다. 인수, 반환값, 오류 본문, SDK 로그 메시지, 저장소 및 설정값은 이 기록에 포함하지 않습니다.

매니페스트에 선언한 이벤트는 `ruca plugin worker emit <플러그인> <이벤트> --payload '<JSON>'`으로 전달할 수 있습니다. `ruca worktree create`는 워크트리가 생성된 뒤 권한을 가진 구독자에게 `workspace.created`를 전달합니다. 실행 시간은 호출당 2초, QuickJS 힙은 48 MiB, 저장소는 플러그인당 5 MiB입니다. 헤드리스 SDK가 제공하는 메서드는 `sdk.host.has`로 확인할 수 있습니다. Node.js 모듈, 네트워크, 파일시스템과 UI 패널을 요구하는 플러그인은 추가 이식이 필요합니다.

원격 파일·터미널은 호스트의 공유 옵션을, 대화·예약·이벤트 트리거는 세션 CLI를 사용합니다. [원격 호스트](../orca-host/README.md) · [세션과 봇](../orca-sessions/README.md)

## Google Workspace

`ruca google`은 현재 프로세스의 `GOOGLE_WORKSPACE_ACCESS_TOKEN`에서 Google OAuth 액세스 토큰을 읽습니다. 다른 계정은 `--token-env WORK_GOOGLE_TOKEN`처럼 변수 이름으로 선택합니다. 기존 OAuth 클라이언트로 사용할 API의 권한 범위를 승인하고 만료 시 새 토큰을 공급합니다. 각 명령의 결과는 Google 응답 필드를 보존합니다. 목록에는 `--limit 1..100`을 지정하고 다음 페이지는 응답의 `nextPageToken`을 `--cursor`에 전달합니다. [Google OAuth 권한 범위](https://developers.google.com/identity/protocols/oauth2/scopes)

| 서비스 | 명령 | 범위 |
| --- | --- | --- |
| Gmail | `list`, `get`, `labels`, `modify`, `draft` | 검색, 메시지 헤더 또는 `--full` MIME 조회, 라벨 추가·제거, RFC 5322 파일로 미발송 초안 생성. 검색어를 사용하려면 `gmail.metadata`보다 넓은 읽기 권한이 필요합니다. [메시지 목록](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list) · [초안](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.drafts/create) |
| Calendar | `calendars`, `events`, `get`, `create`, `rename` | 기본 또는 지정 캘린더를 조회합니다. 종일 일정은 참석자 없이 만들며 종료일은 포함하지 않습니다. 제목 변경에는 조회한 이벤트의 따옴표 포함 `etag`가 필요합니다. [일정 목록](https://developers.google.com/workspace/calendar/api/v3/reference/events/list) · [조건부 수정](https://developers.google.com/workspace/calendar/api/guides/version-resources) |
| Drive | `list`, `get`, `mkdir` | 휴지통을 제외하고 이름과 부모 폴더로 검색하고 메타데이터를 조회합니다. 폴더 생성은 먼저 고유 ID를 발급받습니다. [파일 목록](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/list) · [ID 예약](https://developers.google.com/workspace/drive/api/guides/create-file) |
| Docs | `get`, `create`, `append`, `replace` | 문서 조회·생성 및 `revisionId`에 조건을 건 일반 텍스트 추가·치환. 파일의 텍스트는 최대 64 KiB입니다. [문서 조회](https://developers.google.com/workspace/docs/api/reference/rest/v1/documents/get) · [배치 수정](https://developers.google.com/workspace/docs/api/reference/rest/v1/documents/batchUpdate) |
| Sheets | `get`, `create`, `read`, `write`, `append` | 스프레드시트 메타데이터와 A1 범위 조회, 생성, 덮어쓰기, 행 추가. 입력은 JSON 행 배열이며 RAW 모드로 기록합니다. 한 요청에 최대 20,000개 셀과 1 MiB를 지원하며 큰 정수 식별자는 문자열로 입력합니다. [셀 조회](https://developers.google.com/workspace/sheets/api/reference/rest/v4/spreadsheets.values/get) · [셀 수정](https://developers.google.com/workspace/sheets/api/reference/rest/v4/spreadsheets.values/update) |
| People | `contacts`, `find` | 로그인한 사용자의 연락처에서 이름, 이메일과 전화번호를 조회합니다. 접두어 검색은 Google의 빈 검색 준비 요청을 먼저 수행합니다. [연락처 목록](https://developers.google.com/people/api/rest/v1/people.connections/list) · [검색](https://developers.google.com/people/api/rest/v1/people/searchContacts) |

```sh
ruca google gmail list --query 'label:inbox' --limit 10
ruca google gmail draft --message-file draft.eml
ruca google calendar events --calendar primary --from 2026-12-01T00:00:00Z
ruca google calendar create --title 'Planning' --start 2026-12-01 --end 2026-12-02
ruca google drive mkdir 'Meeting notes' --parent root
ruca google docs append DOC_ID --revision REVISION_ID --body-file notes.txt
ruca google sheets read SHEET_ID "'Team notes'!A1:B5"
ruca google sheets append SHEET_ID "'Team notes'!A1:B5" --values-file rows.json
ruca google people find 'Kim'
```

수정 요청은 한 번만 보냅니다. 캘린더 일정과 Drive 폴더 생성 응답이 불명확하면 같은 ID를 조회해 생성 결과를 확인합니다. 결과를 확인할 수 없는 요청은 오류 메시지에 표시하므로 다시 실행하기 전에 대상 리소스를 조회하세요. API 응답은 8 MiB, HTTP 요청 시간은 30초로 제한합니다.

## Jira Cloud

한 프로세스에서 한 Jira Cloud 사이트를 사용합니다. `JIRA_SITE`에 `https://<tenant>.atlassian.net`, `JIRA_EMAIL`과 `JIRA_API_TOKEN`에 Atlassian 계정 이메일과 API 토큰을 설정하세요. 범위를 지정해 발급한 토큰에는 `JIRA_CLOUD_ID`도 설정합니다. CLI가 사이트에서 Cloud ID를 확인한 뒤 Atlassian 게이트웨이로 인증 요청을 보냅니다. `--site`로 구성한 사이트와 명령의 대상이 일치하는지 확인할 수 있습니다. [Atlassian API 토큰](https://support.atlassian.com/atlassian-account/docs/manage-api-tokens-for-your-atlassian-account/)

```sh
ruca jira connection --json
ruca jira list --filter assigned --limit 20 --json
ruca jira search 'project = ENG ORDER BY updated DESC'
ruca jira project list
ruca jira project types --project ENG
ruca jira project fields --project ENG --type 10001
ruca jira create --project ENG --type 10001 --title '로그인 오류' --body-file details.txt
ruca jira issue ENG-123 --json
ruca jira issue ENG-123 --stream
ruca jira status list ENG-123
ruca jira status set ENG-123 --to 'In Progress'
ruca jira assignee list ENG-123 --query kim
ruca jira assignee set ENG-123 --to-id "$JIRA_ACCOUNT_ID"
ruca jira priority list
ruca jira priority set ENG-123 --to-id 2
ruca jira comment list ENG-123
ruca jira comment list ENG-123 --start 0 --limit 50 --stream
ruca jira comment add ENG-123 --body-file -
ruca jira label add ENG-123 --label backend --label urgent
```

For `jira issue` and `jira comment list`, `--stream` writes one JSON object per line. Concatenate the `content` values of the `chunk` events and parse the resulting JSON after the final `end` event. Comment paging uses `--start` and `--limit`. Each chunk holds up to 256 Ki UTF-16 code units and the Jira HTTP client accepts responses up to 8 MiB. A paired runtime can read the same payloads for issue keys its owner explicitly shares. See the [host Jira guide](../orca-host/README.md#read-an-approved-jira-issue-over-runtime-pairing).

목록 필터는 `assigned`, `reported`, `done`, `all`입니다. `all`은 접근 가능한 프로젝트의 미완료 이슈를 조회합니다. 이슈 목록과 JQL 검색은 응답의 `nextPageToken`을 `--cursor`에 전달해 다음 페이지를 읽습니다. 프로젝트·메타데이터·댓글·사용자·우선순위 목록은 `--start`와 `--limit`을 사용합니다. `--json`은 `result` 아래에 Jira 응답을 담습니다. [Jira Cloud 이슈 검색](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-search/)

생성 시 `--fields-json`으로 사이트별 추가 필드를 전달합니다. 계정 ID 또는 계정 ID 배열을 담은 항목은 `--user-field <필드 이름>`으로 지정하세요. 본문은 최대 64 KiB이며 줄 단위의 일반 텍스트를 Atlassian Document Format 문단으로 저장합니다. `status set --to-id`로 전환 ID를 직접 고를 수 있습니다. 담당자와 우선순위는 `clear`로 지웁니다. `label add`와 `label rm`은 지정한 항목만 수정합니다. `label set`은 목록 전체를 교체합니다.

필드 변경과 상태 전환은 Jira에서 변경된 값을 다시 읽어 확인합니다. 이슈와 댓글 작성은 발급된 ID를 반환합니다. 전송 중 연결이 끊기거나 응답에서 변경을 확인할 수 없으면 명령이 실패합니다. 같은 쓰기를 다시 실행하기 전에 Jira에서 결과를 확인하세요. [Jira Cloud 이슈 API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issues/)

사이트의 즐겨찾기 JQL, 이슈의 간단한 요약, 사용자 검색, 보드 열 순서를 조회할 수 있습니다. 보드 순서는 프로젝트에 보드가 하나로 확인된 경우에 반환합니다. 첨부 이미지 조회는 선택한 이슈 메타데이터에서 ID를 찾은 뒤 같은 테넌트의 콘텐츠 API에서 최대 8 MiB를 받습니다. `image` 명령에는 새 로컬 파일 경로를 지정합니다. CLI는 미디어 유형과 파일 서명·바이트 수를 확인한 뒤 파일을 저장합니다. [Jira 첨부 API](https://developer.atlassian.com/cloud/jira/platform/rest/v3/api-group-issue-attachments/)

```sh
ruca jira test-connection
ruca jira favourite-filters
ruca jira summary ENG-123
ruca jira users kim
ruca jira project status-order ENG
ruca jira attachment list ENG-123
ruca jira attachment image ENG-123 10021 --output ./screenshot.png
```

## GitLab 이슈와 병합 요청

`ruca gitlab`은 선택한 등록 Git 작업 트리의 `origin`에서 GitLab 그룹/하위 그룹과 프로젝트를 읽습니다. 기본 인스턴스는 GitLab.com입니다. 기본 작업 트리는 현재 디렉터리이며 `--worktree PATH`로 선택할 수 있습니다. 공개 API는 익명으로 조회할 수 있습니다. 비공개 프로젝트 조회와 쓰기에는 해당 작업 권한이 있는 `GITLAB_TOKEN` 환경 변수를 사용합니다.

```sh
ruca gitlab issue list --state opened --page 1 --limit 20 --json
ruca gitlab issue show '#42'
ruca gitlab issue create --title '빌드 수정' --body-file ./description.md
ruca gitlab issue comment '#42' --body-file -
ruca gitlab issue discussions '#42' --page 1

ruca gitlab mr list --state merged --search release
ruca gitlab mr show '!37'
ruca gitlab mr comment '!37' --body-file ./comment.md
ruca gitlab mr discussions '!37' --page 1
ruca gitlab mr discuss '!37' --body-file ./discussion.md
ruca gitlab mr inline '!37' --base-sha "$base" --start-sha "$start" --head-sha "$head" \
    --path src/lib.rs --line 12 --body-file ./review.md
ruca gitlab mr reply '!37' "$discussion_id" --body-file ./reply.md
ruca gitlab mr resolve '!37' "$discussion_id"
ruca gitlab mr merge '!37' --sha "$head" --squash
```

`ruca gitlab mr pipeline 42 --sha "$MR_HEAD_SHA" --json`은 현재 MR에서 선택한 파이프라인의 결과와 작업·트리거 상태를 반환합니다. `mr checks`도 같은 명령입니다. 소스 프로젝트에서 실행한 포크 파이프라인은 MR이 지정한 프로젝트 ID에서 조회합니다. 병합 결과나 병합 열차에서 생성된 커밋은 `headSha`와 `pipeline.sha`로 구별됩니다. 작업에는 GitLab 상태와 `allowFailure`가 포함되고, 트리거에는 하위 파이프라인의 ID와 상태가 표시됩니다. 하위 파이프라인의 개별 작업과 로그는 조회하지 않습니다. 작업과 트리거는 각각 최대 1,000개까지 조회합니다. 조회 도중 MR의 head나 선택된 파이프라인이 바뀌면 새 조회가 필요합니다. [GitLab 파이프라인 API](https://docs.gitlab.com/api/pipelines/) · [GitLab 작업 API](https://docs.gitlab.com/api/jobs/)

이슈와 병합 요청은 해당 프로젝트의 `iid`로 선택합니다. 같은 프로젝트의 HTTPS 이슈·work_items·merge_requests 링크도 사용할 수 있습니다. 목록과 토론 페이지는 `items`, `nextPage`, 그리고 GitLab이 제공한 `totalCount`와 `totalPages`를 반환합니다. 기본 20건, 최대 100건입니다. 페이지 헤더가 없을 때 가득 찬 페이지의 다음 번호를 제시합니다. 토론에는 GitLab 원본의 문자열 `id`와 개별 `notes`가 들어 있습니다. 답글과 해결에는 토론 ID를 사용하고 `--unresolve`로 토론을 다시 엽니다. [GitLab 토론 API](https://docs.gitlab.com/api/discussions/)

줄 리뷰에는 `mr show`의 `diff_refs.base_sha`, `start_sha`, `head_sha` 세 값과 새 파일의 줄 번호를 전달합니다. 이름이 바뀐 파일에는 `--old-path`를 사용할 수 있습니다. 병합은 소스 커밋 SHA를 필수로 보내며, 소스 브랜치가 움직여 GitLab이 충돌을 반환하면 종료합니다. `--squash`는 squash를 요청하고 기본 병합 방식은 GitLab 프로젝트 설정을 따릅니다. 자체 호스팅, 별도 리베이스, 자동 병합 예약은 이 명령의 지원 범위 밖입니다. 요청 본문은 항목당 64 KiB, 응답은 8 MiB이며, 변경 요청을 자동 재시도하거나 다른 URL로 리디렉션하지 않습니다. [GitLab 병합 요청 API](https://docs.gitlab.com/api/merge_requests/)

이슈와 MR의 라벨은 지정한 이름만 추가·삭제합니다. 담당자와 리뷰어 ID 목록은 전체를 교체하며 명시적으로 비울 수 있습니다. 작업 로그는 UTF-8 기준 8 MiB까지 읽습니다. 재시도 시 이전 작업과 새 작업의 파이프라인 ID·커밋·작업 이름을 대조합니다. 할 일은 선택한 계정 전체에서 조회합니다. [GitLab 이슈 API](https://docs.gitlab.com/api/issues/) · [GitLab Jobs API](https://docs.gitlab.com/api/jobs/)

```sh
ruca gitlab test-connection
ruca gitlab labels
ruca gitlab labels --names
ruca gitlab assignable-users --all
ruca gitlab members
ruca gitlab todos --limit 20
ruca gitlab rate-limit
ruca gitlab issue edit '#42' --add-label backend --assignee 7
ruca gitlab issue edit '#42' --add-assignee alice --remove-assignee former --state closed
ruca gitlab mr edit '!37' --ready-for-review
ruca gitlab mr reviewers '!37' --reviewer 8
ruca gitlab mr edit '!37' --reopen
ruca gitlab job trace 1234
ruca gitlab job retry 1234 --pipeline 23
ruca gitlab work-item list --state opened --limit 20
ruca gitlab work-item count --search 'release'
ruca gitlab work-item show '!37'
ruca gitlab issue attach '#42' ./build.log
```

이슈에서 `--add-assignee USERNAME`과 `--remove-assignee USERNAME`은 반복할 수 있으며 `@username`도 받습니다. GitLab이 현재 담당자 목록에 추가·삭제를 적용하므로 다른 사용자가 동시에 추가한 담당자를 보존합니다. `--assignee ID`와 `--clear-assignees`는 전체 교체에 사용합니다. 이슈·MR의 상태 값은 `--state opened|closed`이고, `--close`·`--reopen`도 사용할 수 있습니다. MR의 `--ready-for-review`는 초안 표시를 해제합니다. [GitLab GraphQL 변경 작업](https://docs.gitlab.com/api/graphql/reference/mutations/) · [초안 머지 요청](https://docs.gitlab.com/user/project/merge_requests/drafts/)

여러 필드를 함께 지정하면 Ruca는 먼저 REST로 제목·본문·상태·라벨을 변경하고, 이어서 GitLab GraphQL로 담당자 제거·추가 또는 MR의 초안 해제를 적용합니다. 마지막에는 REST로 다시 읽어 요청한 값을 확인합니다. 중간에 실패하면 앞선 변경은 적용됐을 수 있습니다. `issue show`·`mr show`로 현재 상태를 확인한 뒤 필요한 변경만 다시 요청하세요. [GitLab 이슈 API](https://docs.gitlab.com/api/issues/#update-an-issue) · [GitLab 머지 요청 API](https://docs.gitlab.com/api/merge_requests/)

`labels --names`는 전체 라벨 이름을, `assignable-users --all`은 프로젝트 사용자의 ID·사용자명·표시 이름·아바타·상태를 배열로 반환합니다. 전체 조회는 100개씩 최대 100페이지까지 읽습니다. 더 큰 프로젝트에서는 `labels`와 `assignable-users`의 `--page`·`--limit`으로 개별 페이지를 읽을 수 있습니다. `rate-limit`은 현재 워크트리 계정에서 매번 새로 조회합니다. `rest`에는 한도·잔여량·초기화 시각(Unix 밀리초), `fetchedAt`에는 조회 시각(Unix 밀리초)이 들어갑니다. 한도 헤더가 없으면 `rest`는 `null`입니다. 기존 `resetEpochSeconds`는 초 단위를 유지합니다. `rate-limit --receipt`는 원본의 `{ok,snapshot}` 형식을 반환하며, 이 형식의 `rest.resetAt`은 초 단위입니다. 독립 CLI 프로세스는 매번 새로 조회합니다. 장기 실행 호스트에서 `ruca-remote gitlab-rate-limit --force`는 30초 캐시를 건너뜁니다. [프로젝트 사용자 API](https://docs.gitlab.com/api/projects/#list-all-users-of-a-project) · [GitLab 할당량 응답 헤더](https://docs.gitlab.com/administration/settings/user_and_ip_rate_limits/)

원본 RPC에 해당하는 CLI 명령은 아래 표와 같습니다. 프로젝트 작업은 등록된 체크아웃과 선택된 인스턴스를 사용합니다. `rate-limit`은 체크아웃 밖에서도 프로필에서 선택한 GitLab 계정으로 조회할 수 있습니다. Ruca의 `--json` 출력은 결과를 `result.labels`, `result.assignableUsers`, `result.rateLimit`처럼 명령별 키에 담습니다. 원본 `projectRef.host`와 `projectRef.path`는 각각 `--host`, `--project-ref`에 대응합니다. [원본 RPC 입력 계약](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/source-control/gitlab-params.ts) · [원본 공개 클라이언트 형식](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/preload/api/gitlab/gitlab-api.ts)

| 원본 메서드 | Ruca 명령 |
| --- | --- |
| `gitlab.updateIssue` | `gitlab issue edit`의 제목·본문·상태·라벨·사용자명 담당자 변경 |
| `gitlab.updateMR` | `gitlab mr edit`의 제목·본문·라벨·검토 준비 상태 |
| `gitlab.mergeMR` | `gitlab mr merge !12 --sha SHA [--squash]`로 소스 커밋을 지정해 일반·squash 병합 |
| `gitlab.updateMRState` | `gitlab mr edit --state opened\|closed` |
| `gitlab.listAssignableUsers` | `gitlab assignable-users --inherited`로 상위 그룹 멤버까지 조회 |
| `gitlab.listLabels` | `gitlab labels --picker` |
| `gitlab.rateLimit` | `gitlab rate-limit [--force] [--host HOST]` |

자체 호스팅 GitLab은 이름 있는 계정에 HTTPS 호스트와 전용 토큰의 환경변수 이름을 등록한 뒤 선택합니다. 운영자가 등록한 호스트와 HTTPS 포트가 API 대상입니다. Git SSH 원격의 SSH 포트는 별도로 사용할 수 있습니다. 기존 계정 설정과 기본 환경변수 `GITLAB_TOKEN`은 GitLab.com을 선택합니다. HTTPS 인스턴스 루트에서 제공되는 `/api/v4`와 `/api/graphql`을 사용합니다.

```sh
ruca account set gitlab company --gitlab-host git.example.org:8443 --token-env COMPANY_GITLAB_TOKEN
ruca account select gitlab company --repo /work/source
ruca gitlab --worktree /work/source --host git.example.org:8443 --project-ref group/fork issue show '#7'
ruca gitlab --worktree /work/source --host git.example.org:8443 --project-ref 89 mr edit '!3' --ready-for-review
```

`--project-ref`는 같은 인스턴스의 프로젝트 ID, 그룹/프로젝트 경로, URL 인코딩된 경로, HTTPS 프로젝트 URL을 받습니다. Ruca는 GitLab의 프로젝트 조회 결과에서 ID·전체 경로·공개 URL을 확인하고, 이후 REST 요청에 숫자 ID, GraphQL에 확인한 전체 경로를 사용합니다. 다른 호스트 또는 포트, 경로 순회가 있는 입력, 외부 리디렉션은 거부합니다. [GitLab 프로젝트 API](https://docs.gitlab.com/api/projects/#retrieve-a-project) · [GitLab REST 경로 인코딩](https://docs.gitlab.com/api/rest/#namespaced-paths)

`work-item`은 이슈와 MR마다 페이지·건수를 유지합니다. GitLab에서 전체 건수를 보내지 않고 페이지로 확인할 수도 없으면 `countsComplete`는 `false`입니다. 첨부는 8 MiB 이하의 파일을 프로젝트에 올린 뒤 해당 이슈에 링크 댓글을 게시합니다. 업로드 후 댓글을 확인할 수 없으면 오류에 업로드 ID와 다시 사용할 마크다운이 표시됩니다. [GitLab Markdown uploads API](https://docs.gitlab.com/api/project_markdown_uploads/)

## 로컬 진단·정리와 Git 메시지 초안

`ruca cleanup scan`은 보관한 Git 워크트리의 크기·변경·의존 작업공간을 보여 줍니다. `ruca cleanup history-usage`는 Codex 홈의 일반 세션과 보관 세션을 별도로 집계합니다. 크기는 파일 길이의 합이며 각 디렉터리 트리당 100,000개 항목을 넘으면 `truncated`로 표시합니다.

`ruca cleanup history-usage --rollouts-only --codex-home PATH`는 선택한 홈에서 세션·보관·프로필 병합 디렉터리의 rollout만 집계합니다. 같은 파일을 가리키는 하드링크는 한 번 셉니다. `bytes`는 Unix에서 실제 할당 블록, Windows에서 파일 길이입니다. `rollouts`는 파일 수입니다. 400만 항목 또는 60초에 도달하거나 일부 폴더를 읽지 못하면 `complete: false`와 그때까지 확인한 크기를 반환합니다. 홈 바깥으로 연결된 이력 폴더를 포함하려면 해당 홈을 직접 선택하세요.

`ruca ports list --worktree <경로>`는 Unix에서 lsof를 사용해 작업공간 안에서 실행 중인 사용자 소유 TCP 리스너를 찾습니다. `ruca ports check --worktree <경로> --pid <PID> --port <포트>`는 조회 시점에 해당 작업공간에 속한 루프백 서버에 HTTP HEAD 요청을 보냅니다. macOS·Linux에서 개발 서버를 종료하려면 같은 PID·포트에 `ruca ports stop --worktree <경로> --pid <PID> --port <포트>`를 사용합니다. 명령은 운영체제의 프로세스 식별자를 확보하고 소유자·작업공간·리스너를 다시 확인한 뒤 SIGTERM을 보냅니다. 실제 종료 시점은 서버가 신호를 처리하는 방식에 따릅니다.

Windows에서도 `ruca ports list --worktree <경로>`와 `ruca ports check --worktree <경로> --pid <PID> --port <포트>`를 사용할 수 있습니다. 목록은 Windows의 IPv4·IPv6 TCP 테이블에서 현재 사용자 SID에 속한 프로세스의 작업 디렉터리를 확인합니다. 읽을 수 없는 프로세스, 네트워크 드라이브, 재분석 지점 및 하위의 별도 등록 폴더·Git 체크아웃은 건너뜁니다. HTTP 확인은 루프백 연결을 연 뒤 서버 측 주소 쌍과 소유 PID, 작업 디렉터리를 다시 확인하고 `HEAD /`를 보냅니다. Windows의 `ruca ports stop --worktree <경로> --pid <PID> --port <포트>`는 검증한 프로세스 핸들에 `TerminateProcess`를 호출합니다. 프로세스가 실행 중에 정리할 작업이 있다면 해당 서버가 제공하는 정상 종료 명령을 사용하세요.

`ruca repo settings --repo <경로> hooks`는 설정의 setup·archive 스크립트와 이슈 명령을 읽습니다. `issue-command --file <파일>`로 개인 프로필의 이슈 명령을 지정하고, `--clear`로 기존 `.orca/issue-command` 또는 `orca.yaml` 값으로 되돌립니다.

소유자 CLI의 `ruca --json repo settings --repo <경로> setup-imports`는 등록된 Git 프로젝트의 설정을 읽어 `result.candidates`를 반환합니다. 후보의 `files`는 출처, `setup`과 선택 사항인 `archive`는 검토할 명령문, `unsupportedFields`는 건너뛴 필드 이름입니다. 조회 중 파일과 훅 설정은 읽기 전용으로 열며 명령문은 출력 데이터로만 취급합니다.

| 후보 우선순위 | 설정 파일 | 가져오는 값 |
|---|---|---|
| Superset | `.superset/config.json`, `config.local.json` | setup·teardown. 로컬 문자열·목록은 교체하고 로컬 before·after는 기본 명령 앞뒤에 붙입니다. |
| Conductor | `.conductor/settings.toml`, `settings.local.toml`, `conductor.json` | scripts.setup·archive. 로컬 TOML이 키별로 우선하며 유효한 공유 TOML이 있으면 레거시 JSON을 건너뜁니다. |
| Codex | `.codex/environments/environment.toml` | 유효한 TOML의 setup.script·cleanup.script 문자열. actions는 별도 필드로 표시합니다. |
| cmux | `.cmux/cmux.json`, `cmux.json` | 이름·제목 또는 키워드가 설정 작업을 가리키는 첫 command 문자열입니다. |
| Cursor | `.cursor/environment.json` | install 문자열 또는 목록. 주석과 후행 쉼표를 허용합니다. |
| Capy | `.capy/setup.json` | scripts.initialize. refresh·startup·commands는 별도 표시합니다. |
| 패키지 관리자 | `package.json`, 패키지 잠금 파일 | npm·pnpm·Yarn·Bun의 install 명령. packageManager가 우선하며 잠금 파일의 관리자가 충돌하면 자동 선택을 건너뜁니다. |
| GitHub Copilot | `.github/workflows/copilot-setup-steps.yml` | 전용 job의 sh·bash run 단계. checkout은 생략하고 다른 Actions, 조건·단계별 환경·runner 전용 명령과 프로젝트 밖 작업 디렉터리는 별도 표시합니다. |
| Dev Container | `.devcontainer/devcontainer.json`, `.devcontainer.json` | onCreateCommand·updateContentCommand·postCreateCommand 순서. 문자열, 셸 인용이 필요 없는 argv, 이름 있는 명령을 읽습니다. |

Copilot·Dev Container의 워크스페이스 경로와 이름은 원본 호환 환경 변수 `${ORCA_WORKTREE_PATH}`와 `${ORCA_WORKSPACE_NAME}`로 표시합니다. 파일 크기는 256 KiB, 명령문은 64 KiB, 명령 목록은 256개, 미지원 필드 목록은 128개까지입니다. YAML은 데이터 값과 제한된 별칭·병합을 지원합니다. 사용자 정의 태그·여러 문서, 잘못된 UTF-8, 심볼릭 링크와 등록된 하위 프로젝트 안의 설정 파일은 건너뜁니다.

`ruca doctor --worktree <경로> --json`의 workspace.checks는 Git과 체크아웃에 필요한 Rust·Go·Python·Ruby·JavaScript 도구를 PATH에서 찾고 누락된 명령을 표시합니다. 체크아웃이 있는 볼륨의 가용 공간도 바이트로 보고하고 1 GiB 미만은 실패, 5 GiB 미만은 경고로 표시합니다.

로컬 Ollama를 사용하는 경우, `ruca git models`로 설치 모델을 조회하고 `ruca git draft --model <이름>`으로 스테이징한 변경의 커밋 초안을 만듭니다. `--review-base main`을 추가하면 기준 브랜치와 HEAD 차이에서 PR 제목과 본문을 생성합니다. 응답은 검토할 텍스트로 출력되며 현재 서버는 127.0.0.1, 기본 포트는 11434입니다. [Ollama 생성 API](https://docs.ollama.com/api/generate) · [모델 목록](https://docs.ollama.com/api/tags)

## 브랜치 스택과 호스팅 리뷰

`ruca review plan --base main part-one part-two`는 `main → part-one → part-two` 순서로 각 쌍의 커밋 ID, 앞선·뒤처진 커밋 수, 로컬 브랜치가 마지막으로 가져온 origin ref와 일치하는지를 보여 줍니다. `ruca review create --base main --head part-one --title "..." --body-file review.md`는 두 브랜치를 게시한 후 GitHub PR 또는 GitLab MR을 만듭니다. [GitLab MR 생성 API](https://docs.gitlab.com/api/merge_requests/#create-merge-request)

등록된 Git 워크트리에서 `ruca review create-stack --base main 기능/기초 기능/API 기능/화면 --dry-run`은 게시된 각 브랜치의 실제 원격 커밋과 열린 리뷰를 조회합니다. 같은 명령에서 `--dry-run`을 빼면 앞 단계의 브랜치를 다음 단계의 base로 삼아 PR 또는 MR을 생성합니다. 기본 제목은 브랜치 이름입니다. 직접 지정하려면 브랜치 목록 대신 `--layers-file layers.json` 또는 `--layers-file -`로 아래 형태의 JSON을 전달합니다. 최대 32단계와 64 KiB 입력을 지원합니다.

```json
[
  {"head":"기능/기초","title":"기초 자료형 추가","body":"첫 단계"},
  {"head":"기능/API","title":"조회 API 추가","draft":true}
]
```

GitHub.com은 같은 저장소의 인접 PR을 네이티브 스택에 등록합니다. 시작 base에 이미 열린 PR이 있으면 그 위에 연결합니다. GitHub 스택 기능을 사용할 수 없는 저장소에서 일반 PR 체인으로 진행하려면 `--reviews-only`를 명시합니다. GitLab.com은 같은 프로젝트의 MR 체인을 만들고 프로젝트 숫자 ID를 고정합니다. 저장소별 계정 선택과 각 제공자의 권한을 따릅니다. 다른 포크와 자체 호스팅 인스턴스는 범위에서 제외합니다. [GitHub Stacks REST API](https://docs.github.com/en/rest/pulls/stacks) · [GitLab Merge Requests API](https://docs.gitlab.com/api/merge_requests/)

실패하면 명령은 0이 아닌 종료 코드를 반환합니다. `--json`의 `result.stack.layers`에서 이미 확인한 리뷰와 등록 번호를 볼 수 있고, `failure`에는 중단 위치와 응답 유실 가능성이 표시됩니다. 첫 쓰기 전 입력이나 사전 조회가 실패하면 오류 메시지만 반환합니다. 재실행할 때 같은 공개 브랜치의 열린 리뷰와 정확히 인접한 스택은 재사용합니다. 기존 리뷰의 제목·본문은 유지합니다. 생성 API가 브랜치 이름을 받으므로 조회와 쓰기 사이 원격 변경까지 잠글 수는 없습니다. 명령은 응답과 실제 브랜치·리뷰를 다시 확인하고, 결과가 불확실하면 다음 단계 전에 중단합니다.


`ruca worktree ps --worktree PATH` lists the current user’s process IDs and working directories inside a registered checkout on macOS and Linux with `lsof`. It includes processes in subdirectories. The list is a snapshot.

`ruca worktree prepare-base --repo PATH` prints the effective local ref and its commit before creating a checkout. Use `--base BRANCH --remote NAME` to fetch that branch from a configured Git remote into its remote-tracking ref. Pass the returned commit to `ruca worktree create --base COMMIT` to use the reviewed version.

Use `ruca worktree prepare-base --repo PATH --base origin/main --refresh` to update the selected tracking branch before creating a checkout. It reports `fetched`, `cached` if the update failed but the tracking commit is available locally, or `local` for a local base. With no explicit base, the command checks the saved base, `origin/HEAD`, then `HEAD`. A missing unqualified branch is looked up on `origin`. Pass `--refresh-base` to `ruca worktree create` to create the linked checkout directly at the resolved commit. If the remote is unavailable and the ref is cached, the CLI reports the cached commit on stderr.

To create a checkout for a GitHub pull request or GitLab merge request, run `ruca review --worktree PATH prepare-base pr 17` or `ruca review --worktree PATH prepare-base mr 17 --remote upstream`. The command fetches the review head published by the chosen Git remote and prints its commit. Use that commit with `ruca worktree create --repo PATH --name review-17 --base COMMIT`. A missing review or unavailable remote returns an error. JSON output includes the local ref that retains the fetched commit.



### Composio 도구 검색과 사용자별 연결

`COMPOSIO_API_KEY`에 선택한 Composio 프로젝트 키를 설정한 뒤 다음 명령을 사용합니다. 목록은 한 번에 최대 100개입니다. 다음 페이지는 응답의 `next_cursor`를 같은 명령의 `--cursor`로 전달합니다.

```sh
ruca composio toolkits --search calendar
ruca composio tools --toolkit gmail --query "list drafts" --limit 10
ruca composio tool GMAIL_LIST_DRAFTS
ruca composio connections --user-id user_123
```

`tool`은 최신 버전의 입력·출력 스키마를 조회합니다. `connections`는 명시한 사용자에게 속한 비공유 연결에서 ID, 사용자 ID, 툴킷 식별자, 상태를 반환합니다. 인증 상태나 토큰은 출력에서 제외하고, 서버가 다른 사용자나 공유 연결을 반환하면 요청을 중단합니다. [Composio v3 툴킷 목록](https://docs.composio.dev/reference/v3/api-reference/toolkits/getToolkits) · [도구 목록](https://docs.composio.dev/reference/v3/api-reference/tools/getTools) · [도구 상세](https://docs.composio.dev/reference/v3/api-reference/tools/getToolsByToolSlug) · [연결 목록](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/getConnectedAccounts)

프로젝트 대시보드에서 인증 설정 ID를 확인한 뒤 아래 명령을 직접 실행하면 해당 사용자의 로그인 요청이 생성됩니다.

```sh
ruca composio connect-link --user-id user_123 --auth-config-id ac_example
```

`redirect_url`은 지정한 사용자에게만 전달할 만료성 링크입니다. 사용자가 직접 브라우저에서 열고 로그인을 마치면, 같은 사용자로 `connections`를 다시 조회해 출력의 `connected_account_id`와 일치하는 계정이 `ACTIVE`인지 확인합니다. 로그인과 동의는 Composio와 제공자가 처리합니다. [Composio v3 로그인 링크 발급](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/postConnectedAccountsLink) · [호스팅 로그인 절차](https://docs.composio.dev/docs/authentication/manually-authenticating)

연결을 해제하려면 `connections`에서 확인한 사용자와 연결 ID를 함께 지정합니다.

```sh
ruca composio disconnect ca_example --user-id user_123
```

Ruca는 사용자, 연결 ID, 비공유 조건으로 조회한 뒤 하나의 계정이 일치하면 해당 ID를 삭제합니다. 조회와 삭제는 별도 API 요청입니다. 이 명령은 Composio에서 연결을 제거하며 제공자 측 토큰 폐기는 요청하지 않습니다. [Composio v3 연결 삭제](https://docs.composio.dev/reference/v3/api-reference/connected-accounts/deleteConnectedAccountsByNanoid)


Register an existing directory in a saved project group with `ruca folder create --group "$GROUP_ID" --path "$FOLDER" --name Research --json`. Omit `--path` to register the group’s saved parent directory. The command reports the committed folder record and preserves the directory contents.

`ruca folder list --json` lists registered plain folders, including archived or currently missing entries. Pass an ID to `ruca folder update --id "$FOLDER_ID" --updates '{"comment":"Ready","isUnread":false}'` to edit the saved record. Use `ruca folder delete --id "$FOLDER_ID" --json` to forget the registration, including when the folder is archived or missing. The command preserves files and sessions and reports whether it removed a record. Paired access and supported fields are documented in the [host guide](../orca-host/README.md).

소유자와 페어링 CLI의 `git stage --scope all|tracked`는 병합 중 미해결인 경로의 인덱스 단계를 보존합니다. `all`은 프로젝트에 설정된 미추적 공유 심볼릭 링크를 제외합니다. 주 저장소의 `orca.yaml`에 있는 `worktree.sharedDirectories`와 `ruca repo settings --repo PROJECT shared-links --path NAME`으로 저장한 경로를 함께 사용합니다. `--path`를 반복해 목록을 교체하고 `--clear`로 비울 수 있습니다. 같은 이름의 일반 파일은 정상적으로 스테이징합니다.

`ruca agent preferences`로 터미널 에이전트 선택 설정을 조회합니다. `--default codex`, `--disable aider`, `--enable aider`로 변경할 수 있습니다. `--default blank`는 셸을 열고 `--default auto`는 자동 선택으로 돌아갑니다. `ruca agent launch`는 등록한 작업공간에서 설치되고 활성화된 기본 에이전트를 고릅니다. 기본 에이전트를 사용할 수 없으면 카탈로그 순서를 따르며, 선택할 에이전트가 없으면 셸을 엽니다. `--agent ID`는 해당 설치를 명시적으로 실행합니다.

프로젝트 그룹에 저장한 훅 설정은 `ruca project group update GROUP_ID --hook-settings policy.json`으로 편집합니다. 예를 들어 `{"mode":"override","setupRunPolicy":"ask","commandSourcePolicy":"run-both","scripts":{"setup":"echo local setup","archive":""}}`은 공유 스크립트 뒤에 로컬 설정의 명령을 붙입니다. `ruca --json project group check-hooks GROUP_ID --effective`는 그룹 폴더에서 읽은 YAML, 선택한 설정과 최종 명령을 실행 없이 표시합니다.

Bitbucket Cloud 계정은 `ruca account set bitbucket work --token-env WORK_BITBUCKET_TOKEN`으로 환경 변수 참조를 등록하고 `ruca account select bitbucket work --repo /path/to/repo`로 프로젝트에 지정합니다. 워크스페이스·저장소 액세스 토큰에는 Bearer 인증을 사용하고, Atlassian 이메일과 API 토큰을 사용하는 경우 `--email-env WORK_BITBUCKET_EMAIL`을 추가합니다. 등록한 체크아웃의 현재 브랜치에서 `ruca review for-branch`, `ruca review eligibility --base main`, `ruca review create --base main --head feature --title '제목' --body-file review.md`를 실행할 수 있습니다. 조회할 PR을 직접 지정하려면 `for-branch --linked 42`를 사용합니다. 생성은 로컬 브랜치와 origin 게시 상태가 일치하는 깨끗한 체크아웃에서 시작합니다. [Bitbucket REST 인증](https://developer.atlassian.com/cloud/bitbucket/rest/intro/)

Gitea를 사용할 때 `WORK_GITEA_SITE`에 직접 접속할 HTTPS 웹 루트를 지정합니다. 사이트의 포트와 설치 하위 경로도 포함할 수 있습니다. `ruca account set gitea work --site-env WORK_GITEA_SITE --token-env WORK_GITEA_PAT`와 `ruca account select gitea work --repo /path/to/project`를 실행한 뒤, 해당 체크아웃에서 `ruca review for-branch`, `ruca review eligibility`, `ruca review create --base main --head feature --title '제목'`을 사용합니다. PAT는 선택한 사이트의 `/api/v1` 요청에만 `Authorization: token` 방식으로 전달합니다. [Gitea 인증과 페이지 처리](https://docs.gitea.com/development/api-usage/)

Azure DevOps는 `AZURE_SITE`에 조직 또는 Server 컬렉션의 HTTPS 루트를 설정합니다(예시 `https://dev.azure.com/acme`, `https://server.example/tfs/DefaultCollection`). `ruca account set azure-devops work --site-env AZURE_SITE --token-env AZURE_PAT` 뒤 `ruca account select azure-devops work --repo /path/to/project`로 저장소에 연결합니다. OAuth 액세스 토큰이면 등록할 때 `--azure-bearer`를 추가합니다. 등록된 체크아웃에서 `ruca review for-branch`, `ruca review eligibility`, `ruca review create --base main --head feature --title '제목' --draft`를 사용할 수 있습니다. API 읽기를 통해 버전 7.1·6.1·5.1 및 preview 표기를 협상합니다. [Azure DevOps PR API](https://learn.microsoft.com/en-us/rest/api/azure/devops/git/pull-requests/create?view=azure-devops-rest-7.1)

### Import local files or folders

Select an active registered checkout and an existing destination directory within it. Repeat `--source` in drop order for each local file or directory. External sources are selected on the machine running this owner command.

```sh
ruca --json files import --worktree /projects/demo --dest assets \
  --source /home/me/Downloads/mockups --source /home/me/Downloads/brief.pdf
```

The result contains a `results` array with one entry per source. Imported entries contain `sourcePath`, `destPath`, `kind` and `renamed`. Skipped or failed entries identify the source and reason, and later items still run. A name collision selects the first free sibling, for example `brief copy.pdf`, then `brief copy 2.pdf`. Directories keep their regular contents, nested structure, Unicode names and empty subdirectories. Each item is published with one exclusive rename after a second content and directory check. A changed source or an existing competing destination never overwrites its original.

The local importer accepts up to 256 explicitly selected paths, with at most 4,096 entries, 64 nested levels and 512 MiB per source. Symlinks, hard-linked files, devices, Git administrative directories, protected import stages and other registered projects are excluded. A rejected subtree produces no visible partial destination. Windows uses an owner-private staging directory in the Ruca profile on the destination volume. Unix creates a private staging sibling on that volume. Copying into a descendant of the source is refused.

This is the owner CLI equivalent of the original desktop `fs:importExternalPaths` operation. The original paired `files.copy` remains the exclusive regular-file copy. The original renderer orchestrates a remote folder drop using directory creation and upload operations; this command handles local imports.

GitLab의 원본 형식 카드와 상세는 `ruca gitlab --worktree /checkout work-item by-path --host gitlab.com --path group/project --kind issue 7` 및 `ruca gitlab --worktree /checkout work-item details --kind mr 12`로 확인합니다. 카드는 제목·상태·작성자·라벨과 프로젝트 정보를 반환하고, 상세에는 본문과 대화가 추가됩니다. MR 상세는 diff 및 승인 규칙과 같은 프로젝트의 파이프라인 작업을 포함합니다. `--skip-review-details`와 `--mark-viewer-comments false`로 선택 조회를 줄일 수 있습니다. [GitLab discussions API](https://docs.gitlab.com/api/discussions/)

GitHub Enterprise Server 또는 자체 호스팅 GitLab을 선택한 저장소에서도 현재 체크아웃의 `ruca review create`를 사용할 수 있습니다. 등록된 계정의 호스트와 origin이 일치해야 하며 양쪽의 게시된 Git 커밋을 확인합니다. 공개 GitHub.com·GitLab.com의 기존 소유자 생성 명령은 기존 JSON 형식을 유지합니다.

소유자 또는 페어링에서 `work-item by-path`로 카드를 성공적으로 열면 `ruca gitlab recent-projects`에서 최근 프로젝트 10곳을 확인할 수 있습니다. 같은 호스트·경로는 맨 앞으로 이동하며 누락된 카드나 거부된 요청은 기록하지 않습니다.

### Physically archive and restore a managed Git checkout

On macOS and Linux, the owner can reclaim the working files of a clean managed checkout. Select its registered primary repository, original checkout path and full reviewed commit.

```sh
ruca worktree preview-removal --worktree "$WORKTREE"
ruca --json worktree archive-checkout --repo "$REPO" --worktree "$WORKTREE" --expect-head "$HEAD"
ruca --json worktree list --repo "$REPO" --archived
ruca --json worktree archive-status --repo "$REPO" --worktree "$WORKTREE"
ruca --json worktree restore-checkout --repo "$REPO" --worktree "$WORKTREE"
```

The branch, workspace path, annotations and references remain recorded. Restoration uses the current tip of the preserved local branch and keeps another occupant of the original path intact. A branch checked out elsewhere must be released before restoration. The recreated checkout gets a fresh physical instance ID, and its previously recorded relationship to an unchanged parent is kept. The simpler `worktree archive` and `worktree restore` commands control list visibility while retaining the entire on-disk working tree.

A live terminal, pinned or locked checkout, nested project, dependent child, modified index, untracked or ignored files prevent physical archive. These commands support regular local Git checkouts. Sparse worktrees, submodules, tracked symbolic links, external filters and partial clones require owner attention. As with an ordinary Git checkout, empty untracked directories have no representation in the branch. Archive and restore disable Git hooks and run no project setup or teardown scripts.

A durable archive record precedes reclamation. Ruca moves the approved directory to a private location and asks Git to remove that checkout without force. Restore stages the kept branch privately and publishes its directory to the original unused name. After an interrupted command, `archive-status` reports the phase and both private paths. Re-run the interrupted command after resolving any reported path or branch conflict. A replacement file or directory at the original path is preserved. Desktop peers can use the same operations with separate host startup approvals for the original checkout UUID and exact branch tip. See the [paired checkout archive and restore guide](../orca-host/README.md#physically-archive-and-restore-one-shared-checkout). [Orca physical checkout archive and restore](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/main/runtime/workspaces/archive/runtime-workspace-archive.ts)

GitHub CLI에 이미 로그인한 계정을 특정 프로젝트의 기본 계정으로 사용할 수 있습니다. `--gh`에는 소유자가 설치한 실행 파일의 절대 경로를 지정합니다. `--github-host`는 기본값이 `github.com`이며 자체 호스팅 GitHub의 호스트와 포트도 지정할 수 있습니다.

```sh
ruca account set github work --github-login alice --gh /usr/local/bin/gh --github-host github.example.org
ruca account select github work --repo /work/registered-project
ruca account select github --default --repo /work/registered-project
```

선택할 때 체크아웃의 `origin`과 지정한 GitHub CLI의 계정을 확인합니다. 이후 해당 프로젝트의 GitHub 데이터 명령과 이미 승인한 페어링 조회는 지정한 호스트의 해당 로그인으로 실행합니다. 호스트가 기존 계정으로 페어링 조회 권한을 열었다면 새 계정을 다시 승인해야 합니다. 계정 이름, 호스트와 실행 파일 경로·지문만 Ruca에 저장됩니다. GitHub CLI가 교체되었거나 로그인이 만료되면 같은 계정을 다시 확인해 등록할 수 있습니다. `--token-env`로 설정한 기존 계정과 프로젝트별 선택을 함께 사용할 수 있습니다.

Ruca는 새 토큰을 사용하기 전에 지정한 GitHub 호스트의 `/user`에서 로그인과 숫자 사용자 ID를 확인합니다. 토큰이 교체되면 이 확인을 다시 수행합니다. 한 프로세스는 호스트·로그인·토큰의 동일한 조합에 대한 성공 확인을 최대 5분, 128개까지 메모리에 보관합니다. 메모리 확인 목록에는 토큰의 해시만 들어갑니다. 프로젝트에서 계정을 명시적으로 선택할 때는 서버에 다시 확인합니다.

Use `ruca --json worktree reorder --worktree "$FIRST" --worktree "$SECOND"` to save a first-to-last list of active local Git worktrees. The returned count is zero when all saved ranks already fit the request. Reapply `worktree metadata --worktree "$FIRST" --order NUMBER` to give a row an explicit ascending manual order. [Paired order and rank rules](../orca-host/README.md#save-worktree-display-order)

### Jira Data Center

Register the instance's HTTPS URL, including its context path, and name the environment variable containing the personal access token.

```sh
ruca account set jira office --jira-server https://jira.example.com/tracker --token-env OFFICE_JIRA_PAT
ruca account select jira office
ruca jira test-connection
ruca jira project list
```

The owner CLI uses the instance's REST v2 endpoints and bearer authentication. Use a numeric offset for a continued JQL search. Issue descriptions and comments use Jira Server text, and assignee IDs in this mode are usernames. The host can share this selected instance using its full URL in `--share-jira-site` and the same issue, project and account options. Data Center connections require a Jira version with personal access token support. [Atlassian personal access tokens](https://confluence.atlassian.com/enterprise/using-personal-access-tokens-1026032365.html) · [Jira Data Center search](https://developer.atlassian.com/server/jira/platform/rest/v10006/api-group-search/)

등록한 GitLab 프로젝트의 작업 목록은 `ruca --json gitlab --worktree /checkout work-item browse --kind issue|mr|combined`로 조회합니다. `--page`, `--limit`, `--state`로 페이지를 고르며 MR에는 `--involvement authored|reviewing`, 이슈에는 `--assignee @me`를 지정할 수 있습니다. MR·통합 목록은 `--query`를 받습니다. 통합 결과는 이슈와 MR에서 각각 한 페이지를 읽어 수정 시각순으로 합치며 전체 개수와 페이지 수는 MR 기준입니다. 한 쪽 요청이 실패하면 읽은 쪽의 항목과 오류가 함께 반환됩니다. 기존 `work-item list`의 공급자 원시 응답도 계속 사용할 수 있습니다. [GitLab Issues API](https://docs.gitlab.com/api/issues/) · [GitLab Merge requests API](https://docs.gitlab.com/api/merge_requests/)

GitLab 이슈·MR의 `comment` 명령에 `--receipt`를 붙이면 게시 전 프로젝트와 항목, 로그인 사용자를 확인하고 공급자가 실제로 만든 댓글 ID를 반환합니다. 예를 들어 `ruca --json gitlab --worktree /checkout issue comment 7 --body-file note.md --receipt`를 사용할 수 있습니다. 확인된 영수증에는 작성자, 아바타, 작성 시각과 본문이 있습니다. 응답을 잃었으면 논의를 다시 읽어 게시 여부를 확인하세요. 이 모드는 줄의 첫 내용이 `/`인 GitLab 빠른 작업 명령을 거부합니다. [GitLab Notes API](https://docs.gitlab.com/api/notes/)

`ruca --json gitlab --worktree /checkout mr inline 12 --receipt --path src/new.rs --old-path src/old.rs --line 18 --base-sha BASE --start-sha START --head-sha HEAD --body-file review.md`는 현재 MR diff에서 추가된 줄에 토론을 만들고 댓글·토론 ID, 경로와 행 번호를 확인합니다. SHA 세 개는 해당 MR의 `diff_refs`에서 읽은 커밋 값입니다. 삭제된 줄과 변경 없는 문맥 줄은 GitLab에서 다른 위치 필드를 요구합니다. [GitLab Discussions API](https://docs.gitlab.com/api/discussions/#create-a-new-thread-in-the-merge-request-diff)

`ruca --json gitlab --worktree /checkout mr edit '!37' --state closed`는 프로젝트와 MR의 숫자 ID 및 HEAD를 확인한 뒤 닫고 현재 MR 객체를 반환합니다. 다시 열 때는 `--state opened`를 사용합니다. 상태가 이미 일치하면 쓰지 않으며, 쓰기 응답이 끊기면 현재 상태를 조회합니다. 다른 호스트의 브랜치 리뷰 캐시를 사용하는 클라이언트에서는 수동 새로고침으로 변경을 바로 조회할 수 있습니다. [GitLab MR API](https://docs.gitlab.com/api/merge_requests/#update-merge-request)

`ruca --json gitlab --worktree /checkout issue edit '#7' --receipt --body-file issue.md --add-label triage --add-assignee kim`은 프로젝트와 이슈 번호를 확인하고, 선택한 필드와 담당자가 반영됐는지 조회하여 이슈 객체를 반환합니다. `--state closed|opened`, `--title`, `--remove-label`, `--remove-assignee`도 조합할 수 있습니다. 응답이 끊긴 쓰기는 자동 재전송하지 않습니다. [GitLab 이슈 API](https://docs.gitlab.com/api/issues/#edit-an-issue)

`ruca --json gitlab --worktree /checkout mr edit '!12' --receipt --ready-for-review --body-file review.md --add-label reviewed`는 로컬 소유자로 MR의 프로젝트·전역 ID·HEAD와 변경된 필드를 확인하고 성공 영수증을 반환합니다. 초안 해제와 제목 편집은 별도 요청으로 보냅니다. [GitLab MR API](https://docs.gitlab.com/api/merge_requests/#update-merge-request)


`ruca gitlab --worktree PROJECT issue create --title TITLE --body-file BODY`는 생성된 GitLab 이슈 전체를 반환합니다. `--receipt`를 추가하면 등록된 프로젝트, 생성자와 이슈를 확인한 뒤 원본 형식인 `{ok,number,url}`을 반환합니다. 페어링으로 생성할 때는 `ruca-remote gitlab-create-issue`가 표준 오류에 표시한 UUID를 기록하세요. 같은 요청을 다시 보낼 때만 `--request-id UUID`를 사용합니다.

### OpenSSH 설정에서 접속 이름 찾기

`ruca environment ssh-config`는 로컬 OpenSSH 설정과 Include 파일에서 접속에 쓸 수 있는 Host 이름을 나열합니다. `--query`는 이름·명시한 HostName·사용자에서 검색하고, `--json`은 해당 이름으로 등록한 ruca 환경도 반환합니다. 다른 설정 파일은 `--config PATH`로 지정할 수 있습니다.

```sh
ruca --json environment ssh-config --query build
```

`ruca environment ssh-config --alias build-07`은 하나의 접속 이름에 적용되는 `Host` 패턴을 설정 순서로 읽어 명시된 HostName·User·Port를 표시합니다. `*`, `?`, `!` 예외와 활성 블록의 Include를 적용하며 먼저 지정한 값이 우선합니다. HostName의 토큰은 설정에 적힌 형태로 표시하며, 연결 시 OpenSSH가 확장합니다. `Match all`을 제외한 Match 조건은 연결 시점의 OpenSSH에 맡깁니다. [OpenSSH 설정 규칙](https://man.openbsd.org/ssh_config#Host)

이름을 지정하지 않은 목록은 선언된 별칭과 그 블록에 명시된 값을 보여줍니다. 접속 시점의 와일드카드 기본값, Match 조건, 프록시와 인증 설정은 OpenSSH가 적용합니다. 상대 Include는 주 설정 파일의 디렉터리를 기준으로 찾습니다. 파일명 패턴과 홈 경로는 지원하며, 접속 대상에 따라 바뀌는 Include 경로는 대상 선택 이후 OpenSSH가 처리합니다.
