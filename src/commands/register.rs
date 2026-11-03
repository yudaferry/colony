//! `colony register <name> [pane-id]`.

use super::log;
use crate::agents;
use crate::backend::{Backend, BackendKind, Kind, detect_env};
use crate::ctx::Ctx;
use crate::state::log::LogEvent;
use crate::state::names::{Entry, NAMES_FILE, Names};
use anyhow::Result;

/// D-4: kind from the pane's foreground program. herdr gives the detected agent
/// kind (no agent = a plain shell pane); tmux gives `#{pane_current_command}`.
#[cfg(test)]
fn detect_kind(cmd: Option<&str>, herdr: bool) -> Kind {
    detect_kind_with(cmd, herdr, Vec::new, || None)
}

/// Like `detect_kind`: an agent profile matched by herdr agent kind, program name, the
/// pane's processes (`processes`) or, when the foreground program is a shell (an agent
/// under a `zsh -c` wrapper in tmux), the screen markers (`screen`). Otherwise shell or other.
pub(crate) fn detect_kind_with(
    cmd: Option<&str>,
    herdr: bool,
    processes: impl FnOnce() -> Vec<String>,
    screen: impl FnOnce() -> Option<String>,
) -> Kind {
    let backend = if herdr { BackendKind::Herdr } else { BackendKind::Tmux };
    if let Some(a) = agents::detect(agents::registry(), backend, cmd, processes, screen) {
        return Kind::Agent(a);
    }
    match cmd {
        None if herdr => Kind::Shell,
        None => Kind::Other,
        Some(c) => match c.trim().trim_start_matches('-') {
            "zsh" | "bash" | "sh" => Kind::Shell,
            _ => Kind::Other,
        },
    }
}

/// Kind of `pane` on `backend` (same rule as `register`).
pub fn pane_kind(backend: &dyn Backend, pane: &str) -> Kind {
    let cmd = backend.pane_command(pane).unwrap_or(None);
    detect_kind_with(
        cmd.as_deref(),
        backend.kind() == BackendKind::Herdr,
        || {
            backend
                .list_panes()
                .ok()
                .and_then(|ps| ps.into_iter().find(|p| p.pane_id == pane))
                .map(|p| backend.pane_processes(&p))
                .unwrap_or_default()
        },
        || backend.screen(pane),
    )
}

/// True when the pane runs a coding agent (any profile, or an agent herdr detects).
pub fn is_agent_pane(backend: &dyn Backend, pane: &str) -> bool {
    pane_kind(backend, pane).is_agent()
}

/// True when the pane's foreground program is detected as Claude.
pub fn is_claude_pane(backend: &dyn Backend, pane: &str) -> bool {
    pane_kind(backend, pane) == Kind::claude()
}

pub fn register(ctx: &Ctx, name: &str, pane_id: Option<&str>) -> Result<String> {
    let backend_kind = detect_env(ctx.env)?;
    let backend = ctx.backends.get(backend_kind);
    let pane = match pane_id {
        Some(p) => p.to_string(),
        None => backend.current_pane()?,
    };
    let kind = pane_kind(backend, &pane);
    if let Some(a) = kind.agent_name()
        && agents::herdr_native(a)
    {
        // herdr: the colony name is also the agent name. tmux: no-op.
        // Best effort: a taken name must not block registration.
        if let Err(e) = backend.name_agent(&pane, &name.to_lowercase()) {
            eprintln!("colony: could not name agent {pane}: {e:#}");
        }
    }
    let entry = Entry {
        backend: backend_kind,
        pane_id: pane.clone(),
        kind,
        cwd: None,
        created_at: ctx.clock.now(),
        spawned_by: None,
    };
    ctx.state.update_json(NAMES_FILE, 0o644, |n: &mut Names| {
        n.insert(name, entry);
        Ok(())
    })?;
    let name = name.to_lowercase();
    log(
        ctx,
        &LogEvent::Register {
            name: name.clone(),
            pane: pane.clone(),
        },
    );
    Ok(format!("Registered: {name} \u{2192} {pane}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendKind;
    use crate::commands::testutil::Harness;

    #[test]
    fn registers_current_pane_by_default() {
        let h = Harness::herdr();
        let out = register(&h.ctx(), "Foo", None).unwrap();
        assert_eq!(out, "Registered: foo \u{2192} w1:p1");
        let e = h.names().get("foo").unwrap().clone();
        assert_eq!(e.pane_id, "w1:p1");
        assert_eq!(e.backend, BackendKind::Herdr);
    }

    #[test]
    fn registers_given_pane() {
        let h = Harness::herdr();
        register(&h.ctx(), "foo", Some("w1:p7")).unwrap();
        assert_eq!(h.names().get("foo").unwrap().pane_id, "w1:p7");
    }

    #[test]
    fn herdr_claude_pane_is_renamed() {
        let h = Harness::herdr();
        h.backends
            .herdr
            .commands
            .borrow_mut()
            .insert("w1:p1".to_string(), "claude".to_string());
        register(&h.ctx(), "foo", None).unwrap();
        assert!(h.backends.herdr.log.borrow().contains(&"name w1:p1 foo".to_string()));
        assert_eq!(h.names().get("foo").unwrap().kind, Kind::claude());
    }

    #[test]
    fn kind_detected_per_d4() {
        assert_eq!(detect_kind(Some("claude"), true), Kind::claude());
        assert_eq!(detect_kind(None, true), Kind::Shell);
        // Agent profiles (design: every coding agent is an agent kind, not "other").
        assert_eq!(detect_kind(Some("opencode"), true), Kind::agent("opencode"));
        assert_eq!(detect_kind(Some("claude"), false), Kind::claude());
        assert_eq!(detect_kind(Some("zsh"), false), Kind::Shell);
        assert_eq!(detect_kind(Some("bash"), false), Kind::Shell);
        assert_eq!(detect_kind(Some("sh"), false), Kind::Shell);
        assert_eq!(detect_kind(Some("vim"), false), Kind::Other);
        assert_eq!(detect_kind(None, false), Kind::Other);

        let h = Harness::new(&[("TMUX", "/tmp/x,1,0")]);
        h.backends
            .tmux
            .commands
            .borrow_mut()
            .insert("%1".to_string(), "zsh".to_string());
        register(&h.ctx(), "t", None).unwrap();
        let e = h.names().get("t").unwrap().clone();
        assert_eq!(e.backend, BackendKind::Tmux);
        assert_eq!(e.kind, Kind::Shell);
    }

    #[test]
    fn tmux_shell_wrapper_with_claude_screen_is_claude() {
        let h = Harness::new(&[("TMUX", "/tmp/x,1,0")]);
        h.backends.tmux.commands.borrow_mut().insert("%2".to_string(), "zsh".to_string());
        h.backends.tmux.claude_screens.borrow_mut().push("%2".to_string());
        register(&h.ctx(), "bo", Some("%2")).unwrap();
        assert_eq!(h.names().get("bo").unwrap().kind, Kind::claude());
        assert!(is_claude_pane(&h.backends.tmux, "%2"));
    }

    #[test]
    fn tmux_plain_shell_stays_shell() {
        let h = Harness::new(&[("TMUX", "/tmp/x,1,0")]);
        h.backends.tmux.commands.borrow_mut().insert("%2".to_string(), "zsh".to_string());
        register(&h.ctx(), "sh", Some("%2")).unwrap();
        assert_eq!(h.names().get("sh").unwrap().kind, Kind::Shell);
    }

    #[test]
    fn register_in_tmux_with_herdr_env_uses_tmux() {
        let h = Harness::new(&[("TMUX", "/tmp/x,1,0"), ("HERDR_ENV", "1"), ("HERDR_PANE_ID", "w8:pZ")]);
        register(&h.ctx(), "lead", None).unwrap();
        let e = h.names().get("lead").unwrap().clone();
        assert_eq!((e.backend, e.pane_id.as_str()), (BackendKind::Tmux, "%1"));
    }

    #[test]
    fn no_env_errors() {
        let h = Harness::new(&[]);
        let msg = register(&h.ctx(), "foo", None).unwrap_err().to_string();
        assert!(msg.contains("HERDR_ENV") && msg.contains("TMUX"), "{msg}");
        assert!(h.names().0.is_empty());
    }

    #[test]
    fn no_main_state_written() {
        let h = Harness::herdr();
        register(&h.ctx(), "foo", None).unwrap();
        let text = std::fs::read_to_string(h.state.path("names.json")).unwrap();
        assert!(!text.to_lowercase().contains("main"), "{text}");
        assert!(!h.state.path("main").exists());
    }

    #[test]
    fn opencode_and_codex_detected_on_herdr_and_tmux() {
        let h = Harness::herdr();
        h.backends.herdr.commands.borrow_mut().insert("w1:p4".into(), "opencode".into());
        register(&h.ctx(), "oc", Some("w1:p4")).unwrap();
        assert_eq!(h.names().get("oc").unwrap().kind, Kind::agent("opencode"));
        assert!(h.backends.herdr.log.borrow().contains(&"name w1:p4 oc".to_string()));
        h.backends.herdr.commands.borrow_mut().insert("w1:p5".into(), "codex".into());
        register(&h.ctx(), "cx", Some("w1:p5")).unwrap();
        assert_eq!(h.names().get("cx").unwrap().kind, Kind::agent("codex"));

        let t = Harness::new(&[("TMUX", "/tmp/x,1,0")]);
        t.backends.tmux.commands.borrow_mut().insert("%2".into(), "opencode".into());
        register(&t.ctx(), "oc", Some("%2")).unwrap();
        assert_eq!(t.names().get("oc").unwrap().kind, Kind::agent("opencode"));
        // codex runs under node: found in the pane's processes
        t.backends.tmux.add_command_pane("%3", "node", None);
        t.backends.tmux.commands.borrow_mut().insert("%3".into(), "node".into());
        t.backends.tmux.procs.borrow_mut().insert("%3".into(), vec!["node".into(), "codex".into()]);
        register(&t.ctx(), "cx", Some("%3")).unwrap();
        assert_eq!(t.names().get("cx").unwrap().kind, Kind::agent("codex"));
        // OpenCode under a shell wrapper: its screen markers
        t.backends.tmux.commands.borrow_mut().insert("%4".into(), "zsh".into());
        t.backends.tmux.screens.borrow_mut().insert("%4".into(), "Build  ctrl+p commands".into());
        register(&t.ctx(), "oc2", Some("%4")).unwrap();
        assert_eq!(t.names().get("oc2").unwrap().kind, Kind::agent("opencode"));
    }

    #[test]
    fn register_logged() {
        let h = Harness::herdr();
        register(&h.ctx(), "foo", None).unwrap();
        let log = h.log_text();
        assert!(log.contains("REGISTER name=foo pane=w1:p1"), "{log}");
    }
}
