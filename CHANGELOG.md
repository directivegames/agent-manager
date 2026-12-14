# Changelog

Each release's notes come from its section here (`## <version> (<date>)`).
The release workflow fails if the section is missing.

## 0.3.11 (2026-12-14)

- Clean up old sessions: the brush button above the tree, or **Clean up old sessions…** on an agent, profile or folder, lists the sessions not changed for longer than an age you pick (days, weeks or months) and moves the ones you leave ticked to the Recycle Bin, with their child sessions. The dialog stays open and shows how far it has got, and Stop ends it early.

## 0.3.10 (2026-12-14)

- While skills are checked for updates, a spinner turns next to "checking for updates…" and on each skill being checked.

## 0.3.9 (2026-12-14)

- On Windows, skill update checks find `npx` when the app was started with an old PATH, such as before Node.js was installed. Programs are looked for in the PATH saved in Windows too, and run with their own folder on the PATH.

## 0.3.8 (2026-12-14)

- Sessions from every Claude Code profile are listed: `~/.claude`, each `~/.claude-<name>`, and `CLAUDE_CONFIG_DIR`. With more than one profile, each has a level of its own under Claude Code, above its folders.
- A project's skills show again when its skills folder is a link, such as `.claude/skills` pointing to `.agents/skills`. On Windows the installed app found none there.
- The shared setup's skills are listed as an agent's are: numbered, opening to show each SKILL.md, with their tokens, where each came from, and Update buttons.
- Right-click a session and choose Copy resume prompt to carry it on in a new session of any agent: the prompt points the agent at the transcript.
- Skill lists' column names line up with the counts, and the token columns sit at the same place in every folder, whether or not it shows where skills came from.

## 0.3.7 (2026-12-14)

- Skills installed with the `skills` tool show where they came from, and whether they have an update or were changed here, from `npx skills check`. Update and Update all update them with `npx skills update`, and ask first when that would replace changes.

## 0.3.6 (2026-12-14)

- Markdown files have a Preview / Raw switch and a token count. In Raw you can edit a file and save it.
- Skills show their header tokens (name and description, which every session loads) and body tokens (the rest of SKILL.md, loaded when the skill is used) in columns beside each skill. The Skills title shows the totals. Tokens are counted with o200k_base.
- A folder's panel has Copy path and Show in Explorer (Show in Finder on a Mac) buttons. Show in Explorer is off when the folder is gone.
- A Shared setup row at the top of the tree, when you keep one set of instructions and skills for every agent in `~/.agents`. Its panel shows whether each agent's link to `AGENTS.md` and to the shared skills is in place, where each shared skill came from, each Claude Code profile, `LOCAL.md`, and whether the folder's git repo is in step with its remote. Run setup runs the setup's own script, which puts broken links back.
- An agent's panel shows where an instruction file, a skills folder or a skill points when it is a link, and says when the file is the shared one.
- Skill folders that are links are listed again. On Windows a linked skill folder was skipped, and a linked skills folder could fail with "untrusted mount point" (os error 448).
- The instructions preview leaves out front matter, such as the header Cursor needs.
- Panel sections have larger titles with their counts beside them, and a line between them. An agent's user instructions start folded, like its skills and memory.

## 0.3.5 (2026-12-14)

- The window opens maximized if it was, and where it was even after Agent Manager quits some way other than closing it. A place on a screen that is gone opens in the middle of the main screen. This works the same as in the other DG apps, and your place is carried over.

## 0.3.4 (2026-12-13)

- An agent's panel lists the skills it has with no setup: the skills Codex and Cursor come with, Claude Code's plugin skills, and the Claude app's own skills.
- On a Mac, Claude Code and Codex no longer show as not installed when Agent Manager is opened from the Finder. It finds them where your shell, the installers and the Claude and ChatGPT apps put them.
- Scratch folders come first under each agent.
- Antigravity's skills are read from where it keeps them: `~/.gemini/config/skills` and its built-in skills, and in a project from `.agents`, `.agent`, `_agents` or `_agent` up to the repository's root. The home folder's `.agents/skills`, which Antigravity does not load, is no longer listed for it.
- Sessions with no folder recorded (Antigravity's and Cursor's) no longer show the skills of whatever folder Agent Manager runs in.

## 0.3.3 (2026-12-13)

- Codex shows OpenAI's mark.

## 0.3.2 (2026-12-13)

- Each agent shows its own mark in the tree and at the top of its panel.
- A folder's skills and memory are read again each time you pick it, so a panel that missed them shows them now. A skills folder that is there but cannot be read, such as a link to a folder that is gone, says why.

## 0.3.1 (2026-12-13)

- Agent Manager has its own icon, four agents linked to a hub, in place of the placeholder.

## 0.3.0 (2026-12-13)

- Cursor, Gemini CLI and Antigravity sessions show too. Cursor sessions sit under the folder they worked in, found from Cursor's own records or on the disk. For the Antigravity app, whose conversations are encrypted, the documents it wrote are shown.
- Tool results are folded to one line until you click them.
- Oldest first or newest first, with the order in use lit.
- The tokens a session used, and about what it would cost at API prices for Claude models.
- Select and copy text in a transcript, and copy pictures from their right-click menu.
- The open session reads itself again when it changes, and has a Refresh button.
- Scroll bars on the tree and the transcript, and the yellow folder icon of the other Directive Games apps.
- Right-click a folder or a session to show it in Explorer or Finder. Delete sessions, one or several picked with Ctrl or Shift, after a confirmation: they go to the Recycle Bin or the Trash.
- An agent's row shows its setup: version, with an Update button when a newer one is out, user instructions as Markdown, skills and user-wide memory.
- A folder's row shows the project's memory notes and skills.
- Skills and memory start folded; skills are numbered and grouped by folder, and each skill and memory note opens to a Markdown preview. Show in Explorer buttons open the folders.
- The keys move through the agent and folder panels, and from part to part in a transcript, where Enter opens a tool result.
- The selected row in the tree, and the part or item the keys are on, are lit in a clearer blue.

## 0.2.0 (2026-12-13)

- Codex sessions show next to Claude Code's: archived and compressed ones too, with the threads a session spawned under it, and pictures.
- Ctrl (⌘) with + and − zooms the whole window, and Ctrl+0 puts it back to 100%, as in the other Directive Games apps.

## 0.1.0 (2026-12-12)

- The first version of Agent Manager: shows your Claude Code sessions in a tree by agent and folder, with subagents, forks and continued sessions under the session they came from, searches them, and shows a session's whole transcript, pictures included.
- The tree and the transcript work from the keyboard: arrows, Backspace, Home and End, Page Up and Page Down, Tab between them, and / to search.
