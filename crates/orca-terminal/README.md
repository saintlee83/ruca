# 로컬 터미널과 에이전트

`ruca agent installed`는 절대 PATH 디렉터리에서 실제 실행 파일을 찾아 표시합니다. JSON 출력의 `accepts_prompt_argument`로 시작 프롬프트 지원 여부를 확인할 수 있습니다. Windows에서는 직접 인자를 전달할 수 있는 네이티브 실행 파일이 필요합니다.

```sh
ruca --json agent installed
ruca agent launch --agent codex --worktree .
ruca agent launch --agent gemini --worktree . --prompt 'Summarize this workspace'
```

원본 TUI 카탈로그 45개 항목 중 44개에 실행 명령을 대응했습니다. 별도 Orca 래퍼를 사용하는 Claude Agent Teams는 제외했습니다. DSH는 `dsh-tui` 또는 `dst`와 `dsh`가 함께 있어야 합니다. OMP는 원본의 새 세션 설정 파일(`autoResume: false`)의 절대 경로를 `ORCA_OMP_FRESH_CONFIG`로 지정해야 합니다. Command Code와 Muse의 작업공간 신뢰 선택은 각 프로그램이 표시합니다.

`kiro-cli chat --tui`처럼 시작 후 입력을 받는 프로그램에서는 TUI 안에 메시지를 입력합니다. 에이전트별 이벤트 감지, 자동 붙여넣기, 원격 설치 및 팀 래퍼는 이 카탈로그의 범위 밖입니다. [지속형 터미널 및 Codex·Claude 채팅 사용법](../orca-sessions/README.md)
