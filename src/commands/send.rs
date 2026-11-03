//! `colony send`. Telegram appears here only as the `Origin` envelope choice.

use super::log;
use crate::backend::{AgentState, Kind};
use crate::cli::Origin;
use crate::ctx::Ctx;
use crate::envelope;
use crate::state::log::LogEvent;
use crate::state::names::{NAMES_FILE, Names};
use crate::discover::resolve;
use anyhow::Result;
use std::time::Duration;

const DEFAULT_WAIT: Duration = Duration::from_secs(600);

pub fn send(
    ctx: &Ctx,
    message: &str,
    target: &str,
    wait: bool,
    from: Option<&Origin>,
) -> Result<String> {
    let names: Names = ctx.state.read_json(NAMES_FILE)?;
    let mut t = resolve(ctx, target, &names)?;
    // An unnamed raw id of an agent pane (e.g. an unregistered spawner) still gets the envelope.
    if t.kind == Kind::Other && t.name.is_none() {
        let k = super::register::pane_kind(ctx.backends.get(t.backend), &t.pane_id);
        if k.is_agent() {
            t.kind = k;
        }
    }

    // Sender: registered name, else discovered name; an agent sender gets a reply instruction.
    let me = crate::discover::caller(ctx, &names);
    let sender: Option<String> = me.as_ref().and_then(|c| c.name.clone());
    let reply_to: Option<&str> = me.as_ref().and_then(|c| c.reply_to.as_deref());

    let text = if t.kind.is_agent() {
        match from {
            Some(Origin::Telegram(id)) => envelope::telegram(id, message),
            None => envelope::laptop(sender.as_deref(), reply_to, message),
        }
    } else {
        message.to_string()
    };

    let backend = ctx.backends.get(t.backend);
    backend.send(&t, &text)?;

    let from_label = match from {
        Some(Origin::Telegram(id)) => format!("telegram:{id}"),
        None => sender.clone().unwrap_or_else(|| "user".to_string()),
    };
    log(
        ctx,
        &LogEvent::Send {
            from: from_label,
            to: t.name.clone().unwrap_or_else(|| target.to_string()),
            to_pane: t.pane_id.clone(),
            preview: message.to_string(),
        },
    );

    if wait {
        // tmux: the backend returns "herdr only" (after delivery, D-9).
        backend.wait(&t, AgentState::Idle, DEFAULT_WAIT)?;
    }
    Ok(format!("Sent to {target} ({})", t.pane_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{AgentState, BackendKind};
    use crate::commands::testutil::Harness;

    fn setup() -> Harness {
        let h = Harness::herdr();
        h.add_name("team-leader", BackendKind::Herdr, "w1:p1", Kind::claude());
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h
    }

    #[test]
    fn registered_other_now_opencode_gets_envelope_and_is_persisted() {
        let h = Harness::herdr();
        h.add_name("test1", BackendKind::Herdr, "w1:p2", Kind::Other);
        h.backends.herdr.add_agent("w1:p2", "opencode", AgentState::Idle, None);
        send(&h.ctx(), "hi", "test1", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(None, None, "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
        assert_eq!(h.names().get("test1").unwrap().kind, Kind::agent("opencode"));
    }

    #[test]
    fn redetected_entry_renames_agent_and_rename_failure_does_not_fail_send() {
        let h = Harness::herdr();
        h.add_name("test1", BackendKind::Herdr, "w1:p2", Kind::Other);
        h.backends.herdr.add_agent("w1:p2", "opencode", AgentState::Idle, None);
        h.backends.herdr.fail_name.set(true);
        send(&h.ctx(), "hi", "test1", false, None).unwrap();
        assert!(h.backends.herdr.log.borrow().iter().any(|l| l == "name w1:p2 test1"));
        assert_eq!(h.backends.herdr.sends().len(), 1);
    }

    #[test]
    fn registered_other_stays_other_when_not_an_agent() {
        let h = Harness::herdr();
        h.add_name("t", BackendKind::Herdr, "w1:p2", Kind::Other);
        h.backends.herdr.add_pane("w1:p2", None);
        send(&h.ctx(), "hi", "t", false, None).unwrap();
        assert_eq!(h.backends.herdr.sends(), vec!["send w1:p2 hi".to_string()]);
        assert_eq!(h.names().get("t").unwrap().kind, Kind::Other);
    }

    #[test]
    fn claude_entry_is_never_downgraded() {
        let h = Harness::herdr();
        h.add_name("c", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_pane("w1:p2", None);
        send(&h.ctx(), "hi", "c", false, None).unwrap();
        assert_eq!(h.names().get("c").unwrap().kind, Kind::claude());
        assert!(h.backends.herdr.sends()[0].contains("COLONY MSG"));
    }

    #[test]
    fn raw_id_of_claude_pane_gets_envelope() {
        let h = Harness::herdr();
        h.backends.herdr.commands.borrow_mut().insert("w1:p9".into(), "claude".into());
        send(&h.ctx(), "hi", "w1:p9", false, None).unwrap();
        let want = format!("send w1:p9 {}", envelope::laptop(None, None, "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
    }

    #[test]
    fn named_sender_gets_laptop_envelope() {
        let h = setup();
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(Some("team-leader"), Some("team-leader"), "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
    }

    #[test]
    fn named_shell_sender_gets_no_instruction() {
        let h = Harness::herdr();
        h.add_name("me", BackendKind::Herdr, "w1:p1", Kind::Shell);
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let sends = h.backends.herdr.sends();
        assert!(sends[0].contains("From: me"), "{sends:?}");
        assert!(!sends[0].contains("Instruction"), "{sends:?}");
        assert!(!sends[0].contains("colony send"), "{sends:?}");
    }

    #[test]
    fn unnamed_sender_gets_from_user() {
        let h = Harness::herdr();
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let sends = h.backends.herdr.sends();
        assert!(sends[0].contains("From: user"), "{sends:?}");
        assert!(!sends[0].contains("Instruction"), "{sends:?}");
    }

    #[test]
    fn unregistered_opencode_sender_is_named_and_gets_instruction() {
        let h = Harness::herdr();
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_agent("w1:p1", "opencode", AgentState::Working, None);
        send(&h.ctx(), "PONG", "bo", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(Some("w1:p1"), Some("w1:p1"), "PONG"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
        let s = &h.backends.herdr.sends()[0];
        assert!(s.contains("From: w1:p1") && s.contains("Instruction"), "{s}");
    }

    #[test]
    fn unregistered_opencode_sender_with_title_name() {
        let h = Harness::herdr();
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_agent("w1:p1", "opencode", AgentState::Idle, Some("OC | oc-api"));
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(Some("oc-api"), Some("oc-api"), "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
    }

    #[test]
    fn unregistered_claude_sender_uses_rename_name() {
        let h = Harness::herdr();
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_claude("w1:p1", AgentState::Idle, Some("renamed"));
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(Some("renamed"), Some("renamed"), "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
    }

    #[test]
    fn unregistered_shell_sender_gets_no_instruction() {
        let h = Harness::herdr();
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        h.backends.herdr.add_pane("w1:p1", None);
        h.backends.herdr.commands.borrow_mut().insert("w1:p1".into(), "zsh".into());
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let s = &h.backends.herdr.sends()[0];
        assert!(s.contains("From: user") && !s.contains("Instruction"), "{s}");
    }

    #[test]
    fn unknown_pane_sender_is_user() {
        let h = Harness::new(&[]);
        h.add_name("bo", BackendKind::Herdr, "w1:p2", Kind::claude());
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let s = &h.backends.herdr.sends()[0];
        assert!(s.contains("From: user") && !s.contains("Instruction"), "{s}");
    }

    #[test]
    fn telegram_from_gives_telegram_envelope() {
        let h = setup();
        let o = Origin::Telegram("k3f9qa".to_string());
        send(&h.ctx(), "status?", "bo", false, Some(&o)).unwrap();
        let want = format!("send w1:p2 {}", envelope::telegram("k3f9qa", "status?"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
    }

    #[test]
    fn forwarded_keeps_same_reply_id() {
        let h = setup();
        // the caller (w1:p1) is the receiver session forwarding a Telegram message
        let o = Origin::Telegram("k3f9qa".to_string());
        send(&h.ctx(), "please check", "bo", false, Some(&o)).unwrap();
        let sends = h.backends.herdr.sends();
        assert!(sends[0].contains("reply-id k3f9qa"), "{sends:?}");
        assert!(sends[0].contains("colony telegram reply k3f9qa"), "{sends:?}");
    }

    #[test]
    fn shell_target_gets_raw_text() {
        let h = setup();
        h.add_name("sh", BackendKind::Herdr, "w1:p3", Kind::Shell);
        send(&h.ctx(), "ls -la", "sh", false, None).unwrap();
        assert_eq!(h.backends.herdr.sends(), vec!["send w1:p3 ls -la".to_string()]);
        assert!(!h.backends.herdr.sends()[0].contains("[COLONY MSG]"));
    }

    #[test]
    fn uses_stored_backend_not_env() {
        let h = setup();
        h.add_name("tw", BackendKind::Tmux, "%1", Kind::claude());
        send(&h.ctx(), "hi", "tw", false, None).unwrap();
        assert_eq!(h.backends.tmux.sends().len(), 1);
        assert!(h.backends.herdr.sends().is_empty());
    }

    #[test]
    fn wait_on_herdr_waits_idle() {
        let h = setup();
        send(&h.ctx(), "hi", "bo", true, None).unwrap();
        let log = h.backends.herdr.log.borrow().clone();
        assert!(log.iter().any(|l| l == "wait w1:p2 Idle 600s"), "{log:?}");
    }

    #[test]
    fn wait_on_tmux_is_herdr_only() {
        let h = setup();
        h.add_name("tw", BackendKind::Tmux, "%1", Kind::claude());
        let err = send(&h.ctx(), "hi", "tw", true, None).unwrap_err();
        assert_eq!(err.to_string(), "herdr only");
        // delivered before the wait failed (D-9)
        assert_eq!(h.backends.tmux.sends().len(), 1);
    }

    #[test]
    fn opencode_target_gets_envelope_and_opencode_sender_gets_reply_instruction() {
        let h = Harness::herdr();
        h.add_name("lead", BackendKind::Herdr, "w1:p1", Kind::agent("opencode"));
        h.add_name("oc", BackendKind::Herdr, "w1:p2", Kind::agent("opencode"));
        send(&h.ctx(), "hi", "oc", false, None).unwrap();
        let want = format!("send w1:p2 {}", envelope::laptop(Some("lead"), Some("lead"), "hi"));
        assert_eq!(h.backends.herdr.sends(), vec![want]);
        let o = Origin::Telegram("k3f9qa".to_string());
        send(&h.ctx(), "status?", "oc", false, Some(&o)).unwrap();
        assert_eq!(h.backends.herdr.sends()[1], format!("send w1:p2 {}", envelope::telegram("k3f9qa", "status?")));
    }

    #[test]
    fn raw_id_of_opencode_pane_gets_envelope() {
        let h = Harness::new(&[("TMUX", "/tmp/x,1,0")]);
        h.backends.tmux.commands.borrow_mut().insert("%9".into(), "opencode".into());
        send(&h.ctx(), "hi", "%9", false, None).unwrap();
        assert_eq!(h.backends.tmux.sends(), vec![format!("send %9 {}", envelope::laptop(None, None, "hi"))]);
    }

    #[test]
    fn send_logged_once() {
        let h = setup();
        send(&h.ctx(), "hi", "bo", false, None).unwrap();
        let log = h.log_text();
        assert_eq!(log.lines().filter(|l| l.contains(" SEND ")).count(), 1, "{log}");
        assert!(log.contains("from=team-leader to=bo pane=w1:p2"), "{log}");
    }

    #[test]
    fn unknown_target_errors_and_sends_nothing() {
        let h = setup();
        assert!(send(&h.ctx(), "hi", "ghost", false, None).is_err());
        assert!(h.backends.herdr.sends().is_empty());
    }
}
