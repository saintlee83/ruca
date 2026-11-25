# Local terminals and agents

`ruca agent installed` finds executables in absolute directories on PATH. The JSON field `accepts_prompt_argument` indicates support for an initial prompt. Windows requires a native executable that accepts arguments directly.

```sh
ruca --json agent installed
ruca agent launch --agent codex --worktree .
ruca agent launch --agent gemini --worktree . --prompt 'Summarize this workspace'
```

Ruca maps launch commands for 44 of the 45 entries in the upstream TUI catalog. Claude Agent Teams uses a separate Orca wrapper and is outside this catalog. DSH requires `dsh` and either `dsh-tui` or `dst`. For OMP, set `RUCA_OMP_FRESH_CONFIG` to the absolute path of the upstream fresh-session configuration (`autoResume: false`). Command Code and Muse display their own workspace trust prompts.

For programs that read input after startup, such as `kiro-cli chat --tui`, type messages directly in the TUI. Agent-specific event detection, automatic paste, remote installation, and team wrappers are outside this catalog. [Persistent terminals and Codex or Claude chat](../ruca-sessions/README.md)
