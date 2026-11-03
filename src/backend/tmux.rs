//! tmux backend, matching the argv of the old Bash script (old-colony/colony).
//! Free text is passed as one argv element after `--` (verified live: `--` is
//! required when the text starts with `-`).

use super::runner::sv;
use super::{
    AgentState, Backend, BackendError, BackendKind, Direction, Kind, PaneInfo, PaneRef, Runner,
    await_ready,
};
use crate::agents::{Profile, StartOpts, Submit, Word, submit_of};
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

const TMUX: &str = "tmux";
const SEND_PAUSE: Duration = Duration::from_millis(300);
/// D-5: wait up to 30 s (60 x 0.5 s) for the pane to leave the shell.
const START_POLLS: u32 = 60;
const START_POLL_PAUSE: Duration = Duration::from_millis(500);
const TUI_RENDER_PAUSE: Duration = Duration::from_secs(1);
/// After the pane leaves the shell, look at the screen up to 10 x 0.5 s = 5 s.
const DIALOG_POLLS: u32 = 10;

/// A Claude screen (lowercased text), also in a narrow pane where the footer is cut to
/// `⏵⏵ bypass`: any footer marker, the banner, or the prompt box (a `❯` line next to a
/// horizontal rule). Never true on a startup dialog, which also draws a `❯` and rules.
/// The markers live in the built-in `claude` profile (`src/agents.rs`).
pub fn claude_ready(low: &str) -> bool {
    crate::agents::builtin("claude").ready(low)
}

pub struct Tmux<R: Runner> {
    runner: R,
    env_pane: Option<String>,
    /// Injectable so tests do not wait.
    sleep: Box<dyn Fn(Duration)>,
}

impl<R: Runner> Tmux<R> {
    pub fn new(runner: R, env_pane: Option<String>) -> Self {
        Self::with_sleep(runner, env_pane, Box::new(std::thread::sleep))
    }

    pub fn with_sleep(runner: R, env_pane: Option<String>, sleep: Box<dyn Fn(Duration)>) -> Self {
        Self {
            runner,
            env_pane,
            sleep,
        }
    }

    pub fn runner(&self) -> &R {
        &self.runner
    }

    fn tmux(&self, args: &[&str]) -> Result<String> {
        self.runner.run(TMUX, &sv(args))
    }

    /// OpenCode content sniff (D-10); a failed capture counts as "not OpenCode".
    fn looks_like_opencode(&self, pane: &str) -> bool {
        match self.tmux(&["capture-pane", "-p", "-t", pane]) {
            Ok(content) => {
                content.contains("OpenCode")
                    || content.contains("ctrl+p commands")
                    || content.contains("tab agents")
            }
            Err(_) => false,
        }
    }

    /// Old `wait_for_pane`: until the pane no longer runs a shell, then a
    /// short pause for the TUI to render. Proceeds after the timeout (warning).
    fn wait_for_pane(&self, pane: &str) {
        for _ in 0..START_POLLS {
            if let Ok(Some(cmd)) = self.pane_command(pane)
                && !is_shell(&cmd)
            {
                (self.sleep)(TUI_RENDER_PAUSE);
                return;
            }
            (self.sleep)(START_POLL_PAUSE);
        }
        eprintln!("Warning: pane {pane} still at shell after 30s, sending anyway");
    }
}

/// One `list-panes` call carries everything discovery needs. The title is last because
/// it is free text.
const LIST_FORMAT: &str =
    "#{pane_id}\t#{pane_pid}\t#{pane_current_command}\t#{host}\t#{host_short}\t#{pane_title}";

/// A title that is empty or only the host name (tmux's default) carries no information.
fn parse_pane_line(line: &str) -> Option<PaneInfo> {
    let mut f = line.splitn(6, '\t');
    let id = f.next()?.trim();
    if id.is_empty() {
        return None;
    }
    let pid = f.next().and_then(|p| p.trim().parse::<u32>().ok());
    let command = f.next().map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    let host = f.next().unwrap_or("").trim();
    let host_short = f.next().unwrap_or("").trim();
    let title = f
        .next()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != host && *t != host_short)
        .map(str::to_string);
    Some(PaneInfo {
        pane_id: id.to_string(),
        pid,
        command,
        title,
        ..Default::default()
    })
}

/// `pid` and its descendants (breadth first, at most `LIMIT` PIDs), from /proc.
fn process_tree(pid: u32) -> Vec<u32> {
    const LIMIT: usize = 32;
    let mut all = vec![pid];
    let mut i = 0;
    while i < all.len() && all.len() < LIMIT {
        let dir = format!("/proc/{}/task", all[i]);
        if let Ok(tasks) = std::fs::read_dir(dir) {
            for t in tasks.flatten() {
                if let Ok(kids) = std::fs::read_to_string(t.path().join("children")) {
                    all.extend(kids.split_whitespace().filter_map(|k| k.parse::<u32>().ok()));
                }
            }
        }
        i += 1;
    }
    all.truncate(LIMIT);
    all
}

fn is_shell(cmd: &str) -> bool {
    matches!(cmd, "zsh" | "bash" | "sh")
}

/// Always single-quotes `s` for a POSIX shell.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// D-6: keep the pane alive after the program exits.
pub fn wrap_cmd(cmd: &str) -> String {
    format!("zsh -c {}", shell_quote(&format!("{cmd}; exec zsh")))
}

/// The agent's command line for a shell: substituted words are always quoted.
fn agent_cmd(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| if w.subst { shell_quote(&w.text) } else { w.text.clone() })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Basename of the program and, for an interpreter (`node x/codex.js`), of its script.
fn proc_names(pid: u32) -> Vec<String> {
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    let mut out = Vec::new();
    if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
        out.push(comm.trim().to_string());
    }
    if let Ok(cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let args: Vec<String> = cmd
            .split(|b| *b == 0)
            .filter(|a| !a.is_empty())
            .take(2)
            .map(|a| String::from_utf8_lossy(a).into_owned())
            .collect();
        for a in args {
            let b = base(&a);
            // `codex.js` -> `codex`
            let stem = b.split('.').next().unwrap_or(&b).to_string();
            out.push(b);
            out.push(stem);
        }
    }
    out
}

impl<R: Runner> Backend for Tmux<R> {
    fn kind(&self) -> BackendKind {
        BackendKind::Tmux
    }

    fn current_pane(&self) -> Result<String> {
        if let Some(p) = &self.env_pane {
            return Ok(p.clone());
        }
        // No -t: tmux falls back to the session's ACTIVE pane (old script comment).
        Ok(self.tmux(&["display-message", "-p", "#{pane_id}"])?.trim().to_string())
    }

    fn list_panes(&self) -> Result<Vec<PaneInfo>> {
        let out = self.tmux(&["list-panes", "-a", "-F", LIST_FORMAT])?;
        Ok(out.lines().filter_map(parse_pane_line).collect())
    }

    fn split(&self, from_pane: &str, dir: Direction, cwd: Option<&Path>) -> Result<String> {
        let flag = match dir {
            Direction::Right => "-h",
            Direction::Down => "-v",
        };
        let cwd = cwd.map(|p| p.to_string_lossy().into_owned());
        let mut args = vec![
            "split-window", flag, "-d", "-P", "-F", "#{pane_id}", "-t", from_pane,
        ];
        if let Some(c) = cwd.as_deref() {
            args.push("-c");
            args.push(c);
        }
        Ok(self.tmux(&args)?.trim().to_string())
    }

    fn split_column(&self, lead: &str, column: &[String], cwd: Option<&Path>) -> Result<String> {
        let cwd = cwd.map(|p| p.to_string_lossy().into_owned());
        let (target, flag, size): (&str, &str, &[&str]) = match column.last() {
            None => (lead, "-h", &["-l", "50%"]),
            Some(last) => (last.as_str(), "-v", &[]),
        };
        let mut args = vec!["split-window", flag, "-d", "-P", "-F", "#{pane_id}", "-t", target];
        args.extend_from_slice(size);
        if let Some(c) = cwd.as_deref() {
            args.push("-c");
            args.push(c);
        }
        let new = self.tmux(&args)?.trim().to_string();
        if !column.is_empty() {
            // Spreads the new pane and its vertical siblings (the column) evenly; the
            // lead is in another branch of the layout tree and is not touched.
            // Best effort: the pane exists already.
            let _ = self.tmux(&["select-layout", "-E", "-t", new.as_str()]);
        }
        Ok(new)
    }

    /// The new pane from `split` holds a plain shell; `respawn-pane -k` replaces
    /// it with the wrapped command (the pane keeps its start directory).
    fn run_program(&self, pane: &str, cmd: &str) -> Result<()> {
        let wrapped = wrap_cmd(cmd);
        self.tmux(&["respawn-pane", "-k", "-t", pane, wrapped.as_str()]).map(|_| ())
    }

    fn start_agent(&self, pane: &str, name: &str, profile: &Profile, opts: &StartOpts) -> Result<()> {
        self.run_program(pane, &agent_cmd(&profile.argv(name, opts)))?;
        self.wait_for_pane(pane);
        // Never type into a startup dialog: poll the screen until a dialog or a
        // ready screen shows. A dialog, or no ready screen in time, fails closed.
        await_ready(
            profile,
            pane,
            name,
            DIALOG_POLLS,
            START_POLL_PAUSE,
            || self.tmux(&["capture-pane", "-p", "-t", pane]),
            &*self.sleep,
        )
    }

    fn name_agent(&self, _pane: &str, _name: &str) -> Result<()> {
        Ok(())
    }

    fn send(&self, target: &PaneRef, text: &str) -> Result<()> {
        let pane = target.pane_id.as_str();
        let paste = match &target.kind {
            Kind::Agent(a) => submit_of(a) == Submit::PasteBuffer,
            // A pane not known as an agent: sniff for OpenCode (D-10).
            _ => self.looks_like_opencode(pane),
        };
        if paste {
            self.tmux(&["set-buffer", "--", text])?;
            self.tmux(&["paste-buffer", "-p", "-t", pane])?;
        } else {
            self.tmux(&["send-keys", "-l", "-t", pane, "--", text])?;
        }
        (self.sleep)(SEND_PAUSE);
        self.tmux(&["send-keys", "-t", pane, "Enter"]).map(|_| ())
    }

    fn read(&self, target: &PaneRef, lines: usize) -> Result<String> {
        let start = format!("-{lines}");
        let out = self.tmux(&["capture-pane", "-p", "-t", target.pane_id.as_str(), "-S", start.as_str()])?;
        let all: Vec<&str> = out.lines().collect();
        // capture-pane pads the visible area with blank lines; drop the trailing ones.
        let end = all.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
        let kept = &all[..end];
        let from = kept.len().saturating_sub(lines);
        Ok(kept[from..].join("\n"))
    }

    fn wait(&self, _target: &PaneRef, _until: AgentState, _timeout: Duration) -> Result<()> {
        Err(BackendError::HerdrOnly.into())
    }

    fn close(&self, pane: &str) -> Result<()> {
        self.tmux(&["kill-pane", "-t", pane]).map(|_| ())
    }

    fn agent_status(&self, _target: &PaneRef) -> Result<Option<AgentState>> {
        Ok(None)
    }

    fn screen(&self, pane: &str) -> Option<String> {
        self.tmux(&["capture-pane", "-p", "-t", pane]).ok()
    }

    fn pane_processes(&self, pane: &PaneInfo) -> Vec<String> {
        pane.pid.map(process_tree).unwrap_or_default().into_iter().flat_map(proc_names).collect()
    }

    fn claude_pids(&self, pane: &PaneInfo) -> Vec<u32> {
        pane.pid.map(process_tree).unwrap_or_default()
    }

    fn pane_command(&self, pane: &str) -> Result<Option<String>> {
        let out = self.tmux(&["display-message", "-t", pane, "-p", "#{pane_current_command}"])?;
        let cmd = out.trim();
        Ok(if cmd.is_empty() { None } else { Some(cmd.to_string()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::FakeRunner;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    fn claude() -> &'static Profile {
        crate::agents::builtin("claude")
    }

    fn bypass(b: bool) -> StartOpts {
        StartOpts { bypass: b, ..Default::default() }
    }

    fn tmux() -> Tmux<FakeRunner> {
        Tmux::with_sleep(FakeRunner::new(), Some("%1".to_string()), Box::new(|_| {}))
    }

    fn target(kind: Kind, pane: &str) -> PaneRef {
        PaneRef {
            backend: BackendKind::Tmux,
            pane_id: pane.to_string(),
            name: Some("bo".to_string()),
            kind,
        }
    }

    #[test]
    fn split_right_is_h() {
        let t = tmux();
        t.runner().push_ok("%5\n");
        assert_eq!(t.split("%1", Direction::Right, None).unwrap(), "%5");
        assert_eq!(
            t.runner().calls(),
            vec![sv(&[
                "tmux", "split-window", "-h", "-d", "-P", "-F", "#{pane_id}", "-t", "%1"
            ])]
        );
    }

    #[test]
    fn split_column_first_is_h_50_from_lead() {
        let t = tmux();
        t.runner().push_ok("%5\n");
        assert_eq!(t.split_column("%1", &[], None).unwrap(), "%5");
        assert_eq!(
            t.runner().calls(),
            vec![sv(&[
                "tmux", "split-window", "-h", "-d", "-P", "-F", "#{pane_id}", "-t", "%1", "-l", "50%"
            ])]
        );
    }

    #[test]
    fn split_column_next_is_v_below_last_then_equalised() {
        let t = tmux();
        t.runner().push_ok("%7\n");
        let col = vec!["%5".to_string(), "%6".to_string()];
        assert_eq!(t.split_column("%1", &col, None).unwrap(), "%7");
        assert_eq!(
            t.runner().calls(),
            vec![
                sv(&["tmux", "split-window", "-v", "-d", "-P", "-F", "#{pane_id}", "-t", "%6"]),
                sv(&["tmux", "select-layout", "-E", "-t", "%7"]),
            ]
        );
    }

    #[test]
    fn split_down_is_v() {
        let t = tmux();
        t.runner().push_ok("%6\n");
        t.split("%1", Direction::Down, None).unwrap();
        assert_eq!(t.runner().calls()[0][2], "-v");
    }

    #[test]
    fn split_with_cwd_passes_c() {
        let t = tmux();
        t.runner().push_ok("%7\n");
        let dir = PathBuf::from("/x/y");
        t.split("%1", Direction::Right, Some(&dir)).unwrap();
        let call = &t.runner().calls()[0];
        assert_eq!(&call[call.len() - 2..], &sv(&["-c", "/x/y"])[..]);
    }

    #[test]
    fn spawn_cmd_is_wrapped_in_zsh() {
        let t = tmux();
        t.run_program("%5", "htop").unwrap();
        assert_eq!(
            t.runner().calls(),
            vec![sv(&["tmux", "respawn-pane", "-k", "-t", "%5", "zsh -c 'htop; exec zsh'"])]
        );
        assert_eq!(wrap_cmd("echo 'a b'"), "zsh -c 'echo '\\''a b'\\''; exec zsh'");
    }

    #[test]
    fn start_claude_runs_wrapped_claude_then_waits_for_non_shell() {
        let slept = Rc::new(RefCell::new(Vec::new()));
        let rec = slept.clone();
        let t = Tmux::with_sleep(
            FakeRunner::new(),
            None,
            Box::new(move |d| rec.borrow_mut().push(d)),
        );
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("zsh\n"); // still a shell
        t.runner().push_ok("claude\n"); // started
        t.runner().push_ok("> \n  ? for shortcuts\n"); // capture-pane: ready screen
        t.start_agent("%5", "bo", claude(), &bypass(true)).unwrap();
        let calls = t.runner().calls();
        assert_eq!(
            calls[0],
            sv(&[
                "tmux", "respawn-pane", "-k", "-t", "%5",
                "zsh -c 'claude -n '\\''bo'\\'' --dangerously-skip-permissions; exec zsh'"
            ])
        );
        assert_eq!(calls.len(), 4);
        assert_eq!(calls[3], sv(&["tmux", "capture-pane", "-p", "-t", "%5"]));
        assert_eq!(
            *slept.borrow(),
            vec![START_POLL_PAUSE, TUI_RENDER_PAUSE]
        );
    }

    fn dialog_start(screen: &str) -> Result<()> {
        let t = tmux();
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("claude\n");
        t.runner().push_ok(screen);
        let r = t.start_agent("%5", "bo", claude(), &bypass(false));
        assert!(!t.runner().calls().iter().any(|c| c.contains(&"send-keys".to_string())));
        r
    }

    #[test]
    fn truncated_footer_is_ready() {
        let screen = "\u{2590}\u{259b}\u{2588}\u{2588}\u{2588}\n\
            \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500} bo \u{2500}\n\
            \u{276f} Try \"re\n\
            \u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n\
            colony git:(ma\u{2026}\n\
            \u{23f5}\u{23f5} bypass\n";
        let t = tmux();
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("claude\n");
        t.runner().push_ok(screen);
        t.start_agent("%5", "bo", claude(), &bypass(true)).unwrap();
        assert!(!t.runner().calls().iter().any(|c| c.contains(&"send-keys".to_string())));
        assert!(claude_ready("\u{23f5}\u{23f5} bypass"));
        assert!(claude_ready("\u{276f} try\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}"));
    }

    #[test]
    fn dialog_with_prompt_glyph_is_not_ready() {
        let s = "do you trust the files in this folder?\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n\u{276f} 1. yes\n";
        assert!(!claude_ready(s));
        assert!(!claude_ready("user@host \u{276f} ls\n"));
    }

    #[test]
    fn screen_is_claude_captures_pane() {
        let t = tmux();
        t.runner().push_ok("\u{23f5}\u{23f5} bypass\n");
        assert!(t.screen_is_claude("%5"));
        t.runner().push_ok("$ ls\n");
        assert!(!t.screen_is_claude("%5"));
        assert_eq!(t.runner().calls()[0], sv(&["tmux", "capture-pane", "-p", "-t", "%5"]));
    }

    #[test]
    fn bypass_footer_alone_is_not_a_dialog() {
        let t = tmux();
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("claude\n");
        t.runner().push_ok("> \n  bypass permissions on (shift+tab to cycle)\n");
        t.start_agent("%5", "bo", claude(), &bypass(true)).unwrap();
    }

    #[test]
    fn dialog_on_second_poll_errors_without_typing() {
        let t = tmux();
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("claude\n");
        t.runner().push_ok(""); // blank first capture
        t.runner().push_ok("Do you trust the files in this folder?\n1. Yes\n");
        let e = t.start_agent("%5", "bo", claude(), &bypass(false)).unwrap_err();
        assert!(format!("{e:#}").contains("colony register bo %5"));
        assert!(!t.runner().calls().iter().any(|c| c.contains(&"send-keys".to_string())));
    }

    #[test]
    fn start_claude_trust_dialog_errors_without_typing() {
        let e = dialog_start("Do you trust the files in this folder?\n1. Yes\n").unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("Claude in pane %5 is waiting for you to accept"), "{m}");
        assert!(m.contains("colony register bo %5"), "{m}");
    }

    #[test]
    fn start_claude_bypass_dialog_errors_without_typing() {
        let e = dialog_start("WARNING: Bypass Permissions mode\n1. No, exit\n2. Yes, I accept\n").unwrap_err();
        assert!(format!("{e:#}").contains("colony register bo %5"));
    }

    #[test]
    fn send_plain_uses_send_keys_literal_then_enter() {
        let t = tmux();
        t.send(&target(Kind::claude(), "%5"), "hello world").unwrap();
        assert_eq!(
            t.runner().calls(),
            vec![
                sv(&["tmux", "send-keys", "-l", "-t", "%5", "--", "hello world"]),
                sv(&["tmux", "send-keys", "-t", "%5", "Enter"]),
            ]
        );
    }

    #[test]
    fn send_opencode_uses_paste_buffer() {
        let t = tmux();
        t.runner().push_ok("OpenCode ... ctrl+p commands\n"); // capture-pane
        t.send(&target(Kind::Other, "%5"), "hi").unwrap();
        assert_eq!(
            t.runner().calls(),
            vec![
                sv(&["tmux", "capture-pane", "-p", "-t", "%5"]),
                sv(&["tmux", "set-buffer", "--", "hi"]),
                sv(&["tmux", "paste-buffer", "-p", "-t", "%5"]),
                sv(&["tmux", "send-keys", "-t", "%5", "Enter"]),
            ]
        );
    }

    #[test]
    fn send_to_opencode_agent_pastes_without_sniffing() {
        let t = tmux();
        t.send(&target(Kind::agent("opencode"), "%5"), "hi\nthere").unwrap();
        assert_eq!(
            t.runner().calls(),
            vec![
                sv(&["tmux", "set-buffer", "--", "hi\nthere"]),
                sv(&["tmux", "paste-buffer", "-p", "-t", "%5"]),
                sv(&["tmux", "send-keys", "-t", "%5", "Enter"]),
            ]
        );
    }

    #[test]
    fn start_codex_trust_dialog_errors_without_typing() {
        let t = tmux();
        t.runner().push_ok(""); // respawn-pane
        t.runner().push_ok("codex\n");
        t.runner().push_ok("You are in /x\n\nDo you trust the contents of this directory?\n1. Yes, continue\n");
        let p = crate::agents::builtin("codex");
        let e = t.start_agent("%5", "cx", p, &bypass(true)).unwrap_err();
        let m = format!("{e:#}");
        assert!(m.contains("Codex CLI in pane %5 is waiting for you to accept the folder-trust prompt"), "{m}");
        assert!(m.contains("colony register cx %5"), "{m}");
        assert_eq!(
            t.runner().calls()[0],
            sv(&["tmux", "respawn-pane", "-k", "-t", "%5", "zsh -c 'codex --dangerously-bypass-approvals-and-sandbox; exec zsh'"])
        );
        assert!(!t.runner().calls().iter().any(|c| c.contains(&"send-keys".to_string())));
        // The same screen is not a dialog for Claude: it is just not ready.
        assert_eq!(crate::agents::builtin("claude").dialog("do you trust the contents of this directory?"), None);
    }

    #[test]
    fn send_shell_without_opencode_uses_literal_keys() {
        let t = tmux();
        t.runner().push_ok("user@host $ \n"); // capture-pane
        t.send(&target(Kind::Shell, "%5"), "ls").unwrap();
        let calls = t.runner().calls();
        assert_eq!(calls[1], sv(&["tmux", "send-keys", "-l", "-t", "%5", "--", "ls"]));
        assert_eq!(calls.len(), 3);
    }

    #[test]
    fn read_limits_to_n_lines() {
        let t = tmux();
        t.runner().push_ok("1\n2\n3\n4\n5\n\n\n");
        assert_eq!(t.read(&target(Kind::claude(), "%5"), 2).unwrap(), "4\n5");
        assert_eq!(
            t.runner().calls(),
            vec![sv(&["tmux", "capture-pane", "-p", "-t", "%5", "-S", "-2"])]
        );
    }

    #[test]
    fn wait_is_herdr_only() {
        let t = tmux();
        let err = t
            .wait(&target(Kind::claude(), "%5"), AgentState::Idle, Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(err.to_string(), "herdr only");
        assert!(matches!(err.downcast_ref::<BackendError>(), Some(BackendError::HerdrOnly)));
    }

    #[test]
    fn agent_status_is_none() {
        let t = tmux();
        assert_eq!(t.agent_status(&target(Kind::claude(), "%5")).unwrap(), None);
        assert!(t.runner().calls().is_empty());
    }

    #[test]
    fn close_and_list_and_current_argv() {
        let t = tmux();
        t.runner().push_ok("%1\t10\tzsh\tbox\tbox\tbox\n%2\t11\tclaude\tbox\tbox\t\u{2733} report-server\n");
        let panes = t.list_panes().unwrap();
        assert_eq!(panes.iter().map(|p| p.pane_id.as_str()).collect::<Vec<_>>(), ["%1", "%2"]);
        assert_eq!(panes[0].title, None);
        assert_eq!(panes[0].command.as_deref(), Some("zsh"));
        assert_eq!(panes[1].pid, Some(11));
        assert_eq!(panes[1].title.as_deref(), Some("\u{2733} report-server"));
        t.close("%2").unwrap();
        assert_eq!(
            t.runner().calls(),
            vec![
                sv(&["tmux", "list-panes", "-a", "-F", LIST_FORMAT]),
                sv(&["tmux", "kill-pane", "-t", "%2"]),
            ]
        );
        assert_eq!(t.current_pane().unwrap(), "%1");
    }

    #[test]
    fn current_pane_falls_back_to_display_message() {
        let t = Tmux::with_sleep(FakeRunner::new(), None, Box::new(|_| {}));
        t.runner().push_ok("%9\n");
        assert_eq!(t.current_pane().unwrap(), "%9");
        assert_eq!(
            t.runner().calls(),
            vec![sv(&["tmux", "display-message", "-p", "#{pane_id}"])]
        );
    }

    #[test]
    fn tmux_send_passes_tricky_text_verbatim() {
        let text = "-x \"q\" $HOME `id`\nline2";
        let t = tmux();
        t.send(&target(Kind::claude(), "%5"), text).unwrap();
        let call = &t.runner().calls()[0];
        assert_eq!(call.last().unwrap(), text);
        // `--` comes right before the text so a leading `-` is not a flag.
        assert_eq!(call[call.len() - 2], "--");
    }
}
