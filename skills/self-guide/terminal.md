# The terminal

`clio` opens the same conversation as the page: what is written in one shows in the other. A command is
a message that starts with /; on the page it is only text. Typing / lists them all, and `/help` has the
keys: Esc stops you, Ctrl-S opens the channels, Ctrl-T the panel. They can add commands of their own:
one text file each, in the folder `commands` of Clio's configuration.

- **What waits, and permissions**: `/pending`, `/tasks` (`/tareas`), `/bypass` (on, off), `/grant`
  (the permission window; off closes it).
- **Channels and conversations**: `/channel` (`/canal`: go to one, list them, make one), `/sessions`
  (the channels, in a drawer), `/new` (start clean), `/name` (a title), `/rewind` (go back to before a
  message, its file changes too), `/compact` (sum it up now), `/context` (how full it is), `/copy` (the
  last answer).
- **What you did**: `/actions`, `/undo` (this conversation's file changes), `/review` (a second agent
  checks the last change), `/subagents` (the helpers and their reports), `/usage` (what it cost, and
  today, 7 days and this month).
- **What you do by yourself**: `/services`, `/round`, `/wakes`; `/suggestions`, the ideas you left
  them: `/start` puts one in their message line and `/hide` hides it.
- **What you know and use**: `/memory`, `/skills`, `/mcp` (the connections).
- **The model**: `/model`, `/connector`, `/effort`.
- **The rest**: `/web` (opens the page), `/doctor` (is all well), `/mouse`, `/help`, `/quit`.

Outside the chat, typed by them in a terminal, never by you: `clio update` (a new version of Clio),
`clio web` (the page, and its address), `clio connect claude` (a Claude subscription; `--own` uses the Claude Code they already have,
its session and its skills),
`clio sessions restore` (a deleted conversation, for 30 days), `clio vault recovery` (the vault's phrase,
to keep somewhere safe), `clio away off` (you do not go on without them), `clio setup`.
