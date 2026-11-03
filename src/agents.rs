//! Agent profiles: how colony starts, recognises and talks to a terminal coding agent
//! (Claude Code, OpenCode, Codex, or one added in `~/.colony/agents.json`).
//!
//! Built-in profiles are compiled in. `~/.colony/agents.json` (optional) maps a profile
//! name to an object whose fields override a built-in profile of that name field by field,
//! or define a new profile (missing fields take the serde defaults). See docs/agents.md.

use crate::backend::{Backend, BackendKind, PaneInfo};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

pub const AGENTS_FILE: &str = "agents.json";

/// How text is typed into the agent's prompt.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Submit {
    /// herdr `agent prompt`; on tmux literal `send-keys` then Enter.
    #[default]
    AgentPrompt,
    /// tmux `set-buffer` + `paste-buffer -p` (bracketed paste) then Enter; herdr `agent prompt`.
    PasteBuffer,
    /// Literal keys then Enter (tmux `send-keys -l`; herdr `agent prompt`).
    SendKeys,
}

/// Where the display name of an unregistered session comes from.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SessionNames {
    /// `~/.claude/sessions/<pid>.json` (`$CLAUDE_CONFIG_DIR` honoured), then the title rule.
    ClaudeSessions,
    /// The terminal title, when it looks like a name (after `title_prefixes` are removed).
    Title,
    /// None: the pane id.
    #[default]
    None,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct Profile {
    /// Profile name (the key in agents.json); also the `kind` stored in names.json.
    #[serde(skip)]
    pub name: String,
    /// Human name of the tool, used in the spawn intro and messages ("Claude Code").
    pub tool: String,
    /// Program and fixed arguments, split on whitespace. `{name}` and `{model}` are
    /// replaced (and shell-quoted on tmux).
    pub command: String,
    /// Arguments that give the session its name, e.g. `-n {name}`; empty if unsupported.
    pub name_args: String,
    /// Arguments for `--model`, e.g. `--model {model}`; empty if unsupported.
    pub model_args: String,
    /// Arguments for `--bypass` (skip permission prompts); empty if unsupported.
    pub bypass_args: String,
    /// herdr agent kinds (`herdr agent start --kind`, `agent` in `herdr agent list`).
    pub herdr_kinds: Vec<String>,
    /// Process names (tmux `pane_current_command`, or a process in the pane's tree).
    pub process_names: Vec<String>,
    /// Lowercase screen text that shows the agent is ready for input (any one).
    pub ready_markers: Vec<String>,
    /// Also ready when the screen has a `❯` prompt line next to a horizontal rule.
    pub ready_prompt_box: bool,
    /// Folder-trust dialog markers. A marker may join parts with `&&`: all must appear.
    pub trust_markers: Vec<String>,
    /// Bypass-permissions warning dialog markers (same `&&` rule).
    pub bypass_markers: Vec<String>,
    pub submit: Submit,
    pub session_names: SessionNames,
    /// Title prefixes removed before the title rule, e.g. `OC | `.
    pub title_prefixes: Vec<String>,
    /// Titles that are never a session name, e.g. `OpenCode`.
    pub title_ignore: Vec<String>,
    /// Skill directories the tool reads (`~` = home). The first one is where
    /// `setup-agents` installs the colony skill.
    pub skill_dirs: Vec<String>,
    /// Global rules file (`~` = home) that `setup-agents --rules` may append to.
    pub rules_file: Option<String>,
    /// True when the flags and markers were checked against the installed tool.
    pub verified: bool,
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn builtin_list() -> Vec<Profile> {
    vec![
        Profile {
            name: "claude".into(),
            tool: "Claude Code".into(),
            command: "claude".into(),
            name_args: "-n {name}".into(),
            model_args: "--model {model}".into(),
            bypass_args: "--dangerously-skip-permissions".into(),
            herdr_kinds: s(&["claude"]),
            process_names: s(&["claude"]),
            ready_markers: s(&[
                "? for shortcuts",
                "bypass permissions on",
                "accept edits on",
                "plan mode on",
                "shift+tab to cycle",
                "\u{23f5}\u{23f5}",
                "claude code v",
            ]),
            ready_prompt_box: true,
            trust_markers: s(&["do you trust the files in this folder", "trust this folder"]),
            bypass_markers: s(&[
                "bypass permissions mode && yes, i accept",
                "bypass permissions mode && no, exit",
            ]),
            submit: Submit::AgentPrompt,
            session_names: SessionNames::ClaudeSessions,
            title_prefixes: vec![],
            title_ignore: vec![],
            skill_dirs: s(&["~/.claude/skills"]),
            rules_file: Some("~/.claude/CLAUDE.md".into()),
            verified: true,
        },
        Profile {
            name: "opencode".into(),
            tool: "OpenCode".into(),
            command: "opencode".into(),
            name_args: String::new(),
            model_args: "--model {model}".into(),
            bypass_args: "--auto".into(),
            herdr_kinds: s(&["opencode"]),
            process_names: s(&["opencode"]),
            ready_markers: s(&["ctrl+p commands", "tab agents"]),
            ready_prompt_box: false,
            trust_markers: vec![],
            bypass_markers: vec![],
            submit: Submit::PasteBuffer,
            session_names: SessionNames::Title,
            title_prefixes: s(&["OC | "]),
            title_ignore: s(&["OpenCode"]),
            skill_dirs: s(&["~/.config/opencode/skills", "~/.claude/skills", "~/.agents/skills"]),
            rules_file: Some("~/.config/opencode/AGENTS.md".into()),
            verified: true,
        },
        Profile {
            name: "codex".into(),
            tool: "Codex CLI".into(),
            command: "codex".into(),
            name_args: String::new(),
            model_args: "--model {model}".into(),
            bypass_args: "--dangerously-bypass-approvals-and-sandbox".into(),
            herdr_kinds: s(&["codex"]),
            process_names: s(&["codex"]),
            ready_markers: s(&["context left", "openai codex"]),
            ready_prompt_box: false,
            trust_markers: s(&[
                "do you trust the contents of this directory",
                "allow codex to work in this folder",
            ]),
            bypass_markers: vec![],
            submit: Submit::PasteBuffer,
            session_names: SessionNames::Title,
            title_prefixes: vec![],
            title_ignore: vec![],
            skill_dirs: s(&["~/.agents/skills"]),
            rules_file: Some("~/.codex/AGENTS.md".into()),
            verified: false,
        },
    ]
}

/// Where a profile came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    BuiltIn,
    /// A built-in profile with fields overridden in agents.json.
    Overridden,
    Custom,
}

#[derive(Clone, Debug)]
pub struct Profiles {
    /// Built-ins first (claude, opencode, codex), then custom profiles by name.
    pub list: Vec<(Profile, Source)>,
}

static BUILTIN: LazyLock<Profiles> = LazyLock::new(|| Profiles {
    list: builtin_list().into_iter().map(|p| (p, Source::BuiltIn)).collect(),
});
static INSTALLED: OnceLock<Profiles> = OnceLock::new();

/// The profiles in use: the ones `install` set (main does this at start), else the built-ins.
pub fn registry() -> &'static Profiles {
    INSTALLED.get().unwrap_or(&BUILTIN)
}

/// Sets the profiles for this process (once; later calls are ignored).
pub fn install(p: Profiles) {
    let _ = INSTALLED.set(p);
}

/// A built-in profile by name (panics on an unknown name: callers use constants).
pub fn builtin(name: &str) -> &'static Profile {
    BUILTIN.get(name).expect("built-in profile")
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 32
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && n != "shell"
        && n != "other"
}

/// Merges `over` into `base` field by field (objects recursively, anything else replaced).
fn merge(base: &mut Value, over: Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                merge(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, o) => *b = o,
    }
}

impl Profiles {
    pub fn builtin() -> Self {
        BUILTIN.clone()
    }

    /// Built-ins plus `<state_dir>/agents.json` when it exists.
    pub fn load(state_dir: &Path) -> Result<Self> {
        let path = state_dir.join(AGENTS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::builtin()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        if let Ok(m) = std::fs::metadata(&path)
            && m.permissions().mode() & 0o022 != 0
        {
            bail!(
                "{} is writable by group or others; it defines commands colony runs. Run: chmod 600 {}",
                path.display(),
                path.display()
            );
        }
        Self::from_json(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Built-ins with the agents.json text applied.
    pub fn from_json(text: &str) -> Result<Self> {
        let custom: serde_json::Map<String, Value> = serde_json::from_str(text)?;
        let mut out = Self::builtin();
        let mut added: Vec<(Profile, Source)> = Vec::new();
        for (name, over) in custom {
            if !valid_name(&name) {
                bail!("profile name '{name}': use a-z, 0-9, '-' or '_' (not 'shell' or 'other')");
            }
            if !over.is_object() {
                bail!("profile '{name}' must be a JSON object");
            }
            let pos = out.list.iter().position(|(p, _)| p.name == name);
            let mut base = match pos {
                Some(i) => serde_json::to_value(&out.list[i].0)?,
                None => serde_json::to_value(Profile::default())?,
            };
            merge(&mut base, over);
            let mut p: Profile =
                serde_json::from_value(base).with_context(|| format!("profile '{name}'"))?;
            p.name = name.clone();
            if p.command.split_whitespace().next().is_none() {
                bail!("profile '{name}' needs a command");
            }
            if p.tool.is_empty() {
                p.tool = name.clone();
            }
            match pos {
                Some(i) => out.list[i] = (p, Source::Overridden),
                None => added.push((p, Source::Custom)),
            }
        }
        added.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        out.list.extend(added);
        Ok(out)
    }

    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.list.iter().map(|(p, _)| p).find(|p| p.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Profile> {
        self.list.iter().map(|(p, _)| p)
    }

    /// The profile started by a program word (`opencode`, `/usr/bin/claude`): its name,
    /// the program of its start command, or one of its detect (process) names.
    pub fn by_program(&self, word: &str) -> Option<&Profile> {
        let base = word.rsplit('/').next().unwrap_or(word);
        if base.is_empty() {
            return None;
        }
        self.iter().find(|p| {
            p.name == base || p.program() == base || p.process_names.iter().any(|n| n == base)
        })
    }

    pub fn by_herdr_kind(&self, kind: &str) -> Option<&Profile> {
        self.iter().find(|p| p.herdr_kinds.iter().any(|k| k == kind))
    }

    pub fn by_process(&self, process: &str) -> Option<&Profile> {
        let base = process.rsplit('/').next().unwrap_or(process).trim().trim_start_matches('-');
        self.iter().find(|p| p.process_names.iter().any(|n| n == base))
    }

    /// The first profile whose ready (or dialog) markers are on `screen`.
    pub fn by_screen(&self, screen: &str) -> Option<&Profile> {
        let low = screen.to_lowercase();
        self.iter().find(|p| p.ready(&low) || p.dialog(&low).is_some())
    }

    /// True when some profile cannot be recognised by herdr's own agent detection.
    pub fn any_without_herdr_kind(&self) -> bool {
        self.iter().any(|p| p.herdr_kinds.is_empty())
    }

    /// Agent name of a herdr-reported agent kind: its profile, else the kind itself
    /// (herdr knows more agents than colony has profiles for).
    pub fn agent_of_herdr_kind(&self, kind: &str) -> String {
        self.by_herdr_kind(kind).map_or_else(|| kind.to_string(), |p| p.name.clone())
    }
}

fn marker_hit(low: &str, marker: &str) -> bool {
    marker.split("&&").map(str::trim).filter(|m| !m.is_empty()).all(|m| low.contains(m))
}

/// Options of one `spawn`.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct StartOpts {
    pub bypass: bool,
    pub model: Option<String>,
    /// Extra words from the spawn command (`opencode -m x` -> `-m`, `x`), after the profile's own args.
    pub extra: Vec<String>,
}

/// One argv word; `subst` words contain a substituted value and are shell-quoted on tmux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    pub subst: bool,
}

impl Profile {
    /// The program name (first word of `command`).
    pub fn program(&self) -> &str {
        self.command.split_whitespace().next().unwrap_or("")
    }

    /// Full argv: command, name args, model args (if a model is given), bypass args.
    pub fn argv(&self, name: &str, o: &StartOpts) -> Vec<Word> {
        let mut out = Vec::new();
        let mut add = |tpl: &str| {
            for w in tpl.split_whitespace() {
                let subst = w.contains("{name}") || w.contains("{model}");
                let text = w
                    .replace("{name}", name)
                    .replace("{model}", o.model.as_deref().unwrap_or(""));
                out.push(Word { text, subst });
            }
        };
        let has = |flags: &[&str]| {
            o.extra.iter().any(|e| {
                flags.iter().any(|f| e == f || e.strip_prefix(f).is_some_and(|r| r.starts_with('=')))
            })
        };
        let first = |tpl: &str| tpl.split_whitespace().next().map(str::to_string);
        add(&self.command);
        if first(&self.name_args).is_none_or(|f| !has(&[f.as_str()])) {
            add(&self.name_args);
        }
        if o.model.is_some() {
            let f = first(&self.model_args).unwrap_or_default();
            let short = if f == "--model" { "-m" } else { "" };
            if !has(&[f.as_str(), short]) {
                add(&self.model_args);
            }
        }
        if o.bypass && first(&self.bypass_args).is_none_or(|f| !has(&[f.as_str()])) {
            add(&self.bypass_args);
        }
        // The user's own words come last and are shell-quoted on tmux.
        out.extend(o.extra.iter().map(|w| Word { text: w.clone(), subst: true }));
        out
    }

    /// Ready screen (lowercased text). Never true on a startup dialog.
    pub fn ready(&self, low: &str) -> bool {
        if self.dialog(low).is_some() {
            return false;
        }
        let marker = self.ready_markers.iter().any(|m| marker_hit(low, m));
        let prompt_box = self.ready_prompt_box
            && low.lines().any(|l| l.trim_start().starts_with('\u{276f}'))
            && low.lines().any(|l| l.matches('\u{2500}').count() >= 5);
        marker || prompt_box
    }

    /// A startup dialog on the (lowercased) screen: which one.
    pub fn dialog(&self, low: &str) -> Option<&'static str> {
        if self.bypass_markers.iter().any(|m| marker_hit(low, m)) {
            return Some("bypass-permissions prompt");
        }
        if self.trust_markers.iter().any(|m| marker_hit(low, m)) {
            return Some("folder-trust prompt");
        }
        None
    }

    /// The tool's short label in messages: "Claude" for Claude Code, else `tool`.
    pub fn label(&self) -> &str {
        if self.name == "claude" { "Claude" } else { &self.tool }
    }

    /// herdr can start, prompt, read and wait on this agent.
    pub fn herdr_native(&self) -> bool {
        !self.herdr_kinds.is_empty()
    }

    /// A title that names the session, by this profile's title rule.
    pub fn title_name(&self, title: &str) -> Option<String> {
        if self.session_names == SessionNames::None {
            return None;
        }
        let mut t = title.trim();
        for p in &self.title_prefixes {
            if let Some(rest) = t.strip_prefix(p.as_str()) {
                t = rest.trim();
            }
        }
        if self.title_ignore.iter().any(|i| i.eq_ignore_ascii_case(t)) {
            return None;
        }
        crate::discover::title_as_name(t)
    }
}

/// Splits a command string into words like a POSIX shell would (quotes, backslash escapes);
/// no expansion. An unterminated quote is an error.
pub fn split_words(cmd: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut chars = cmd.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(x) => cur.push(x),
                        None => anyhow::bail!("unterminated ' in command"),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(x @ ('"' | '\\' | '$' | '`')) => cur.push(x),
                            Some(x) => {
                                cur.push('\\');
                                cur.push(x);
                            }
                            None => anyhow::bail!("unterminated \" in command"),
                        },
                        Some(x) => cur.push(x),
                        None => anyhow::bail!("unterminated \" in command"),
                    }
                }
            }
            '\\' => {
                in_word = true;
                if let Some(x) = chars.next() {
                    cur.push(x);
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    out.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            c => {
                in_word = true;
                cur.push(c);
            }
        }
    }
    if in_word {
        out.push(cur);
    }
    Ok(out)
}

/// herdr: does `agent` (a stored kind) take `agent prompt/read/wait`? A name without a
/// profile came from herdr's own detection, so yes.
pub fn herdr_native(agent: &str) -> bool {
    registry().get(agent).is_none_or(Profile::herdr_native)
}

/// tmux submit mode of `agent` (default for an agent without a profile: send-keys).
pub fn submit_of(agent: &str) -> Submit {
    registry().get(agent).map_or(Submit::SendKeys, |p| p.submit)
}

fn is_shell(c: &str) -> bool {
    matches!(c, "zsh" | "bash" | "sh" | "fish" | "dash")
}

/// Agent running in a pane (profile name, or herdr's agent kind when no profile has it).
/// `command` is the foreground program (tmux `pane_current_command`; herdr: the agent kind
/// or none). Cheap checks first: herdr agent kind, the program name, then the processes in
/// the pane, then (for a shell foreground) the screen.
pub fn detect(
    reg: &Profiles,
    backend: BackendKind,
    command: Option<&str>,
    processes: impl FnOnce() -> Vec<String>,
    screen: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let herdr = backend == BackendKind::Herdr;
    let c = command.map(|c| c.trim().trim_start_matches('-')).filter(|c| !c.is_empty());
    match c {
        // herdr reports only agents; a pane without one is a shell.
        None if herdr => {
            if reg.any_without_herdr_kind() {
                return processes().iter().find_map(|p| reg.by_process(p)).map(|p| p.name.clone());
            }
            None
        }
        None => None,
        Some(c) => {
            if herdr && let Some(p) = reg.by_herdr_kind(c) {
                return Some(p.name.clone());
            }
            if let Some(p) = reg.by_process(c) {
                return Some(p.name.clone());
            }
            if is_shell(c) {
                return screen().and_then(|s| reg.by_screen(&s).map(|p| p.name.clone()));
            }
            // herdr reports only agents: one without a profile is still an agent.
            if herdr {
                return Some(c.to_string());
            }
            processes().iter().find_map(|p| reg.by_process(p)).map(|p| p.name.clone())
        }
    }
}

/// `detect` for one listed pane, asking the backend for processes and screen when needed.
pub fn detect_pane(reg: &Profiles, b: &dyn Backend, p: &PaneInfo) -> Option<String> {
    if let Some((agent, _)) = &p.agent
        && !agent.is_empty()
    {
        return Some(reg.agent_of_herdr_kind(agent));
    }
    if b.kind() == BackendKind::Herdr && p.command.is_none() && !reg.any_without_herdr_kind() {
        return None;
    }
    detect(reg, b.kind(), p.command.as_deref(), || b.pane_processes(p), || b.screen(&p.pane_id))
}

/// `~/x` -> `<home>/x`.
pub fn expand(home: &Path, p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if p == "~" => home.to_path_buf(),
        None => PathBuf::from(p),
    }
}

/// True when `program` is an executable file on `path` (a `PATH` value), or an
/// absolute/relative path to one.
pub fn on_path(program: &str, path: Option<&str>) -> bool {
    let exec = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if program.is_empty() {
        return false;
    }
    if program.contains('/') {
        return exec(Path::new(program));
    }
    path.unwrap_or("")
        .split(':')
        .filter(|d| !d.is_empty())
        .any(|d| exec(&Path::new(d).join(program)))
}

/// Error for an unknown profile name.
pub fn unknown(name: &str) -> anyhow::Error {
    let names: Vec<&str> = registry().iter().map(|p| p.name.as_str()).collect();
    anyhow!("unknown agent '{name}'; known: {}", names.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_present_in_order() {
        let p = Profiles::builtin();
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["claude", "opencode", "codex"]);
        assert!(p.get("claude").unwrap().verified);
        assert!(!p.get("codex").unwrap().verified);
    }

    #[test]
    fn missing_file_gives_builtins() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Profiles::load(d.path()).unwrap().list.len(), 3);
    }

    #[test]
    fn override_and_extend() {
        let json = r#"{
            "opencode": {"bypass_args": "--auto --pure", "verified": false},
            "pi": {"tool": "pi", "command": "pi", "name_args": "-n {name}", "herdr_kinds": ["pi"],
                   "process_names": ["pi"], "ready_markers": ["ctrl+p"], "submit": "send-keys"}
        }"#;
        let p = Profiles::from_json(json).unwrap();
        let oc = p.get("opencode").unwrap();
        assert_eq!(oc.bypass_args, "--auto --pure");
        assert!(!oc.verified);
        // untouched fields keep the built-in value
        assert_eq!(oc.herdr_kinds, ["opencode"]);
        assert_eq!(oc.submit, Submit::PasteBuffer);
        assert_eq!(p.list[1].1, Source::Overridden);
        let pi = p.get("pi").unwrap();
        assert_eq!(pi.submit, Submit::SendKeys);
        assert_eq!(pi.session_names, SessionNames::None);
        assert_eq!(p.list[3].1, Source::Custom);
        let argv: Vec<String> = pi.argv("bo", &StartOpts::default()).into_iter().map(|w| w.text).collect();
        assert_eq!(argv, ["pi", "-n", "bo"]);
    }

    #[test]
    fn bad_profiles_rejected() {
        assert!(Profiles::from_json(r#"{"shell": {"command": "x"}}"#).is_err());
        assert!(Profiles::from_json(r#"{"Bad Name": {"command": "x"}}"#).is_err());
        assert!(Profiles::from_json(r#"{"x": {"tool": "x"}}"#).unwrap_err().to_string().contains("needs a command"));
        assert!(Profiles::from_json(r#"{"x": {"command": "x", "submit": "fax"}}"#).is_err());
    }

    #[test]
    fn world_writable_file_refused() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(AGENTS_FILE);
        std::fs::write(&f, "{}").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(Profiles::load(d.path()).unwrap_err().to_string().contains("chmod 600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Profiles::load(d.path()).is_ok());
    }

    #[test]
    fn opencode_argv_with_bypass_and_model() {
        let p = builtin("opencode");
        let o = StartOpts { bypass: true, model: Some("anthropic/claude-x".into()), ..Default::default() };
        let argv: Vec<String> = p.argv("oc", &o).into_iter().map(|w| w.text).collect();
        assert_eq!(argv, ["opencode", "--model", "anthropic/claude-x", "--auto"]);
        let claude: Vec<String> =
            builtin("claude").argv("bo", &o).into_iter().map(|w| w.text).collect();
        assert_eq!(claude, ["claude", "-n", "bo", "--model", "anthropic/claude-x", "--dangerously-skip-permissions"]);
    }

    #[test]
    fn trust_dialog_per_profile() {
        let claude = builtin("claude");
        let codex = builtin("codex");
        let oc = builtin("opencode");
        let claude_trust = "do you trust the files in this folder?\n1. yes";
        assert_eq!(claude.dialog(claude_trust), Some("folder-trust prompt"));
        assert_eq!(oc.dialog(claude_trust), None);
        let codex_trust = "you are in /x\n\ndo you trust the contents of this directory?";
        assert_eq!(codex.dialog(codex_trust), Some("folder-trust prompt"));
        assert_eq!(claude.dialog(codex_trust), None);
        // both parts are needed for Claude's bypass warning
        assert_eq!(claude.dialog("bypass permissions mode"), None);
        assert_eq!(claude.dialog("bypass permissions mode\n2. yes, i accept"), Some("bypass-permissions prompt"));
        assert!(oc.ready("  ~/x   ctrl+p commands"));
        assert!(!claude.ready("  ~/x   ctrl+p commands"));
    }

    #[test]
    fn detection_rules() {
        let r = Profiles::builtin();
        let none = Vec::new;
        let no_screen = || None;
        assert_eq!(detect(&r, BackendKind::Herdr, Some("opencode"), none, no_screen).as_deref(), Some("opencode"));
        assert_eq!(detect(&r, BackendKind::Herdr, Some("codex"), none, no_screen).as_deref(), Some("codex"));
        // herdr kind without a profile is still an agent
        assert_eq!(detect(&r, BackendKind::Herdr, Some("gemini"), none, no_screen).as_deref(), Some("gemini"));
        assert_eq!(detect(&r, BackendKind::Herdr, None, none, no_screen), None);
        assert_eq!(detect(&r, BackendKind::Tmux, Some("opencode"), none, no_screen).as_deref(), Some("opencode"));
        // codex under node: found among the pane's processes
        let procs = || vec!["node".to_string(), "codex".to_string()];
        assert_eq!(detect(&r, BackendKind::Tmux, Some("node"), procs, no_screen).as_deref(), Some("codex"));
        let scr = || Some("Build  ctrl+p commands".to_string());
        assert_eq!(detect(&r, BackendKind::Tmux, Some("zsh"), none, scr).as_deref(), Some("opencode"));
        assert_eq!(detect(&r, BackendKind::Tmux, Some("vim"), none, scr), None);
        assert_eq!(detect(&r, BackendKind::Tmux, Some("zsh"), none, || Some("$ ls".into())), None);
    }

    #[test]
    fn title_rules_per_profile() {
        let oc = builtin("opencode");
        assert_eq!(oc.title_name("OpenCode"), None);
        assert_eq!(oc.title_name("OC | Current datetime request"), None);
        assert_eq!(oc.title_name("OC | api-worker").as_deref(), Some("api-worker"));
        let mut none = oc.clone();
        none.session_names = SessionNames::None;
        assert_eq!(none.title_name("OC | api-worker"), None);
    }

    #[test]
    fn on_path_finds_executables() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("mytool");
        std::fs::write(&f, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("/nonexistent:{}", d.path().display());
        assert!(on_path("mytool", Some(&path)));
        assert!(!on_path("other", Some(&path)));
        assert!(!on_path("mytool", None));
    }
}
