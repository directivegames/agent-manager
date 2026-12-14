# Agent Manager

Finds and shows the session transcripts of Claude Code, Codex, Cursor, Gemini CLI and Antigravity.

## What it shows

- Every session of these coding agents on this computer, in a tree: agent, with its own mark, then the folder the session worked in, then the session. Folders the Claude or Codex app made for a single chat are grouped under "Scratch folders", always first under their agent. Other folders show the one used last first.
  - Claude Code: from `~/.claude/projects`, every other profile's `~/.claude-<name>/projects`, and `CLAUDE_CONFIG_DIR`. With sessions from more than one profile, Claude Code has a level for each profile (`~/.claude`, `~/.claude-sb`) above its folders. A project's memory comes from its own profile, and searching for a profile's name finds its sessions.
  - Codex: from `~/.codex/sessions` and `~/.codex/archived_sessions`, or the same folders in `CODEX_HOME`. Older compressed sessions are read too.
  - Cursor: agent chats from the editor and the `cursor-agent` command line, in `~/.cursor/projects`. Cursor keeps no tool results or times in these files, so the transcript shows prompts, replies and tool calls, with the time each prompt was sent.
  - Gemini CLI: from `~/.gemini/tmp`, or `.gemini/tmp` in `GEMINI_CLI_HOME`.
  - Antigravity: command-line conversations from `~/.gemini/antigravity-cli`, in full. The Antigravity app keeps its conversations encrypted, so for those only the documents it wrote (task, plan, walkthrough) are shown.
- Child sessions under the session they came from: subagents, forks, sessions another session started or continued, the threads a Codex session spawned (approval reviews included), and the conversations an Antigravity conversation started.
- A search box that narrows the tree by title, folder, agent or Claude Code profile, and keeps each match's parents.
- The whole transcript of the session you pick: your prompts, the agent's replies and thinking, tool calls, and pictures (pasted images and screenshots tools took).
  - Tool results are folded to one line ("Result · 12 lines"); click it to open the result.
  - Oldest first or newest first: the two buttons at the top, with the one in use lit. The choice is kept.
  - The tokens the session used and, for Claude models, about what it would cost at API prices. Claude Code, Codex and Gemini CLI record tokens; Cursor and Antigravity do not.
  - Select text with the mouse and copy it with Ctrl+C (⌘C). Right-click a picture to copy it.
  - The open session reads itself again when its file changes, so a running session grows as you watch. Refresh reads it at once.
- Each Markdown file shown (instructions, skills, memory notes, `AGENTS.md`, `LOCAL.md`) has a Preview / Raw switch and its token count. In Raw you can edit the file and save it (Ctrl+S, ⌘S on a Mac). Saving a link writes the file it points to, and a file changed elsewhere since you opened it is not overwritten unless you say so.
- Skills installed with the `skills` tool (`npx skills add`) show where they came from, in an "installed from" column. When a Skills section with such skills opens, Agent Manager runs `npx skills check` in the background and marks each skill that has an update (↑) or was changed since it was installed (✎). Update updates one skill and Update all updates every one with an update, with `npx skills update`; you are asked first when that would replace changes made here. This needs Node.js and the network.
- Skills show their header and body tokens, in columns at the right of each skill. Header tokens are the skill's name and description, which every session loads; body tokens are the rest of SKILL.md, loaded when the skill is used. The Skills title shows the totals. Tokens are counted with o200k_base, the same as the Genesys skill-check; Claude's own counts are close but not the same.
- The shared agent setup, when you keep one `AGENTS.md` and one folder of skills for every agent in `~/.agents` (each agent's own file links to it). Its row sits at the top of the tree and shows how many links need fixing. Its panel shows:
  - each agent's instruction file joining `~/.agents/AGENTS.md`, and whether its link is in place, a real file, missing, broken or pointing elsewhere;
  - the shared skills, listed as an agent's are: numbered, with their tokens, where each came from, and Update buttons; then which agents read them, and Antigravity's skills folder link;
  - each Claude Code profile (`~/.claude` and every `~/.claude-<name>`), with its `CLAUDE.md` link and its skill links;
  - `LOCAL.md`, the notes that stay on this computer, and whether `~/.agents`' git repo has changes to commit, push or pull.
  - **Run setup** runs `~/.agents/setup.ps1` (`setup.sh` on a Mac), which puts every link back and backs up a file it replaces, and shows what it wrote.
- An agent's own setup when you pick the agent's row: its version, with an Update button when a newer one is out (it runs the agent's own update command; a copy that came with an app updates with the app). The program is found on the PATH, on Windows also in the PATH saved for your account (so a program installed while the app is open is found), and on a Mac also where your shell, the installers and the Claude and ChatGPT apps put it; its user instructions (Claude Code's `~/.claude/CLAUDE.md` and the files it imports, Codex's `~/.codex/AGENTS.md`, `~/.gemini/GEMINI.md`); its skills, numbered and grouped by the folder they come from, including `~/.agents/skills`, which Codex, Gemini CLI and Cursor share, and where a file or folder points when it is a link, Antigravity's `~/.gemini/config/skills`, the skills an agent comes with (Codex's system skills, Cursor's `~/.cursor/skills-cursor`, Antigravity's built-in skills), the skills of Claude Code's plugins, and the Claude app's own skills, which its sessions load; and its user-wide memory, when it keeps any (Codex's memories, Gemini CLI's saved memories, Antigravity's knowledge items).
- A project's own setup when you pick a folder: the memory notes the agent keeps for that project (Claude Code keeps its memory per project) and the project's skills (such as `.claude/skills` or `.agents/skills` in the folder, links to other folders included; for Antigravity, also `.agent`, `_agents` and `_agent`, in the folder and the folders above it up to the repository's root). They are read again each time you pick the folder. Copy path puts the folder's path on the clipboard, and Show in Explorer (Show in Finder on a Mac) opens it.
- Skills and memory start folded: click a section to open it, and a skill or memory note to see it as Markdown. Show in Explorer (Show in Finder on a Mac) opens each skills folder and the memory folder.
- Right-click a folder or a session to show it in Explorer (Finder on macOS), or a session to delete it.
- The brush button above the tree (**Clean up old sessions**) moves old sessions to the Recycle Bin (the Trash on macOS) in one go. Pick how long a session must have gone unchanged, in days, weeks or months, or click 1 week, 30 days, 3 months or 12 months. The dialog lists the sessions that old, oldest first, with their size; untick any you want to keep. While they move, the dialog shows how far it has got and what could not be moved, and **Stop** ends it early. Drag the corner at the bottom right to make the dialog larger. Child sessions (subagents, forks) go with the session they came from, and a session whose child changed lately is not old. Right-click an agent, profile or folder and choose **Clean up old sessions…** to clean up only there. The age you used is offered again next time.
- Right-click a session and choose **Copy resume prompt** to carry it on in a new session of any agent, such as one you can't open from where you are now (a Claude desktop session from your other account). The prompt says where the transcript is and asks the agent to read it, tell you where things stand, and wait for you.

## Keys

| Key | In the tree | In the transcript | In an agent or folder panel |
|---|---|---|---|
| ↑ ↓ | Move | Move from part to part, scrolling through a long one first | Move between sections, skills, notes and files |
| ← → | Fold, unfold, go to the parent or the first child | Fold or open a tool result | Fold or open; ← from inside goes back to the section |
| Backspace | Go to the parent | | |
| Enter, Space | Fold or unfold | Enter: fold or open a tool result. Space: next page | Fold or open |
| Home, End | First or last row | Top or bottom | First or last |
| Page Up, Page Down | Scroll the transcript | Scroll a page | Scroll a page |
| Tab | Go to the pane at the right | Go back to the tree (Esc too) | Go back to the tree (Esc too) |
| / or Ctrl+F (⌘F) | Search | Search | Search |
| Delete (⌘⌫) | Delete the session, or the picked ones | | |

Ctrl+click (⌘-click) picks several sessions, and Shift+click picks every session from the last click to this one, to delete them together.

Ctrl (⌘ on macOS) with + and − makes the whole window larger or smaller, and Ctrl+0 puts it back to 100%, as in the other Directive Games apps. The status bar shows the size when it is not 100%; click it to put it back.

In the search box, Enter or ↓ goes back to the tree and Esc clears the search.

Agent Manager only reads these files, except when you delete or clean up sessions, press Run setup, update a skill, or save a file you edited. Deleting a session, after you confirm, moves its files (with its subagents' files) to the Recycle Bin (the Trash on macOS), where you can restore them.

## Download

Get the latest version from the [releases page](https://github.com/directivegames/agent-manager/releases/latest):

- **Windows** (x64, Windows 10/11): `agent-manager-<version>-windows-x64-setup.exe`. Installs for you only (no administrator rights needed) or for all users.
- **macOS** (Apple silicon, macOS 11+): `agent-manager-<version>-macos-arm64.dmg`. Open it and drag `agent-manager.app` to Applications.

Agent Manager updates itself: when a new version is out, the status bar offers it.

## Building

See [docs/development.md](docs/development.md).
