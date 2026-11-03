//! `colony agents`: the agent profiles in use.

use crate::agents::{self, Profiles, Source};
use crate::ctx::Ctx;
use anyhow::Result;

pub fn agents(ctx: &Ctx) -> Result<String> {
    Ok(table(agents::registry(), ctx.env.var("PATH").as_deref()))
}

/// One row per profile: name, tool, start command, installed (program on PATH),
/// verified, source.
pub fn table(reg: &Profiles, path: Option<&str>) -> String {
    let mut rows: Vec<[String; 6]> = vec![[
        "NAME".into(),
        "TOOL".into(),
        "COMMAND".into(),
        "INSTALLED".into(),
        "VERIFIED".into(),
        "SOURCE".into(),
    ]];
    for (p, src) in &reg.list {
        let mut cmd = vec![p.command.clone()];
        if !p.name_args.is_empty() {
            cmd.push(p.name_args.clone());
        }
        rows.push([
            p.name.clone(),
            p.tool.clone(),
            cmd.join(" "),
            if agents::on_path(p.program(), path) { "yes" } else { "no" }.into(),
            if p.verified { "yes" } else { "no" }.into(),
            match src {
                Source::BuiltIn => "built-in",
                Source::Overridden => "built-in+agents.json",
                Source::Custom => "agents.json",
            }
            .into(),
        ]);
    }
    let mut widths = [0usize; 6];
    for r in &rows {
        for (i, c) in r.iter().enumerate() {
            widths[i] = widths[i].max(c.chars().count());
        }
    }
    let mut out = String::new();
    for r in &rows {
        let mut line = String::new();
        for (i, c) in r.iter().enumerate() {
            line.push_str(c);
            if i + 1 < r.len() {
                line.push_str(&" ".repeat(widths[i] + 2 - c.chars().count()));
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn lists_builtin_and_custom_with_installed_and_verified() {
        let d = tempfile::tempdir().unwrap();
        let bin = d.path().join("opencode");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let reg = Profiles::from_json(r#"{"pi": {"command": "pi", "name_args": "-n {name}"}}"#).unwrap();
        let out = table(&reg, Some(d.path().to_str().unwrap()));
        let lines: Vec<Vec<&str>> = out.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(lines[0], ["NAME", "TOOL", "COMMAND", "INSTALLED", "VERIFIED", "SOURCE"]);
        assert!(out.contains("claude -n {name}"), "{out}");
        let row = |n: &str| lines.iter().find(|l| l[0] == n).unwrap().clone();
        assert_eq!(row("opencode")[row("opencode").len() - 3..], ["yes", "yes", "built-in"]);
        assert_eq!(row("codex")[row("codex").len() - 3..], ["no", "no", "built-in"]);
        assert_eq!(row("pi")[row("pi").len() - 3..], ["no", "no", "agents.json"]);
    }
}
