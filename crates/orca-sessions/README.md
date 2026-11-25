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

**Codex·Claude 계정별 대화**. 로컬 소유자는 공급자 설정 디렉터리에 이름을 붙이고, 새 대화를 만들 때 사용할 계정을 선택할 수 있습니다. 같은 이름을 Codex와 Claude에 각각 등록할 수 있습니다.

```sh
ruca-session account add --provider codex work
ruca-session account add --provider claude review --home "$HOME/private-claude-review"
ruca-session account list
ruca-session chat new --provider codex --cwd . --account work
ruca-session chat send CHAT_UUID --prompt '테스트 결과를 설명해 줘' --wait
ruca-session account remove --provider codex work
```

`add`는 기본적으로 이 ruca 프로필 안에 전용 디렉터리를 만들고 JSON의 `home`에 실제 경로를 반환합니다. `--home`에는 이미 만들어 둔 전용 디렉터리를 지정합니다. Unix에서는 현재 사용자 소유의 0700 디렉터리를 사용합니다. Windows에서는 ruca가 새로 만든 경로가 세션 저장소와 같은 사용자 전용 ACL을 갖습니다. 같은 디렉터리나 그 하위 디렉터리를 둘 이상의 활성 계정으로 등록할 수 없습니다.

로그인은 소유자가 공급자 CLI에서 수행합니다. 예를 들어 macOS·Linux에서 `CODEX_HOME="/등록한/경로" codex login` 또는 `CLAUDE_CONFIG_DIR="/등록한/경로" claude auth login`을 실행합니다. ruca는 이름과 디렉터리 경로를 등록하며, 인증 정보·로그인 프로세스는 공급자 CLI가 관리합니다. 명시적으로 계정을 선택한 대화에서는 실행 경로·시스템·사용자 홈·로케일·임시 디렉터리 같은 기본 환경과 해당 공급자 홈 변수만 전달합니다. 부모 환경의 API 키와 OAuth 토큰은 제외합니다.

`chat list`에서 선택한 계정 이름과 활성 상태를 확인할 수 있습니다. 다른 계정을 사용하려면 새 대화를 만듭니다. 재개 시에는 원래 계정과 공급자 세션 ID가 함께 사용됩니다. 계정을 제거하면 새 프로세스 실행이 차단됩니다. 진행 중인 턴은 `chat cancel`로 중지할 수 있으며 기존 기록과 공급자 홈 파일은 보존됩니다. 같은 이름을 다시 등록하면 새 계정으로 취급합니다. 계정을 지정하지 않은 대화, 봇과 일반 터미널은 기존 공급자 환경을 사용합니다. 관리 계정의 자동 로그인 갱신·쿼터 감시·계정 자동 전환은 미구현입니다.

CLI의 `chat new`와 `bot register`는 `--provider gemini`도 지원합니다. 설치 및 인증한 Gemini CLI의 기본 승인 모드를 사용하며 저장된 Gemini 세션 ID로 다음 턴을 재개합니다. Gemini CLI 0.68.0으로 확인했습니다.

OpenCode 2.x는 `--provider opencode`로 선택합니다. Rust 채팅과 봇은 설치된 `opencode2` 또는 `opencode`의 독립 실행 모드에서 입력을 표준 입력으로 전달합니다. 이어지는 턴은 OpenCode의 저장된 세션 ID를 확인한 뒤 재개합니다. `chat cancel`로 실행 중인 턴을 중단할 수 있습니다. OpenCode CLI 2.2.7에서 로컬 모델로 첫 응답·대화 재개·취소를 검증했습니다.

프로필의 `sessions/` 디렉터리에 세션별 SQLite 파일과 채팅 데이터베이스를 저장합니다. 네트워크 리스너 없이 현재 사용자 전용 디렉터리와 OS 파일 잠금으로 소유권을 확인합니다. `RUCA_HOME`으로 별도 프로필을 지정할 수 있습니다. Windows에서는 사용자 프로필 안의 경로를 사용합니다.

각 세션은 약 4 MiB의 최근 원본 출력과 마지막 화면을 보존합니다. 채팅은 턴마다 최대 128 KiB의 프롬프트와 1 MiB의 답변을 보존합니다. 운영체제 재시작이나 강제 종료 후에는 기록을 읽을 수 있고, 실행 중이던 로컬 프로세스는 종료됩니다. 공급자 CLI가 세션을 보존하고 있어야 기존 채팅을 이어갈 수 있습니다. 대화 기록에는 사용자 메시지와 에이전트 답변, 완료·실패 상태가 포함됩니다.

**기존 대화 가져오기**

`chat import`는 지정한 파일에서 대화 하나를 읽고 로컬 대화 ID를 출력합니다. `--cwd`는 가져온 대화를 표시할 작업공간이며 기본값은 현재 디렉터리입니다.

```sh
ruca-session chat references "$CHAT" --turn 12
ruca-session chat references "$CHAT" --turn 12 --attach
ruca-session chat import rollout.jsonl --provider codex --cwd .
ruca-session chat import claude-session.jsonl --provider claude
ruca-session chat import gemini-session.jsonl --provider gemini
ruca-session chat import opencode-backup.db --provider opencode --source-session ses_7e6a123456
ruca-session chat import journal-backup.sqlite --journal-session ORIGINAL_ORCA_SESSION_ID
ruca-session chat history CHAT_UUID
```

- Codex는 세션 메타데이터가 포함된 rollout JSONL의 기존 메시지 형식과 페이지형 `item_completed` 형식을 지원합니다. Claude는 동일 `sessionId`를 가진 대화 JSONL을 읽습니다. Gemini는 `messages` 배열이 있는 기존 `.json`과 수정·순서 변경·되감기 레코드가 있는 `.jsonl`을 읽습니다.
- OpenCode SQLite 백업은 `--source-session`으로 지정한 세션 하나를 읽습니다. OpenCode 2.x의 `session_v2`·`session_message`와 기존 `session`·`message`·`part` 형식을 지원합니다. 완료된 세션을 선택하세요. OpenCode 2.x 분기는 부모 메시지 경계(`before` 또는 `through`)까지 실제 복사된 레코드의 순서·ID 형식·타입·시각·내용을 검증하고, 선택한 분기의 텍스트를 한 번만 가져옵니다. 부모의 이후 대화는 포함하지 않습니다. 위임된 하위 세션은 자체 메시지만 가져옵니다. `chat list`의 `imported.lineage`는 가까운 부모부터 원래 세션 ID, 관계 종류, 분기 기준을 표시합니다. 부모 세션을 따로 가져올 필요는 없습니다. 되감기·미완료·실패한 턴, 턴 중간의 분기, 계보를 확인할 수 없는 백업, 기존 형식에서 부모가 지정된 하위 세션은 가져오기를 중단합니다. 사용자·어시스턴트의 공개 텍스트만 가져옵니다. SQLite 백업 또는 쓰기를 중지하고 체크포인트를 완료한 DB를 사용하세요. 계보는 최대 32단계까지 추적합니다. 선택한 세션과 조상 사본 검증을 합쳐 메시지·파트 행은 읽기 횟수 기준 100,000개, JSON 데이터는 행당 4 MiB, 전체 64 MiB까지 읽습니다.
- Orca 네이티브 채팅은 현재 도메인 SQLite 저널에서 지정한 세션과 활성 epoch의 사용자·어시스턴트 텍스트를 읽습니다. `journal_text_tail`의 추가 텍스트도 복원합니다. 앱을 닫아 체크포인트가 끝난 저널이나 SQLite 백업을 사용하세요. 파일을 가져오는 동안 원본에 쓰지 않습니다.
- 가져온 대화는 읽기 전용입니다. `chat list`의 `imported` 필드에서 원래 세션 ID를 확인합니다. 사용자·어시스턴트 메시지의 텍스트를 시간순 턴으로 저장합니다. 도구 데이터, 첨부 파일, 추론 블록, 계정 설정은 제외합니다. Orca 저널에서도 OpenCode 대화를 읽을 수 있습니다.
- 같은 형식·세션 ID로 다시 가져오면 같은 로컬 ID를 반환합니다. 새 턴은 기존 기록에 추가합니다. OpenCode SQLite에서 이미 가져온 턴은 완료된 상태이므로 마지막 답변의 변경도 거부합니다. 다른 형식에서는 마지막 답변의 연장도 반영합니다. 이전 내용이 변경되거나 파일이 잘리거나 손상되면 전체 가져오기를 취소합니다. JSON·JSONL 파일과 세션 텍스트는 각각 최대 64 MiB, JSONL 한 줄은 4 MiB, 대화는 50,000턴까지 지원합니다. 턴별 프롬프트·답변 한도는 로컬 채팅과 같습니다.

**로컬 봇과 수동 작업**

봇은 지정한 작업공간에서 선택한 공급자를 실행합니다. 이름과 목적, 선택 항목인 `--watches`, `--does`, `--reports`가 새 대화의 첫 메시지와 함께 전달됩니다. 데스크톱의 Chat → New conversation에서도 등록한 봇을 선택할 수 있습니다. 작업마다 대화를 하나 만들며 `bot work`에 나온 대화 ID로 데스크톱 Chat 탭이나 CLI에서 이어갈 수 있습니다.

```sh
ruca-session bot register --name "Release notes" --purpose "Draft release notes from local changes." --cwd . --provider claude
ruca-session bot save-prompt BOT_UUID --name draft --prompt 'Summarize the changes since the last tag.'
ruca-session bot run BOT_UUID --saved draft --wait
ruca-session bot run BOT_UUID --prompt 'Explain the last commit.'
ruca-session bot work BOT_UUID
ruca-session chat history CHAT_UUID
```

`bot list`는 등록된 봇을, `bot prompts BOT_UUID`는 저장된 작업을 조회합니다. 저장된 작업은 `run`으로 실행합니다. 시간에 따른 실행은 로컬 일정을, 정규화된 이벤트로 시작하는 작업은 이벤트 트리거를 사용합니다.

**봇별 Composio 도구 선택**

`ruca composio tools`에서 찾은 도구 식별자를 등록된 봇과 Composio 사용자별로 저장할 수 있습니다. 선택 목록은 로컬 프로필에서 유지되며 API 키 없이 읽고 변경할 수 있습니다.

```sh
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 set GMAIL_LIST_DRAFTS GMAIL_GET_DRAFT
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 list
ruca-session bot composio-tools --bot BOT_UUID --user-id user_123 clear
```

`set`은 식별자 형식을 검증하고 전체 목록을 한 번에 교체합니다. 최대 100개를 지정할 수 있으며 중복된 이름은 한 번만 저장합니다. 카탈로그의 현재 제공 여부는 `ruca composio tool SLUG`로 확인합니다. 목록은 선호 설정이며 연결 권한과 실제 도구 실행은 별개입니다.

**봇 간 작업 위임**

같은 프로필의 소유자는 발신 봇에서 수신 봇으로 가는 권한을 명시적으로 등록합니다. `bot send --type handoff`에는 발신 봇이 소유한 작업의 대화 ID와 수신 봇에 저장된 프롬프트 이름이 필요합니다. 수신 봇은 자신의 작업공간·역할과 해당 시점의 저장 프롬프트로 새 대화를 시작합니다.

```sh
ruca-session bot allow-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
ruca-session bot handoff-targets SENDER_BOT_UUID
ruca-session bot send --type handoff --from SENDER_BOT_UUID --parent PARENT_CHAT_UUID --to TARGET_BOT_UUID --saved draft --request-id REQUEST_UUID --wait
ruca-session bot requests --parent PARENT_CHAT_UUID
ruca-session bot request REQUEST_UUID
ruca-session bot revoke-handoff --from SENDER_BOT_UUID --to TARGET_BOT_UUID
```

`--request-id`에는 작업마다 새로 만든 UUID를 지정하고 같은 요청을 재시도할 때 그대로 사용합니다. 영수증은 부모 작업·자식 대화·첫 턴을 연결합니다. 동시 요청에도 공급자는 한 번만 시작합니다. 로컬 프로세스가 첫 턴을 예약하고 실행하기 전에 중단되면 해당 요청은 `interrupted`로 표시됩니다. 소유자가 결과를 확인해 새 UUID로 작업을 다시 요청할 수 있습니다. 권한 철회는 대기 중인 첫 턴의 실행을 차단합니다. 이미 실행 중인 작업은 계속되며 영수증은 철회한 뒤에도 조회할 수 있습니다. 권한을 다시 등록하면 새 요청 ID가 필요합니다.

로컬 위임은 한 단계입니다. 순환 권한과 자식 작업의 재위임은 거부합니다. 소유자는 영수증에서 자식의 첫 답변을 읽을 수 있습니다. 부모 대화의 텍스트와 공급자 세션 ID는 자식 입력에 포함되지 않으며, 자식의 결과도 자동으로 부모에게 전송되지 않습니다. 수신 공급자는 설치된 CLI의 로컬 설정과 OS 사용자 권한을 사용합니다. 위임 실행은 경로·홈 디렉터리·언어·임시 디렉터리 등의 기본 환경만 전달합니다. 환경 변수로만 제공한 API 키는 위임에서 사용할 수 없습니다. 이 CLI 경로가 지원하는 원본 요청 유형은 `handoff`입니다.

**로컬 반복 일정**

```sh
ruca-session bot schedule BOT_UUID --saved draft --every-seconds 3600 --start-now
ruca-session bot schedule BOT_UUID --saved draft --schedule weekdays --time 09:30 --timezone Asia/Seoul
ruca-session bot schedule BOT_UUID --saved draft --rrule 'FREQ=WEEKLY;BYDAY=TU,TH;BYHOUR=10' --timezone Europe/Paris
ruca-session bot schedule BOT_UUID --saved draft --schedule '15 9 1,15 * *' --timezone UTC
ruca-session scheduler
ruca-session scheduler pause
ruca-session scheduler status
ruca-session scheduler resume
ruca-session bot schedules --bot BOT_UUID
ruca-session bot disable SCHEDULE_UUID
ruca-session bot enable SCHEDULE_UUID
```

`--schedule`은 `hourly`, `daily`, `weekdays`, `weekly` 프리셋, 5필드 cron 또는 원본의 `FREQ=HOURLY|DAILY|WEEKLY` RRULE을 받습니다. 주간 프리셋에는 `--day 0..6`으로 일요일부터 토요일까지 지정할 수 있습니다. 주간 RRULE은 `BYDAY` 목록을 사용합니다. cron은 범위·목록·간격과 영문 월·요일을 받습니다. 일자와 요일 두 필드를 모두 제한하면 어느 한쪽이 일치할 때 실행합니다. `--timezone`을 생략하면 등록 시점의 호스트 IANA 시간대를 저장합니다.

여름 시간으로 건너뛴 시각에 해당하는 일간·주간 RRULE은 시계가 앞으로 이동한 만큼 늦게 실행합니다. 시각이 반복되면 첫 번째에 실행합니다. cron과 시간별 RRULE은 실제로 존재하는 분마다 일치 여부를 확인하므로 건너뛴 분은 생략하고 반복된 분은 두 번 일치할 수 있습니다. `enable`은 재활성화한 시각 이후의 첫 일정을 계산합니다.

일정은 등록 당시의 프롬프트를 보존합니다. `--disabled`로 등록 후 활성화할 수 있습니다. `scheduler`는 현재 터미널에서 1초마다 만기가 지난 일정을 확인합니다. `--once`는 만기 일정과 대기 중인 이벤트 작업을 각각 최대 8개씩 처리하고 종료합니다. 스케줄러를 닫으면 다음 작업의 시작이 중단되며 이미 실행 중인 대화는 계속됩니다.

`scheduler pause`는 현재 프로필의 모든 스케줄러가 새 일정과 이벤트를 가져가는 것을 중단합니다. `scheduler status`의 `pausedSinceMs`는 일시 정지한 시각이며, 실행을 허용한 상태에서는 `null`입니다. 일시 정지는 프로세스를 다시 열어도 유지됩니다. 이미 가져간 작업은 끝까지 실행됩니다. 멈춘 동안 들어온 이벤트와 만기 일정은 `scheduler resume` 후 실행 중인 스케줄러가 처리합니다.

스케줄러를 다시 열 때 지나간 여러 주기는 가장 최근 주기 하나로 합칩니다. SQLite 트랜잭션이 시작 전에 주기와 대화 ID를 기록해 스케줄러가 두 개여도 같은 주기를 중복 실행하지 않습니다. 이전 작업이 진행 중이면 해당 주기를 건너뜁니다. 작업 시작이 확정되기 전에 종료된 스케줄러의 해당 주기는 자동 재시도하지 않습니다. `bot work`에서 주기·대화·상태를 확인할 수 있습니다.

**로컬 이벤트 트리거**

`bot trigger-options`는 원본 Orca의 Slack·GitHub·Linear·웹훅·Gmail·Calendar 이벤트 이름을 보여줍니다. 로컬 생산자가 식별한 이벤트를 CLI로 제출하면, 호스트가 등록 당시 보존한 작업 프롬프트를 스케줄러에서 실행합니다. 실제 서비스 구독과 자격 증명은 생산자가 관리합니다.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject owner/repo#42
ruca-session bot triggers --bot BOT_UUID
ruca-session bot event TRIGGER_UUID --source github --event pr_opened --subject owner/repo#42 --key DELIVERY_ID
ruca-session scheduler --once
ruca-session bot work BOT_UUID
```

`--key`는 각 이벤트에 대해 생산자가 부여한 고유 ID입니다. 동일 트리거에 같은 키를 재전송하면 기존 대화 ID를 돌려줍니다. `--occurred-at-ms`를 지정하면 발생 시각이 트리거 등록 이후이고 현재 시각 이전인지 확인합니다. `--subject`는 등록할 때 선택하는 정확 일치 필터입니다. 작업이 대기 중이거나 실행 중일 때 같은 주제의 후속 이벤트는 그 대화에 합칩니다. 주제와 키는 실행 기록에만 남습니다.

스케줄러가 종료된 동안 받은 이벤트는 SQLite 큐에 남습니다. 여러 스케줄러가 같은 작업을 읽어도 첫 번째 턴이 생성되는 트랜잭션에서 해당 큐 항목을 제거합니다. 예약된 턴이 공급자 실행 전에 비정상 종료되면 기록에 실패를 표시합니다. `bot disable TRIGGER_UUID`는 접수와 대기 중인 작업을 중단합니다. 이미 실행한 대화와 이벤트 키는 보존됩니다.

**GitHub 서명 웹훅 수신**

이미 등록한 봇의 저장된 프롬프트를 GitHub 이벤트에 연결할 수 있습니다. 숫자 저장소 ID와 트리거 UUID가 수신기 하나의 범위를 정합니다. GitHub 웹훅 설정에서는 JSON 전송을 선택하고, GitHub에 설정한 시크릿을 호스트의 비공개 파일에 저장합니다. 파일 끝의 개행 한 개는 제거합니다.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on github.pr_opened --subject 'owner/repo#42'
ruca-session github-webhook --listen 127.0.0.1:8787 --trigger TRIGGER_UUID \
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

같은 트리거에 같은 원본 본문을 보내면 SHA-256 본문 키로 기존 접수를 찾습니다. 배달 ID가 바뀌거나 수신기가 재시작돼도 중복 작업은 생기지 않습니다. `ruca-session scheduler`가 대기열을 처리하며, `--once`로 한 번만 처리할 수 있습니다. 봇에는 트리거 등록 시 저장한 프롬프트가 전달됩니다. 이슈 본문, 댓글 및 PR 제목은 프롬프트에 포함되지 않습니다.

**운영자가 Slack 스레드에 답글과 반응 남기기**

`ruca-session slack`은 활성화된 로컬 Slack 트리거의 `TEAM:CHANNEL:TIMESTAMP` 주제에만 답글이나 반응을 남깁니다. 먼저 `bot save-prompt`로 저장한 작업이 필요합니다. 메시지·언급 트리거의 시각은 스레드 최상위 메시지의 Slack `ts` 값입니다. 반응 트리거의 시각은 반응이 달린 메시지를 가리키므로 이 트리거에서는 `react`를 사용합니다.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on slack.message \
  --subject 'T123ABC:C123ABC:1770000000.000001'
ruca-session slack reply TRIGGER_UUID --text-file response.txt
ruca-session slack react TRIGGER_UUID :eyes:
ruca-session bot disable TRIGGER_UUID
```

`SLACK_BOT_TOKEN`은 운영자가 명령을 실행할 프로세스에 공급합니다. Slack 앱에는 공개 채널의 `channels:read` 또는 비공개 채널의 `groups:read`와 해당 동작의 `chat:write` 또는 `reactions:write` 권한이 필요합니다. Slack 사용자나 채널을 자동 가입시키는 절차는 없습니다. 매 실행 시 토큰의 워크스페이스, 채널 ID와 공유 여부를 확인하고 전송 직전에 로컬 트리거를 다시 읽습니다. 기존 웹훅 수신기 및 스케줄러 전용 프로세스는 이 명령을 호출하지 않으므로 해당 프로세스에 토큰을 설정할 필요가 없습니다. [토큰 신원 확인](https://docs.slack.dev/reference/methods/auth.test/) · [채널 정보](https://docs.slack.dev/reference/methods/conversations.info/)

답글은 `--text` 또는 `--text-file 경로`로 멘션 표기를 이스케이프한 뒤 최대 4,000자의 일반 텍스트를 받습니다. `--text-file -`는 표준 입력을 읽습니다. 답글에 채널 전체 알림과 링크 미리보기를 요청하지 않으며, 멘션 문법은 일반 텍스트로 처리합니다. 반응에는 Slack 이모지 이름, `:shortcode:`, 👀, ✅ 또는 👍를 사용할 수 있습니다. 이미 추가한 반응은 `already_added`를 반환합니다. 응답에는 메시지 본문이나 토큰 대신 대상 ID와 결과 상태가 담깁니다. HTTP 429면 대기 시간을 표시하고 종료합니다. 전송 결과를 확인할 수 없으면 다시 실행하기 전에 해당 스레드를 확인하세요. [답글 작성](https://docs.slack.dev/reference/methods/chat.postMessage/) · [반응 추가](https://docs.slack.dev/reference/methods/reactions.add/)

**Slack Events API와 Linear 웹훅**

수신기 하나는 로컬 이벤트 트리거 하나에 연결됩니다. HTTPS 프록시에서 Slack은 `POST /slack`, Linear는 `POST /linear`를 해당 루프백 주소로 전달합니다. 원본 JSON 바이트와 서명 헤더를 보존하세요. 각 명령의 `--secret-file`에는 해당 공급자의 웹훅 서명 비밀을 넣습니다. 수신기는 1 MiB까지 읽고 SQLite에 접수한 뒤 응답합니다. `ruca-session scheduler`가 트리거에 저장한 프롬프트를 실행합니다.

```sh
ruca-session bot trigger BOT_UUID --saved draft --on slack.mentioned
ruca-session slack-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8788 \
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
ruca-session bot trigger BOT_UUID --saved draft --on linear.issue_moved --subject ENG-123
ruca-session linear-webhook --trigger TRIGGER_UUID --listen 127.0.0.1:8789 \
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

### 외부 조직의 기본 봇과 저장된 작업

`bot external`은 현재 Ruca 프로필에 조직 연결과 기본 봇을 저장합니다. GitHub는 조직·앱 설치·저장소 ID의 조합, Linear는 워크스페이스·팀 UUID의 조합으로 연결을 구분합니다. 웹훅 비밀키와 식별자는 운영자가 해당 서비스에서 구성합니다. GitHub의 호스팅 계정별 사용자 목록이나 Linear의 워크스페이스 멤버 조회·OAuth 설치는 별도 기능입니다.

먼저 연결을 등록하고 기존 봇과 그 봇이 소유한 활성 이벤트 트리거를 선택합니다. 아래 예제의 트리거는 위 수신기가 지원하는 GitHub 또는 Linear 이벤트로 등록한 것을 사용합니다.

```sh
ruca-session bot external github --organization-id 100 --installation-id 200 --repository-id 300 link
ruca-session bot external github --organization-id 100 --installation-id 200 --repository-id 300 set-default BOT_UUID GITHUB_TRIGGER_UUID
ruca-session github-webhook --external-default --organization-id 100 --installation-id 200 \
  --repository-id 300 --secret-file /private/github-webhook-secret

ruca-session bot external linear --organization-id ORG_UUID --team-id TEAM_UUID link
ruca-session bot external linear --organization-id ORG_UUID --team-id TEAM_UUID set-default BOT_UUID LINEAR_TRIGGER_UUID
ruca-session linear-webhook --external-default --organization-id ORG_UUID --team-id TEAM_UUID \
  --owner-user-id OWNER_UUID --secret-file /private/linear-webhook-secret
```

Linear 댓글 멘션을 받을 때는 `--owner-profile-url`도 지정합니다. 서명된 댓글에 팀 ID가 없으면 팀 소속을 확인할 수 없어 작업을 시작하지 않습니다. GitHub는 서명된 저장소 소유자의 유형과 조직 ID, 설치 ID 및 저장소 ID를 모두 비교합니다. 두 수신기 모두 요청마다 현재 기본 봇과 저장된 트리거를 조회합니다. 동일한 이슈 번호를 사용하더라도 조직과 팀이 다르면 대기 작업을 합치지 않습니다. [GitHub 웹훅](https://docs.github.com/en/webhooks/webhook-events-and-payloads) · [Linear 웹훅](https://linear.app/developers/webhooks)

`bot external list`로 모든 연결을 볼 수 있습니다. 위 예제의 `link` 자리에 `state`를 쓰면 해당 연결과 선택된 봇·트리거를 조회합니다. `clear-default`는 선택을 해제하고, `unlink`는 해당 조직 연결을 삭제합니다. 선택 변경과 해제는 해당 연결에서 아직 시작하지 않은 이전 작업도 취소합니다. 이미 실행 중인 작업은 기록에서 계속 확인할 수 있습니다. 수신기를 다시 시작하거나 연결을 삭제한 후 다시 등록해도 이미 수락한 이벤트는 중복으로 처리합니다.

### 소유자 대화 검색과 인계

`chat search`는 현재 프로필에 보관된 사용자·어시스턴트 텍스트를 턴 단위로 검색합니다. 일반 대화, 봇 작업, `chat import`로 가져온 기록을 포함합니다. 첫 검색 때 SQLite 전문 색인을 만들고 이후 검색 때 변경된 턴을 반영합니다. 입력한 문구는 연속된 단어로 찾습니다. 가장 최근에 저장된 턴부터 발췌문을 반환합니다.

```sh
ruca-session chat search 'release notes' --provider claude --cwd . --limit 10
ruca-session chat search 'release notes' --before TURN_NUMBER
ruca-session chat search-index
ruca-session chat search-index --clear
ruca-session chat handoff CHAT_UUID --limit 12
ruca-session chat handoff CHAT_UUID --full
```

`--before`에는 직전 결과의 `next_before`를 넣습니다. `--cwd`는 정확히 일치하는 작업공간을 선택합니다. `--clear`는 검색용 색인을 삭제하며 원본 턴은 계속 조회할 수 있습니다. 다른 프로필이나 공급자의 홈 디렉터리에 있는 기록을 검색하려면 해당 프로필로 전환하거나 원하는 대화를 먼저 가져오세요.

`chat handoff`는 선택한 대화에서 완료된 턴과 가져온 턴을 시간순으로 담은 JSON 파일을 현재 프로필의 `sessions/handoffs`에 생성합니다. 기본 12개, 최대 32개의 최근 턴을 담으며 각 발화는 앞의 2,048자까지 보관합니다. `truncated`와 생략된 턴 수로 범위를 확인할 수 있습니다. `--full`은 미완료·실패한 턴의 상태와 저장된 텍스트도 포함해 한 대화 전체를 내보냅니다. 50,000턴 또는 텍스트 64 MiB를 초과하면 중단합니다. 출력의 `snapshot`은 파일 경로, `prompt`는 그 파일을 읽을 수 있는 후속 에이전트에 소유자가 직접 전달할 문장입니다. 공급자 호출이나 전송은 소유자가 별도로 수행합니다. 스냅샷에는 선택한 대화의 원문 발췌가 들어가므로 파일 경로와 내용을 확인하고 전달하세요.

### 봇 대화와 작업 항목

이름을 지정해 봇의 대화를 열면 같은 봇과 이름으로 다시 열 때 같은 대화 ID를 반환합니다. 이름을 생략하면 `home` 대화를 엽니다. `chat send`·`history`·`cancel`을 쓰는 일반 대화이며 해당 봇의 공급자·작업공간·역할을 사용합니다.

```sh
ruca-session bot thread --bot BOT_UUID open review
ruca-session bot thread --bot BOT_UUID list
ruca-session bot item --bot BOT_UUID add --title '릴리스 문서 확인' --chat CHAT_UUID --done-means '변경 목록 확인'
ruca-session bot item --bot BOT_UUID list --status working
ruca-session bot item --bot BOT_UUID set 1 --status waiting --note 'CI 완료 대기' --expected-revision 1
ruca-session bot item --bot BOT_UUID comment 1 --text 'CI 통과'
ruca-session bot item --bot BOT_UUID done 1
ruca-session bot item --bot BOT_UUID show 1
```

항목은 봇 하나와 그 봇 소유의 대화 한 곳에 속합니다. `add`에서 `--chat`을 생략하면 홈 대화에 등록합니다. 기존 수동·예약·이벤트 작업의 대화 ID도 선택할 수 있습니다. `planned`, `working`(`in-progress`), `waiting`, `needs-you`, `done`, `canceled`를 지원합니다. 대기 전환에는 `--note`, 취소에는 `--reason`이 필요합니다. 종료된 항목도 댓글을 받으며 `set --status planned` 또는 `working`으로 다시 열 수 있습니다.

`list`의 기본 목록은 열린 항목을 번호 역순으로 반환합니다. `--all`로 종료 항목을 포함하고 `--before`로 다음 페이지를 읽습니다. `show`는 현재 상태와 변경 기록을 반환하며 `--after`로 다음 기록을 읽습니다. 재시도할 쓰기에는 같은 UUID를 `--request-id`로 전달하세요. 같은 인자로 다시 시도하면 처음의 영수증을 반환합니다. `--expected-revision`으로 동시 편집 충돌을 확인할 수 있습니다. 댓글과 항목 상태는 봇에게 자동 전달되지 않습니다.

### 봇의 로컬 기억

```sh
ruca-session bot memory --bot BOT_UUID edit --text '릴리스 노트는 한국어로 작성한다.'
ruca-session bot memory --bot BOT_UUID list
ruca-session bot memory --bot BOT_UUID edit --fact '릴리스 노트는 한국어로 작성한다.' --text '릴리스 노트는 영어로 작성한다.'
ruca-session bot memory --bot BOT_UUID forget --fact '릴리스 노트는 영어로 작성한다.'
ruca-session bot memory --bot BOT_UUID history
ruca-session bot memory --bot BOT_UUID undo CHANGE_SEQUENCE
```

소유자가 입력한 한 줄의 사실을 해당 봇의 새 공급자 대화에 넣습니다. 최근 변경한 순서로 최대 200개, 합계 16 KiB까지 넣습니다. 기록은 봇과 프로필별로 구분되며 로컬 데이터베이스에 저장합니다. 기존 공급자 대화를 재개할 때는 이전 문맥을 사용합니다. 기억은 한 줄당 최대 UTF-16 1,000단위이며 일반적인 토큰·비밀번호 대입·자격 증명 URL 형식은 거부합니다.

편집과 삭제는 기존 내용이 일치해야 하며 `--expected-revision`으로 조회한 시점의 버전도 확인할 수 있습니다. `history`는 최근 90일, 최대 1,000건을 유지합니다. `undo`는 같은 사실의 더 최근 변경이나 중복된 현재 사실을 덮어쓰지 않습니다. `list`는 마지막 행의 `version`, `history`는 `seq`를 `--before`로 넘겨 이전 페이지를 조회합니다. 이 명령은 호스트 소유자가 관리하는 로컬 기억을 다룹니다. 외부 공유·발행과 자동 기억 수집은 지원 범위 밖입니다.

### 그룹 대화와 토론 스레드

소유자가 한 그룹에 같은 프로필의 봇 1~32개를 등록합니다. 기본 방과 추가 스레드는 각각 구성원 전용 대화를 사용합니다. 같은 방에서 같은 봇에게 다시 보내면 기존 공급자 대화가 이어집니다. 탈퇴한 봇을 다시 등록하면 새 구성원 대화로 시작합니다.

```sh
ruca-session bot group create --name '릴리스 검토' --bot BOT_A --bot BOT_B
ruca-session bot group show GROUP_UUID
ruca-session bot group new-thread GROUP_UUID --title '문서 검토'
ruca-session bot group send GROUP_UUID --thread THREAD_UUID --revision 1 --request-id REQUEST_UUID --to BOT_A --text '릴리스 노트 초안을 검토해 줘.' --wait
ruca-session bot group send GROUP_UUID --thread THREAD_UUID --revision 1 --request-id NEW_REQUEST_UUID --to BOT_B --reply-to POST_NUMBER --text '앞의 답변에 빠진 부분을 확인해 줘.' --wait
ruca-session bot group read GROUP_UUID --thread THREAD_UUID
ruca-session bot group stop GROUP_UUID --thread THREAD_UUID --post POST_NUMBER --bot BOT_A
```

`--to`를 반복해 수신자를 선택하고, `--all`로 현재 구성원 전원을 선택합니다. `--note`는 소유자 글만 기록합니다. `--reply-to`는 같은 방의 지정한 글에서 소유자 본문 2,048자와 이미 완료된 각 구성원의 답변 512자까지 발췌해 새 메시지와 함께 전달합니다. 후속 실행은 소유자의 명시적인 전송으로 시작합니다. `read`는 방의 글과 실제 턴 상태 및 답변 앞 4,096자를 반환합니다. 전체 답변은 해당 대화의 `chat history`로 조회할 수 있습니다. `--limit`과 `--before`로 이전 페이지를 읽습니다.

`bot group update GROUP_UUID --revision N --bot BOT_A --bot BOT_C`로 구성원 전체를 교체합니다. `show`에서 읽은 최신 버전을 사용하세요. 삭제할 구성원이 실행 중이면 해당 글에서 먼저 중지합니다. 재시도는 같은 요청 UUID와 인자를 사용하며 이미 접수된 글은 다시 실행되지 않습니다. 호스트 중단으로 실행할 수 없게 된 예약은 해당 턴에 중단 상태로 표시됩니다. 이 그룹은 같은 호스트의 소유자가 CLI에서 운영하며, 다른 컴퓨터의 구성원, 봇 답변에 따른 자동 멘션 전달, 이미지 첨부는 제공하지 않습니다.

### 작업 항목의 링크와 스누즈

```sh
ruca-session bot item --bot BOT_UUID link 1 task TASK_CHAT_UUID
ruca-session bot item --bot BOT_UUID link 1 schedule SCHEDULE_UUID
ruca-session bot item --bot BOT_UUID link 1 file docs/release.md
ruca-session bot item --bot BOT_UUID link 1 url https://example.org/release
ruca-session bot item --bot BOT_UUID show 1
ruca-session bot item --bot BOT_UUID snooze 1 --until-ms FUTURE_UNIX_MILLISECONDS --expected-revision REVISION
ruca-session bot item --bot BOT_UUID snooze 1 --clear --expected-revision REVISION
```

항목당 최대 50개의 링크를 저장합니다. `show`에는 같은 봇의 작업·예약 상태가 함께 표시됩니다. 파일은 봇 작업공간 안의 기존 일반 파일을 가리키며 URL은 주소만 기록합니다. 스누즈한 항목은 상태를 유지하며 기한까지 기본 목록에서 숨겨집니다. 기한 전에도 `show`와 `list --all`로 확인할 수 있습니다. 스누즈는 봇 실행을 예약하지 않습니다.

### 소유자 결정 후 저장 작업 시작

```sh
ruca-session bot gate --bot BOT_UUID create --request-id REQUEST_UUID --question '어느 작업을 실행할까요?' --saved draft --saved verify --parent TASK_CHAT_UUID
ruca-session bot gate --bot BOT_UUID list --status pending
ruca-session bot gate --bot BOT_UUID show REQUEST_UUID
ruca-session bot gate --bot BOT_UUID resolve REQUEST_UUID --saved verify --wait
ruca-session bot gate --bot BOT_UUID resolve ANOTHER_REQUEST_UUID --reject
```

봇의 저장 작업 1~8개를 제시합니다. `show`에서 각 선택지의 전체 프롬프트를 확인합니다. `--parent`는 이 봇이 소유한 선행 작업의 대화 ID이며 생략할 수 있습니다. 승인 전에는 작업을 실행하지 않습니다. 승인한 작업 하나만 새 대화에서 시작되며 여러 번 확인해도 같은 작업 영수증을 받습니다. 생성 뒤 프롬프트가 바뀐 선택지는 승인할 수 없습니다. 질문 본문과 선행 작업의 대화 원문은 공급자 프롬프트에 포함하지 않습니다. `--expires-at-ms`로 승인 마감 시각을 지정합니다. 결과는 `show`와 `bot work`에서 확인합니다. 실행 중인 공급자의 도구 권한 요청은 해당 공급자의 승인 절차를 따릅니다.

### 작업공간별 런과 워커

런은 같은 로컬 작업공간에 등록된 봇의 저장 작업을 한 목적 아래 모읍니다. 생성하면 해당 경로의 현재 런으로 선택됩니다. 다른 경로의 선택은 별도로 보존됩니다.

```sh
ruca-session run --cwd . create --objective '릴리스 검증'
ruca-session run --cwd . current
ruca-session run --cwd . list
ruca-session run --cwd . use RUN_UUID
ruca-session run --cwd . task-add RUN_UUID --bot BOT_UUID --saved draft
ruca-session run --cwd . task-add RUN_UUID --bot BOT_UUID --saved verify --requires FIRST_TASK_UUID
ruca-session run --cwd . tasks RUN_UUID
ruca-session run --cwd . start RUN_UUID FIRST_TASK_UUID --wait
ruca-session run --cwd . workers RUN_UUID
ruca-session run --cwd . worker RUN_UUID FIRST_TASK_UUID
ruca-session run --cwd . worker-stop RUN_UUID TASK_UUID
ruca-session run --cwd . stop RUN_UUID
```

`--requires`는 같은 런에 이미 있는 선행 작업을 최대 32개 지정합니다. 선행 작업이 모두 완료된 후 해당 작업이 `ready`로 표시됩니다. `--parent`는 같은 런의 상위 작업을 기록합니다. 실행할 때에는 소유자가 런·작업 ID를 함께 지정합니다. 런 ID 위치에 `current`를 쓰면 명령을 시작한 시점의 작업공간 선택을 사용합니다. 같은 작업을 다시 시작하면 원래의 로컬 세션과 결과를 조회합니다. 등록한 저장 프롬프트가 바뀌었으면 새 작업으로 검토해야 합니다. 런·작업 생성 시 `--id UUID`를 지정하면 재시도해도 중복 생성되지 않습니다.

`worker`는 저장된 실제 턴의 프롬프트·답변·상태와 세션 ID를 반환합니다. `stop`은 새 작업 접수를 닫고 그 런에 속한 실행 중인 워커의 종료를 기다립니다. 도중에 호스트를 종료했다면 같은 `stop`을 다시 실행할 수 있습니다. 종료된 런의 기록은 목록과 워커 조회에 보존됩니다. `list`, `tasks`, `workers`에는 `--limit`과 `--before`로 마지막 행의 `sequence`를 전달해 이전 페이지를 조회할 수 있습니다. 호스트 간 워커 전송과 작업의 자동 연쇄 실행은 이 명령의 범위 밖입니다.

### 봇 설정 내보내기와 검토 후 가져오기

```sh
ruca-session bot config export BOT_UUID --prompt draft --output reviewer.json
ruca-session bot config preview reviewer.json --cwd . --name '문서 검토 봇'
ruca-session bot config apply reviewer.json --cwd . --name '문서 검토 봇' --plan PLAN_SHA256
```

기본 내보내기에는 공급자의 이름과 봇 역할이 들어갑니다. `--prompt 이름`을 반복해 선택한 저장 프롬프트를 포함하거나 `--include-prompts`로 모두 포함합니다. `--output`은 새 파일을 만들고 기존 파일이 있으면 거부합니다. 프로필 원본 경로, 로그인 정보, 대화 기록, 기억, 위임 권한, 예약과 이벤트 트리거는 내보내지 않습니다.

`preview`는 새 봇에 적용할 역할·프롬프트 전체, 대상 작업공간, 같은 이름의 기존 봇 유무, `plan` 값을 반환합니다. `--omit-prompts`는 역할과 공급자만 가져옵니다. `apply`에는 검토한 plan 값과 같은 옵션을 전달합니다. 계획은 파일의 정확한 바이트, 대상 경로, 적용할 설정에 묶여 있습니다. 다른 작업공간이나 다른 이름으로 가져오려면 다시 검토하세요. 같은 계획을 재시도하면 이미 생성한 봇 ID를 반환합니다. 같은 이름의 기존 봇은 보존되며 새 이름으로 다시 검토할 수 있습니다.

입력은 버전 1의 `ruca.bot.profile` JSON 한 파일이며 최대 1 MiB, 저장 프롬프트 64개를 지원합니다. 알 수 없는 필드와 일반적인 자격 증명 형식을 거부합니다. 가져오기는 새 로컬 봇 등록과 저장 프롬프트 복사만 수행합니다. 가져온 프롬프트를 실행하려면 소유자가 별도로 작업을 시작해야 합니다.

### Local PTY capacity

`ruca-session capacity` reports starting and running PTYs, lost worker IDs and the number of available slots when a limit is configured. `ruca-session capacity --limit 4` sets a persistent limit for new PTYs in this profile. Starts from the CLI, desktop and local bot tasks share admission. Lowering the limit preserves running workers. `--clear` restores unrestricted local admission.

### Conversation attachments

`ruca-session chat attachment upload CHAT ./notes.txt` imports a file into one local conversation and prints its attachment ID and SHA-256. `list CHAT` shows saved and pending files. `read CHAT ID --offset 0 --length 4096 --text` returns UTF-8 text and the next byte offset. The default read returns hex for arbitrary bytes. `ruca-session chat send CHAT --prompt "Review the changes" --attach-text ID --wait` includes the selected document's text in the provider prompt.

For resumable transfer use `attachment start CHAT --name notes.txt --size BYTES [--sha256 HASH]`, `append CHAT ID --offset BYTES FILE`, then `commit CHAT ID`. The same chunk at the same offset can be retried. `abort` releases a pending upload, and `remove` deletes one saved attachment. Each file is limited to 50 MiB, each upload chunk to 384 KiB, each read range to 256 KiB, and each profile to 128 MiB of reserved payload. Incomplete uploads expire after 24 hours when another upload starts.

#### Send selected images with a manual message

Upload a PNG or JPEG to its conversation. Copy the returned attachment UUID and pass it to the next message. The configured provider receives the image bytes for that turn. A later turn can explicitly select the same upload again.

```sh
ruca-session chat attachment upload "$CHAT" ./diagram.png
ruca-session chat send "$CHAT" --prompt "Describe the diagram" --attach-image "$IMAGE_ID" --wait
```

Repeat `--attach-image` in display order for up to four distinct images totaling 8 MiB. You can combine it with `--attach-text`. Ruca checks the committed bytes and SHA-256, decodes each image, limits each side to 8192 pixels and sets a 64 MiB decoder allocation budget. Pending uploads and attachments belonging to another conversation are rejected before a turn starts. An active turn keeps its selected uploads available. History records their UUIDs after completion.

Opening an existing chat database upgrades it to schema 2. Existing turns start with an empty image selection. Use a schema 2 compatible Ruca binary with the upgraded profile.

| Provider | Image input for initial and resumed turns |
| --- | --- |
| Codex CLI | Private files supplied to `codex exec --image` or `codex exec resume --image`. |
| Claude Code | Structured user message on stdin with ordered base64 image blocks and prompt text. [Claude streaming input](https://code.claude.com/docs/en/agent-sdk/streaming-vs-single-mode) |
| OpenCode | Private files supplied with repeated `opencode run --file` arguments. [OpenCode attachment support](https://opencode.ai/docs/attachments) |
| Gemini CLI | Ordered inline image blocks and prompt text via the CLI’s Agent Client Protocol. The CLI must advertise image support and session loading for resumed turns. |

Gemini image turns use `gemini --acp` with the conversation’s existing working directory. Ruca passes the selected bytes directly and cancels requests for interactive permissions. The CLI receives ordinary text, including literal `@file` strings in the prompt. When resuming, Ruca loads the saved native session ID. A CLI missing the required capabilities records a failed turn before Ruca sends its images. Text-only Gemini turns continue using the headless CLI. [Gemini CLI ACP mode](https://geminicli.com/docs/cli/acp-mode/)

Choose a vision-capable provider model. For file-based adapters, Ruca creates UUID-named files inside the private turn directory and removes them when the provider exits. If the worker is interrupted, the session supervisor or subsequent chat reconciliation also attempts cleanup.

### Queued chat prompts

Save text with `ruca-session chat queue add CHAT --prompt "…"`. The reply includes an ID and revision. Use `queue list CHAT`, `queue edit CHAT ID --revision N --prompt "…"` and `queue remove CHAT ID --revision N` while it is pending. `queue send CHAT ID --revision N` starts the reviewed revision when the chat is idle. If the chat is busy the message stays pending. Retrying a successful send returns the same turn number.

Set a model and goal with `ruca-session chat options CHAT --model MODEL --goal "Preserve compatibility"`. Codex and Claude receive the model at launch and on resume. The provider receives the goal with each prompt. Run `chat options CHAT` to inspect the saved values or use `--clear-model` and `--clear-goal` to reset them while the conversation is idle.

An explicit `chat references` request extracts canonical issue and review URLs from one completed or imported assistant answer (up to 1 MiB). Add `--attach` to save the URLs and originating conversation in its exact, registered active workspace. Repeating a request deduplicates by canonical URL and chat identity.

### 로컬 사용자 웹훅

소유자가 저장한 작업을 `webhook.call` 트리거로 등록한 뒤 서명 키 하나를 연결합니다. `keygen`은 소유자 전용 프로필에 256비트 키 파일을 만들고 파일 위치와 키 ID를 표시합니다. 서명 키 파일을 사용할 송신자에게 전달하는 과정은 소유자가 관리합니다.

```sh
ruca-session bot trigger "$BOT" --saved "$TASK" --on webhook.call
ruca-session webhook keygen
ruca-session webhook register --trigger "$TRIGGER" --key "$KEY_ID"
ruca-session webhook serve --hook "$HOOK_ID" --listen 127.0.0.1:8790
ruca-session webhook list --bot "$BOT"
ruca-session webhook card --hook "$HOOK_ID"
ruca-session webhook calls --hook "$HOOK_ID" --limit 20
ruca-session webhook pause --hook "$HOOK_ID"
ruca-session webhook resume --hook "$HOOK_ID"
ruca-session webhook keygen
ruca-session webhook rotate --hook "$HOOK_ID" --key "$NEW_KEY_ID" --expect-generation 1
```

송신자는 `POST /webhooks/HOOK_ID`로 최대 64KiB의 JSON 객체를 전송합니다. `Content-Type: application/json`과 Standard Webhooks의 `webhook-id`, `webhook-timestamp`, `webhook-signature` 헤더를 보냅니다. 메시지 ID에는 영숫자·하이픈·밑줄을 최대 128자 사용할 수 있습니다. 타임스탬프는 Unix 초 단위이며 5분 이내여야 합니다. `whsec_` 뒤의 Base64를 디코딩한 키로 `메시지ID.타임스탬프.원본본문`의 HMAC-SHA256을 계산해 `v1,BASE64` 서명을 구성합니다. 수신기는 루프백 주소에서 지정한 훅 하나만 받습니다. [Standard Webhooks 서명 규약](https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md)

같은 ID와 본문으로 다시 보내면 같은 호출 ID를 반환합니다. 타임스탬프는 갱신할 수 있습니다. 이미 쓴 ID의 본문이 달라지면 HTTP 409입니다. 한 시간에 훅당 200건, 프로필 전체 300건의 새 호출이 접수될 수 있습니다. 호출 기록과 기존 이벤트 큐가 한 트랜잭션으로 저장됩니다. 본문·서명 키·송신자 ID 원문은 호출 이력이나 봇 프롬프트에 저장되지 않습니다. 스케줄러가 처리하는 입력은 소유자가 저장한 기존 작업입니다.

일시정지는 연결된 트리거를 비활성화하고 아직 시작하지 않은 대기 작업을 취소합니다. 키 교체는 실행 중인 수신기에도 즉시 적용되며 기존에 접수된 작업은 계속됩니다. 이전 세대 키를 다시 등록할 수 없습니다. 같은 세대와 새 키로 교체를 재시도하면 기존 결과를 반환합니다. 프로필을 백업할 때 SQLite 데이터와 별도 `sessions/webhook-keys` 디렉터리를 함께 보관하세요.

현재 지원 범위는 로컬 소유자 명령, 표준 서명, 승인·중복 이력과 실제 로컬 실행 상태입니다. 페어링 조회와 일시정지는 호스트에서 훅 ID별로 허용합니다. 원본의 클라우드 URL·키 중첩 기간·다른 공급자 어댑터는 별도 영역입니다. 서명 오류와 승인되지 않은 입력은 호출 이력을 만들지 않습니다. [Orca 관리 계약](https://github.com/stablyai/orca/blob/5340578cddee7aae140a9008ab41160cca1fd015/src/shared/rpc-contract/webhooks-params.ts)

#### 호출 본문 보존과 최근 호출 검사

기본 등록은 서명을 확인한 본문의 해시와 호출 이력을 남깁니다. 향후 접수할 호출의 JSON을 검사하려면 개별 훅에서 보존을 켭니다.

```sh
ruca-session webhook retain --hook "$HOOK_ID" --seconds 600 --max-bytes 4096
ruca-session webhook call --hook "$HOOK_ID" --call "$CALL_ID"
ruca-session webhook check --hook "$HOOK_ID" --text-contains urgent
ruca-session webhook check --hook "$HOOK_ID" --filters '{"where":[{"path":"body.labels[0]","op":"=","values":["review"]}]}'
ruca-session webhook forget-bodies --hook "$HOOK_ID"
```

보존 기간은 호출별 1초~24시간이며 허용 크기는 1~4096바이트입니다. 훅별 최근 50개, 프로필 전체 최근 256개 본문을 암호화해 보존합니다. HTTP 헤더는 수집하지 않습니다. 제한을 초과하거나 인식 가능한 서명 키·자격 관련 필드가 들어간 호출은 본문 없이 접수합니다. 업무 데이터에 포함된 개인 정보의 열람 권한은 소유자가 판단합니다. 본문을 읽어도 실행 작업에는 기존 저장 프롬프트만 전달됩니다.

기간이 끝나면 읽기가 즉시 만료됩니다. 실행 중인 수신기는 1분마다 만료된 암호문을 정리합니다. 꺼진 호스트와 별도로 보관한 백업에는 암호문이 남을 수 있습니다. 복원할 때는 소유자 전용 `sessions/webhook-inspection/encryption.key`를 별도로 관리하세요. `forget-bodies` 또는 한도 변경은 기존 본문과 페어링 본문 권한을 폐기합니다. 같은 설정을 반복하면 현재 권한을 유지합니다. 보존을 켜기 전 접수된 호출과 중복 재전송은 본문을 다시 만들지 않습니다.

`check`는 최근 호출 최대 50개에서 일치·불일치·확인 불가 건수를 계산합니다. 원본 `where`(=, !=, in, contains, exists, !exists), `textContains`, `subjectFrom` 및 `subject`를 읽습니다. `pick`은 결과 일치 여부에 영향을 주지 않습니다. 텍스트 비교에는 로컬에서 파싱한 JSON 객체의 직렬화 순서를 사용합니다. 미보존·만료된 호출은 `unknown`에 포함합니다. `call`은 실제 요청의 서명·헤더를 제외한 JSON envelope를 인용 구분자로 감싸 반환합니다.


#### 승인한 웹훅 샘플 실행

`ruca-session webhook sample --hook "$HOOK_ID" --operation-id "$OP"`는 활성 훅의 저장 작업을 실제 대기열에 넣습니다. 같은 시도를 재전송하려면 같은 작업 ID를 사용하세요. 최초 승인 뒤 훅을 일시중단하거나 수신기를 재시작해도 재시도는 원래 호출 ID를 반환합니다. 새 작업 ID는 훅이 활성 상태일 때만 접수되고 시간당 훅·프로필 한도를 공유합니다. 실행 기록의 `sample: true`가 샘플을 구분합니다. 호출자가 제공할 수 있는 값은 훅과 작업 ID입니다. 샘플 내용은 고정된 `{"sample":true}`이며 소유자의 명시적 보존 설정이 있을 때만 열람할 수 있습니다.

로컬 수신기의 호출 내역은 수락한 호출과 함께 거부·시간당 예산 초과·중복 수신을 1분 단위로 표시합니다. 같은 훅·분·종류의 요청은 한 행에 합산하며 훅마다 최근 집계 행 100개를 보관합니다. 수락한 호출의 ID와 중복 횟수는 기존 형식을 유지합니다. 수신기가 처리하기 전에 HTTP 계층에서 거부된 요청, 알 수 없는 훅과 소유자가 재시도한 샘플은 집계에서 제외됩니다. 스키마 7로 업그레이드한 시점부터 집계하며 이전 중복 요청은 본래의 수신 분을 알 수 없어 소급하지 않습니다. 소유자는 `ruca-session webhook calls --hook HOOK_ID`, 읽기 권한을 가진 런타임은 `ruca-remote --environment NAME webhook calls --hook HOOK_ID`로 확인합니다.

`ruca-session webhook delete --hook HOOK_ID`는 해당 등록과 이벤트 트리거를 제거하고 아직 실행 전인 작업을 취소합니다. 호출 기록·분별 집계·보존 본문을 함께 지우며 봇·공유 프롬프트·기존 채팅은 보존합니다. 폐기한 키는 다른 훅에서 재사용할 수 없습니다. 같은 ID의 삭제를 재시도하면 제거된 상태를 확인합니다.
