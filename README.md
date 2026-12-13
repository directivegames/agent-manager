# Agent Manager

Finds and shows the session transcripts of Claude Code and other coding agents.

## What it shows

- Every Claude Code session on this computer (from `~/.claude/projects`, or `CLAUDE_CONFIG_DIR`), in a tree: agent, then the folder the session worked in, then the session. Folders the Claude app made for a single session are grouped under "Scratch folders".
- Child sessions under the session they came from: subagents, forks, and sessions another session started or continued.
- A search box that narrows the tree by title, folder or agent, and keeps each match's parents.
- The whole transcript of the session you pick: your prompts, the agent's replies and thinking, tool calls and their results, and pictures (pasted images and screenshots tools took).

## Keys

| Key | In the tree | In the transcript |
|---|---|---|
| ↑ ↓ | Move | Scroll a little |
| ← → | Fold, unfold, go to the parent or the first child | |
| Backspace | Go to the parent | |
| Enter, Space | Fold or unfold | Space: next page |
| Home, End | First or last row | Top or bottom |
| Page Up, Page Down | Scroll the transcript | Scroll a page |
| Tab | Go to the transcript | Go back to the tree |
| / or Ctrl+F (⌘F) | Search | Search |

Ctrl (⌘ on macOS) with + and − makes the whole window larger or smaller, and Ctrl+0 puts it back to 100%, as in the other Directive Games apps. The status bar shows the size when it is not 100%; click it to put it back.

In the search box, Enter or ↓ goes back to the tree and Esc clears the search.

Agent Manager only reads these files; it never changes them. Other coding agents (Codex, Gemini CLI and more) are next.

## Download

Get the latest version from the [releases page](https://github.com/directivegames/agent-manager/releases/latest):

- **Windows** (x64, Windows 10/11): `agent-manager-<version>-windows-x64-setup.exe`. Installs for you only (no administrator rights needed) or for all users.
- **macOS** (Apple silicon, macOS 11+): `agent-manager-<version>-macos-arm64.dmg`. Open it and drag `agent-manager.app` to Applications.

Agent Manager updates itself: when a new version is out, the status bar offers it.

## Building

See [docs/development.md](docs/development.md).
