# Agents

colony works with any terminal coding agent. An **agent profile** says how colony starts the tool, how it recognises a pane that runs it, and how it types into it. Everything colony does for an agent — the `[COLONY MSG]` envelope, discovery in `colony list` and `/list`, targeting by discovered name, `/use` buttons, swipe-replies, scheduled messages, the 🤖 NAME header of `colony telegram reply` — works the same for every profile.

`colony agents` lists the profiles in use:

```
NAME      TOOL         COMMAND           INSTALLED  VERIFIED  SOURCE
claude    Claude Code  claude -n {name}  yes        yes       built-in
opencode  OpenCode     opencode          yes        yes       built-in
codex     Codex CLI    codex             no         no        built-in
```

- **INSTALLED**: the profile's program is an executable on `PATH`.
- **VERIFIED**: the flags and screen markers were checked against the installed tool. `codex` is not verified (see below).
- **SOURCE**: `built-in`, `built-in+agents.json` (overridden fields) or `agents.json` (a custom profile).

## Built-in profiles

| | claude | opencode | codex (unverified) |
|---|---|---|---|
| start | `claude -n {name}` | `opencode` | `codex` |
| `--model M` | `--model M` | `--model M` (`provider/model`) | `--model M` |
| `--bypass` | `--dangerously-skip-permissions` | `--auto` | `--dangerously-bypass-approvals-and-sandbox` |
| herdr kind | `claude` | `opencode` | `codex` |
| process | `claude` | `opencode` | `codex` (also under `node`) |
| ready screen | footer markers, banner, prompt box | `ctrl+p commands`, `tab agents` | `context left`, `openai codex` |
| trust / bypass dialog | folder trust, bypass warning | none | "do you trust the contents of this directory", "allow codex to work in this folder" |
| tmux submit | `send-keys` | `paste-buffer` | `paste-buffer` |
| session name | `~/.claude/sessions/<pid>.json`, then title | title after `OC \| ` (bare `OpenCode` ignored) | title |
| skill dirs | `~/.claude/skills` | `~/.config/opencode/skills`, `~/.claude/skills`, `~/.agents/skills` | `~/.agents/skills` |
| rules file | `~/.claude/CLAUDE.md` | `~/.config/opencode/AGENTS.md` | `~/.codex/AGENTS.md` |

Sources: `claude --help` (Claude Code 2.1.312), `opencode --help` (OpenCode 1.19.0; its TUI has no session-title flag, `--title` exists only for `opencode run`), `herdr agent start --help` (herdr 0.9.5; kinds include `claude`, `opencode`, `codex`, `pi`, `kilo` and more), and a live OpenCode pane (title `OpenCode` or `OC | <session title>`, footer `ctrl+p commands`).

**Codex is unverified.** It was not installed when the profile was written. The flags (`--model`/`-m`, `--dangerously-bypass-approvals-and-sandbox`, alias `--yolo`), `~/.agents/skills` and `~/.codex/AGENTS.md` come from the OpenAI Codex documentation. The screen markers and the trust-dialog wording are best guesses; check them on a real Codex screen and fix them in `agents.json` if they are wrong.

## Spawning

`colony spawn <agent> <name> [--cwd DIR] [--bypass] [--model M]`:

1. Opens the pane (same layout as before, see [layout](layout.md)).
2. Starts the agent:
   - **herdr, profile with a herdr kind**: `herdr agent start <name> --kind <kind> --pane <id> -- <args>`. herdr runs the kind's own executable, so only the arguments after the program are passed. herdr waits until the agent is ready; `agent_not_ready` (a startup dialog is open) becomes an error that tells you to answer it and run `colony register <name> <pane>`.
   - **herdr, no herdr kind**: the command line runs in the pane (`herdr pane run`), then the screen is read for up to 10 s.
   - **tmux**: the command runs in the pane under `zsh -c '...; exec zsh'`, colony waits until the pane leaves the shell, then reads the screen for up to 5 s.
   - On the screen, a trust or bypass dialog of that profile stops `spawn` with an error. colony never answers a dialog. No ready screen in time is also an error, and nothing is typed.
3. Sends the intro ("You are colony agent '<name>' (pane <id>), running in <tool>. ...", see [messaging](messaging.md)).
4. Registers the name with kind = the profile name.

`--model` without an agent profile is an error. Any other command (`colony spawn htop top`) just runs and gets kind `other`.

## Recognising agent panes

Used by `register`, `colony list` discovery, `send` to a raw pane id, and the spawn intro's reply target. First match wins:

1. herdr's agent kind (`herdr agent list`). A kind that no profile lists is still an agent, under herdr's name (herdr knows more tools than colony has profiles for).
2. The foreground program (tmux `pane_current_command`) against `process_names`.
3. A shell foreground: the screen against each profile's ready and dialog markers.
4. Otherwise (tmux): the processes in the pane (`/proc` tree of `#{pane_pid}`: program and script basenames, so `node …/codex.js` counts as `codex`).

On herdr, a pane without a herdr agent is only checked further (process names via `herdr pane process-info`) when some profile has no herdr kind, so the default setup adds no herdr calls.

## Typing into an agent

- **herdr**: `herdr agent prompt` for an agent herdr knows (any profile with a herdr kind, or a kind herdr reported); otherwise `herdr pane run`.
- **tmux**: `submit` = `paste-buffer` uses `set-buffer` + `paste-buffer -p` (bracketed paste, so a multi-line envelope is not submitted line by line), then Enter. `agent-prompt` and `send-keys` use `send-keys -l`, then Enter.

## `~/.colony/agents.json`

Optional. A JSON object from profile name to fields. A name that matches a built-in profile overrides only the fields given; a new name defines a new profile (missing fields take the defaults below). Keep the file mode 600: it defines commands colony runs, and a file writable by group or others is refused. A broken file is reported on every command and the built-ins are used; `colony agents` fails with the error.

Profile names use `a-z 0-9 - _` and cannot be `shell` or `other` (those are the other kinds in `names.json`).

| Field | Default | Meaning |
|---|---|---|
| `tool` | the name | human name, used in the intro and errors |
| `command` | (required) | program and fixed args, split on whitespace |
| `name_args` | `""` | args that name the session, e.g. `-n {name}` |
| `model_args` | `""` | args for `--model`, e.g. `--model {model}` |
| `bypass_args` | `""` | args for `--bypass` |
| `herdr_kinds` | `[]` | herdr agent kinds; empty = herdr cannot start or prompt it |
| `process_names` | `[]` | program names that identify a pane |
| `ready_markers` | `[]` | lowercase screen text: the agent is ready |
| `ready_prompt_box` | `false` | also ready on a `❯` line next to a `─` rule |
| `trust_markers` | `[]` | folder-trust dialog; `a && b` = both must appear |
| `bypass_markers` | `[]` | bypass-warning dialog; same `&&` rule |
| `submit` | `agent-prompt` | `agent-prompt`, `paste-buffer` or `send-keys` (tmux) |
| `session_names` | `none` | `claude-sessions`, `title` or `none` (pane id) |
| `title_prefixes` | `[]` | removed from the title before the name rule |
| `title_ignore` | `[]` | titles that are never a name |
| `skill_dirs` | `[]` | skill dirs the tool reads; the first is where `setup-agents` installs |
| `rules_file` | `null` | global rules file for `setup-agents --rules` |
| `verified` | `false` | shown by `colony agents` |

`{name}` and `{model}` are replaced after splitting, so a value with spaces stays one argument; on tmux substituted words are shell-quoted, other words are passed to the shell as written.

The title rule: after the prefixes and a leading spinner glyph are removed, the title must be one word (no spaces, at most 64 characters). A task summary like "Fix the login bug" is not a name.

### Adding a tool

**pi** (verified with `pi --help`: `--name/-n`, `--model`; herdr kind `pi`):

```json
{
  "pi": {
    "tool": "pi",
    "command": "pi",
    "name_args": "-n {name}",
    "model_args": "--model {model}",
    "herdr_kinds": ["pi"],
    "process_names": ["pi"],
    "ready_markers": [],
    "submit": "paste-buffer",
    "session_names": "title",
    "skill_dirs": ["~/.agents/skills"],
    "verified": false
  }
}
```

With `ready_markers` empty, pi is started through herdr (which knows when it is ready); on tmux `spawn` would wait 5 s and stop, so fill them in as in step 1 below.

**Kilo Code CLI** (herdr kind `kilo`) and **Command Code** follow the same pattern: set `command` to the program, `herdr_kinds` if herdr lists the tool under `herdr agent start --help`, and `process_names` to what `ps` shows for it. Then:

1. Start the tool by hand in a tmux pane and look at its screen. Add one or two lowercase strings that appear only when it waits for input to `ready_markers`, and the wording of any trust or permission dialog to `trust_markers` / `bypass_markers`.
2. Check its `--help` for model, bypass and session-name flags and fill `model_args`, `bypass_args`, `name_args`.
3. If a multi-line paste submits early, use `"submit": "paste-buffer"`.
4. Run `colony agents` (it should show `INSTALLED yes`), `colony spawn <tool> test`, `colony list`, then `colony setup-agents --agent <tool>` so the tool learns the colony commands.
5. Set `"verified": true` once spawn, send and read work.

A tool without a herdr kind works on herdr too (started with `pane run`, typed with `pane run`), but herdr cannot report its status, so `colony wait` and the busy/blocked notices need a herdr kind.

## Teaching agents colony: `colony setup-agents`

`colony setup-agents [--agent X] [--rules]` installs the colony skill (embedded in the binary, the same text as `skills/colony/SKILL.md`):

1. Writes `~/.agents/skills/colony/SKILL.md` (read by OpenCode, Codex and other tools), unless an identical copy is there.
2. For each profile (or only `--agent X`): if one of its `skill_dirs` already has an identical copy, it is skipped ("already sees the skill"); otherwise the skill is written to its first skill dir. An existing different copy is replaced ("updated").
3. With `--rules`: appends a short "colony" section (marked `<!-- colony -->`, added once) to each profile's rules file **only if that file already exists**. It never creates a rules file: creating `~/.config/opencode/AGENTS.md` would stop OpenCode from reading `~/.claude/CLAUDE.md`, its fallback when that file is absent. The output says which files were skipped and why.

It prints one line per action.
