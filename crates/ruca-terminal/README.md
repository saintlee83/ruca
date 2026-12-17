# Local terminals and agents

`ruca agent installed` finds executables in absolute directories on PATH. The JSON field `accepts_prompt_argument` indicates support for an initial prompt. Windows requires a native executable that accepts arguments directly.

```sh
ruca --json agent installed
ruca agent launch --agent codex --worktree .
ruca agent launch --agent gemini --worktree . --prompt 'Summarize this workspace'
```

Ruca maps launch commands for 44 of the 45 entries in the upstream TUI catalog. Claude Agent Teams uses a separate Orca wrapper and is outside this catalog. DSH requires `dsh` and either `dsh-tui` or `dst`. For OMP, set `RUCA_OMP_FRESH_CONFIG` to the absolute path of the upstream fresh-session configuration (`autoResume: false`). Command Code and Muse display their own workspace trust prompts.

For programs that read input after startup, such as `kiro-cli chat --tui`, type messages directly in the TUI. Agent-specific event detection, automatic paste, remote installation, and team wrappers are outside this catalog. [Persistent terminals and Codex or Claude chat](../ruca-sessions/README.md)

## Terminal colors

A new shell or agent tab in Ruca’s built-in terminal advertises `TERM=xterm-256color`, `COLORTERM=truecolor` and `TERM_PROGRAM=Ruca`. The worker discards inherited `NO_COLOR`, `CODEX_CI` and zero-valued `FORCE_COLOR` or `CLICOLOR`. Other values of those two color controls stay in effect. You can still disable colors in a shell startup file or for one command.

Open a fresh terminal after updating. Reattaching to a running shell keeps its original environment.

## Check Powerlevel10k prompt icons

In a Ruca terminal running Zsh with Powerlevel10k, check which segments are on each side of the prompt and compare the icons directly.

```zsh
uname -s
print -r -- "Left $POWERLEVEL9K_LEFT_PROMPT_ELEMENTS"
print -r -- "Right $POWERLEVEL9K_RIGHT_PROMPT_ELEMENTS"
[[ -n $P9K_OS_ICON ]] && printf 'Prompt icon U+%04X\n' "'$P9K_OS_ICON"
printf 'Apple \uf179    Linux \uf17c    Clock \uf017\n'
```

A local macOS shell normally reports `Darwin`. The `os_icon` segment uses U+F179 for Apple and U+F17C for Linux in Powerlevel10k’s Nerd Font mode. A `time` segment on the right uses U+F017 for the clock. If these icons are missing or look alike, select an installed Nerd Font under **Settings → Terminal → Font family**.

An SSH session or container can report a different kernel. If the platform and icon code disagree, check the theme's OS icon overrides and run `whence -a uname` to see which command Zsh uses. The terminal's `TERM=xterm-256color` describes display capabilities.
