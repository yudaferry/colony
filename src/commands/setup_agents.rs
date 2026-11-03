//! `colony setup-agents [--agent X] [--rules]`: installs the colony skill for agents that
//! do not see it yet and, with `--rules`, appends a short colony section to rules files
//! that already exist (a rules file is never created: OpenCode, for one, reads
//! `~/.claude/CLAUDE.md` only while `~/.config/opencode/AGENTS.md` is absent).

use crate::agents::{self, Profile, Profiles, expand};
use crate::ctx::Ctx;
use anyhow::{Context, Result, anyhow};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The skill, embedded at build time (identical to `skills/colony/SKILL.md`).
pub const SKILL: &str = include_str!("../../skills/colony/SKILL.md");
/// Shared skill directory (read by OpenCode, Codex and other tools).
pub const SHARED_SKILLS: &str = "~/.agents/skills";
/// First line of the rules section; its presence means "already added".
pub const RULES_MARKER: &str = "<!-- colony -->";

pub const RULES_SECTION: &str = "\n<!-- colony -->\n## colony\n\n\
This machine runs colony: several coding-agent sessions (Claude Code, OpenCode, Codex, ...) \
work in herdr or tmux panes and message each other. When a block between `[COLONY MSG]` and \
`[/COLONY MSG]` arrives, follow its `Instruction:` line: reply with `colony send \"<reply>\" <name>`, \
or for a Telegram message with `colony telegram reply <id> \"<answer>\"` (never in the terminal). \
The colony skill has the details; `colony --help` lists the commands.\n";

pub fn setup_agents(ctx: &Ctx, only: Option<&str>, rules: bool) -> Result<String> {
    let home = ctx
        .env
        .var("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow!("HOME is not set"))?;
    run(agents::registry(), Path::new(&home), only, rules)
}

fn skill_file(dir: &Path) -> PathBuf {
    dir.join("colony").join("SKILL.md")
}

fn has_identical(dir: &Path) -> bool {
    std::fs::read_to_string(skill_file(dir)).is_ok_and(|t| t == SKILL)
}

/// Writes the skill into `dir/colony/SKILL.md`; returns "installed" or "updated".
fn install(dir: &Path) -> Result<&'static str> {
    let file = skill_file(dir);
    let existed = file.exists();
    let parent = file.parent().expect("skill dir");
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let tmp = parent.join(format!(".SKILL.md.tmp.{}", std::process::id()));
    std::fs::write(&tmp, SKILL).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &file).with_context(|| format!("writing {}", file.display()))?;
    Ok(if existed { "updated" } else { "installed" })
}

fn show(home: &Path, p: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// The work of `setup-agents` against `home` (tests pass a temporary directory).
pub fn run(reg: &Profiles, home: &Path, only: Option<&str>, rules: bool) -> Result<String> {
    let profiles: Vec<&Profile> = match only {
        Some(n) => vec![reg.get(n).ok_or_else(|| agents::unknown(n))?],
        None => reg.iter().collect(),
    };
    let mut out: Vec<String> = Vec::new();

    let shared = expand(home, SHARED_SKILLS);
    if has_identical(&shared) {
        out.push(format!("skill: {} already up to date", show(home, &skill_file(&shared))));
    } else {
        let what = install(&shared)?;
        out.push(format!("skill: {what} {}", show(home, &skill_file(&shared))));
    }

    for p in &profiles {
        let dirs: Vec<PathBuf> = p.skill_dirs.iter().map(|d| expand(home, d)).collect();
        let Some(first) = dirs.first() else {
            out.push(format!("{}: no skill directory known; skipped", p.name));
            continue;
        };
        if let Some(seen) = dirs.iter().find(|d| has_identical(d)) {
            out.push(format!("{}: already sees the skill in {}", p.name, show(home, &skill_file(seen))));
            continue;
        }
        let what = install(first)?;
        out.push(format!("{}: {what} {}", p.name, show(home, &skill_file(first))));
    }

    if rules {
        let mut done: Vec<PathBuf> = Vec::new();
        for p in &profiles {
            let Some(rf) = p.rules_file.as_deref() else {
                out.push(format!("{}: no rules file known; skipped", p.name));
                continue;
            };
            let path = expand(home, rf);
            if done.contains(&path) {
                continue;
            }
            done.push(path.clone());
            let shown = show(home, &path);
            if !path.is_file() {
                let mut line = format!("{}: {shown} does not exist; not created", p.name);
                if p.name == "opencode" {
                    line.push_str(" (creating it would stop OpenCode reading ~/.claude/CLAUDE.md)");
                }
                out.push(line);
                continue;
            }
            let text = std::fs::read_to_string(&path).with_context(|| format!("reading {shown}"))?;
            if text.contains(RULES_MARKER) {
                out.push(format!("{}: {shown} already has a colony section", p.name));
                continue;
            }
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .with_context(|| format!("opening {shown}"))?;
            f.write_all(RULES_SECTION.as_bytes()).with_context(|| format!("writing {shown}"))?;
            out.push(format!("{}: appended a colony section to {shown}", p.name));
        }
    } else {
        out.push("rules files: not touched (add --rules to append a colony section to existing ones)".into());
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(p: PathBuf) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn embedded_skill_matches_repo_copy() {
        let repo = include_str!("../../skills/colony/SKILL.md");
        assert_eq!(SKILL, repo);
        assert!(SKILL.starts_with("---\nname: colony"));
    }

    #[test]
    fn copies_then_skips_identical_copies() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        let reg = Profiles::builtin();
        let out = run(&reg, h, None, false).unwrap();
        assert!(out.contains("skill: installed ~/.agents/skills/colony/SKILL.md"), "{out}");
        assert!(out.contains("claude: installed ~/.claude/skills/colony/SKILL.md"), "{out}");
        // OpenCode and Codex read ~/.agents/skills: no second copy
        assert!(out.contains("opencode: already sees the skill in ~/.claude/skills/colony/SKILL.md"), "{out}");
        assert!(out.contains("codex: already sees the skill"), "{out}");
        assert!(!h.join(".config/opencode/skills").exists());
        assert_eq!(read(h.join(".claude/skills/colony/SKILL.md")), SKILL);

        let again = run(&reg, h, None, false).unwrap();
        assert!(again.contains("skill: ~/.agents/skills/colony/SKILL.md already up to date"), "{again}");
        assert!(again.contains("claude: already sees the skill"), "{again}");

        // an outdated copy is replaced
        std::fs::write(h.join(".claude/skills/colony/SKILL.md"), "old").unwrap();
        let upd = run(&reg, h, Some("claude"), false).unwrap();
        assert!(upd.contains("claude: updated ~/.claude/skills/colony/SKILL.md"), "{upd}");
        assert!(!upd.contains("opencode"), "{upd}");
        assert!(run(&reg, h, Some("nope"), false).unwrap_err().to_string().contains("unknown agent 'nope'"));
    }

    #[test]
    fn rules_appended_only_to_existing_files_and_once() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        std::fs::create_dir_all(h.join(".claude")).unwrap();
        std::fs::write(h.join(".claude/CLAUDE.md"), "# mine\n").unwrap();
        let reg = Profiles::builtin();
        let out = run(&reg, h, None, true).unwrap();
        assert!(out.contains("claude: appended a colony section to ~/.claude/CLAUDE.md"), "{out}");
        assert!(out.contains("opencode: ~/.config/opencode/AGENTS.md does not exist; not created"), "{out}");
        assert!(out.contains("stop OpenCode reading ~/.claude/CLAUDE.md"), "{out}");
        assert!(out.contains("codex: ~/.codex/AGENTS.md does not exist; not created"), "{out}");
        assert!(!h.join(".config/opencode/AGENTS.md").exists());
        assert!(!h.join(".codex").exists());
        let text = read(h.join(".claude/CLAUDE.md"));
        assert!(text.starts_with("# mine\n") && text.contains(RULES_MARKER), "{text}");
        let again = run(&reg, h, None, true).unwrap();
        assert!(again.contains("already has a colony section"), "{again}");
        assert_eq!(read(h.join(".claude/CLAUDE.md")), text);
    }

    #[test]
    fn without_rules_flag_rules_files_untouched() {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        std::fs::create_dir_all(h.join(".claude")).unwrap();
        std::fs::write(h.join(".claude/CLAUDE.md"), "# mine\n").unwrap();
        let out = run(&Profiles::builtin(), h, None, false).unwrap();
        assert!(out.contains("rules files: not touched"), "{out}");
        assert_eq!(read(h.join(".claude/CLAUDE.md")), "# mine\n");
    }
}
