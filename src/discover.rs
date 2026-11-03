//! Auto-discovery of coding-agent sessions (any agent profile, see `src/agents.rs`) that
//! are not registered (read only: nothing found here is ever written to `names.json`).
//!
//! Display name of a discovered session, best source first, as the profile's
//! `session_names` allows:
//! 1. `claude-sessions`: `~/.claude/sessions/<pid>.json` `name` of the Claude process in the
//!    pane. Claude Code keeps this file per process; `name` is the `/rename` name.
//! 2. The terminal title, only when it looks like a name (one word after stripping a
//!    spinner glyph, the profile's title prefixes and quotes). A task summary such as
//!    "Merging test-bo into prod-bo-a" is not a name.
//! 3. The pane id.

use crate::agents::{self, SessionNames};
use crate::backend::{AgentState, BackendKind, Kind, PaneInfo, PaneRef};
use crate::ctx::{Ctx, Env};
use crate::state::names::{NAMES_FILE, Names};
use crate::target;
use anyhow::{Result, anyhow};
use serde_json::Value;
use std::path::PathBuf;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Discovered {
    pub backend: BackendKind,
    pub pane_id: String,
    /// Session name, or the pane id when no name could be found.
    pub name: String,
    /// Agent profile name (or herdr's agent kind), e.g. `claude`, `opencode`.
    pub agent: String,
    pub state: Option<AgentState>,
    pub cwd: Option<String>,
}

const BACKENDS: [BackendKind; 2] = [BackendKind::Herdr, BackendKind::Tmux];

fn sessions_dir(env: &dyn Env) -> Option<PathBuf> {
    let base = match env.var("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(env.var("HOME").filter(|v| !v.is_empty())?).join(".claude"),
    };
    Some(base.join("sessions"))
}

/// Removes matching surrounding quotes (`"x"`, `'x'`, curly) and whitespace.
fn unquote(s: &str) -> &str {
    let quotes = ['"', '\'', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}'];
    s.trim().trim_matches(&quotes[..]).trim()
}

/// `name` from the Claude session file of one of `pids`.
fn session_file_name(env: &dyn Env, pids: &[u32]) -> Option<String> {
    let dir = sessions_dir(env)?;
    pids.iter().find_map(|pid| {
        let text = std::fs::read_to_string(dir.join(format!("{pid}.json"))).ok()?;
        let v: Value = serde_json::from_str(&text).ok()?;
        if v.get("pid").and_then(Value::as_u64) != Some(u64::from(*pid)) {
            return None;
        }
        let name = unquote(v.get("name")?.as_str()?);
        (!name.is_empty()).then(|| name.to_string())
    })
}

/// A terminal title that is a session name: no spinner prefix, no quotes, one word.
pub fn title_as_name(title: &str) -> Option<String> {
    let mut t = title.trim();
    // Spinner / status glyph: a first word that has no letter or digit, e.g. "✳" or "◐".
    if let Some((first, rest)) = t.split_once(char::is_whitespace)
        && !first.chars().any(char::is_alphanumeric)
        && !first.chars().any(|c| "\"'\u{201c}\u{2018}".contains(c))
    {
        t = rest.trim();
    }
    let t = unquote(t);
    (!t.is_empty() && t.chars().count() <= 64 && !t.contains(char::is_whitespace))
        .then(|| t.to_string())
}

/// Display name of an unregistered `agent` session in pane `p`.
fn session_name(ctx: &Ctx, b: &dyn crate::backend::Backend, agent: &str, p: &PaneInfo) -> String {
    let profile = agents::registry().get(agent);
    let mode = profile.map_or(SessionNames::Title, |pr| pr.session_names);
    let from_file = || match mode {
        SessionNames::ClaudeSessions => session_file_name(ctx.env, &b.claude_pids(p)),
        _ => None,
    };
    let from_title = || {
        let t = p.title.as_deref()?;
        match profile {
            Some(pr) => pr.title_name(t),
            None => title_as_name(t),
        }
    };
    from_file().or_else(from_title).unwrap_or_else(|| p.pane_id.clone())
}

/// Unregistered agent sessions among `panes` (the one `list_panes` answer of `backend`).
pub fn discover(ctx: &Ctx, backend: BackendKind, panes: &[PaneInfo], names: &Names) -> Vec<Discovered> {
    let b = ctx.backends.get(backend);
    let reg = agents::registry();
    panes
        .iter()
        .filter(|p| names.name_of_pane(backend, &p.pane_id).is_none())
        .filter_map(|p| {
            let agent = agents::detect_pane(reg, b, p)?;
            Some(Discovered {
                backend,
                pane_id: p.pane_id.clone(),
                name: session_name(ctx, b, &agent, p),
                agent,
                state: p.agent.as_ref().map(|(_, s)| *s),
                cwd: p.cwd.clone(),
            })
        })
        .collect()
}

/// Persists a corrected kind: every entry on that pane whose kind is not an agent becomes
/// `Agent(agent)`. An agent kind is never touched (no automatic downgrade). Best effort.
fn persist_agent_kind(ctx: &Ctx, backend: BackendKind, pane_id: &str, agent: &str) {
    let mut renamed: Vec<String> = Vec::new();
    let _ = ctx.state.update_json(NAMES_FILE, 0o644, |m: &mut Names| {
        renamed.clear();
        for (n, e) in m.0.iter_mut() {
            if e.backend == backend && e.pane_id == pane_id && !e.kind.is_agent() {
                e.kind = Kind::agent(agent);
                renamed.push(n.clone());
            }
        }
        Ok(())
    });
    // Best effort: give the herdr agent the colony name (errors such as "name taken" ignored).
    if agents::herdr_native(agent) {
        let b = ctx.backends.get(backend);
        for n in renamed {
            if let Err(e) = b.name_agent(pane_id, &n) {
                eprintln!("colony: could not name agent {pane_id} {n}: {e:#}");
            }
        }
    }
}

/// Registered entries of kind `other`/`shell` that the backend now reports as a known agent
/// (among `panes`, the one `list_panes` answer of `backend`) become that agent, in `names`
/// and in `names.json`.
pub fn upgrade_kinds(ctx: &Ctx, backend: BackendKind, panes: &[PaneInfo], names: &mut Names) {
    let b = ctx.backends.get(backend);
    let reg = agents::registry();
    let mut found: Vec<(String, String)> = Vec::new();
    for e in names.0.values_mut() {
        if e.backend != backend || e.kind.is_agent() {
            continue;
        }
        if let Some(p) = panes.iter().find(|p| p.pane_id == e.pane_id)
            && let Some(agent) = agents::detect_pane(reg, b, p)
        {
            e.kind = Kind::agent(&agent);
            found.push((e.pane_id.clone(), agent));
        }
    }
    for (pane, agent) in found {
        persist_agent_kind(ctx, backend, &pane, &agent);
    }
}

/// Agent now running in a registered pane whose stored kind is not an agent (persisted).
pub fn redetect(ctx: &Ctx, backend: BackendKind, pane_id: &str) -> Option<String> {
    let b = ctx.backends.get(backend);
    let panes = b.list_panes().ok()?;
    let p = panes.iter().find(|p| p.pane_id == pane_id)?;
    let agent = agents::detect_pane(agents::registry(), b, p)?;
    persist_agent_kind(ctx, backend, pane_id, &agent);
    Some(agent)
}

/// The pane that runs this colony command, as the sender of a message.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Caller {
    pub backend: BackendKind,
    pub pane_id: String,
    /// Registered name, else discovered display name (agent session name, else pane id).
    /// `None` for a pane that is neither registered nor a detected agent (a plain shell).
    pub name: Option<String>,
    /// What `colony send` resolves back to this pane: the registered name, a unique discovered
    /// name, or the raw pane id. `None` unless the pane is an agent (a reply to a shell would run).
    pub reply_to: Option<String>,
}

/// Identity of the calling pane: registered name, then discovered name, then none.
/// `None` when the caller's pane cannot be determined at all.
pub fn caller(ctx: &Ctx, names: &Names) -> Option<Caller> {
    let backend = crate::backend::detect_env(ctx.env).ok()?;
    let b = ctx.backends.get(backend);
    let pane_id = b.current_pane().ok().filter(|p| !p.is_empty())?;
    let mk = |name: Option<String>, reply_to: Option<String>| Caller {
        backend,
        pane_id: pane_id.clone(),
        name,
        reply_to,
    };
    if let Some(n) = names.name_of_pane(backend, &pane_id) {
        let mut agent = names.get(n).is_some_and(|e| e.kind.is_agent());
        if !agent && redetect(ctx, backend, &pane_id).is_some() {
            agent = true;
        }
        return Some(mk(Some(n.to_string()), agent.then(|| n.to_string())));
    }
    if let Ok(panes) = b.list_panes() {
        let all = discover(ctx, backend, &panes, names);
        if let Some(d) = all.iter().find(|d| d.pane_id == pane_id) {
            let unique = all.iter().filter(|o| o.name == d.name).count() == 1;
            let target = if unique { d.name.clone() } else { d.pane_id.clone() };
            return Some(mk(Some(d.name.clone()), Some(target)));
        }
    }
    // Not in the pane listing but its program is an agent: use the raw pane id.
    if crate::commands::register::is_agent_pane(b, &pane_id) {
        return Some(mk(Some(pane_id.clone()), Some(pane_id.clone())));
    }
    Some(mk(None, None))
}

/// Like `target::resolve`, and when that finds nothing: a unique discovered display name.
pub fn resolve(ctx: &Ctx, arg: &str, names: &Names) -> Result<PaneRef> {
    let err = match target::resolve(arg, names) {
        Ok(mut r) => {
            // A registered `other`/`shell` pane that is now a known agent is that agent.
            if r.name.is_some()
                && !r.kind.is_agent()
                && let Some(a) = redetect(ctx, r.backend, &r.pane_id)
            {
                r.kind = Kind::agent(&a);
            }
            return Ok(r);
        }
        Err(e) => e,
    };
    let mut found: Vec<Discovered> = Vec::new();
    for backend in BACKENDS {
        // An unreachable backend is skipped.
        if let Ok(panes) = ctx.backends.get(backend).list_panes() {
            found.extend(
                discover(ctx, backend, &panes, names)
                    .into_iter()
                    .filter(|d| d.name.to_lowercase() == arg.to_lowercase()),
            );
        }
    }
    match found.as_slice() {
        [] => Err(err),
        [d] => Ok(PaneRef {
            backend: d.backend,
            pane_id: d.pane_id.clone(),
            name: None,
            kind: Kind::Agent(d.agent.clone()),
        }),
        many => Err(anyhow!(
            "'{arg}' matches {} agent sessions: {}; use a pane id",
            many.len(),
            many.iter()
                .map(|d| format!("{} ({})", d.pane_id, crate::commands::backend_str(d.backend)))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::list::{list, list_rows};
    use crate::commands::testutil::Harness;
    use crate::commands::{read::read, send::send};
    use crate::envelope;

    /// Harness (caller in herdr pane w1:p1) whose HOME holds the given
    /// `.claude/sessions/<pid>.json` files.
    fn harness(sessions: &[(u32, &str)]) -> (Harness, tempfile::TempDir) {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/sessions");
        std::fs::create_dir_all(&dir).unwrap();
        for (pid, name) in sessions {
            std::fs::write(
                dir.join(format!("{pid}.json")),
                format!(r#"{{"pid":{pid},"sessionId":"x","name":{}}}"#, serde_json::to_string(name).unwrap()),
            )
            .unwrap();
        }
        let h = Harness::new(&[
            ("HERDR_ENV", "1"),
            ("HERDR_PANE_ID", "w1:p1"),
            ("HOME", home.path().to_str().unwrap()),
        ]);
        (h, home)
    }

    #[test]
    fn title_rules() {
        assert_eq!(title_as_name("\"team-leader\"").as_deref(), Some("team-leader"));
        assert_eq!(title_as_name("\u{2733} report-server").as_deref(), Some("report-server"));
        assert_eq!(title_as_name("\u{25d0} \"team-leader\"").as_deref(), Some("team-leader"));
        assert_eq!(title_as_name("Merging test-bo into prod-bo-a"), None);
        assert_eq!(title_as_name("\u{2733} Merging test-bo"), None);
        assert_eq!(title_as_name("  "), None);
    }

    #[test]
    fn herdr_unregistered_claude_shown_with_session_name() {
        let (h, _home) = harness(&[(4242, "\"team-leader\"")]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, Some("Merging a into b"));
        h.backends.herdr.pids.borrow_mut().insert("w1:p5".into(), vec![1, 4242]);
        let rows = list_rows(&h.ctx()).unwrap();
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!((r.name.as_str(), r.pane_id.as_str()), ("team-leader", "w1:p5"));
        assert!(!r.registered);
        assert_eq!(r.status, "idle");
        let out = list(&h.ctx()).unwrap();
        assert!(out.contains("claude*"), "{out}");
        assert!(out.trim_end().ends_with("* not registered"), "{out}");
        assert!(h.names().0.is_empty(), "discovery must not write names.json");
    }

    #[test]
    fn session_file_beats_title() {
        let (h, _home) = harness(&[(7, "from-file")]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, Some("from-title"));
        h.backends.herdr.pids.borrow_mut().insert("w1:p5".into(), vec![7]);
        assert_eq!(list_rows(&h.ctx()).unwrap()[0].name, "from-file");
    }

    #[test]
    fn name_like_title_used_without_session_file() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, Some("\"report-server\""));
        assert_eq!(list_rows(&h.ctx()).unwrap()[0].name, "report-server");
    }

    #[test]
    fn summary_title_falls_back_to_pane_id() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, Some("Merging test-bo into prod-bo-a"));
        assert_eq!(list_rows(&h.ctx()).unwrap()[0].name, "w1:p5");
    }

    #[test]
    fn registered_panes_not_duplicated_and_shells_ignored() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.add_claude("w1:p2", AgentState::Idle, Some("bo"));
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        let rows = list_rows(&h.ctx()).unwrap();
        assert_eq!(rows.len(), 1, "w1:p1 is a plain shell, w1:p2 is registered");
        assert!(rows[0].registered);
        let out = list(&h.ctx()).unwrap();
        assert!(!out.contains("not registered"), "{out}");
    }

    #[test]
    fn send_and_read_by_discovered_name() {
        let (h, _home) = harness(&[(9, "worker-x")]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, None);
        h.backends.herdr.pids.borrow_mut().insert("w1:p5".into(), vec![9]);
        send(&h.ctx(), "hi", "Worker-X", false, None).unwrap();
        let want = format!("send w1:p5 {}", envelope::laptop(None, None, "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
        *h.backends.herdr.read_text.borrow_mut() = "out".into();
        assert_eq!(read(&h.ctx(), "worker-x", 10).unwrap(), "out");
        assert!(h.names().0.is_empty());
    }

    #[test]
    fn registered_name_wins_over_discovered_name() {
        let (h, _home) = harness(&[(9, "bo")]);
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, None);
        h.backends.herdr.pids.borrow_mut().insert("w1:p5".into(), vec![9]);
        let r = resolve(&h.ctx(), "bo", &h.names()).unwrap();
        assert_eq!(r.pane_id, "w1:p2");
    }

    #[test]
    fn raw_id_still_works_for_discovered_pane() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, None);
        let r = resolve(&h.ctx(), "w1:p5", &h.names()).unwrap();
        assert_eq!(r.pane_id, "w1:p5");
    }

    #[test]
    fn ambiguous_name_errors_with_pane_ids() {
        let (h, _home) = harness(&[(1, "dup"), (2, "dup")]);
        h.backends.herdr.add_claude("w1:p5", AgentState::Idle, None);
        h.backends.herdr.add_claude("w1:p6", AgentState::Idle, None);
        h.backends.herdr.pids.borrow_mut().insert("w1:p5".into(), vec![1]);
        h.backends.herdr.pids.borrow_mut().insert("w1:p6".into(), vec![2]);
        let msg = send(&h.ctx(), "hi", "dup", false, None).unwrap_err().to_string();
        assert!(msg.contains("w1:p5") && msg.contains("w1:p6"), "{msg}");
        assert!(h.backends.herdr.sends().is_empty());
    }

    #[test]
    fn unknown_name_keeps_register_hint() {
        let (h, _home) = harness(&[]);
        let msg = read(&h.ctx(), "ghost", 5).unwrap_err().to_string();
        assert!(msg.contains("no pane registered with name 'ghost'"), "{msg}");
    }

    #[test]
    fn tmux_claude_by_command_and_by_screen() {
        let (h, _home) = harness(&[(30, "tmux-claude")]);
        h.backends.tmux.panes.borrow_mut().clear();
        h.backends.tmux.add_command_pane("%3", "claude", Some("\u{2733} Fix the build"));
        h.backends.tmux.pids.borrow_mut().insert("%3".into(), vec![30]);
        h.backends.tmux.add_command_pane("%4", "zsh", Some("\u{2733} wrapped"));
        h.backends.tmux.claude_screens.borrow_mut().push("%4".into());
        h.backends.tmux.add_command_pane("%5", "zsh", Some("plain"));
        h.backends.tmux.add_command_pane("%6", "vim", Some("vim"));
        let rows = list_rows(&h.ctx()).unwrap();
        let got: Vec<(&str, &str, BackendKind)> =
            rows.iter().map(|r| (r.name.as_str(), r.pane_id.as_str(), r.backend)).collect();
        assert_eq!(
            got,
            [("tmux-claude", "%3", BackendKind::Tmux), ("wrapped", "%4", BackendKind::Tmux)]
        );
        assert_eq!(rows[0].status, "\u{2013}");
        // and it can be targeted
        send(&h.ctx(), "hi", "wrapped", false, None).unwrap();
        assert_eq!(h.backends.tmux.sends().len(), 1);
    }

    #[test]
    fn opencode_sessions_discovered_on_herdr_and_tmux() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.add_agent("wE:p1", "opencode", AgentState::Idle, Some("OpenCode"));
        h.backends.herdr.add_agent("wE:p5", "opencode", AgentState::Working, Some("OC | api-worker"));
        h.backends.tmux.panes.borrow_mut().clear();
        h.backends.tmux.add_command_pane("%3", "opencode", Some("OC | Current datetime request"));
        h.backends.tmux.add_command_pane("%4", "node", None);
        h.backends.tmux.procs.borrow_mut().insert("%4".into(), vec!["node".into(), "codex".into()]);
        let rows = list_rows(&h.ctx()).unwrap();
        let got: Vec<(&str, &str, String)> =
            rows.iter().map(|r| (r.name.as_str(), r.pane_id.as_str(), r.kind_label())).collect();
        assert_eq!(
            got,
            [
                ("wE:p1", "wE:p1", "opencode*".to_string()),
                ("api-worker", "wE:p5", "opencode*".to_string()),
                ("%3", "%3", "opencode*".to_string()),
                ("%4", "%4", "codex*".to_string()),
            ]
        );
        let out = list(&h.ctx()).unwrap();
        assert!(out.contains("opencode*") && out.contains("codex*"), "{out}");
        // targeted by discovered name, with the envelope, via herdr agent prompt
        let r = resolve(&h.ctx(), "api-worker", &h.names()).unwrap();
        assert_eq!(r.kind, Kind::agent("opencode"));
        send(&h.ctx(), "hi", "api-worker", false, None).unwrap();
        assert_eq!(
            h.backends.herdr.sends(),
            vec![format!("send wE:p5 {}", envelope::laptop(None, None, "hi"))]
        );
        assert!(h.names().0.is_empty());
    }

    #[test]
    fn unreachable_backend_skipped_silently() {
        let (h, _home) = harness(&[]);
        h.backends.herdr.fail_list.set(true);
        h.backends.tmux.panes.borrow_mut().clear();
        h.backends.tmux.add_command_pane("%3", "claude", Some("solo"));
        let rows = list_rows(&h.ctx()).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "solo");
        h.backends.tmux.fail_list.set(true);
        assert!(list_rows(&h.ctx()).unwrap().is_empty());
        assert!(resolve(&h.ctx(), "solo", &h.names()).is_err());
    }
}
