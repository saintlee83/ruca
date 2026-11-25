#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Audit the pinned Orca RPC catalog and a curated set of user-visible Rust workflows."""

import argparse
from collections import Counter, defaultdict
from fnmatch import fnmatchcase
import json
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
UPSTREAM = "5340578cddee7aae140a9008ab41160cca1fd015"
CATALOG = "src/shared/rpc-contract/rpc-params-catalog.generated.ts"
DOCUMENT = ROOT / "docs/remaining-features.md"
DISPATCHERS = (
    "crates/ruca-host/src/main.rs",
    "crates/ruca-host/src/catalog.rs",
    "crates/ruca-host/src/user_webhooks.rs",
    "crates/ruca-host/src/files/create.rs",
    "crates/ruca-host/src/files/inspect.rs",
    "crates/ruca-host/src/files/inspect/preview.rs",
    "crates/ruca-host/src/artifacts.rs",
)
SCOPES = {"H": "비앱", "S": "공용", "A": "앱", "U": "미판정"}
STATES = {"Y": "제공", "P": "일부", "N": "미제공", "U": "미확인"}

# Evidence is an owner-visible entry point, an implementation, a documented boundary or a test.
EVIDENCE = {
    "resumable-upload": "crates/ruca-host/tests/paired/resumable_upload.rs", "paired-source-links": "crates/ruca-host/src/git_inspection/source_links.rs",
    "group-nested": "crates/ruca-host/tests/paired/nested_projects.rs", "created-stacks": "crates/ruca-workspace/src/index/stack/batch.rs", "retired-names": "crates/ruca-workspace/src/retired_names.rs", "activity-stats": "crates/ruca-workspace/src/activity_stats.rs",
    "group-sharing": "crates/ruca-host/tests/paired/project_groups.rs", "worktree-resources": "crates/ruca-sessions/src/resources.rs", "branch-switch": "crates/ruca-host/tests/git/branch_switch.rs",
    "group-ssh-import": "crates/ruca-cli/tests/group_ssh_import.rs", "legacy-restore": "crates/ruca-host/tests/paired/legacy_restore.rs",
    "cleanup-preview": "crates/ruca-host/tests/paired/workspace_cleanup.rs",
    "cli": "crates/ruca-cli/src/main.rs", "local": "crates/ruca-cli/tests/workflow.rs",
    "profiles": "crates/ruca-workspace/tests/local.rs", "accounts": "crates/ruca-cli/tests/accounts.rs",
    "folder-update": "crates/ruca-host/tests/paired/folder_workspaces.rs", "index-edit": "crates/ruca-host/tests/git/index_edit.rs",
    "git": "crates/ruca-cli/src/git.rs", "git-host": "crates/ruca-host/tests/git.rs",
    "github": "crates/ruca-cli/src/pull.rs", "gh-issue": "crates/ruca-cli/src/issue.rs",
    "checks": "crates/ruca-workspace/src/github/checks/tests.rs", "check-list": "crates/ruca-workspace/src/github/checks/list.rs", "checks-instance": "crates/ruca-workspace/src/github/instance.rs", "checks-refresh": "crates/ruca-workspace/src/github/checks/refresh.rs", "checks-timer": "crates/ruca-workspace/src/github/checks/polling.rs", "check-details": "crates/ruca-host/tests/git/github_check_details.rs", "gitlab": "crates/ruca-cli/src/gitlab.rs",
    "physical-archive": "crates/ruca-workspace/src/lineage/archive.rs",
    "folder-upload": "crates/ruca-remote/src/upload/folder.rs",
    "jira-cards": "crates/ruca-host/src/jira/issue_reads.rs",
    "jira-project": "crates/ruca-host/src/jira/project.rs",
    "jira-connection": "crates/ruca-host/src/jira/connection.rs",
    "paired-archive": "crates/ruca-host/src/git_inspection/archive_worktree.rs",
    "jira-directory": "crates/ruca-host/src/jira/directory.rs",
    "paired-remove": "crates/ruca-host/src/git_inspection/retire_worktree.rs",
    "file-import": "crates/ruca-workspace/src/file_import.rs",
    "azure-review": "crates/ruca-workspace/src/index/stack/batch/azure.rs",
    "gitea-review": "crates/ruca-workspace/src/index/stack/batch/gitea.rs",
    "gitlab-items": "crates/ruca-host/src/repo_settings/gitlab_items.rs",
    "linear-issues": "crates/ruca-workspace/src/linear/shared_views/issues.rs",
    "linear-context": "crates/ruca-host/src/linear_context.rs",
    "linear-query": "crates/ruca-workspace/src/linear/shared_views/issues/mcp.rs",
    "paired-create": "crates/ruca-host/src/git_inspection/new_worktree.rs", "file-delete": "crates/ruca-host/tests/paired/file_delete.rs", "bitbucket-review": "crates/ruca-workspace/src/index/stack/batch/bitbucket.rs", "linear-projects": "crates/ruca-workspace/src/linear/shared_views.graphql",
    "paired-commit": "crates/ruca-host/tests/git/staged_commit.rs",
    "paired-webhooks": "crates/ruca-host/tests/paired/user_webhooks.rs",
    "gitlab-notes": "crates/ruca-workspace/src/gitlab/selected_item/comments.rs",
    "user-webhook": "crates/ruca-sessions/src/chat/webhooks.rs",
    "gitlab-pages": "crates/ruca-workspace/src/gitlab/selected_item/lists.rs",
    "linear-state": "crates/ruca-workspace/src/linear/shared_views/issues/state.rs",
    "gitlab-inline": "crates/ruca-workspace/src/gitlab/selected_item/comments/inline.rs",
    "webhook-inspect": "crates/ruca-sessions/src/chat/webhooks/inspection.rs",
    "linear-change": "crates/ruca-workspace/src/linear/shared_views/issues/change.rs",
    "jira-comment": "crates/ruca-host/src/jira/comment.rs",
    "jira-create": "crates/ruca-host/src/jira/create.rs",
    "jira-transition": "crates/ruca-host/src/jira/transition_write.rs",
    "jira-fields": "crates/ruca-host/src/jira/field_write.rs",
    "ssh-prepare": "crates/ruca-remote/src/ssh/prepare.rs",
    "gitlab-mr-edit": "crates/ruca-workspace/src/gitlab/selected_item/mr_edit.rs",
    "gitlab-quota": "crates/ruca-workspace/src/gitlab/quota.rs",
    "gitlab-merge": "crates/ruca-workspace/src/gitlab/selected_item/merge.rs",
    "copy-directory": "crates/ruca-host/tests/paired/file_copy_directory.rs",
    "webhook-delete": "crates/ruca-sessions/src/chat/webhooks/remove.rs",
    "webhook-minutes": "crates/ruca-sessions/src/chat/webhooks/minutes.rs",
    "gitlab-issue-create": "crates/ruca-workspace/src/gitlab/selected_item/issue_create.rs",
    "gitlab-issue-edit": "crates/ruca-workspace/src/gitlab/selected_item/issue_edit.rs",
    "gitlab-mr-state": "crates/ruca-workspace/src/gitlab/selected_item/state.rs",
    "wsl-prepare": "crates/ruca-remote/src/wsl/prepare.rs",
    "linear-post": "crates/ruca-workspace/src/linear/shared_views/issues/post.rs",
    "git-resolution": "crates/ruca-host/src/git_inspection/conflict.rs",
    "gh-binding": "crates/ruca-host/src/repo_settings/github_login.rs",
    "jira-server": "crates/ruca-workspace/src/jira/server.rs",
    "gh-accounts": "crates/ruca-host/tests/paired/github_accounts.rs", "agent-teams": "crates/ruca-host/tests/paired/agent_teams.rs", "branch-review": "crates/ruca-host/src/hosted_stacks/branch.rs",
    "linear-directory": "crates/ruca-workspace/src/linear/shared_views/teams.rs", "lineage-records": "crates/ruca-host/src/worktree_lineage.rs", "agent-updates": "crates/ruca-host/tests/paired/agent_cli_update.rs", "single-review": "crates/ruca-host/src/hosted_stacks/single.rs",
    "linear-views": "crates/ruca-workspace/src/linear/shared_views.rs", "ssh-auth": "crates/ruca-remote/src/ssh/auth.rs", "paired-stacks": "crates/ruca-host/src/hosted_stacks.rs",
    "linear": "crates/ruca-cli/src/linear.rs", "jira": "crates/ruca-cli/src/jira.rs",
    "session": "crates/ruca-sessions/README.md", "pty": "crates/ruca-sessions/tests/session.rs",
    "import": "crates/ruca-sessions/tests/import.rs", "delegation": "crates/ruca-sessions/tests/delegation.rs",
    "events": "crates/ruca-sessions/tests/events.rs", "hooks": "crates/ruca-sessions/tests/slack_linear_webhooks.rs",
    "ag": "crates/ruca-terminal/README.md", "worker": "crates/ruca-cli/tests/worker.rs",
    "host": "crates/ruca-host/README.md", "paired": "crates/ruca-host/tests/paired.rs",
    "relayed": "crates/ruca-host/tests/relayed.rs", "edge": "crates/ruca-relay-edge/README.md",
    "fence": "crates/ruca-relay-edge/FENCE.md", "ingress": "crates/ruca-relay-ingress/README.md",
    "wake": "crates/ruca-connector-wake/tests/protocol.rs", "push": "crates/ruca-push-gateway/README.md",
    "update": "crates/ruca-update/tests/releases.rs", "build": "BUILD.md",
    "file-transfer": "crates/ruca-host/tests/paired/file_transfer.rs", "watch": "crates/ruca-host/tests/paired/file_watch.rs",
    "active-pty": "crates/ruca-host/tests/paired/active_terminal.rs",
    "approved-pty": "crates/ruca-host/tests/paired/approved_terminal.rs", "setup-import": "crates/ruca-cli/tests/setup_imports.rs",
    "repo-settings": "crates/ruca-host/tests/git/repo_settings.rs",
    "peer-mail": "crates/ruca-host/src/peer_mail.rs", "gce-cell": "deploy/gcp/relay-cell/README.md",
    "managed": "crates/ruca-update/tests/managed.rs", "catalog-migration": "docs/legacy-migration.md",
    "git-activity": "crates/ruca-cli/tests/git_remote.rs", "targets": "crates/ruca-host/tests/paired/host_targets.rs", "gh-attachment": "crates/ruca-workspace/src/github/attachments.rs",
    "desktop": "crates/ruca-desktop/src/main.rs", "browser": "crates/ruca-desktop/src/browser.rs",
    "mobile": "crates/ruca-mobile/README.md", "web": "crates/ruca-web/README.md",
    "usage": "crates/ruca-sessions/src/main.rs",
    "editor": "crates/ruca-desktop/src/document.rs", "explorer": "crates/ruca-desktop/src/explorer.rs",
    "desktop-review": "crates/ruca-desktop/src/review.rs", "desktop-pr": "crates/ruca-desktop/src/pulls.rs",
    "desktop-pty": "crates/ruca-desktop/src/terminal_session.rs", "desktop-chat": "crates/ruca-desktop/src/chat.rs",
    "desktop-update": "crates/ruca-desktop/src/updates.rs", "mobile-ui": "crates/ruca-mobile/src/lib.rs",
    "web-ui": "crates/ruca-web/tests/browser.mjs",
    "projects": "crates/ruca-cli/tests/projects.rs", "refs": "crates/ruca-workspace/src/references.rs",
    "composio": "crates/ruca-workspace/src/composio/tests.rs",
    "google": "crates/ruca-workspace/src/google/tests.rs", "skills": "crates/ruca-cli/tests/skills.rs",
    "agent-accounts": "crates/ruca-sessions/tests/accounts.rs",
    "attachments": "crates/ruca-sessions/tests/attachments.rs",
    "artifacts": "crates/ruca-artifacts/README.md", "capacity": "crates/ruca-sessions/src/capacity.rs",
    "run-tests": "crates/ruca-sessions/tests/groups.rs", "bot-import": "crates/ruca-sessions/src/chat/config.rs",
    "git-remote": "crates/ruca-cli/tests/git_remote.rs", "gh-projects": "crates/ruca-workspace/src/github/projects.rs",
    "gh-issue-types": "crates/ruca-workspace/src/github/projects/issue_types.rs", "gh-fields": "crates/ruca-workspace/src/github/projects/edit.rs", "gh-queue": "crates/ruca-workspace/src/github/checks/merge_queue.rs", "introductions": "crates/ruca-host/tests/paired/introductions.rs",
    "gl-manage": "crates/ruca-workspace/src/gitlab/manage.rs", "vault": "crates/ruca-sessions/src/chat/vault.rs",
    "items": "crates/ruca-sessions/tests/items.rs", "memory": "crates/ruca-sessions/src/chat/memory.rs",
}
# One row = one outlined operator outcome. ns:a,b expands to exact method names; * is a glob.
# @path is a pinned upstream source for workflows outside the RPC catalog.
WORK = """
# 프로젝트·워크트리·파일
HP|등록한 저장소·워크트리 목록과 경로 조회|repo:list,show,gitAvailable project:list worktree:list,show projectHostSetup:list|local,paired|로컬 카탈로그와 권한에 따른 페어링 조회가 있다. 호스트 설정 목록은 등록한 로컬 항목으로 제한한다.
HY|로컬 Git 프로젝트 등록·해제|repo:add,rm|local,profiles|기존 체크아웃의 기본 경로를 등록·해제하며 연결 워크트리를 같은 프로젝트로 묶는다.
HP|일반 폴더 작업공간 관리|folderWorkspace:*|projects,folder-update,desktop|일반 폴더의 보관·복원, 별명·메모·상태·고정과 선택을 저장한다. 소유자 CLI와 폴더를 명시적으로 공유한 런타임은 보관한 행을 포함한 목록과 정확한 등록 경로의 존재·이동 상태를 읽는다. 쓰기 권한을 따로 부여하면 이름·메모·상태·보관·고정·읽지 않음·정렬·최근 활동을 한 번에 수정한다. 기본 이슈·리뷰를 선택·변경·해제하면 재시작 후에도 표시한다. 승인한 특정 등록을 로컬·페어링 CLI에서 해제할 수 있고 파일·초안·세션은 보존한다. 소유자가 승인한 기존 디렉터리를 지정한 그룹에 페어링·SSH로 등록할 수 있다. 중복 요청은 같은 등록을 반환한다. 기존 경로가 사라진 폴더는 소유자가 승인한 새 위치로 다시 연결하며 ID·메모·그룹을 보존한다. 경로를 생략하면 그룹의 기존 기본 폴더를 확인해 등록한다. 여러 이슈·리뷰를 기준 목록과 대조해 동시 추가·삭제와 개별 필드 수정을 병합하며 선택한 항목과 재시도 결과를 유지한다. 외부 계정에 묶인 출처와 대화 발견 경로의 입력은 남아 있다.
HP|연결 워크트리 생성·보관·복원|worktree:create,archive,restore|local,profiles,paired-create,physical-archive,paired-archive|소유자 CLI에서 Git 워크트리를 만들고 목록에서 보관·복원하며 작업 파일을 유지한다. 원본에는 체크아웃을 회수·재생성하는 RPC가 있으나 고정 버전의 자동 보관 정책은 비활성이다. macOS·Linux에서 페어링이나 SSH로 승인한 로컬 커밋과 브랜치의 일반 체크아웃을 생성하고 부모 관계를 기록한다. 소유자 CLI에서 깨끗한 체크아웃의 실제 디스크 공간을 회수하고, 보존 브랜치의 현재 HEAD와 메타데이터를 원래 경로에 복원할 수 있다. 페어링과 SSH에서도 승인한 체크아웃 UUID·로컬 브랜치·커밋을 대조해 보관하고, 호스트를 재시작한 뒤 원래 경로로 복원한다. 소유자는 생성 시 선택한 원격 브랜치를 갱신하고 확인한 커밋으로 바로 체크아웃을 만든다. 갱신에 실패해 이미 받은 커밋을 사용하는 경우 해당 ref와 커밋을 표시한다. 페어링에서의 원격 가져오기와 전체 생성 옵션은 남아 있다.
HP|저장소 복제·초기화·원격 추가와 호스트 설정|repo:addRemote,clone,create,checkCloneTarget,defaultCreateParent projectHostSetup:clone,create,delete,setupExistingFolder,update|projects,cli|로컬 저장소와 일반 폴더 생성, 대상 검사, HTTPS·SSH·로컬 Git 복제와 등록을 제공한다. 소유자는 새 프로젝트의 상위 경로를 저장하거나 초기화하고, 이름만 지정해 그 아래에 프로젝트를 만든다. 페어링한 클라이언트는 호스트에 설정된 경로를 읽는다. 소유자는 복제 전에 경로 충돌을 확인하고 사용 가능한 이름을 제안받을 수 있다. 이미 등록된 체크아웃의 원본이 일치하면 동시 복제를 포함한 재시도에서 같은 등록과 미커밋 파일을 보존한다. SSH 환경에 연결해 대상 소유자가 승인한 기본 Git 체크아웃 또는 일반 폴더를 그 호스트에 등록한다. 같은 요청은 기존 등록을 반환한다. 중간 호스트의 repo.addRemote는 원본과 같이 대상 호스트로 연결하라는 오류를 반환하며 실제 등록은 대상의 repo.add가 수행한다. 대상 호스트가 부모 경로·이름·종류를 지정하면 페어링·SSH로 새 Git 프로젝트와 일반 폴더를 생성한다. 기존 빈 폴더의 권한을 유지하고 같은 요청은 같은 프로젝트를 반환한다. 목적지와 비공개 준비 디렉터리는 같은 파일시스템이어야 하며 여러 호스트에 일괄 설치하는 흐름은 남아 있다.
HP|저장소의 sparse 프리셋·기준 ref·훅·이슈 명령 구성|repo:baseRefDefault,hooks,hooksCheck,issueCommandRead,issueCommandWrite,removeSparsePreset,saveSparsePreset,searchRefs,setBaseRef,setupScriptImports,sparsePresets|projects,cli,setup-import,repo-settings|기준 ref·sparse 프리셋을 저장하고 워크트리에 적용한다. 선택한 체크아웃의 YAML 훅을 읽고 이슈 명령의 프로필·레거시·공유 소스를 구분해 편집·조회한다. 로컬 CLI는 9종의 도구·패키지 설정에서 setup·archive 후보와 지원하지 않는 필드를 추출한다. 승인한 프로젝트는 페어링·SSH에서 같은 후보와 로컬 Git의 기본 ref·remote 수, 저장된 sparse 프리셋을 조회할 수 있다. 브랜치 이름 공유를 허용하면 검색어와 remote 범위로 필터링하고 같은 이름은 Git ref로 구분한다. 이슈 명령을 따로 공유하면 프로필·로컬·공유 명령의 내용과 적용 우선순위도 읽는다. 별도 편집 권한으로 sparse 프리셋을 만들고 ID로 이름·디렉터리를 수정하거나 삭제한다. 승인된 호출자는 로컬 Git ref를 검증한 뒤 새 워크트리에 적용할 기준도 설정할 수 있다. 쓰기 권한으로 비공개 이슈 명령을 편집·해제할 수 있다. 공유한 체크아웃에서는 setup·archive 명령과 검토 SHA-256을 읽고 설정을 검사한다. 별도 권한으로 로컬 브랜치·커밋의 훅과 검토 SHA-256도 조회한다. 소유자는 워크트리 기준으로 선택한 원격 브랜치를 가져올 수 있다. 페어링에서의 원격 ref 갱신과 스크립트 승인·실행 정책이 남아 있다.
HP|프로젝트 그룹과 하위 저장소 일괄 관리|projectGroup:*|projects,cli,group-ssh-import,group-sharing,group-nested|로컬 그룹 생성·중첩·이동·삭제, 일괄 수정, ignore 규칙을 적용하는 하위 저장소 스캔·선택 가져오기가 있다. 그룹에 등록한 상위 경로의 setup·archive·이슈 명령을 실행하지 않고 읽는다. 저장한 SSH 환경에 ruca가 설치돼 있으면 동일한 ignore 규칙과 상한으로 원격 하위 저장소를 찾고 선택한 경로를 원격 카탈로그에 일괄 등록한다. 이미 등록한 저장소의 그룹은 보존한다. 페어링·SSH에서는 공유한 그룹의 표시 설정·폴더별 훅 정책을 일괄 변경하고 적용될 명령을 미리 볼 수 있다. 관리 권한을 준 트리 아래에서 그룹을 생성·삭제할 수 있다. 별도로 선택한 프로젝트를 편집 가능한 그룹 사이 또는 최상위로 이동하고 소수점 순서를 유지한다. 이전 프로필에 저장한 그룹 순서도 가져온다. 삭제 후 등록 프로젝트와 파일은 유지한다. 별도로 공유한 스캔 루트에서는 중첩 저장소를 그룹별·개별로 등록하며 저장소별 성공·기등록·실패를 돌려준다. 훅 실행과 신뢰 처리가 남아 있다.
HP|워크트리 계보·준비·종료 관리|worktree:adoptProvisionedRoot,forceDeleteBranch,lineageList,listRetiredNames,previewNestedRemoval,resolveCallerParent,resolveMrBase,resolvePrBase,rm,runApprovedSetup|projects,cli,retired-names,lineage-records,paired-remove|페어링한 런타임과 휴대폰에서 저장된 이름·고정·읽음 상태 및 활성 부모·자식 관계를 조회한다. 로컬에서는 순환을 거부하고 제거 미리보기와 HEAD 검사를 거쳐 깨끗한 연결 워크트리를 제거하고 브랜치를 보존한다. 선택한 연결 체크아웃 아래에 물리적으로 중첩된 같은 저장소의 워크트리를 깊은 경로부터 브랜치·HEAD와 함께 미리 본다. 독립 권한으로 페어링 조회를 제공한다. 자동 생성 이름을 Git 체크아웃에 예약하고, 생성 후 사용한 이름을 보존해 재할당을 막는다. 권한을 준 프로젝트의 사용 이름과 전체 사용된 이름 묶음을 페어링·SSH에서 조회한다. 양쪽 Git 체크아웃을 공유하면 부모·자식 인스턴스와 등록 시각을 직접 연결 또는 SSH로 조회한다. Git 관리 디렉터리가 바뀌면 기록과 권한이 무효화된다. 현재 체크아웃과 실행 중인 PTY의 출처를 대조해 부모를 판별한다. 소유자가 새 Git 워크트리를 만들면 확인된 부모와 새 인스턴스 사이에 관계를 기록한다. Unix에서 승인한 깨끗한 관리 워크트리를 페어링·SSH로 분리할 수 있다. 브랜치와 작업 파일을 보존하고 강제 종료 후 소유자가 복구할 수 있다. 소유자는 GitHub PR·GitLab MR 번호와 Git 원격을 선택해 해당 리뷰의 최신 커밋을 가져오고 그 커밋으로 워크트리를 만들 수 있다. 삭제된 리뷰는 오류로 반환한다. 페어링 리뷰 시작점, 폴더 계보·교차 저장소 관계, 강제 삭제와 종료 훅이 남아 있다.
HP|리뷰·이슈 URL을 작업공간에 연결하고 역조회|reference:*|projects,refs,host|수동으로 연결한 리뷰·이슈 URL을 정규화하고 프로젝트·워크트리별로 검색한다. 별도 권한의 페어링 조회를 제공한다. 폴더의 기본 이슈·리뷰 중 식별 가능한 URL은 선택 상태를 표시하고 수동 참조와 중복 없이 역조회한다. Git 워크트리에서도 URL별 선택을 지정·해제하고 조회한다. 완료되거나 가져온 구조화 대화의 답변에서 이슈·리뷰 URL을 추출해 해당 작업공간에 연결한다. 별도 권한으로 공급자·대화 ID와 함께 역조회한다. 출처를 공유하면 일치하는 로컬 대화의 최근 워커 상태를 확인한다. 가져오기 기록만 있거나 실행 호스트의 증거가 없으면 확인 불가로 표시한다. 실시간 터미널에서의 자동 발견과 외부 호스트 워커 조회가 남아 있다.
HP|작업공간 포트 검색·HTTP 확인·프로세스 종료|workspacePorts:*|projects,cli|Unix에서 작업공간의 사용자 소유 TCP 리스너를 찾아 루프백 HTTP 상태를 확인한다. macOS·Linux는 프로세스 식별자를 고정하고 작업공간·포트를 재검사한 뒤 SIGTERM을 보낸다. Windows에서도 사용자 SID·작업 디렉터리와 실제 서버 측 PID를 대조해 IPv4·IPv6 리스너를 조회하고 루프백 HTTP 상태를 확인한다. 권한을 준 워크트리에서는 페어링·SSH로 같은 계정의 IPv4·IPv6 리스너를 조회하고, 중첩된 프로젝트와 다른 사용자의 리스너를 제외한다. 호스트가 승인한 워크트리·프로세스와 정확한 루프백 URL에서 HTTP·HTTPS 제목과 아이콘을 읽는다. HTTPS는 인증서 지문을 확인하며 다른 프로세스가 포트를 넘겨받으면 요청을 차단한다. 호스트가 허용한 리스너는 페어링에서 실행 호스트·등록된 작업공간·소유자를 확인하고 고정된 프로세스에 종료를 요청한다. Windows는 `TerminateProcess`를 사용한다. 외부·컨테이너 포트 분류와 네이티브 Windows 검증은 남아 있다.
HY|공유 파일과 폴더 탐색·읽기|files:read,readDir,stat|host,paired|공유한 워크트리에서 UTF-8 본문과 파일·디렉터리의 크기·수정 시각을 조회하고 제공 가능한 파일시스템에서는 변경 시각도 조회한다. 같은 연결은 30초간 일관된 디렉터리 목록을 이어 받고, 감시 이벤트나 권한 변경 후에는 다시 확인한다. 링크 분류를 요청하면 같은 공유 루트 안의 디렉터리 링크를 표시하고 페이지를 재개할 때 대상을 다시 확인한다. 큰 목록은 페이지당 5,000개까지 제공하고 16 MiB를 넘으면 커서 다음 항목만 유지한다. 소유자와 클라이언트가 모두 링크 읽기를 선택하면 같은 루트의 링크로 본문·메타데이터·하위 목록을 읽는다. 경계 밖 링크와 교체된 경로는 거부한다. 정규 파일 본문은 최대 512 KiB로 제한한다.
HP|새 파일·디렉터리 생성과 조건부 텍스트 저장|files:createDir,createDirNoClobber,createFile,write,writeIfUnchanged|host,paired|새 경로에 파일과 디렉터리를 만들고, 최대 128 KiB의 UTF-8 편집 버퍼를 읽을 때의 서명으로 저장한다. 서명 생략 시 같은 연결에서 마지막으로 읽은 내용을 확인한다. 삭제된 파일도 생성·편집 권한과 allowMissing이 있으면 복원하며 다른 클라이언트가 만든 파일을 보존한다. 최대 50 MiB의 UTF-8 버퍼는 연결에 묶인 청크로 전송하고 마지막에 전체 파일 서명을 검사해 교체하거나 복원한다. macOS OpenSSH와 Linux에서 50 MiB 교체와 초과 거부를 확인했다. Windows에서 기존 파일 내용을 바꾸는 원자적 교체는 네이티브 NTFS 검증이 남았다.
HP|공유 파일 복사·이름 변경·삭제와 내용 검색·감시|files:copy,delete,rename,search,searchPaths,watch,unwatch|host,file-transfer,watch,file-delete,file-import,copy-directory|허가된 루트에서 문자열·경로를 검색한다. 별도 쓰기 권한으로 같은 루트의 일반 파일을 서명 확인 후 복사·이름 변경하며 기존 목적지를 보존한다. 소유자가 선택한 디렉터리에서 페어링·SSH 구독으로 파일 생성·수정·삭제를 통지하고 같은 연결에서 구독을 해제한다. macOS와 Linux에서는 OS의 파일 변경 알림을 함께 받아 샘플 사이에 생겼다가 사라진 항목은 공유 디렉터리의 새로 고침으로 알린다. 크기와 수정 시간이 같은 파일의 변경도 알려 주며 숨김 항목과 중첩 워크트리의 이름은 공유하지 않는다. OS 알림을 사용할 수 없는 디렉터리는 주기적으로 검사한다. 소유자가 개별 승인한 일반 파일은 신원과 SHA-256을 재검사한 뒤 원격으로 영구 삭제할 수 있다. 소유자는 로컬 파일과 폴더를 반복 지정해 빈 디렉터리를 포함한 전체 트리를 기존 이름과 충돌하지 않게 가져올 수 있다. 별도로 승인한 폴더 트리를 지정한 새 경로에 복사한다. 빈 디렉터리와 실행 권한을 보존하며, 원본이 바뀌거나 목적지가 생기면 덮어쓰지 않는다. 승인한 워크트리의 폴더는 페어링 또는 SSH로 빈 대상 경로에 이동할 수 있다. 두 요청이 겹쳐도 대상의 기존 데이터를 보존하며, 원본이 바뀌면 이동을 거부한다. 별도로 승인한 디렉터리는 변경 여부를 확인하고 같은 볼륨의 전용 복구 폴더로 옮긴 뒤 영구 삭제한다. 삭제 도중 호스트가 중단되면 남은 파일의 원래 경로를 기록에서 확인할 수 있다.
HP|파일 업로드·청크 저장·바이너리 전송|files:commitUpload,readChunk,replaceWithUpload,saveAbort,saveBegin,saveChunk,saveCommit,writeBase64,writeBase64Chunk|host,paired,resumable-upload,folder-upload|별도 권한으로 바이너리를 청크 단위로 읽고 최대 50 MiB의 새 파일을 업로드한다. 같은 연결에서 순서·길이·SHA-256을 확인해 완료하거나 취소하며 기존 파일은 보존한다. 재개 권한이 있으면 연결이 끊긴 뒤 같은 페어링에서 저장한 접두 SHA-256을 검증하고 이어 쓰거나 완료 요청을 다시 보낼 수 있다. 별도 권한과 기존 파일의 SHA-256을 제시하면 파일 식별자와 내용 변경 여부를 확인한 뒤 교체한다. Wine에서는 기존 파일 교체가 거부되어 원본이 유지된다. 신규 디렉터리 생성과 업로드 권한을 함께 준 작업공간에서는 폴더 전체를 빈 디렉터리까지 가져오고 같은 페어링에서 중단 지점의 내용을 확인해 재개한다. 네이티브 Windows 파일 교체는 미검증이다.
SP|터미널 산출물·채팅 이미지·문서 미리보기 전송|files:readChatImage,readDocPreview*,*TerminalArtifact*,resolveTerminalPath|host,paired|승인한 바이너리 루트에서 문서 본문과 허용한 상대 자산을 읽고, 파일 크기·수정·변경 시각을 확인하며 나누어 전송한다. 페어링·SSH로 같은 워크트리 안의 채팅 이미지를 MIME 형식과 함께 읽는다. 확장자가 없으면 PNG·JPEG·GIF·WebP 헤더로 판별한다. 전역 임시 채팅 경로와 터미널 산출물 경로 해석은 남아 있다.
SP|프로젝트·워크트리 정렬·표시·활성 상태 설정|project:update repo:reorder,setHidden,update worktree:activate,persistSortOrder,set|projects,desktop|로컬 프로젝트 정렬, 워크트리별 순서·이름·메모·고정·읽음·상태 저장과 활성 작업공간 선택을 지원한다. 페어링·SSH에서는 승인한 체크아웃의 표시 이름·메모·고정·읽지 않음 상태를 함께 수정하고, 선택한 여러 프로젝트의 워크트리 순서를 한 번에 저장한다. 다른 표시 속성과 앱 창의 활성화 동기화가 남아 있다.
HP|워크트리 생성 전 준비와 백그라운드 활동 점검|worktree:detectedList,prefetchCreateBase,ps,releaseBotHome,sleep,teardownMissingTerminals|local,session|새 워크트리의 기준 ref·커밋을 확인하고 선택한 원격 브랜치 하나를 가져온다. 로컬 소유자는 갱신 성공·기존 추적 커밋 사용·로컬 기준 사용을 구분해 확인한다. Unix에서는 이 체크아웃에서 실행 중인 소유자 프로세스를 조회한다. 별도로 공유한 프로젝트는 등록 시점을 확인한 뒤 현재 Git 체크아웃과 보관 상태·연결 계보를 페어링과 SSH로 조회한다. 활동을 공유한 체크아웃은 직접·SSH로 PTY·구조화 에이전트의 실행·종료 상태와 변경된 행을 조회한다. 캐시 대체 목록·가시성 규칙, TUI 화면 기반 상태 추론, 수면·봇 홈 반납·누락 터미널 정리는 남아 있다.
SP|서버 경로·문서 목록·텍스트 포맷과 열기·미리보기|files:browseServerDir,formatText,list,listAll,listMarkdownDocuments,open,openDiff,pathsExist,readPreview|host,desktop|허가된 워크트리의 경로 존재 확인, 재귀 파일·Markdown 문서 목록과 텍스트 미리보기를 지원한다. 등록 전에도 승인한 서버 디렉터리를 기준으로 절대·상대 경로를 탐색한다. 이름·유형을 자연 정렬해 반환하며 링크와 Git 관리 경로는 생략한다. 프로젝트 소유자가 승인한 포매터는 편집 중인 텍스트를 표준 입력으로 받아 결과를 반환하며 원본 파일을 보존한다. 실제 macOS·Linux와 Windows 실행 파일에서 출력·시간 제한을 확인했다. 공유한 파일의 일반 텍스트는 512 KiB까지 미리 보고, 이미지와 PDF는 전송 한도 안에서 원본 바이트·MIME 형식으로 받는다. 서버 드라이브 전체 탐색과 UI 열기가 남아 있다.
# Git과 호스팅 서비스
HP|Git 상태·ref·blame·이력·커밋과 작업 파일 비교|git:status,upstreamStatus,checkIgnored,refs,branchCompare,diff,branchDiff,commitCompare,history,localBranches,commitDiff,blame|git-host,host|페어링 조회는 SHA-1·SHA-256 저장소의 Git 객체 형식에 맞춰 상태·이력·파일·blame을 읽고 전체 객체 ID를 검사한다. 지정한 기준 브랜치에 없는 커밋을 페이지로 읽고 앞섬·뒤처짐, 미푸시 커밋과 제한 내 파일·줄 변경량을 표시한다. HEAD의 원문과 줄별 작성자는 커밋 기준 blame으로 조회하고, 동일한 이력이면 기존 결과를 재사용한다. 요청 시 인덱스의 속성을 적용한 줄 변경량과 병합 기준 대비 합계를 조회하며 검사 중 인덱스가 바뀌면 결과를 거부한다. 부모의 Git 상태에 별도로 승인한 서브모듈의 커밋·추적·미추적 변경과 복원 재귀 여부를 표시한다. 읽기 오류 전까지 수집한 목록과 오류를 함께 반환하며 브랜치 비교 우선순위를 적용한다. 객체·응답·작업 파일 읽기에는 크기 한도가 있고 작업 파일에는 별도 권한이 필요하다. 로컬 브랜치 목록에 같은 저장소에서 공유 중인 활성 체크아웃의 경로를 표시한다. 첫 커밋 전인 브랜치도 경로를 표시하고, 분리한 HEAD와 미공유 경로는 제외한다. 되돌리기 충돌은 클라이언트가 지원하는 경우에만 명시하고 승인된 서브모듈 포인터의 실제 변경을 기준 커밋과 비교한다.
HY|선택한 파일 스테이징·해제와 인덱스 커밋|git:stage,unstage,commit|git,local,index-edit,paired-commit|등록된 로컬 체크아웃에서 Git 훅과 파일별 경계를 유지한다. 별도 쓰기 권한을 가진 페어링 클라이언트도 선택한 일반 파일을 개별·일괄 스테이징 또는 해제할 수 있다. 소유자 CLI와 별도로, 페어링·SSH로 승인한 SHA-1·SHA-256 체크아웃의 인덱스를 커밋한다. 브랜치·부모·스테이징 트리가 달라지면 거부하고, 훅·서명 또는 그룹 공유 권한이 필요한 커밋은 로컬 Git에서 수행한다.
HP|브랜치·병합·리베이스·체리픽·되돌리기와 충돌 복구|git:abortMerge,abortRebase,checkout,cherryPick,completeMerge,createBranch,fastForward,rebaseFromBase,revert,sequencerAbort,sequencerContinue,switchBranch,resolveConflict|git,local,branch-switch,git-resolution|로컬 CLI는 고정 커밋과 충돌 후 계속·중단을 지원한다. 선택한 파일 한 개를 해결됨으로 표시하거나 파일 유지·삭제를 선택할 수 있고 다른 스테이징 항목을 보존한다. 독립 권한을 받은 페어링·SSH 클라이언트는 전체 객체 ID에서 현재 체크아웃을 유지한 채 로컬 브랜치를 만든다. files ref 저장소의 동시 생성·중복과 잠금을 검사한다. 별도로 허용한 깨끗한 워크트리는 기존 로컬 브랜치로 전환할 수 있다. 사용 중인 터미널·에이전트, 미커밋 변경과 무시한 파일의 충돌을 확인한다. 직접 연결과 SSH에서도 승인한 충돌 파일을 해결됨으로 표시하거나 유지·삭제할 수 있다. 인덱스 항목과 작업 파일이 승인 후 바뀌면 중단하고 삭제를 선택한 파일은 복구용 사본을 남긴다. 다른 원격 변경 RPC와 그래픽 충돌 편집기가 남아 있다.
HY|Git 원격 동기화와 포크 동기화|git:fetch,pull,push,forkSync|git-remote,git|등록된 Git에서 fetch·pull·push와 GitHub 포크 기본 브랜치 동기화를 제공한다. 포크는 지정한 upstream을 검사하고 fast-forward 가능한 경우 갱신한다.
HP|AI 커밋 메시지와 PR 필드 생성|git:*Generate*,generate*,discoverCommitMessageModels|projects,cli|로컬 Ollama 모델을 찾아 스테이징한 diff의 커밋 메시지 또는 기준 ref와 HEAD 차이의 PR 제목·본문을 생성한다. 호스팅 공급자별 선택, 스트리밍·전용 취소 API가 남아 있다.
HP|변경 폐기와 위험 파일·서브모듈 점검|git:discard,bulkDiscard,atRiskLocalFiles,submoduleStatus|git-remote,git|로컬에서 경로별·일괄 폐기, 위험 파일 목록과 직접 서브모듈 상태를 확인한다. 승인한 파일과 주 체크아웃의 내용·무시 규칙을 비교해 회수 위험을 분류하고, 별도로 고정한 서브모듈의 HEAD·브랜치·추적·충돌·최대 1,000행 상태를 읽는다. 권한 밖 파일은 불완전으로 표시한다. 원격 폐기·일괄 폐기가 남아 있다.
HP|GitHub 이슈와 PR의 기본 조회·생성·수정·댓글·리뷰·병합|github:addIssueComment,addPRReviewComment,addPRReviewCommentReply,createIssue,issue,listIssues,mergePR,prComments,updateIssue,updatePR,updatePRState,updatePRTitle|github,gh-issue|로컬 API 명령을 제공한다. 모든 원본 필드·원격 호출 경로의 동등성은 확인되지 않았다.
HY|GitHub PR 체크·커밋 상태 확인|github:prChecks,prCheckDetails|github,checks,check-list,check-details,checks-instance,checks-refresh,checks-timer|GitHub.com·승인한 Enterprise Server의 체크·커밋 상태·승인 대기 목록과 상세·주석·실패 로그를 소유자 CLI와 직접·SSH 페어링에서 읽는다. 목록과 상세는 프로젝트별 독립 권한이며 목록은 현재 PR head를 앞뒤로 확인한다. Enterprise 계정과 로그 스토리지는 HTTPS 호스트·포트에 고정한다. 호스트 주기별 ETag 재검증, 동시 다운로드 공유, 완료 로그 발췌와 수동 새로고침을 지원한다. 소유자가 1~60초 재사용을 지정하면 타이머 조회가 공급자 호출을 생략한다. 주기 변경은 실행 중에 적용되며 늦은 응답보다 최신 전체 결과를 우선한다. 기본·수동 조회는 실시간이다. 제공 범위는 이 두 RPC이며 운영 Enterprise Server는 미검증이다.
HP|GitHub 리뷰어·자동 병합·체크 재실행·리뷰 상태 관리|github:markPRDraft,markPRReadyForReview,removePRReviewers,requestPRReviewers,rerunPRChecks,resolveReviewThread,setPRAutoMerge,setPRCommentReaction,setPRFileViewed|github,checks,gh-queue|리뷰어 변경, 자동 병합, 검사의 재실행, 초안 상태·파일 읽음·스레드 해결·반응을 제공한다. 소유자·별도 승인된 데스크톱은 현재 PR의 기준 브랜치 대기열 정책과 해당 PR의 순번·상태를 조회한다. 소유자는 기대한 HEAD로 대기열 등록을 요청하고 방금 조회한 항목 ID로 제거할 수 있다. 공급자 제거 요청에는 원자적인 항목 조건을 지정할 수 없어 경합이나 응답 유실은 미확인으로 표시한다. 스택 단위 병합이 남아 있다.
HP|GitHub Projects 뷰·아이템·필드와 조직 단위 접근|github:project.*|github,gh-projects,gh-fields,gh-issue-types|사용자·조직별 프로젝트·뷰·필드·아이템을 조회하고, 소속과 쓰기 권한을 확인해 여섯 필드 형식의 값을 수정·해제한다. 저장소에 지정한 GitHub Enterprise 계정은 일치하는 호스트의 GraphQL API로 조회·수정한다. 저장소별 이슈 유형을 소유자 CLI에서 조회·지정·해제하고, 승인한 프로젝트의 목록은 직접·SSH에서 읽는다. 소유자와 별도 권한을 받은 런타임은 저장소 라벨과 담당자 후보를 여러 페이지에 걸쳐 조회한다. 별도 쓰기 권한을 받은 데스크톱은 승인된 저장소의 이슈 유형을 지정하거나 해제한다. 지정한 유형이 이미 적용됐으면 그대로 두고, 응답이 끊기면 같은 이슈를 다시 읽는다. 프로젝트 소유자와 번호를 따로 승인하면 소유자 CLI·페어링·SSH에서 Projects v2 주소를 해석하고 순서대로 뷰를 읽는다. 뷰의 표 데이터를 별도로 공유하면 선택한 뷰의 필터·필드 순서와 최대 500개 항목을 조회한다. 해당 GitHub Enterprise 스키마가 필터 검색을 지원하지 않으면 전체 목록으로 대체하지 않고 제한을 알린다. 선택한 계정 전체의 프로젝트 목록을 별도로 승인하면 개인 프로젝트와 조직별 프로젝트 메타데이터를 조회한다. 일부 조직의 조회 실패도 구별한다. 프로젝트 항목과 필드를 승인하면 페어링·SSH로 텍스트·숫자·날짜·단일 선택·반복 필드를 변경하거나 비운다. 쓰기 응답을 잃으면 셀을 다시 확인한다. 저장소 슬러그로 작업 항목과 댓글을 관리하는 기능과 실제 Enterprise 인스턴스 검증이 남아 있다.
HP|호스팅된 리뷰와 스택 리뷰 생성|hostedReview:*|projects,github,gitlab,created-stacks,paired-stacks,single-review,branch-review,bitbucket-review,azure-review,gitea-review|스택의 브랜치 쌍·커밋·게시 상태를 미리 확인하고 같은 원격의 두 브랜치로 GitHub PR·GitLab MR을 생성한다. 소유자는 게시된 스택 전체를 미리 보고 GitHub.com 스택 또는 GitLab 브랜치별 MR 체인을 만들 수 있다. 단계별로 기존 리뷰와 새 리뷰를 확인하고 중간에 끊긴 작업을 다시 실행할 수 있다. 페어링·SSH에서도 승인한 체크아웃의 게시된 자식 브랜치를 기존 GitHub 스택에 추가할 수 있다. PR 생성 뒤 스택 등록만 실패하면 확정된 PR을 돌려주며 재시도 시 중복 생성을 방지한다. GitHub.com·GitHub Enterprise Server·GitLab.com·자체 호스팅 GitLab의 승인된 저장소에서는 일반 PR·MR 생성 조건을 확인하고 페어링·SSH로 생성한다. 페어링으로 브랜치의 열린·완료 리뷰를 조회하고 재조회·캐시 결과를 구분한다. 병합된 리뷰에 로컬 HEAD가 실제 포함됐는지 확인하고, 양쪽 프로젝트가 승인된 포크는 조회할 수 있다. Bitbucket Cloud에서도 승인한 작업공간·저장소 UUID를 대조해 단일 PR을 조회·생성하고 커밋 상태를 읽는다. Azure DevOps Services와 Server 및 Gitea에서도 승인한 프로젝트·저장소 식별자를 대조해 단일 PR의 조회·생성과 상태 확인을 제공한다. 포크 리뷰 생성과 이들 공급자의 스택 생성이 남아 있다.
HP|GitLab 이슈·MR 조회와 논의·병합 및 파이프라인 결과|gitlab:addIssueComment,addMRComment,addMRInlineComment,createIssue,listIssues,listMRs,mergeMR,resolveMRDiscussion,workItemByPath,workItemDetails|gitlab,cli,gitlab-items,gitlab-pages,gitlab-notes,gitlab-inline,gitlab-merge,gitlab-issue-create|로컬 CLI는 IID·고정 SHA 검증과 작업·트리거 상태 요약을 제공한다. 페어링·SSH에서는 승인한 호스트·프로젝트의 이슈·MR 카드를 조회한다. 상세 권한이 있으면 논의·diff·승인과 같은 프로젝트의 파이프라인 작업을 읽는다. 이슈와 MR 목록을 별도 권한으로 조회하고 사용자 역할, 담당자, 검색어와 페이지를 지정한다. 소유자는 최근 연 프로젝트 10곳을 조회한다. 독립 권한으로 프로젝트 라벨과 상속된 구성원을 조회하고, MR의 현재 HEAD 및 노트를 확인해 토론을 해결하거나 다시 열 수 있다. 별도로 승인한 이슈·MR에는 일반 댓글을 쓰고 작성자와 대상 ID를 확인한다. 응답이 끊기면 중복 게시를 막기 위해 자동 재전송을 하지 않는다. 별도 권한이 있으면 MR의 기준·시작·최종 커밋과 추가된 줄을 대조해 이름이 바뀐 파일에도 인라인 댓글을 작성한다. 같은 프로젝트에서 승인한 MR을 일반 또는 스쿼시 방식으로 병합한다. GitLab이 소스 SHA를 검사하며, 응답이 끊긴 경우에는 상태만 다시 조회한다. 페어링·SSH로 승인한 프로젝트의 이슈를 생성하고 요청 UUID로 결과를 복구한다. 서로 다른 호스트가 같은 요청을 받아도 한 번만 생성한다. GitLab이 이슈 번호를 보내기 전에 연결이 끊기면 요청을 보류한다. 대상과 소스 포크 두 프로젝트를 별도로 승인하면 포크의 지정한 브랜치·커밋을 일반 또는 스쿼시 방식으로 병합하고 소스 브랜치가 유지됐는지 확인한다. 리베이스는 남아 있다.
HY|GitLab 작업 로그와 재시도, MR 리뷰어 갱신·할 일 조회|gitlab:jobTrace,retryJob,updateMRReviewers,todos|gitlab,gl-manage|선택한 프로젝트에서 작업 목록·로그·재시도와 MR 리뷰어 교체, 계정의 할 일 목록을 지원한다. 로그는 UTF-8 최대 8 MiB이다. GitLab.com과 자체 호스팅 GitLab에서는 승인된 프로젝트가 MR 리뷰어 목록을 직접 연결이나 SSH로 교체·비울 수 있다. 현재 리뷰어·MR HEAD를 확인하고 추가할 사용자가 프로젝트 구성원인지 검사한다.
HY|GitHub·GitLab·Linear·Jira의 저장소별 계정 선택|github:listBindableAccounts,validateAccountBinding|accounts,cli,gh-accounts,gh-binding|등록된 Git 프로젝트·연결 체크아웃이 환경 변수 참조를 선택한다. GitLab 계정은 HTTPS 호스트와 포트에 고정되며 같은 인스턴스에서 명시한 프로젝트 경로·ID도 대조한다. 승인한 저장소의 직접 origin과 일치하는 호스트에서 gh의 활성 계정·토큰 출처·범위를 조회하고 특정 저장된 로그인을 검증한다. 소유자와 승인된 페어링·SSH 클라이언트가 등록한 저장소의 기본 gh 로그인을 선택하거나 해제한다. GitHub.com과 Enterprise에서 계정 전환을 검증하며 교체된 토큰의 사용자 신원을 재확인한다.
HP|Linear 이슈·팀·프로젝트 조회, 상태·댓글 변경|linear:getIssue,listIssues,searchIssues,agentIssueList,agentSearchIssues,agentProjectList,agentTeam*,team*,listProjects,listTeams,addIssueComment,issueAddComment,commentEdit,issueSetState,issueComments|linear,accounts,linear-directory,linear-projects,linear-issues,linear-post,linear-change,linear-state|CLI는 페이징·팀 상태·댓글 조회/작성을 지원한다. 팀 디렉터리 공유를 승인한 조직에서는 페어링으로 팀 목록·진행 상태·라벨·멤버를 페이지 끝까지 조회한다. 프로젝트를 공유한 조직에서는 이름으로 검색하고 마일스톤·리소스·최신 업데이트와 프로젝트 이슈를 페어링·SSH로 읽는다. 별도로 이슈를 공유한 조직에서는 담당·생성·완료 이슈와 속성 필터, 식별자 조회, 검색을 제공한다. 댓글을 공유한 조직에서는 최근 댓글 50개를 작성 시각순으로 읽는다. 에이전트용 팀·프로젝트·이슈 요약은 여러 조직의 결과와 실패를 구분한다. 승인한 이슈 UUID에 페어링·SSH로 댓글과 답글을 작성하고 답글에 다시 답하면 같은 스레드에 연결한다. 중복·응답 유실은 같은 쓰기 UUID로 확인한다. 승인한 댓글은 같은 조직·이슈·작성자를 확인한 뒤 수정하며, 응답을 잃으면 본문을 다시 조회한다. 승인한 이슈의 상태는 팀의 워크플로 순서에서 ID·이름·유형으로 찾아 변경한다. 현재 상태를 다시 지정하면 쓰지 않고, 변경 응답을 잃으면 이슈를 재조회한다. 작업공간 문맥과 이슈 쓰기 권한을 함께 승인하면 현재 선택된 이슈의 상태를 바꾼다. 쓰기 직전에 로컬 선택·조직·뷰어·이슈 UUID를 재확인한다. 같은 방식으로 선택된 이슈에 댓글과 답글을 작성한다. 여러 번 요청할 때 동일한 댓글 UUID를 쓰면 이미 등록된 댓글을 확인하며, 워크트리 선택·조직·계정·서버의 이슈 UUID가 바뀌면 새 댓글을 보내지 않는다. 봇 실행에서 유래한 댓글 작성자 표시와 기타 쓰기 기능은 남아 있다.
HP|Linear 이슈·프로젝트 생성, 관계·링크·사용자 정의 뷰 관리|linear:createIssue,issueCreate,createProject,issueAttachLink,issueRelationWrite,commentDelete,*CustomView*|linear,accounts,linear-views,linear-change|소유자는 이슈·프로젝트를 생성하고 이슈의 추정치·마감일을 지정하거나 지우며, 필드·관계·링크·댓글을 변경하고 저장된 뷰의 페이지를 조회한다. 승인한 Linear 조직의 저장 뷰 목록·상세·이슈와 프로젝트를 페어링 CLI에서 조회한다. 조직별 권한을 확인하며 여러 조직을 함께 조회해도 한 조직의 공급자 오류가 나머지 결과를 지우지 않는다. 페어링·SSH에서 별도로 승인한 특정 댓글을 작성자 계정으로 삭제하고 응답을 잃으면 삭제 여부를 다시 조회한다. 일부 이슈 쓰기 속성과 원본 페어링 쓰기 경로가 남아 있다.
HP|Jira 이슈·필드·전환·담당자·우선순위·댓글 관리|jira:addIssueComment,createIssue,getIssue,issueComments,listAssignableUsers,listCreateFields,listIssueTypes,listIssues,listPriorities,listProjects,listTransitions,searchIssues,updateIssue|jira,accounts,jira-cards,jira-directory,jira-project,jira-server,jira-comment,jira-fields,jira-create,jira-transition|Jira Cloud와 자체 호스팅 Data Center의 HTTPS 기본 경로에 연결한다. Data Center 소유자 CLI는 REST v2, 개인 토큰, 사용자 이름, 숫자 페이지 위치와 일반 텍스트 댓글을 사용한다. 페어링 런타임은 승인한 Jira Cloud 프로젝트 목록·우선순위와 지정한 이슈의 상태 전환·필수 필드를 조회한다. 승인한 프로젝트의 이슈 유형과 필수 생성 필드·허용값을 페이지 끝까지 조회한다. 구성원을 공유한 경우 지정 이슈에 배정 가능한 사용자를 검색한다. 페어링·SSH에서 승인한 이슈의 키와 숫자 ID, 계정을 확인하고 Cloud에는 서식 문서로, Data Center에는 일반 텍스트로 댓글을 작성한다. 응답이 유실되면 중복 방지를 위해 자동 재전송하지 않는다. 별도로 승인한 이슈의 제목·라벨·우선순위를 페어링과 SSH로 변경한다. 다른 사용자가 추가한 라벨은 증감 요청에서 유지하고 변경 응답이 유실되면 현재 필드를 확인한다. 별도 승인으로 담당자를 배정·해제하고 허용된 상태 전환을 적용한다. 복합 변경 중 실패하면 반영된 필드는 다시 쓰지 않는다. 페어링·SSH에서 승인한 프로젝트와 이슈 유형으로 새 이슈를 만든다. 생성 응답을 잃으면 재전송 없이 확인을 요청한다. 명시적으로 허용한 전환 화면의 필드와 댓글을 한 번에 제출하며, 같은 호스트에서 같은 이슈에 다른 전환이 진행 중이면 두 번째 요청을 거부한다. 해결 사유와 필수 시스템 댓글을 함께 요구하는 화면도 처리한다. 페어링 생성은 customfield_N과 생성 화면에 허용된 표준 필드를 지원한다. 담당자·컴포넌트·버전 등은 해당 프로젝트·유형의 필드 형식과 허용 값을 확인한다. 전환 화면은 별도 승인한 resolution·customfield_N·시스템 댓글을 지원한다. 그 밖의 서버별 필드는 남아 있다.
HP|Jira 첨부 이미지·스트리밍·즐겨찾기·AI 요약|jira:attachmentImage,*GenerateIssueSummary,generateIssueSummary,getIssueStream,issueCommentsStream,listFavouriteFilters|jira,accounts|별도로 승인한 계정의 즐겨찾기 필터와 JQL을 페어링·SSH로 읽는다. 소유자는 이슈에 속한 첨부 목록을 조회하고, 크기와 이미지 형식을 확인해 이미지를 내려받는다. 로컬 CLI는 이슈와 선택한 댓글 페이지를 JSON 줄 단위로 출력하며 유니코드를 분리하지 않는다. 페어링에서는 승인된 사이트·이슈의 REST JSON을 같은 청크로 받고 연결을 끊으면 Jira 요청도 종료한다. 원본 앱 전용 모델·첨부 참조 변환과 AI 요약은 남아 있다.
HP|외부 서비스 인증 진단·대상 선택과 OAuth 연동|gitlab:diagnoseAuth jira:connect,disconnect,selectSite,testConnection linear:connect,disconnect,selectWorkspace,testConnection|accounts,jira,linear,linear-views,jira-connection|선택된 네 서비스 계정으로 연결을 실제 요청해 확인할 수 있다. 승인한 Linear 조직은 페어링·SSH에서 캐시된 상태 또는 실시간 연결을 확인하고 기본 조직을 변경한다. 모든 등록을 승인한 경우 전체 조직 보기를 저장할 수 있다. 승인한 Jira Cloud 계정의 연결 상태를 조회하고, 실시간 확인에서 신원이 달라지면 저장된 조회 결과를 지운다. 대화형 OAuth 교환·갱신이 남아 있다.
HY|Git 일괄 스테이징과 작업 중 상태 조회|git:bulkStage,bulkUnstage,conflictOperation,mutationInFlight|git,git-activity|지정 경로들을 함께 스테이징·해제하고 로컬·페어링·SSH에서 워크트리별 Git 변경 진행 여부와 실제 병합·리베이스·체리픽·되돌리기 충돌을 조회한다. 로컬에서는 파일 목록 없이 추적 파일 또는 전체 변경을 Git 인덱스에 적용한다. 페어링·SSH에서는 선택한 경로 128개 또는 추적·전체 범위를 한 번에 처리한다. 병합 충돌과 설정한 미추적 공유 링크를 보존한다. 전체 범위에는 16,384개 변경·16 MiB 한도가 있고 지원하지 않는 경로가 있으면 인덱스 전체를 보존한다.
HY|커밋·파일의 호스팅 서비스 URL 만들기|git:remoteCommitUrl,remoteFileUrl|git-remote,git,paired-source-links|원본이 지원하는 공개 GitHub·GitLab·Bitbucket에서 고정 커밋과 파일·줄 범위 링크를 만든다. HTTPS·SSH 별칭·SCP·단축 이름·Git 주소의 15개 입력에서 커밋·파일 결과 30개가 기준 구현과 일치했다. 별도 승인한 페어링 호스트도 해당 체크아웃의 로컬 fetch ref와 직접 등록한 주소로 커밋·파일의 원본 RPC를 제공한다. 체크아웃을 벗어난 경로는 거부한다.
HP|GitHub 보조 조회와 첨부 업로드|github:listAssignableUsers,listLabels,prFileContents,prForBranch,rateLimit,uploadAttachment|github,gh-attachment|담당자·라벨·할당량, 브랜치별 PR과 원격 파일을 조회한다. 선택한 GitHub.com 저장소에 최대 10 MiB의 이미지 파일을 올리는 소유자 CLI가 있다. 실제 계정 업로드와 기업 전용 도메인·모바일 청크 연동은 미검증이다.
HP|호스팅 서비스 통합 작업 항목 목록과 리포지터리 식별|github:countWorkItems,listWorkItems,repoSlug,repoUpstream,workItem,workItemByOwnerRepo,workItemDetails gitlab:listWorkItems|github,gitlab,gitlab-pages|선택한 GitHub 저장소·GitLab 프로젝트의 이슈와 리뷰를 함께 검색·집계하고 유형별로 조회한다. 승인한 GitLab 프로젝트에서는 직접 페어링·SSH로 이슈와 MR을 함께 조회하고 원본 카드 형식으로 페이지를 받는다. 서비스 간 집계, 전체 원본 쿼리 문법과 자동 upstream 대체가 남아 있다.
HP|GitLab 이슈·MR 필드 수정과 담당자·라벨·할당량 조회|gitlab:listAssignableUsers,listLabels,rateLimit,updateIssue,updateMR,updateMRState|gitlab,gl-manage,gitlab-mr-state,gitlab-issue-edit,gitlab-mr-edit,gitlab-quota|이슈·MR 제목·본문·상태·라벨·담당자와 멤버·할당량을 처리한다. 숫자 ID 집합을 지정하거나 사용자명으로 담당자를 추가·제거하며, MR 초안과 리뷰 준비 상태를 바꾼다. 페어링과 SSH에서 허용한 프로젝트의 MR을 닫거나 다시 열고 새 상태를 확인한다. 이미 같은 상태면 쓰지 않고 응답을 잃으면 다시 조회한다. 별도 권한으로 이슈 제목·본문·상태·라벨을 수정한다. 다중 담당자를 지원하는 이슈는 지정한 멤버만 추가·제거해 다른 사람의 배정을 유지한다. 별도로 승인한 MR은 제목·본문·라벨을 바꾸고 초안에서 리뷰 준비 상태로 전환한다. 승인한 계정의 REST 할당량을 30초 동안 재사용하고 강제로 갱신할 수 있다. 상속된 멤버와 라벨 선택 목록도 소유자·직접 연결·SSH에서 조회했다. 단일 담당자 이슈의 증분 편집과 스키마를 제공하지 않는 GitLab 서버에서의 초안 해제는 남아 있다. 연동 검사는 로컬 TLS 서버를 사용했다.
HP|Jira 사용자·상태·요약 조회와 Linear 이슈 문맥·속성|jira:getProjectStatusOrder,lookupIssueSummary,readStatus,searchUsers,status linear:getProject,issueContext,issueUpdateTask,listProjectIssues,mcpListIssues,resolveCurrentIssue,saveIssue,status,updateIssue|jira,linear,linear-projects,linear-query,linear-context|승인한 Jira Cloud 사이트의 사용자 검색과 이슈 요약을 직접·SSH로 제공한다. 소유자와 페어링 호출자가 승인된 Jira 프로젝트의 단일 보드에서 상태를 열 순서로 조회하며, Linear 프로젝트·이슈 조회와 속성 변경을 지원한다. 페어링·SSH에서 조직별 커서로 이슈 검색을 이어가고 팀·프로젝트·릴리스·담당자·날짜로 필터링한다. 승인한 워크트리·폴더 또는 실행 중인 터미널에서 선택된 Linear 이슈 하나를 직접·SSH로 확인한다. 여러 이슈가 선택됐거나 경로·터미널 소유자가 바뀌면 거부한다. 이슈 단위 편집 승인을 받은 피어는 지정하거나 선택한 Linear 이슈의 담당자·우선순위·추정치·마감일·라벨을 변경하거나 해제한다. 라벨 일부만 표시돼도 전체 ID를 확인해 증분 변경한다. 추가 공급자 문맥 조회와 전체 에이전트 속성은 남아 있다.
# 에이전트·터미널·봇
HP|설치된 에이전트 찾기·실행과 로컬 세션 상태 조회|agent:* preflight:detectAgents,installedAgents,refreshAgents|ag,pty|로컬 바이너리를 탐색·실행하고 PTY 기록을 읽는다. 연결된 SSH 대상과 중계 호스트가 모두 진단을 허용하면 대상의 실제 실행 경로에서 설치된 에이전트 ID를 읽는다. 호스트 프로필에 기본 에이전트와 비활성 목록을 저장한다. 로컬 CLI는 설치 여부와 설정을 적용해 자동 선택하고, 페어링 클라이언트는 호스트 전체 또는 승인한 로컬 작업공간의 설치 ID와 선택 설정을 조회한다. 관리형 게스트의 명령 재정의와 재생 옵션이 남아 있다.
HP|에이전트 CLI 버전 확인·업데이트와 팀 tmux 준비|agentCliUpdate:* agentTeams:*|ag,cli,agent-updates,agent-teams|에이전트 CLI 17종의 설치 버전과 릴리스 상태를 확인한다. 승인된 설치는 공급자별 고정 인자로 업데이트하고 완료·실패를 구독할 수 있다. 수동 업데이트가 필요한 공급자와 버전은 해당 절차를 표시한다. macOS·Linux에서 실제 tmux 전용 서버에 팀을 준비하고 소유자가 허용한 패널을 만들거나 조회·종료할 수 있다. 전체 tmux 명령 호환과 다른 작업자 유형은 남아 있다.
HP|관리형 에이전트 개인 계정 가져오기·로그인·전환|accounts:*|agent-accounts,ag|로컬 Codex·Claude 전용 홈을 등록하고 대화 생성 시 선택해 재시작 뒤에도 같은 계정으로 이어간다. 계정 해제는 추가 실행을 막는다. OAuth 로그인·자동 갱신·사용량 조회가 남아 있다.
HP|PTY 생성·종료·재접속, 출력 확인과 입력|terminal:create,stop,stopExact,list,show,read,resolveActive,send,wait session:readTerminalScrollback|pty,host,approved-pty,active-pty|로컬 PTY를 시작·종료하고 기존 PTY에 원격 입력과 조회를 할 수 있다. 별도 권한을 받은 런타임은 고른 PTY와 살아 있는 세션 목록을 대조해 종료하며 기록을 보존한다. 직접 연결과 SSH·WSL 런타임 경로에서 호스트가 미리 지정한 실행 파일·인수·워크트리로 PTY를 만들고 같은 요청 UUID로 재접속해 같은 세션을 찾는다. 승인한 워크트리에 살아 있는 대화형 PTY 중 가장 최근 것을 찾는다. 단일 결과를 요구하면 둘 이상인 경우 거부한다. 구조화된 에이전트와 재등록 전 PTY는 선택에서 제외한다. 원격 셸·에이전트 선택과 종료한 패인의 수면·복원은 남아 있다.
HP|기존 PTY 화면 크기 조정과 실시간 출력 구독|terminal:resizeForClient,subscribe,unsubscribe|host,paired|데스크톱 자격의 JSON 초기 화면·출력·종료 이벤트, 크기 변경을 지원한다. 원본 공유 뷰포트·리스는 별도다.
SN|호스트에서 여러 터미널의 바이너리 출력·흐름 제어와 뷰포트 소유권|terminal:multiplex,ackOutput,updateViewport,openInputSession|host,paired|JSON 구독 및 명시적 입력까지 제공한다. 모바일 바이너리 다중화와 창별 전송 확인이 남아 있다.
HP|터미널 데몬 수용량·유실된 프로세스 인수·복구|terminalDaemon:* terminal:adoptOrphans,recoverPane|capacity,pty|프로필별 PTY 한도를 저장하며 CLI·데스크톱·봇의 동시 시작에 적용한다. 시작·실행·유실 상태를 확인한다. 다른 데몬의 프로세스 인수·복구는 남아 있다.
HP|구조화된 대화 생성·전송·중단·기록 확인과 공급자 세션 재개|agentSession:create,ensure,send,cancel,history,restartContinue,restartResume,close|session,import|Codex·Claude·Gemini·OpenCode 텍스트 턴을 다룬다. 각 공급자의 전체 이벤트·도구 상태를 복원하지 않는다.
HP|에이전트 승인·질문 응답과 대기 메시지 편집|agentSession:approveAutoReviewDenial,respondToApproval,respondToQuestion,skipAsyncQuestions,queuedMessage*,hold,release|attachments,session|대기 프롬프트를 저장·수정·제거하고 검토한 개정만 전송한다. 재시도는 기존 턴을 반환한다. 공급자가 실행 도중 요청하는 도구 승인·질문 응답은 남아 있다.
HY|에이전트 첨부 파일 청크 업로드와 읽기|agentSessionAttachment:*|session,attachments|채팅별 청크 업로드·재시도·해시 검증·확정·취소, 바이트·텍스트 읽기와 선택한 텍스트 첨부를 실제 프롬프트에 추가한다. 수동 메시지와 재개한 대화에서 Codex·Claude Code·OpenCode·Gemini에 선택한 PNG·JPEG를 이미지로 보낼 수 있다. 호스트가 지정한 대화는 페어링·SSH에서 최대 50 MiB 파일을 384 KiB 청크로 받으며 해시·같은 연결·해당 대화 권한을 확인한다. 별도 읽기 권한으로 첨부의 해시를 지정한 범위 읽기와 256 KiB 이하 PNG·JPEG 미리보기를 제공한다. 메시지 하나에는 최대 4개·8 MiB의 이미지를 선택한다.
HP|기존 대화 가져오기·출처와 분기 계보 확인|@src/main/native-chat/agent-session-journal/database/journal-database-schema.ts @src/main/opencode/transcripts/opencode-session-history.ts|import,session|Orca 저널과 지원 공급자 기록을 읽는다. 가져온 기록은 조회 전용이며 원본 도구·첨부와 모든 공급자 기록 형식은 남아 있다.
HP|호스트 전체 대화 전문 검색과 세션 인계 준비|aiVault:*|session,vault|SQLite 전문 검색으로 저장된 채팅을 찾고 특정 시점의 세션 인계본을 내보낸다. 소유자와 공유받은 런타임은 기록된 Claude·Codex 세션의 이름 또는 첫 사용자 메시지에서 얻은 제목을 구분해 조회한다. 동의한 프로필은 페어링·SSH에서 저장된 대화의 본문을 검색하고 작업공간·공급자·날짜를 좁혀 쪽 단위로 조회한다. 검색 허용과 인덱싱 설정 변경은 독립 권한이다. 개별 공유된 대화 목록에는 최근 사용자·응답 최대 5건, 작업 경로, 변경 확인용 지문이 포함된다. 별도로 승인한 대화는 호스트에 인계 파일을 준비하고 최근 메시지 또는 전체 인계 지시문을 반환한다. 공급자의 외부 저장소 전체 탐색, 오타 보정과 모든 실행 상태 이전은 남아 있다.
HP|활성 봇 등록과 저장 작업 실행·상태 조회|bots:create,list,update,delete,activity,session.start,work.list|session,events|로컬 봇 등록과 명명된 작업을 제공한다. 원본 봇 설정 전체·원격 관리 형태는 남아 있다.
HP|달력·이벤트 자동화와 중복 방지|automation:*|session,events,hooks|시간대와 지원하는 RRULE, 명시적 이벤트, 서명된 GitHub·Slack·Linear를 지원한다. 수신 가능한 이벤트 소스와 예약 규칙에 범위가 있다.
HP|허가된 봇 사이의 작업 인계와 결과 추적|orchestration:dispatch,dispatchShow,runList,runShow|delegation,session|같은 호스트의 허가된 대상에 저장 작업 하나를 전달한다. 다단계 위임과 자유 형식 에이전트 간 요청은 남아 있다.
HP|분산 오케스트레이션 연합·피어 메시지와 원격 런 제어|orchestration:federation*,peer*|peer-mail,delegation|허가한 발신 호스트·수신 봇 사이에서 사용자가 메시지를 보내고 받은 순번까지 확인한다. 재전송·재시작·철회 때에도 발신자와 대화별 기록을 격리한다. 원격 런 임대·중단·첨부와 원본 피어와의 통신 호환성은 남아 있다.
HP|오케스트레이션 승인 게이트·질의·응답|orchestration:approvalAnswer,ask,gate*,reply,inbox|delegation,session|저장된 로컬 태스크에 소유자 승인을 요청하고 승인·거절과 실행 결과를 기록한다. 원격 피어 게이트와 실행 중 공급자 도구 승인이 남아 있다.
HP|봇 그룹·토론 스레드와 작업 항목 보드 관리|bots:groups.*,items.*|session,items|로컬 그룹·멤버·토론 스레드와 답장, 태스크 보드의 상태·링크·스누즈를 관리한다. 호스트 간 토론과 첨부는 남아 있다.
HP|봇 기억 편집·되돌리기와 공유 발행|bots:memory.*,share.*|session,memory|봇 기억을 추가·수정·삭제하고 개정 이력을 조회·복원한다. 작업 실행의 프롬프트에 적용한다. 외부 공유 검토·발행은 남아 있다.
HP|봇 도구 카탈로그·Composio 연결·로그인|bots:tools.*,composio.*|composio,cli|툴킷·도구 검색, 사용자별 비공개 연결 조회·호스팅 로그인 링크·연결 해제와 봇·사용자별 도구 선택을 제공한다. 실제 OAuth 승인, 제공자 토큰 철회와 선택한 도구 실행은 남아 있다.
HP|조직 내 봇 채택·외부 기본 봇과 계정 권한 관리|bots:slack.*,github.*,linear.*,connect.*,access.*|hooks,session|GitHub 조직·설치·저장소와 Linear 조직·팀에 등록된 봇 및 트리거를 연결해 서명된 이벤트를 받는다. 재전송을 중복 처리하지 않고 연결을 철회하면 해당 범위의 대기 작업을 취소한다. Slack 앱 이양·공급자 OAuth·멤버 초대는 남아 있다.
HP|Google Workspace에서 메일·일정·문서·시트·Drive 관리|google:* bots:googleSetup.*|google,cli|환경에 지정한 액세스 토큰으로 Gmail·Calendar·Drive·Docs·Sheets·연락처를 다루는 CLI가 있다. 원본의 전체 작업·대화형 OAuth·계정 갱신과 실제 테넌트 검증이 남아 있다.
HP|외부 커넥터로 회신·반응·Slack 미러 전송|connector:*|wake,hooks|로컬 소유자는 등록된 Slack 트리거의 내부 스레드에 답글을 보내거나 반응을 추가한다. Slack 미러, 다른 커넥터 발신과 실제 테넌트 검증이 남아 있다.
HP|웹훅 수신과 트리거 운영|webhooks:*|hooks,events,user-webhook,paired-webhooks,webhook-inspect,webhook-minutes,webhook-delete|소유자가 사용자 웹훅을 저장된 봇 작업에 연결하고 서명 키를 발급·교체하며 호출 기록을 조회한다. 서명을 검사한 뒤 같은 호출을 한 번만 등록하고 중지 시 대기 작업을 취소한다. 직접 페어링·SSH에서 지정한 등록의 목록·카드·호출 이력을 조회하고 별도 권한으로 일시중단·재개한다. 소유자가 보존 기간을 지정한 훅은 별도 키로 암호화한 본문을 최대 24시간 보관한다. 승인된 데스크톱은 본문을 조회하고 최근 호출 50건에 필터를 적용해 일치·불일치·확인 불가 건수를 확인한다. 별도의 실행 권한으로 저장한 작업을 샘플 호출하며 같은 작업 ID는 한 번만 실행한다. 수신기는 분별 거부·예산 초과·중복 요청을 집계한다. 소유자와 승인한 피어는 같은 집계를 읽으며, 이전 데이터의 중복 수는 유지한다. 소유자와 삭제 권한을 받은 피어가 지정한 훅·대기 작업·보관 본문을 한 트랜잭션으로 지운다. 다른 훅과 이미 만들어진 대화는 보존한다. 클라우드 수신 주소와 공급자별 서명 방식은 남아 있다.
HP|오케스트레이션 런·태스크와 구조화된 워커 수명 관리|orchestration:run,runCreate,runCurrent,runStop,runUse,sessionAddress,sessionWorkers,taskCreate,taskList,workerAbandon,workerAutoClose,workerKeepOpen,workerList,workerRead,workerRelease,workerRetain,workerShow,workerStart,workerStop,workerTranscript|session,run-tests|프로젝트별 런과 종속 태스크를 저장·전환하고 준비된 워커를 한 번 실행해 상태·대화·결과를 조회하거나 중단한다. 원격 임대·보유·해제 및 피어 제어는 남아 있다.
SN|공유 워커 도크·승인 스트림과 참여자 공간|orchestration:crewSubscribe,partyLocation,partyOpen,workerApprovals*,workerChatTouch,workerDock*,workerTerminalUserInput|delegation,desktop|로컬 PTY 입력 외에 도크·참여자·승인 구독을 다루는 원본 흐름이 없다.
HP|봇 설정 가져오기·추천·주변 탐색·정리·자동 제안|bots:import.*,lookAround.*,suggest,suggestions.*,templates.suggest,tidyUp.*,skillProjects.scan|session,bot-import|ruca 봇 프로필과 선택한 태스크를 내보내고, 해시를 확인한 미리보기에서 새 봇으로 가져온다. 외부 형식·추천·주변 탐색과 자동 정리 정책이 남아 있다.
SP|봇 채팅 목록·읽음·새 작업 표시와 아바타 관리|bots:chat.*,chats,chats.*,chatTree,upNext.*,avatar.*|session,items|봇 홈의 이름 있는 스레드와 로컬 채팅 이력을 조회한다. 클라이언트 간 읽음 표시와 아바타 관리가 남아 있다.
HP|봇 인수·재실행·제안과 실행 요청의 상태 조회|bots:agentChoices,connector.offer,connectors,createOffer,kickoff.retry,request.outcome,roster,sendRunAgain,takeOver,work.forget orchestration:callerShow,check,requestShow,reset|delegation,session|로컬 위임 요청은 UUID로 조회해 첫 턴의 완료·중단 상태와 답변을 확인한다. 대화 카드의 메시지 ID 조회, 다른 서버의 요청, 인수·재실행·제안 처리는 남아 있다.
HP|공급자 대화 옵션·모델·MCP·도구·목표·되감기 관리|agentSession:commands,conversationCommand,mcp,modelCatalog,options,setOption,threadGoal,toolCaller,rewind|session,usage|소유자는 대화별 Codex·Claude 모델과 프롬프트 목표를 저장·해제할 수 있다. 새 실행과 재개에 적용한다. 모델 목록, MCP·도구 설정과 되감기가 남아 있다.
SU|에이전트 대화의 확장 세션 상태·주의 표시와 변경 구독|agentSession:accountUsage,acknowledgeAttention,agents,cancelUsageLimitContinue,continuationContext,continueInterrupted,conversationOutline,createSupport,currentRequests,delete,handoffStatus,item,readVisual,regenerateName,rename,restartLaunchSettled,restartResumable,restartResumableDismiss,reveal,sendRecorded,sleepWorkspace,subscribe*,unsubscribe agentActivity:*|session,desktop|기본 턴과 이력은 확인했다. 구독·재시작·시각 상태 등 각 확장 계약은 미확인이다.
SP|터미널 탭·색상·모드·패널 식별과 복원|terminal:clearBuffer,close,closeAll,getAutoRestoreFit,getDisplayMode,rename,resetInputModes,resolveIdentity,resolvePane,restoreFit,setAutoRestoreFit,setDisplayMode,setPaneTitle,setViewerColors,sleep|pty,desktop|기본 PTY와 화면 스냅샷이 있다. 터미널을 공유한 소유자는 페어링·SSH에서 해당 등록의 대화형 PTY가 실행 중인지 핸들로 확인할 수 있다. 종료된 세션과 접근할 수 없는 핸들을 구별한다. 원본 탭·패널 상태와 복원 전체는 남아 있다.
SU|실행 중 터미널의 에이전트·프로세스·Claude 뷰 식별|terminal:agentId,agentStatus,createAgentSession,ensureAgentSession,inferCodexQuestionSkip,inspectProcess,isRunningAgent,readKittyFile,subscribeClaudeAgentViews,viewClaudeAgent agentHooks:* orcad:terminalCensus|ag,pty|Rust는 자체 PTY를 관리한다. 원본 에이전트 감지·후킹·뷰의 개별 의미 대응은 미확인이다.
# 호스트·개발 도구·배포
HP|호스트 상태와 암호화된 페어링·릴레이 자격 연결|status:get pairing:*|paired,relayed,edge|초대·기기 키·자격 철회·릴레이 연결을 제공한다. 모든 등록·위임 모바일 동기화 메서드는 처리하지 않는다.
HP|SSH 대상 선택과 WSL 게스트 접근|ssh:* host:wsl.listDistros,wsl.isAvailable|host,targets,cli,ssh-auth,wsl-prepare,ssh-prepare|저장된 이름으로 직접·OpenSSH 환경을 선택하고 고정 호스트 키 확인, 연결 설정 수정, WSL 게스트 연결을 수행한다. 터미널 출력 스트림은 연결이 끊기면 지정한 횟수 안에서 다시 인증하고 새 화면을 받는다. 보존된 PTY 출력은 바이트 위치에서 재개해 SSH 단절 중 출력도 복구한다. 보존 기간이 지난 위치는 오류로 알린다. 소유자 CLI는 등록 SSH 로그인을 사용해 원격 디렉터리를 탐색하고, 별도 권한을 받은 데스크톱은 등록 SSH 대상의 표시 목록, 저장한 접속 주소, 최근 제거한 SSH 대상 50개의 표시 이름과 WSL 가용성·배포판을 조회한다. 등록한 SSH 대상을 호스트 시작 시 승인하면 원격 런타임으로 연결을 유지하고 상태·원격 OS를 조회할 수 있다. 별도로 삭제를 허용한 대상은 오프라인에서도 등록을 해제하고 페어링 파일을 보존한다. 등록 연결 정보를 수정하거나 삭제한 뒤 같은 이름을 추가하면 새 승인이 필요하다. 소유자가 ID·주소·페어링 자격을 미리 지정하면 페어링으로 대상 등록을 완료할 수 있다. 표시 이름만 바꾸도록 허용하면 같은 ID와 기존 연결을 유지하고 삭제한 뒤에도 마지막 이름을 조회한다. 운영자가 승인한 새 주소로 옮기면 이전 터널이 해제되고, 새 주소에는 별도의 연결 권한이 필요하다. 양쪽에서 디렉터리 탐색을 허용하면 등록 전 폴더도 기존 SSH 연결을 통해 이름과 유형을 읽는다. 등록된 대상이 로그인 자격을 거부하면 이를 연결 오류와 구분해 표시하고, 자격을 고친 뒤 명시적으로 재시도할 수 있다. 소유자는 Windows에서 등록한 WSL 배포판과 기본 사용자를 지정해 서명된 Linux 실행 파일 10개를 설치·업데이트하고 다시 연결할 때 브리지 해시를 확인한다. 등록한 SSH 대상에도 고정 호스트 키로 인증하고 서명된 Linux 묶음을 설치·갱신한다. 설치 도중 등록이나 페어링 자격이 바뀌면 임시 파일을 지우고 기존 설치를 유지한다. 서명된 Linux 호스트를 SSH 전경에서 시작해 같은 런타임의 새 페어링 링크를 받는다. Ctrl+C·환경 철회·클라이언트 종료 시 원격 리스너도 닫힌다. 아직 ruca 신원이나 페어링 파일이 없는 Linux 로그인은 ssh-enroll 한 번으로 서명된 설치·최초 기동·이름 등록을 마치고 새 SSH 연결에서 사용한다. 재시작 때 --activate로 기존 파일을 보존하고 같은 환경 이름에 새 자격을 등록한다. 소유자는 로컬 OpenSSH 설정과 Include에서 별칭을 찾아 저장한 환경과 대조하고, 설치 전에 ssh-test로 로그인과 호스트 키를 확인한다. Linux에서 소유자는 systemd 사용자 서비스를 설치·시작·재시작·제거한다. 사용자 관리자에 linger가 설정된 계정에서는 모든 SSH 세션이 종료된 뒤에도 서비스가 유지된다. 실제 Windows WSL 서비스 검증은 남아 있다. 이미 실행 중인 Linux 호스트에는 `ssh-attach`로 새 환경 이름을 연결할 수 있다. 고정된 SSH 서버 키와 원격 계정의 전용 자격 파일을 확인한 뒤 별도 암호화 연결에서 호스트를 확인한다. CLI를 닫아도 기존 호스트는 계속 실행된다.
HP|관리 런타임·서버 설치·업데이트·복구와 레시피 VM 깨우기|managedRuntime:* managedServer:* runtimeEnvironment:*|managed,build|지정한 게시자의 서명을 확인해 현재 플랫폼의 백엔드 10종을 설치·검사·업데이트·롤백하고 손상된 설치를 복구한다. 등록한 Linux SSH 대상에서는 같은 게시자의 서명과 고정된 접속 정보를 확인해 설치·업데이트하고 선택한 호스트를 SSH 전경에서 실행한다. Linux 소유자는 고정 루프백 포트로 systemd 사용자 서비스를 설치·시작·중지·제거할 수 있다. 사용자 관리자가 로그아웃 뒤에도 실행되는 환경에서는 SSH 세션을 닫아도 서비스를 유지하고 재시작 후 같은 자격을 사용한다. 다른 관리 서버와 레시피 VM 준비는 남아 있다.
HP|기존 orcad 카탈로그·블롭·스냅샷의 트랜잭션 이전|orcad:migration.*|profiles,catalog-migration|원본 v1 이전 요청을 기록한 파일의 청크·매니페스트·해시를 검사해 등록된 프로젝트·그룹·활성 폴더를 한 번만 반영하고 블롭·스냅샷을 보관한다. 진행 중인 원본 호스트와의 라이브 이전, 보관 기록의 실행 상태 복원은 남아 있다.
HY|서버 간 사용자 승인 요청과 허용 목록|pairedServerAsks:*|host,introductions|서로 키를 등록한 두 ruca 호스트는 봇·송신 세션을 지정해 소개를 주고받는다. 수신자는 한 번 승인·거절·봇별 허용과 철회를 저장한다. 선택한 봇의 대기 요청을 페어링에서 읽고 첫 결정을 적용한다. 사전 승인한 봇·피어 조합은 허용 목록을 조회하거나 키로 취소할 수 있다. 소개를 필수로 지정하면 고정 키로 검증한 피어의 지정 대화만 첫 요청을 보내며 중복 소개는 안전하다. 두 ruca 호스트로 확인했고 원본 Orca 서버와의 메시지 전송 호환성은 미검증이다.
HP|Orca 클라우드 계정 로그인·조직 선택과 세션 구독|orcaAccount:*|host,accounts|운영자가 지정한 OIDC 발급자에서 기기 인증으로 로그인하고 서명한 조직 목록을 확인해 계정·조직을 선택한다. 로컬 상태 감시·취소·로그아웃을 지원한다. Orca Cloud 전용 클라이언트 등록, 원격 구독과 커넥터 권한은 남아 있다.
HP|작업공간 정리·오래된 이력 용량 확인과 회수|workspaceCleanup:codexHistoryDiskUsage,preview,releaseCodexHistoryDiskUsage,report,runNow,scan|projects,cli|보관된 Git 체크아웃의 크기와 제거 조건을 검사하고 명시한 HEAD로 제거한다. 선택한 Codex 홈에서 세션·보관 이력의 파일 수와 길이를 조회하고, rollout 전용 집계에서는 하드링크를 한 번만 세며 Unix의 할당 용량을 확인한다. 소유자가 용량 조회를 허용한 홈은 직접·SSH에서도 측정하고, 연결별 소비자가 조회를 취소하면 남은 소비자에게 결과를 전달한다. 페어링·SSH에서 공유 체크아웃의 변경·미푸시 작업·실행 중인 세션·미저장 편집기 보고를 결합해 정리 규칙을 미리 평가한다. 자동 회수와 이력 삭제는 남아 있다.
HP|호스트 사용량 통계·메모리 진단과 환경 검사|usage:* diagnostics:* environment:*|cli,usage,targets,worktree-resources|로컬 doctor는 OS·CPU·도구·프로필을 보고한다. 지정한 워크트리에서는 매니페스트별 필수 명령과 볼륨 여유 공간을 검사하며, 별도 권한을 준 페어링·SSH 사용자도 호스트에서 같은 항목을 진단한다. 운영자가 메모리를 공유하면 호스트 프로세스의 CPU·상주 메모리와 최근 60개 표본, OS 메모리·CPU 수·부하를 조회한다. 개별 워크트리 공유를 켜면 실행 중인 터미널·에이전트 프로세스 트리의 CPU와 상주 메모리를 측정한다. 장기 사용량 추세와 정리 정책이 남아 있다.
HP|관리 스킬 탐색·설치·공유와 번들 업데이트|skills:*|skills,cli|등록된 작업공간에서 로컬 스킬 번들을 검사·설치·갱신·제거하고 상태를 확인한다. 해시를 검사해 사용자가 편집한 파일을 보호한다. 원격 카탈로그·공유와 청크 업로드는 남아 있다.
HP|아티팩트 게시·공유·수정과 공유 철회|artifacts:*|artifacts,host|로컬에서 스냅샷을 게시·갱신·철회하고 권한이 있는 런타임에서 목록·본문 청크를 읽는다. 소유자가 전용 HTTP 서버를 열면 익명 링크에서 Markdown·HTML을 렌더링하며, 만료·철회·재발급과 등록 해제를 즉시 반영한다. 명시적으로 승인한 원본에 대해서는 페어링·SSH에서 게시·수정·별도 링크 생성·철회를 수행하며 오래된 요청으로 새 링크를 지울 수 없다. 외부 클라우드 게시와 운영 호스팅은 남아 있다.
HP|로컬 플러그인 설치·워커 명령·이벤트와 설정 저장|plugins:install,uninstall,list,invokeCommand,devEmit|worker,cli|패키지 스냅샷·상대 ES 모듈·제한된 SDK를 지원한다. 전체 Node·네트워크·파일시스템 SDK는 남아 있다.
HP|플러그인 카탈로그 유통·동의·업데이트와 개발 수명 주기|plugins:catalog*,consent,update,devLoad,devUnload,devInspect,devHook,devRequest|worker,cli|로컬 패키지와 설치된 워커를 검사하고 검토한 SHA-256으로 재활성화한다. 원격 카탈로그 배포, 공급자 업데이트와 전체 개발 호스트는 남아 있다.
HP|서명 업데이트 확인·다운로드와 설치|updater:*|update,build|관리자 피드에서 매니페스트 서명과 바이트 지문을 검증한다. 자동 설치·재시작 수명 주기는 남아 있다.
HP|호스트·셸·피어·원격 에이전트 진단|host:declareAccount,declareClient,gitBash.isAvailable,peerDesktops,platform,pwsh.isAvailable preflight:check,detectRemoteAgents,detectRemoteWindowsTerminalCapabilities stats:summary|host,ag,activity-stats|로컬 OS·아키텍처·Git·OpenSSH·PowerShell·셸·설치된 에이전트를 진단한다. 직접 또는 SSH로 페어링한 런타임은 OS를 알려주고 선택적 권한으로 설치된 에이전트 ID를 조회·갱신한다. 양쪽 호스트가 진단과 대상 조회를 허용하면 유지 중인 SSH 연결에서 대상 OS·PowerShell·Git Bash·WSL 가용성과 등록 배포판 이름을 확인한다. 공유를 켜면 직접·SSH 접속의 데스크톱 설치별 이름이 한 번씩 표시되며 마지막 연결이 끊긴 뒤 60초 동안 재접속을 기다린다. 페어링·SSH 데스크톱이 선언한 계정과 컴퓨터 표시 이름은 설치별로 조회·전환·해제할 수 있다. 소유자와 권한을 준 데스크톱은 관찰된 에이전트 실행 횟수·완료된 실행 시간·생성된 PR/MR 수와 최초 기록 시각을 조회한다. 다른 게스트 자동 탐색과 프로젝트별 재정의가 남아 있다.
HP|런타임 자동 작업의 재개와 상태 보고|runtime:automaticWork.*|events,usage,legacy-restore|로컬 프로필에서 예약·이벤트 자동 작업의 중단 시각을 조회하고 대기 작업을 보존한 채 재개한다. 공유한 페어링·SSH 런타임도 소유자가 설정한 일시 정지 시각을 조회한다. 재개 권한이 있으면 같은 프로필의 정지를 원자적으로 해제하고 실제로 해제한 시각을 돌려받는다. 같은 OS 부팅 중 자동 작업을 맡은 스케줄러가 비정상 종료되면 Linux와 macOS에서 다음 디스패치를 정지한다. SQLite 쓰기 경합 중 정상 종료와 유휴 상태 종료를 구분한다. 예약·이벤트가 시작한 프로세스 트리가 지속적으로 급증하면 다음 자동 시작을 보류한다. 이전에 ruca에서 승인한 Codex·Claude 터미널의 복구 핸들을 보존하고 같은 스레드의 PTY 하나만 재시작한다. 다른 터미널의 자원 압력, Windows 비정상 종료 판정과 기존 Orca 원장 가져오기는 남아 있다.
SU|클라이언트 이벤트·기능 광고와 앱 실행 기본설정|runtime:clientCapabilities.*,clientEvents.* settings:*|host,desktop|페어링 상태에서 일부 기능을 광고한다. 원본 클라이언트 이벤트, 전역 실행 옵션·단축 명령 설정의 대응은 미확인이다.
HP|플러그인 활성 상태·다시 로드·로그 운영|plugins:getLogs,refresh,restart,setEnabled,setSystemEnabled|worker,cli|워커·테마의 활성 상태와 설정을 유지하고, 워커의 상태와 최근 실행 로그 조회·지우기, 확인한 지문으로 설치 갱신을 제공한다. 프로필 전역 스위치는 워커 명령·이벤트와 기여 테마를 함께 중지하고, 다시 켜면 기존 승인과 선택을 복원한다. 상시 호스트의 재시작과 창의 실시간 반영은 남아 있다.
# 앱과 호스트를 함께 쓰는 기능
SN|브라우저 자동화·페이지 타깃·탐색 스냅샷·입력·캡처|browser:* desktopBrowserBridge:* network:browserTunnel|browser,cli|Rust 데스크톱은 별도 네이티브 WebView 창을 연다. 원본 CLI에서도 쓰는 브라우저 제어·자동화 브리지와 터널은 없다.
SN|운영체제 접근성·컴퓨터 입력과 에뮬레이터 제어|computer:* emulator:*|cli,desktop|원본 CLI가 앱·창·시뮬레이터를 직접 제어한다. Rust에 대응하는 전용 제어 진입점이 없다.
SN|음성 받아쓰기·모델 다운로드와 키 관리|speech:*|cli,desktop|원본 CLI와 앱에 연결되는 받아쓰기 스트림·모델 관리는 없다.
SN|클립보드 이미지 업로드와 임시 파일 전송|clipboard:*|host,desktop|텍스트 파일과 별개의 이미지 업로드 시작·청크·확정 계약이 없다.
SP|호스트에서 모바일 릴레이 카탈로그와 웹 번들 전달|mobileRelay:* mobileWeb:*|mobile,web,edge|짝지은 모바일·웹은 호스트와 저장소를 조회한다. 원본 모바일 번들 청크·호스트 섹션 계약은 남아 있다.
SP|푸시 기기 등록·전송·알림 이력과 데스크톱 존재 상태|notifications:*|push,mobile|독립 푸시 게이트웨이에 등록·전송 경로가 있다. 동일 이름의 앱 런타임 구독·누락 이력·데스크톱 존재 상태를 확인하지 못했다.
SP|탭·패널·레이아웃의 조작과 상태 동기화|layout:* session:tabs.* terminal:split,focus,reveal,closeTab|desktop,host|기본 데스크톱 도구 화면이 있다. 원본 CLI·다른 클라이언트의 탭 이동·창 레이아웃과 구독은 남아 있다.
AN|독립 데스크톱 IDE 창과 저장한 작업공간 배치 복원|desktop:* @src/renderer/src/store/workspace-layout/frames|desktop|별도 WebView 창은 열 수 있다. 독립 IDE 창·패널 분할 배치·창별 레이아웃 복원은 없다.
SN|플러그인 패널 렌더링과 캡처|plugins:open,panelAction,readPanelEntry,shot*|desktop,worker|기본 워커는 실행할 수 있다. 원본 CLI에서도 호출하는 패널 렌더·캡처는 제공하지 않는다.
AU|화면 접기·Jira 빠른 필터와 저장 필터 환경설정|ui:*|desktop,mobile|화면 상태·필터 저장 방식의 원본 대응을 판정하지 않았다.
SU|사이드바 세션과 원격 목록에 쓰는 작업공간·리뷰 상태|sidebarInputs:* sidebarSession:*|desktop,host|등록 항목은 조회한다. 사이드바 데이터 조합과 호스트 상태 보고의 개별 의미 동등성은 미확인이다.
SU|네이티브 대화·Markdown 탭·링크 미리보기의 원본 계약|nativeChat:* markdown:* linkPreview:*|desktop,session|대화 기록과 문서 읽기 기능은 있다. 원본 탭·브리지의 의미 대응은 추가 검증이 필요하다.
SP|편집 중인 저장하지 않은 문서의 정리 전 보고|workspaceCleanup:reportUnsavedEditors|desktop,cleanup-preview|인증된 연결의 편집기 보고자가 미저장 작업공간 목록을 갱신하며, 연결이 끊기면 해당 연결의 보고만 해제한다. 실제 데스크톱 편집기에서 자동 보고하는 경로는 남아 있다.
# 데스크톱·모바일·웹 화면
AP|데스크톱 파일 탐색·여러 편집 탭과 저장 충돌 처리|@src/renderer/src/components/editor/EditorPanel.tsx @src/renderer/src/components/editor/external-changes|editor,explorer|여러 UTF-8 버퍼·외부 수정 확인·닫기 전 저장을 지원한다. 파일당 128 KiB, 디렉터리당 512개 항목으로 제한된다.
AN|데스크톱 노트북 셀·PDF·미디어·풍부한 Markdown 편집 보기|@src/renderer/src/components/editor/notebook @src/renderer/src/components/editor/pdf @src/renderer/src/components/editor/rich-markdown|editor,explorer|호스트의 새 노트북 파일 생성은 가능하다. 데스크톱에서 전문 뷰어와 셀 편집기를 제공하지 않는다.
AP|데스크톱에서 Git 변경과 PR diff 검토|@src/renderer/src/components/editor/conflict-review @src/renderer/src/components/pull-request-page|desktop-review,desktop-pr|상태·패치와 열린 GitHub PR diff를 읽을 수 있다. 원본 충돌 해결·PR 다중 리뷰 화면은 남아 있다.
AP|데스크톱 터미널에서 셸·에이전트 세션 사용|@src/renderer/src/components/terminal-pane|desktop-pty,session|셸 실행·입력과 기존 세션 재접속을 제공한다. 고급 패인·표시 모드 전체를 지원하지 않는다.
AP|데스크톱 기본 채팅 화면|@src/renderer/src/components/native-chat|desktop-chat,session|Codex·Claude 대화를 생성하고 기록을 읽는다. 원본의 도구 카드·승인 UI와 전체 공급자 선택은 남아 있다.
AP|데스크톱에서 웹 페이지 열기|@src/renderer/src/runtime/browser|browser,desktop|HTTP(S) 페이지를 독립 WebView 창으로 연다. IDE 안에서 원본 페이지 탭과 프로필·탐색 상태를 다루는 기능은 남아 있다.
AP|데스크톱 테마·외관 변경|@src/renderer/src/components/settings/appearance|desktop,profiles|테마 팩을 설치하고 팔레트를 선택해 저장한다. 원본 외관의 글꼴·창 재질·사이드바 설정 전반은 남아 있다.
AP|데스크톱 설정에서 업데이트 확인·설치 파일 내려받기|@src/renderer/src/app-shell/updates|desktop-update,update|관리자가 피드와 키를 설정하면 확인·다운로드한다. 앱 자동 설치와 재시작 화면 흐름은 남아 있다.
AY|휴대폰에서 한 호스트를 페어링하고 상태·작업공간 읽기|@mobile/src/pairing @mobile/src/host-screen/HostScreen.tsx|mobile,mobile-ui|직접·릴레이 초대, 기기 보안 저장소, 재시도와 선택적 활동 목록을 제공한다. 한 호스트를 대상으로 정의한 작업이다.
AY|휴대폰에서 여러 호스트 카탈로그 선택·관리|@mobile/src/host-catalog/host-store.ts|mobile,mobile-ui|최대 32개 호스트를 기기 보안 저장소에 보관하고 전환·이름 변경·개별 삭제한다. 예전 단일 호스트 레코드와 미완료 페어링을 이어받는다.
AN|휴대폰에서 원격 파일 탐색·편집·저장|@mobile/src/files/preview/MobileFilePreviewEditableSource.tsx @mobile/src/files/explorer|mobile,mobile-ui|휴대폰의 공개 조작 화면에는 파일 편집기와 저장이 없다.
AN|휴대폰에서 터미널 열기·입력·빠른 명령 실행|@mobile/src/terminal/session @mobile/src/terminal/quick-commands|mobile,mobile-ui|휴대폰은 활동 이름·상태를 읽을 수 있다. 인터랙티브 터미널 화면과 입력은 없다.
AN|휴대폰 네트워크 단절 중 채팅 보내기 예약·재전송|@mobile/src/session/native-chat/composer/delivery/mobile-native-chat-offline-sends.ts|mobile,mobile-ui|페어링 중 중단된 자격 교환을 복구한다. 오프라인 채팅 보관함과 재전송 기능은 없다.
AN|휴대폰에서 푸시 권한·기기 등록·수신 및 알림 열기|@mobile/src/notifications/push-registration.ts @mobile/src/notifications/foreground-delivery|mobile,push|서버에 전송 큐가 있다. Rust 모바일 앱의 운영체제 푸시 등록·수신 UI는 없다.
AY|웹 브라우저에서 페어링해 호스트 상태·프로젝트 조회|@src/renderer/src/web/pairing @src/renderer/src/web/preload-api/workspaces/web-repositories-api.ts|web,web-ui|브라우저 탭별 암호화 세션에서 상태·프로젝트·워크트리·허가된 활동을 읽고 연결을 종료한다.
AY|웹 클라이언트에서 원격 파일 편집·저장|@src/renderer/src/web/preload-api/filesystem/web-file-mutation-methods.ts|web,web-ui|브라우저에서 공유 루트를 탐색하고 UTF-8 파일을 조건부 저장한다. 외부 변경 시 초안을 유지한다. 크기 제한을 넘거나 줄바꿈 형식이 섞인 파일은 미리보기로 연다.
AP|웹 클라이언트에서 터미널 생성·입출력과 탭 전환|@src/renderer/src/runtime/hosted-terminals/creation @src/renderer/src/runtime/web-session-tabs-sync|web,web-ui|권한이 있는 기존 PTY를 선택해 화면·이력을 읽고 재접속 후 입력할 수 있다. 새 터미널 생성, 실시간 원시 에뮬레이션·크기 조정과 동기화된 탭이 남아 있다.
# RPC 바깥의 클라우드 운영
HY|TLS 인그레스에서 HTTP·WebSocket을 서명해 프록시|@cloud/apps/relay-ingress/src|ingress|HTTP/1.1과 WebSocket, TLS 재로드, 드레인과 서명된 원본 IP 전달을 제공한다.
HY|릴레이 디렉터의 셀 배정·자격 조회와 드레인|@cloud/apps/relay/src/assignment|edge,relayed|관리 셀 재시작·등록·초대 라우팅과 기존 배정 유지를 테스트한다.
HY|정지한 셀을 펜싱하고 자격 증명과 배정을 이전|@cloud/apps/relay-fence-broker/src|fence,edge|오프라인 셀 퇴역 영수증과 승인을 사용한다. 활성 연결의 생존 이전과 분리된 작업이다.
HY|독립 푸시 큐와 머신 깨우기 서비스 운용|@cloud/apps/push/src @cloud/apps/connector-wake/src|push,wake|APNs·FCM 큐, 머신 소켓과 서명된 게시자 경로를 제공한다. 실제 클라우드 계정 접근은 검증 조건 밖이다.
HP|운영 중인 셀에서 코호트별 호스트를 점진적으로 드레인|@cloud/apps/relay/src/edge-relay-evacuation.ts|edge,fence|관리 셀에서 선택한 호스트들의 새 연결을 함께 차단하고 기존 연결 수를 조회하거나 다시 열 수 있다. 기존 연결과 초대는 유지하고 셀을 재시작해도 차단 상태가 남는다. 다른 셀로 배정·자격을 이동할 때는 원본 셀의 정지와 펜싱이 필요하다.
HP|PostgreSQL을 사용하는 다중 인스턴스 릴레이 운영|@cloud/README.md @cloud/apps/relay/src/database/database.ts|edge|여러 디렉터가 PostgreSQL의 동일한 호스트 소유자·셀 배정을 사용한다. PostgreSQL 17에서 동시 최초 배정, 두 디렉터의 실제 초대·자격 조회, 재시작과 다른 클러스터 거부를 검증했다. 셀의 소켓·자격은 해당 셀에 있고 데이터베이스 기반 셀 이전과 자동 리전 장애 전환은 남아 있다.
HP|관리 클라우드의 인프라 제어·배포|@cloud/apps/relay-fence-broker/src/google-metadata.ts @cloud/apps/relay-edge/wrangler.jsonc|gce-cell,fence|OpenTofu로 선택한 GCE 프로젝트·존에 고정 이미지·영구 디스크·전용 계정과 TLS 검사를 갖춘 릴레이 셀을 배포할 수 있다. 모의 계획과 실제 로컬 OCI 재기동을 검증했다. 실제 GCP 배포, Cloudflare·Cloud Run과 자동 장애 전환은 남아 있다.
"""


def git(checkout, *args):
    return subprocess.check_output(["git", "-C", str(checkout), *args], text=True)


def dispatch_names():
    """Read comparisons, match patterns and catalog match arms in production dispatch code."""
    names = set()
    quoted = r'"[A-Za-z0-9_.]+"'
    alternatives = rf'{quoted}(?:\s*\|\s*{quoted})*'
    for filename in DISPATCHERS:
        src = (ROOT / filename).read_text(encoding="utf-8").split("#[cfg(test)]", 1)[0]
        cases = re.findall(rf'matches!\(\s*method(?:\.as_str\(\))?\s*,\s*({alternatives})\s*\)', src)
        cases += re.findall(rf'\bmethod\s*==\s*({quoted})', src)
        # Rustfmt aligns a match's closing brace and indents its top-level arms one level.
        blocks = re.finditer(r'^([ \t]*)[^{}\n]*\bmatch method(?:\.as_str\(\))? \{\n(.*?)^\1\}', src, re.M | re.S)
        for block in blocks:
            arm = rf'^{block[1]}    ({alternatives})(?:[ \t]+if [^\n]+?)?\s*=>'
            cases.extend(re.findall(arm, block[2], re.M))
        for case in cases:
            names.update(re.findall(r'"([\w]+\.[\w.]+)"', case))
    if not names:
        raise ValueError("No dispatcher cases found")
    return names


def workflows(checkout, original):
    tree = set(git(checkout, "ls-tree", "-r", "--name-only", UPSTREAM).splitlines())
    claimed = set()
    rows = []
    section = ""
    for line in WORK.strip().splitlines():
        if line.startswith("# "):
            section = line[2:]
            continue
        codes, title, selectors, evidence, note = line.split("|")
        if codes[0] not in SCOPES or codes[1] not in STATES or len(codes) != 2:
            raise ValueError(f"Invalid scope/status in {title}")
        methods, sources = set(), []
        for selector in selectors.split():
            if selector.startswith("@"):
                path = selector[1:]
                if path not in tree and not any(s.startswith(path + "/") for s in tree):
                    raise ValueError(f"Missing upstream source: {path}")
                sources.append(path)
            else:
                namespace, suffixes = selector.split(":")
                for suffix in suffixes.split(","):
                    pattern = f"{namespace}.{suffix}"
                    hits = {n for n in original if fnmatchcase(n, pattern)}
                    if not hits:
                        raise ValueError(f"No catalog entry for {pattern}")
                    methods.update(hits)
        if claimed & methods:
            raise ValueError(f"Overlapping workflow: {sorted(claimed & methods)}")
        claimed.update(methods)
        paths = [EVIDENCE[e] for e in evidence.split(",")]
        for path in paths:
            if not (ROOT / path).is_file():
                raise ValueError(f"Missing Rust evidence: {path}")
        rows.append(dict(section=section, workflow=title, scope=SCOPES[codes[0]], status=STATES[codes[1]],
                         methods=sorted(methods), upstream_paths=sources, upstream_directories=[p for p in sources if p not in tree], rust_evidence=paths, note=note))
    return rows


def audit(checkout):
    source = git(checkout, "show", f"{UPSTREAM}:{CATALOG}")
    lines = {}
    for lineno, line in enumerate(source.splitlines(), 1):
        match = re.match(r"^  '([\w.]+)':", line)
        if match:
            name = match[1]
            if name in lines:
                raise ValueError(f"Duplicate RPC method: {name}")
            lines[name] = lineno
    if not lines:
        raise ValueError("No upstream catalog entries found")
    original = set(lines)
    dispatcher = dispatch_names()
    recognized = original & dispatcher
    rows = workflows(checkout, original)
    unassigned = original - {n for row in rows for n in row["methods"]}
    unreviewed = unassigned | {n for row in rows if row["status"] == STATES["U"] for n in row["methods"]}
    counts = defaultdict(Counter)
    for row in rows:
        counts[row["scope"]][row["status"]] += 1
    namespaces = {}
    unmatched = {}
    for namespace in sorted({n.split(".")[0] for n in original}):
        methods = {n for n in original if n.startswith(namespace + ".")}
        recognized_here = sorted(methods & recognized)
        missing_here = sorted(methods - recognized)
        if missing_here:
            unmatched[namespace] = missing_here
        namespaces[namespace] = dict(total=len(methods), paired_names=len(recognized_here),
                                     unpaired_names=len(missing_here), unassessed_methods=len(methods & unreviewed))
    report = dict(upstream_commit=UPSTREAM, catalog=CATALOG, rust_dispatchers=list(DISPATCHERS),
                  scope="Matched RPC names are route evidence. Workflow outcomes across local CLI, paired host, apps and cloud are assessed separately.",
                  upstream_methods=len(original), recognized_method_names=sorted(recognized),
                  unmatched_method_names=len(original - recognized), unmatched_by_namespace=unmatched,
                  fork_only_dispatch_names=sorted(dispatcher - original), namespaces=namespaces,
                  workflow_counts=counts, workflows=rows, unassigned_method_names=sorted(unassigned), unassessed_method_names=sorted(unreviewed))
    return report, lines


def table(headers, rows):
    return ["| " + " | ".join(map(str, row)) + " |" for row in (headers, ["---"] * len(headers), *rows)]


def ref(path, line=None, directory=False):
    kind = "tree" if directory else "blob"
    base = f"https://github.com/stablyai/orca/{kind}/{UPSTREAM}/{path}"
    return base + (f"#L{line}" if line else "")


def document(report, lines):
    names = report["upstream_methods"]
    matched = len(report["recognized_method_names"])
    rows = report["workflows"]
    pending = report["unassessed_method_names"]
    counts = report["workflow_counts"]
    namespaces = report["namespaces"]
    states = list(STATES.values())
    headless = counts[SCOPES["H"]]
    cloud = [row for row in rows if row["section"] == "RPC 바깥의 클라우드 운영"]
    bare = [row for row in rows if not row["methods"]]
    out = [
        "# ruca의 남은 기능", "",
        f"**앱 없이 수행하는 사용자 작업 {sum(headless.values())}종을 조사했습니다.** 이 가운데 "
        f"{headless['미제공']}종은 전용 진입점을 찾지 못했고, {headless['일부']}종은 추가 구현이 필요하며, "
        f"{headless['제공']}종은 아래에 정의한 범위로 사용할 수 있습니다. {headless['미확인']}종은 근거가 더 필요합니다. "
        f"미제공과 일부 제공을 합치면 비앱 작업 {headless['미제공'] + headless['일부']}종에 확인된 잔여 기능이 있습니다. "
        "공용 작업에는 CLI로 실행하는 브라우저 자동화, 원격 터미널의 모바일 스트림, 푸시 등 호스트와 클라이언트가 함께 필요한 기능을 담았습니다.", "",
        f"원본 Orca의 고정 커밋은 `{UPSTREAM[:12]}`입니다. 원본 런타임의 {len(namespaces)}개 네임스페이스에 "
        f"RPC 이름 {names:,}개가 있습니다. Rust 페어링 호스트의 분기에서 확인한 원본 이름은 {matched}개, "
        f"동일 이름의 분기가 없는 것은 {report['unmatched_method_names']:,}개입니다. "
        "예를 들어 원본 Git 변경 RPC를 받지 않는 호스트에서도 소유자는 로컬 Git CLI로 브랜치를 바꾸거나 병합할 수 있습니다. "
        f"[고정 RPC 목록]({ref(CATALOG)}) · [Rust 호스트](../crates/ruca-host/README.md)", "",
        "## 계산 기준", "",
        f"- 작업 표의 분모는 아래에 결과와 경계를 명시한 **{len(rows)}개 사용자 작업 묶음**입니다. "
        "한 행은 사용자가 달성하려는 한 종류의 결과이며 여러 명령·RPC를 포함할 수 있습니다. 모든 원본 사용자 작업의 총수는 알려져 있지 않습니다.",
        f"- 표에 배정한 원본 RPC 이름은 {names - len(report['unassigned_method_names']):,}개입니다. RPC 하나는 한 행에만 배정합니다. "
        f"미확인 행과 미배정 이름을 합쳐 {len(pending)}개 이름의 기능 대응을 보류했습니다. 정확한 이름은 JSON의 `unassessed_method_names`에 있습니다. "
        f"전체 행 중 {len(bare)}개는 RPC 밖 원본 경로로 확인한 작업이며, 그중 {len(cloud)}개가 클라우드 운영입니다.",
        "- **비앱**은 GUI 없이 수행하는 프로젝트·호스트·서비스 작업입니다. **공용**은 CLI를 포함해 앱·장치·원격 호스트가 같은 상태 또는 표시 대상을 이용하는 작업입니다. "
        "**앱**은 창·화면 자체가 결과인 작업입니다. 판단할 근거가 부족한 이름은 별도로 보류합니다.",
        "- **제공**은 해당 행에서 정의한 결과를 수행할 수 있다는 뜻입니다. **일부**는 지원되는 부분과 남은 부분을 함께 적습니다. "
        "**미제공**은 Rust 포크의 공개 진입점에서 그 작업을 찾지 못했다는 뜻입니다. **미확인**은 의미·옵션·호스트별 동등성을 확정할 근거가 부족한 경우입니다.",
        "- 외부 프로그램을 임의로 실행할 수 있는 셸, 공급자의 자체 CLI나 OAuth, 선언된 이벤트 이름만으로 포크가 그 서비스를 구현했다고 세지 않습니다. "
        "연결된 테스트는 해당 경로의 근거입니다. 이 생성기는 제품 통합 테스트를 재실행하지 않습니다.", "",
        "## 실행 범위별 작업 수", "",
    ]
    summary = [[scope, *[counts.get(scope, {}).get(st, 0) for st in states],
                sum(counts.get(scope, {}).values())] for scope in SCOPES.values()]
    summary.append(["합계", *[sum(c[st] for c in counts.values()) for st in states], len(rows)])
    out += table(["범위", *states, "작업 수"], summary)
    out += ["", "### 비앱 작업의 영역별 잔여 수", ""]
    non_app = [r for r in rows if r["scope"] == SCOPES["H"]]
    by_section = []
    for section in dict.fromkeys(r["section"] for r in non_app):
        tally = Counter(r["status"] for r in non_app if r["section"] == section)
        by_section.append([section, sum(tally.values()), tally["미제공"], tally["일부"], tally["미확인"]])
    out += table(["영역", "조사한 비앱 작업", "미제공", "일부", "미확인"], by_section)
    out += ["", "## 기능별 판정과 근거", "",
            "원본 링크는 각 행의 대표 RPC 선언이나 RPC 밖 구현을 가리킵니다. JSON에는 같은 행에 포함된 전체 이름과 Rust 근거 경로가 들어 있습니다."]
    for section in dict.fromkeys(row["section"] for row in rows):
        out += ["", f"### {section}", ""]
        detail = []
        for row in (r for r in rows if r["section"] == section):
            methods = row["methods"]
            upstream = [f"[원본 RPC {len(methods)}]({ref(CATALOG, lines[methods[0]])})"] if methods else []
            upstream.extend(f"[원본 소스 {i+1}]({ref(path, directory=path in row['upstream_directories'])})"
                            for i, path in enumerate(row["upstream_paths"]))
            rust = []
            for path in row["rust_evidence"]:
                if path.endswith(".md"):
                    rust.append(f"[{Path(path).parent.name if '/' in path else '빌드 문서'}](../{path})")
                else:
                    rust.append(f"`{path}`")
            if not any(path.endswith(".md") for path in row["rust_evidence"]):
                crate = Path(row["rust_evidence"][0]).parts[1]
                guide = {"ruca-desktop": "README.md", "ruca-workspace": "crates/ruca-cli/README.md"}.get(crate, f"crates/{crate}/README.md")
                rust.append(f"[사용 가이드](../{guide})")
            detail.append([row["workflow"], row["scope"], row["status"], row["note"], " · ".join(upstream + rust)])
        out += table(["사용자 작업", "범위", "판정", "가능한 일과 잔여 기능", "근거"], detail)
    out += ["", "## 페어링 RPC 전체 집계", "",
            "‘작업 판정 보류’는 미확인 행에 속하거나 작업 행에 배정되지 않은 이름 수입니다. 페어링 이름 일치 여부와 독립적으로 셉니다. "
            f"포크 고유 호스트 분기는 {', '.join(chr(96) + s + chr(96) for s in report['fork_only_dispatch_names'])}입니다.", ""]
    ns_rows = [[f"`{ns}`", *n.values()] for ns, n in namespaces.items()]
    ns_rows.append(["합계", names, matched, names - matched, len(pending)])
    out += table(["원본 네임스페이스", "전체 이름", "페어링 이름 있음", "페어링 이름 없음", "작업 판정 보류"], ns_rows)
    out += ["", "## 재현", "",
            "고정 커밋의 Git 객체를 보유한 원본 체크아웃과 Python 3을 사용합니다. 원본 작업 트리의 현재 브랜치는 집계에 영향을 주지 않습니다. "
            "다음 명령은 Rust 포크의 루트에서 실행합니다.", "", "```sh",
            "python3 docs/runtime-coverage.py /path/to/upstream-orca --check",
            "python3 docs/runtime-coverage.py /path/to/upstream-orca > coverage.json",
            "python3 docs/runtime-coverage.py /path/to/upstream-orca --markdown > docs/remaining-features.md",
            "```", "",
            "JSON의 `namespaces`에는 전체 네임스페이스 집계, `workflows`에는 행별 이름·근거, `unmatched_by_namespace`에는 페어링 이름 차이가 들어 있습니다. "
            "도구는 원본 선언 중복, 존재하지 않는 선택자·근거 경로와 행 사이의 중복 배정을 오류로 처리합니다. "
            "페어링 측정은 명시한 Rust 디스패처에서 문자열 비교·매치 분기로 정적으로 확인한 이름에 한정합니다. "
            "매개변수·권한·모든 플랫폼에서의 동작 호환성은 별도 검증 대상입니다.", ""]
    return "\n".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference_checkout", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--markdown", action="store_true", help="emit the Korean audit document")
    mode.add_argument("--check", action="store_true", help="check the tracked Korean audit against the sources")
    args = parser.parse_args()
    report, lines = audit(args.reference_checkout)
    if args.check or args.markdown:
        result = document(report, lines)
        if args.markdown:
            print(result, end="")
        elif not DOCUMENT.is_file() or DOCUMENT.read_text(encoding="utf-8") != result:
            raise SystemExit(f"{DOCUMENT.name} differs; regenerate it with --markdown")
        else:
            print(f"{DOCUMENT.name}: {report['upstream_methods']} RPC names, {len(report['workflows'])} workflows verified")
    else:
        print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
