# 로컬 세션과 채팅

데스크톱의 **Terminal** 탭에서 셸이나 설치된 에이전트를 실행합니다. **Detach**는 화면만 닫습니다. 데스크톱을 종료했다가 같은 작업공간을 열고 **Sessions → Attach**를 선택하면 실행 중인 프로세스에 다시 연결됩니다. **Transcript**에서 종료된 세션의 최근 출력을 읽을 수 있습니다. **Stop session**은 해당 프로세스를 종료합니다.

```sh
cargo run -p orca-sessions -- start --cwd . -- git status
cargo run -p orca-sessions -- list
cargo run -p orca-sessions -- read SESSION_UUID
cargo run -p orca-sessions -- attach SESSION_UUID
cargo run -p orca-sessions -- send SESSION_UUID 'git status' --enter
cargo run -p orca-sessions -- stop SESSION_UUID
```

`start --cwd .`는 기본 셸을 엽니다. `attach` 중 **Ctrl+]**를 누르면 분리됩니다. `read --raw`는 ANSI 제어 문자를 포함한 원본 바이트를 출력합니다. 기본 읽기 모드는 일반 텍스트입니다.

데스크톱의 **Chat** 탭에서 Codex 또는 Claude를 골라 메시지를 보냅니다. 채팅은 각 공급자의 설치된 CLI와 로그인 상태를 사용합니다. 각 턴은 명시적인 전송으로 시작하고, 이어지는 턴은 저장된 공급자 세션 ID로 재개합니다. 데스크톱을 다시 열면 작업공간별 대화와 답변을 확인할 수 있습니다.

```sh
cargo run -p orca-sessions -- chat new --cwd . --provider codex
cargo run -p orca-sessions -- chat send CHAT_UUID --prompt 'Explain the failing test' --wait
cargo run -p orca-sessions -- chat history CHAT_UUID
cargo run -p orca-sessions -- chat cancel CHAT_UUID
```

프롬프트에 줄바꿈이나 셸 특수 문자가 있으면 `--prompt`를 생략하고 표준 입력으로 전달할 수 있습니다. `history`는 최근 25개 턴을 시간순으로 반환합니다. `--before TURN_NUMBER`로 이전 턴을 조회합니다.

CLI의 `chat new`와 `bot register`는 `--provider gemini`도 지원합니다. 설치 및 인증한 Gemini CLI의 기본 승인 모드를 사용하며 저장된 Gemini 세션 ID로 다음 턴을 재개합니다. Gemini CLI 0.68.0으로 확인했습니다.

OpenCode 2.x는 `--provider opencode`로 선택합니다. Rust 채팅과 봇은 설치된 `opencode2` 또는 `opencode`의 독립 실행 모드에서 입력을 표준 입력으로 전달합니다. 이어지는 턴은 OpenCode의 저장된 세션 ID를 확인한 뒤 재개합니다. `chat cancel`로 실행 중인 턴을 중단할 수 있습니다. OpenCode CLI 2.2.7에서 로컬 모델로 첫 응답·대화 재개·취소를 검증했습니다.

프로필의 `sessions/` 디렉터리에 세션별 SQLite 파일과 채팅 데이터베이스를 저장합니다. 네트워크 리스너 없이 현재 사용자 전용 디렉터리와 OS 파일 잠금으로 소유권을 확인합니다. `ORCA_RUST_HOME`으로 별도 프로필을 지정할 수 있습니다. Windows에서는 사용자 프로필 안의 경로를 사용합니다.

각 세션은 약 4 MiB의 최근 원본 출력과 마지막 화면을 보존합니다. 채팅은 턴마다 최대 128 KiB의 프롬프트와 1 MiB의 답변을 보존합니다. 운영체제 재시작이나 강제 종료 후에는 기록을 읽을 수 있고, 실행 중이던 로컬 프로세스는 종료됩니다. 공급자 CLI가 세션을 보존하고 있어야 기존 채팅을 이어갈 수 있습니다. 대화 기록에는 사용자 메시지와 에이전트 답변, 완료·실패 상태가 포함됩니다.

**기존 대화 가져오기**

`chat import`는 지정한 파일에서 대화 하나를 읽고 로컬 대화 ID를 출력합니다. `--cwd`는 가져온 대화를 표시할 작업공간이며 기본값은 현재 디렉터리입니다.

```sh
orca-session chat import rollout.jsonl --provider codex --cwd .
orca-session chat import claude-session.jsonl --provider claude
orca-session chat import gemini-session.jsonl --provider gemini
orca-session chat import opencode-backup.db --provider opencode --source-session ses_7e6a123456
orca-session chat import journal-backup.sqlite --journal-session ORIGINAL_ORCA_SESSION_ID
orca-session chat history CHAT_UUID
```

- Codex는 세션 메타데이터가 포함된 rollout JSONL의 기존 메시지 형식과 페이지형 `item_completed` 형식을 지원합니다. Claude는 동일 `sessionId`를 가진 대화 JSONL을 읽습니다. Gemini는 `messages` 배열이 있는 기존 `.json`과 수정·순서 변경·되감기 레코드가 있는 `.jsonl`을 읽습니다.
- OpenCode SQLite 백업은 `--source-session`으로 지정한 세션 하나를 읽습니다. OpenCode 2.x의 `session_v2`·`session_message`와 기존 `session`·`message`·`part` 형식을 지원합니다. 완료된 세션을 선택하세요. OpenCode 2.x 분기는 부모 메시지 경계(`before` 또는 `through`)까지 실제 복사된 레코드의 순서·ID 형식·타입·시각·내용을 검증하고, 선택한 분기의 텍스트를 한 번만 가져옵니다. 부모의 이후 대화는 포함하지 않습니다. 위임된 하위 세션은 자체 메시지만 가져옵니다. `chat list`의 `imported.lineage`는 가까운 부모부터 원래 세션 ID, 관계 종류, 분기 기준을 표시합니다. 부모 세션을 따로 가져올 필요는 없습니다. 되감기·미완료·실패한 턴, 턴 중간의 분기, 계보를 확인할 수 없는 백업, 기존 형식에서 부모가 지정된 하위 세션은 가져오기를 중단합니다. 사용자·어시스턴트의 공개 텍스트만 가져옵니다. SQLite 백업 또는 쓰기를 중지하고 체크포인트를 완료한 DB를 사용하세요. 계보는 최대 32단계까지 추적합니다. 선택한 세션과 조상 사본 검증을 합쳐 메시지·파트 행은 읽기 횟수 기준 100,000개, JSON 데이터는 행당 4 MiB, 전체 64 MiB까지 읽습니다.
- Orca 네이티브 채팅은 현재 도메인 SQLite 저널에서 지정한 세션과 활성 epoch의 사용자·어시스턴트 텍스트를 읽습니다. `journal_text_tail`의 추가 텍스트도 복원합니다. 앱을 닫아 체크포인트가 끝난 저널이나 SQLite 백업을 사용하세요. 파일을 가져오는 동안 원본에 쓰지 않습니다.
- 가져온 대화는 읽기 전용입니다. `chat list`의 `imported` 필드에서 원래 세션 ID를 확인합니다. 사용자·어시스턴트 메시지의 텍스트를 시간순 턴으로 저장합니다. 도구 데이터, 첨부 파일, 추론 블록, 계정 설정은 제외합니다. Orca 저널에서도 OpenCode 대화를 읽을 수 있습니다.
- 같은 형식·세션 ID로 다시 가져오면 같은 로컬 ID를 반환합니다. 새 턴은 기존 기록에 추가합니다. OpenCode SQLite에서 이미 가져온 턴은 완료된 상태이므로 마지막 답변의 변경도 거부합니다. 다른 형식에서는 마지막 답변의 연장도 반영합니다. 이전 내용이 변경되거나 파일이 잘리거나 손상되면 전체 가져오기를 취소합니다. JSON·JSONL 파일과 세션 텍스트는 각각 최대 64 MiB, JSONL 한 줄은 4 MiB, 대화는 50,000턴까지 지원합니다. 턴별 프롬프트·답변 한도는 로컬 채팅과 같습니다.

**로컬 봇과 수동 작업**

봇은 지정한 작업공간에서 선택한 공급자를 실행합니다. 이름과 목적, 선택 항목인 `--watches`, `--does`, `--reports`가 새 대화의 첫 메시지와 함께 전달됩니다. 데스크톱의 Chat → New conversation에서도 등록한 봇을 선택할 수 있습니다. 작업마다 대화를 하나 만들며 `bot work`에 나온 대화 ID로 데스크톱 Chat 탭이나 CLI에서 이어갈 수 있습니다.

```sh
orca-session bot register --name "Release notes" --purpose "Draft release notes from local changes." --cwd . --provider claude
orca-session bot save-prompt BOT_UUID --name draft --prompt 'Summarize the changes since the last tag.'
orca-session bot run BOT_UUID --saved draft --wait
orca-session bot run BOT_UUID --prompt 'Explain the last commit.'
orca-session bot work BOT_UUID
orca-session chat history CHAT_UUID
```

`bot list`는 등록된 봇을, `bot prompts BOT_UUID`는 저장된 작업을 조회합니다. 저장된 작업은 `run`으로 실행합니다. 시간에 따른 실행은 로컬 일정을, 정규화된 이벤트로 시작하는 작업은 이벤트 트리거를 사용합니다.

**봇 간 작업 위임**

같은 프로필의 소유자는 발신 봇에서 수신 봇으로 가는 권한을 명시적으로 등록합니다. `bot send --type handoff`에는 발신 봇이 소유한 작업의 대화 ID와 수신 봇에 저장된 프롬프트 이름이 필요합니다. 수신 봇은 자신의 작업공간·역할과 해당 시점의 저장 프롬프트로 새 대화를 시작합니다.

```sh
orca-session bot allow-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
orca-session bot handoff-targets SENDER_BOT_UUID
orca-session bot send --type handoff --from SENDER_BOT_UUID --parent PARENT_CHAT_UUID --to TARGET_BOT_UUID --saved draft --request-id REQUEST_UUID --wait
orca-session bot requests --parent PARENT_CHAT_UUID
orca-session bot request REQUEST_UUID
orca-session bot revoke-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
```

`--request-id`에는 작업마다 새로 만든 UUID를 지정하고 같은 요청을 재시도할 때 그대로 사용합니다. 영수증은 부모 작업·자식 대화·첫 턴을 연결합니다. 동시 요청에도 공급자는 한 번만 시작합니다. 로컬 프로세스가 첫 턴을 예약하고 실행하기 전에 중단되면 해당 요청은 `interrupted`로 표시됩니다. 소유자가 결과를 확인해 새 UUID로 작업을 다시 요청할 수 있습니다. 권한 철회는 대기 중인 첫 턴의 실행을 차단합니다. 이미 실행 중인 작업은 계속되며 영수증은 철회한 뒤에도 조회할 수 있습니다. 권한을 다시 등록하면 새 요청 ID가 필요합니다.

로컬 위임은 한 단계입니다. 순환 권한과 자식 작업의 재위임은 거부합니다. 소유자는 영수증에서 자식의 첫 답변을 읽을 수 있습니다. 부모 대화의 텍스트와 공급자 세션 ID는 자식 입력에 포함되지 않으며, 자식의 결과도 자동으로 부모에게 전송되지 않습니다. 수신 공급자는 설치된 CLI의 로컬 설정과 OS 사용자 권한을 사용합니다. 위임 실행은 경로·홈 디렉터리·언어·임시 디렉터리 등의 기본 환경만 전달합니다. 환경 변수로만 제공한 API 키는 위임에서 사용할 수 없습니다. 이 CLI 경로가 지원하는 원본 요청 유형은 `handoff`입니다.

**로컬 반복 일정**

```sh
orca-session bot schedule BOT_UUID --saved draft --every-seconds 3600 --start-now
orca-session bot schedule BOT_UUID --saved draft --schedule weekdays --time 09:30 --timezone Asia/Seoul
orca-session bot schedule BOT_UUID --saved draft --rrule 'FREQ=WEEKLY;BYDAY=TU,TH;BYHOUR=10' --timezone Europe/Paris
orca-session bot schedule BOT_UUID --saved draft --schedule '15 9 1,15 * *' --timezone UTC
orca-session scheduler
orca-session bot schedules --bot BOT_UUID
orca-session bot disable SCHEDULE_UUID
orca-session bot enable SCHEDULE_UUID
```

`--schedule`은 `hourly`, `daily`, `weekdays`, `weekly` 프리셋, 5필드 cron 또는 원본의 `FREQ=HOURLY|DAILY|WEEKLY` RRULE을 받습니다. 주간 프리셋에는 `--day 0..6`으로 일요일부터 토요일까지 지정할 수 있습니다. 주간 RRULE은 `BYDAY` 목록을 사용합니다. cron은 범위·목록·간격과 영문 월·요일을 받습니다. 일자와 요일 두 필드를 모두 제한하면 어느 한쪽이 일치할 때 실행합니다. `--timezone`을 생략하면 등록 시점의 호스트 IANA 시간대를 저장합니다.

여름 시간으로 건너뛴 시각에 해당하는 일간·주간 RRULE은 시계가 앞으로 이동한 만큼 늦게 실행합니다. 시각이 반복되면 첫 번째에 실행합니다. cron과 시간별 RRULE은 실제로 존재하는 분마다 일치 여부를 확인하므로 건너뛴 분은 생략하고 반복된 분은 두 번 일치할 수 있습니다. `enable`은 재활성화한 시각 이후의 첫 일정을 계산합니다.

일정은 등록 당시의 프롬프트를 보존합니다. `--disabled`로 등록 후 활성화할 수 있습니다. `scheduler`는 현재 터미널에서 1초마다 만기가 지난 일정을 확인합니다. `--once`는 만기 일정과 대기 중인 이벤트 작업을 각각 최대 8개씩 처리하고 종료합니다. 스케줄러를 닫으면 다음 작업의 시작이 중단되며 이미 실행 중인 대화는 계속됩니다.

스케줄러를 다시 열 때 지나간 여러 주기는 가장 최근 주기 하나로 합칩니다. SQLite 트랜잭션이 시작 전에 주기와 대화 ID를 기록해 스케줄러가 두 개여도 같은 주기를 중복 실행하지 않습니다. 이전 작업이 진행 중이면 해당 주기를 건너뜁니다. 작업 시작이 확정되기 전에 종료된 스케줄러의 해당 주기는 자동 재시도하지 않습니다. `bot work`에서 주기·대화·상태를 확인할 수 있습니다.

**로컬 이벤트 트리거**

`bot trigger-options`는 원본 Orca의 Slack·GitHub·Linear·웹훅·Gmail·Calendar 이벤트 이름을 보여줍니다. 로컬 생산자가 식별한 이벤트를 CLI로 제출하면, 호스트가 등록 당시 보존한 작업 프롬프트를 스케줄러에서 실행합니다. 실제 서비스 구독과 자격 증명은 생산자가 관리합니다.

```sh
orca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject owner/repo#42
orca-session bot triggers --bot BOT_UUID
orca-session bot event TRIGGER_UUID --source github --event pr_opened --subject owner/repo#42 --key DELIVERY_ID
orca-session scheduler --once
orca-session bot work BOT_UUID
```

`--key`는 각 이벤트에 대해 생산자가 부여한 고유 ID입니다. 동일 트리거에 같은 키를 재전송하면 기존 대화 ID를 돌려줍니다. `--occurred-at-ms`를 지정하면 발생 시각이 트리거 등록 이후이고 현재 시각 이전인지 확인합니다. `--subject`는 등록할 때 선택하는 정확 일치 필터입니다. 작업이 대기 중이거나 실행 중일 때 같은 주제의 후속 이벤트는 그 대화에 합칩니다. 주제와 키는 실행 기록에만 남습니다.

스케줄러가 종료된 동안 받은 이벤트는 SQLite 큐에 남습니다. 여러 스케줄러가 같은 작업을 읽어도 첫 번째 턴이 생성되는 트랜잭션에서 해당 큐 항목을 제거합니다. 예약된 턴이 공급자 실행 전에 비정상 종료되면 기록에 실패를 표시합니다. `bot disable TRIGGER_UUID`는 접수와 대기 중인 작업을 중단합니다. 이미 실행한 대화와 이벤트 키는 보존됩니다.

**GitHub 서명 웹훅 수신**

이미 등록한 봇의 저장된 프롬프트를 GitHub 이벤트에 연결할 수 있습니다. 숫자 저장소 ID와 트리거 UUID가 수신기 하나의 범위를 정합니다. GitHub 웹훅 설정에서는 JSON 전송을 선택하고, GitHub에 설정한 시크릿을 호스트의 비공개 파일에 저장합니다. 파일 끝의 개행 한 개는 제거합니다.

```sh
orca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject 'owner/repo#42'
orca-session github-webhook --listen 127.0.0.1:8787 --trigger TRIGGER_UUID \
    --repository-id 123456 --secret-file /private/github-hook.secret
```

기존 HTTPS 프록시가 `/github`의 POST 요청을 수신기의 루프백 주소로 전달하도록 설정합니다. 프록시는 원본 요청 본문과 `X-Hub-Signature-256`, `X-GitHub-Event`, `Content-Type` 헤더를 전달해야 합니다. GitHub 설정과 서명 형식은 공식 문서에 설명되어 있습니다. [GitHub 웹훅 서명 검증](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries)

수신기는 본문을 최대 1 MiB까지 받고 HMAC-SHA256을 검증한 뒤 JSON을 읽습니다. 헤더와 본문 수신은 각각 8초, 연결 전체는 16초이며 동시에 16개 연결을 처리합니다. 서명이 확인된 저장소 ID와 이벤트 객체에서 `owner/repo#번호`를 구성합니다. 아래 이벤트 외의 액션, 설정한 트리거와 다른 이벤트 및 주제는 건너뜁니다. [GitHub 이벤트와 페이로드](https://docs.github.com/en/webhooks/webhook-events-and-payloads)

| GitHub 이벤트 | 로컬 트리거 종류 |
| --- | --- |
| `issues` | `issue_opened`, `issue_closed`, `assigned`, `labeled` |
| `pull_request` | `pr_opened`, `pr_pushed`(synchronize), `pr_closed`, `pr_merged`, `pr_ready`, `review_requested`, `assigned`, `labeled` |
| `issue_comment` / created | `comment` |
| `pull_request_review` / submitted | `review` |
| `pull_request_review_comment` / created | `review_comment` |

같은 트리거에 같은 원본 본문을 보내면 SHA-256 본문 키로 기존 접수를 찾습니다. 배달 ID가 바뀌거나 수신기가 재시작돼도 중복 작업은 생기지 않습니다. `orca-session scheduler`가 대기열을 처리하며, `--once`로 한 번만 처리할 수 있습니다. 봇에는 트리거 등록 시 저장한 프롬프트가 전달됩니다. 이슈 본문, 댓글 및 PR 제목은 프롬프트에 포함되지 않습니다.

**Slack Events API와 Linear 웹훅**

수신기 하나는 로컬 이벤트 트리거 하나에 연결됩니다. HTTPS 프록시에서 Slack은 `POST /slack`, Linear는 `POST /linear`를 해당 루프백 주소로 전달합니다. 원본 JSON 바이트와 서명 헤더를 보존하세요. 각 명령의 `--secret-file`에는 해당 공급자의 웹훅 서명 비밀을 넣습니다. 수신기는 1 MiB까지 읽고 SQLite에 접수한 뒤 응답합니다. `orca-session scheduler`가 트리거에 저장한 프롬프트를 실행합니다.

```sh
orca-session bot trigger BOT_UUID --saved draft --on slack.mentioned
orca-session slack-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8788 \
  --team-id T0123 --app-id A0123 --bot-user-id UBOT123 --owner-user-id UOWNER123 \
  --channel-id C0123 --secret-file /private/slack-signing-secret
```

Slack 앱에서 워크스페이스의 채널 메시지 또는 반응 추가 이벤트를 구독하세요. 서명 검증에 성공하면 Slack의 URL 확인 요청에 `challenge`로 응답합니다. `X-Slack-Request-Timestamp`가 현재 시각에서 5분 이내인지 확인하고, `X-Slack-Signature`를 원본 요청과 대조합니다. 서명된 워크스페이스와 앱 ID를 확인하며 `--channel-id`로 채널을 제한할 수 있습니다. [Slack 요청 검증](https://docs.slack.dev/authentication/verifying-requests-from-slack/) · [Slack Events API](https://docs.slack.dev/apis/events-api/)

| 트리거 | 수신 대상 |
| --- | --- |
| `slack.message` | 일반 채널 메시지. 스레드 답글을 받으려면 트리거 등록 시 `--subject 'TEAM:CHANNEL:THREAD_TS'`를 지정합니다. |
| `slack.mentioned` | 메시지가 `--owner-user-id`의 사용자를 직접 언급할 때. 봇을 호출한 메시지, 봇이 보낸 메시지, 수정 알림과 외부 공유 채널은 건너뜁니다. |
| `slack.reaction` | 메시지에 대한 `reaction_added`. 대상은 반응이 달린 메시지의 `TEAM:CHANNEL:TS`입니다. |

```sh
orca-session bot trigger BOT_UUID --saved draft --on linear.issue_moved --subject ENG-123
orca-session linear-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8789 \
  --organization-id ORGANIZATION_UUID --owner-user-id OWNER_UUID --team-id TEAM_UUID \
  --webhook-id SUBSCRIPTION_UUID --secret-file /private/linear-webhook-secret
```

Linear 설정에서 이슈 변경 또는 이슈 댓글 생성을 구독하세요. `Linear-Signature`로 원본 본문을 검증하고, 본문의 `webhookTimestamp`가 현재 시각에서 60초 이내인지 확인합니다. `Linear-Event`는 서명된 본문의 리소스 유형과 일치해야 합니다. `--organization-id`는 필수이며, `--team-id`와 `--webhook-id`는 범위를 좁힙니다. 팀 제한을 설정하면 제공된 데이터로 팀을 확인할 수 있는 이벤트만 처리합니다. [Linear 웹훅](https://linear.app/developers/webhooks)

| 트리거 | 수신 대상 |
| --- | --- |
| `linear.issue_created` | 워크스페이스의 다른 사용자가 이슈를 생성했을 때 |
| `linear.issue_moved` | 이슈의 이전 상태 ID와 새 상태 ID가 다를 때 |
| `linear.assigned` | 다른 사용자가 이슈를 생성하거나 담당자를 변경해 `--owner-user-id`에 배정했을 때 |
| `linear.mentioned` | 새 이슈 댓글에 `--owner-profile-url https://linear.app/WORKSPACE/profiles/USERNAME`으로 지정한 프로필 URL이 일반 텍스트 단어로 나타날 때 |

Linear의 사용자 멘션은 워크스페이스 프로필 URL로 표현할 수 있습니다. 이 수신기는 소유자의 현재 URL을 정확히 대조합니다. 코드, 인용, 링크 표기 등 해석이 필요한 Markdown이나 여러 프로필을 담은 댓글은 건너뜁니다. [Linear의 Markdown 멘션](https://linear.app/developers/graphql#adding-mentions-in-markdown)

두 수신기 모두 트리거 등록 전 발생한 이벤트를 건너뜁니다. Slack은 서명된 `event_id`, Linear는 이슈 변경 식별값·발생 시각 또는 댓글 ID로 중복을 판별합니다. 재전송 헤더나 배달 시각이 바뀌어도 같은 이벤트로 처리합니다. SQLite에는 이벤트 식별값을 기록하고 메시지나 댓글 본문은 봇에 전달하지 않습니다.
