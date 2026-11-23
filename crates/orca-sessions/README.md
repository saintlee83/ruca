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

프로필의 `sessions/` 디렉터리에 세션별 SQLite 파일과 채팅 데이터베이스를 저장합니다. 네트워크 리스너 없이 현재 사용자 전용 디렉터리와 OS 파일 잠금으로 소유권을 확인합니다. `ORCA_RUST_HOME`으로 별도 프로필을 지정할 수 있습니다. Windows에서는 사용자 프로필 안의 경로를 사용합니다.

각 세션은 약 4 MiB의 최근 원본 출력과 마지막 화면을 보존합니다. 채팅은 턴마다 최대 128 KiB의 프롬프트와 1 MiB의 답변을 보존합니다. 운영체제 재시작이나 강제 종료 후에는 기록을 읽을 수 있고, 실행 중이던 로컬 프로세스는 종료됩니다. 공급자 CLI가 세션을 보존하고 있어야 기존 채팅을 이어갈 수 있습니다. 대화 기록에는 사용자 메시지와 에이전트 답변, 완료·실패 상태가 포함됩니다.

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

`bot list`는 등록된 봇을, `bot prompts BOT_UUID`는 저장된 작업을 조회합니다. 저장된 작업은 `run`으로 실행합니다. 원본의 달력 기반 RRULE과 이벤트 트리거, 공유 봇 패키지 및 Slack·Linear 등 연결 대상은 이 로컬 CLI에서 지원하지 않습니다.

**로컬 반복 일정**

```sh
orca-session bot schedule BOT_UUID --saved draft --every-seconds 3600 --start-now
orca-session scheduler
orca-session bot schedules --bot BOT_UUID
orca-session bot disable SCHEDULE_UUID
orca-session bot enable SCHEDULE_UUID
```

일정은 등록 당시의 프롬프트를 보존합니다. `--disabled`로 등록 후 활성화할 수 있습니다. `scheduler`는 현재 터미널에서 1초마다 만기가 지난 일정을 확인합니다. `--once`는 최대 8개 만기 항목을 확인하고 종료합니다. 스케줄러를 닫으면 다음 작업의 시작이 중단되며 이미 실행 중인 대화는 계속됩니다.

스케줄러를 다시 열 때 지나간 여러 주기는 가장 최근 주기 하나로 합칩니다. SQLite 트랜잭션이 시작 전에 주기와 대화 ID를 기록해 스케줄러가 두 개여도 같은 주기를 중복 실행하지 않습니다. 이전 작업이 진행 중이면 해당 주기를 건너뜁니다. 작업 시작이 확정되기 전에 종료된 스케줄러의 해당 주기는 자동 재시도하지 않습니다. `bot work`에서 주기·대화·상태를 확인할 수 있습니다.
