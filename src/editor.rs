//! External editor and file-manager integration.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::Editor;

/// Open `path` in the configured editor at `line`. The TUI must be restored
/// before calling this and re-initialized afterwards.
pub fn open(path: &Path, line: usize, cfg: &Editor) -> Result<()> {
    let command = if !cfg.command.trim().is_empty() {
        cfg.command.trim().to_string()
    } else {
        first_non_empty([std::env::var("VISUAL").ok(), std::env::var("EDITOR").ok()])
            .unwrap_or_else(|| "vi".into())
    };

    let words = split_command(&command)?;
    let (program, command_args) = words.split_first().context("editor command is empty")?;
    let mut process = Command::new(program);
    process.args(command_args);

    let args = if cfg.args.is_empty() {
        vec!["+{line}".to_string(), "{file}".to_string()]
    } else {
        cfg.args.clone()
    };
    let file = path.display().to_string();
    let mut has_file = false;
    for arg in &args {
        if arg.contains("{file}") {
            has_file = true;
        }
        process.arg(
            arg.replace("{file}", &file)
                .replace("{line}", &line.to_string()),
        );
    }
    if !has_file {
        process.arg(path);
    }

    let status = process
        .status()
        .with_context(|| format!("running editor `{command}`"))?;
    if !status.success() {
        bail!("editor `{command}` exited with {status}");
    }
    Ok(())
}

fn split_command(command: &str) -> Result<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(active) => {
                if ch == active {
                    quote = None;
                } else if ch == '\\' && active == '"' {
                    match chars.peek().copied() {
                        Some(next @ ('"' | '\\' | '$' | '`' | '\n')) => {
                            chars.next();
                            if next != '\n' {
                                current.push(next);
                            }
                        }
                        _ => current.push('\\'),
                    }
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    has_token = true;
                }
                '\\' => match chars.next() {
                    Some(next) => {
                        current.push(next);
                        has_token = true;
                    }
                    None => {
                        current.push('\\');
                        has_token = true;
                    }
                },
                ch if ch.is_whitespace() => {
                    if has_token {
                        words.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                ch => {
                    current.push(ch);
                    has_token = true;
                }
            },
        }
    }
    if let Some(active) = quote {
        bail!("unterminated {active} quote in editor command `{command}`");
    }
    if has_token {
        words.push(current);
    }
    Ok(words)
}

fn first_non_empty(values: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    values
        .into_iter()
        .flatten()
        .find(|value| !value.trim().is_empty())
}

/// Reveal the asset in the platform file manager. Failures are reported in the
/// statusline; a missing file manager never breaks the session.
pub fn reveal(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .context("running `open -R`")?;
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .context("running explorer")?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = path.parent().unwrap_or(path);
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .context("running xdg-open")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_first_non_empty_editor() {
        assert_eq!(
            first_non_empty([Some("".into()), Some("nvim".into())]),
            Some("nvim".into())
        );
        assert_eq!(first_non_empty([None, None]), None);
    }

    #[test]
    fn split_command_honors_quotes_and_escapes() {
        assert_eq!(
            split_command(r#""/path/with space/editor" --flag "two words" 'single arg' esc\ ape"#)
                .unwrap(),
            vec![
                "/path/with space/editor",
                "--flag",
                "two words",
                "single arg",
                "esc ape"
            ]
        );
        assert_eq!(
            split_command(r#"editor "quoted \"value\" and \\" ''"#).unwrap(),
            vec!["editor", "quoted \"value\" and \\", ""]
        );
        assert!(split_command("editor 'unterminated").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn editor_command_quoted_executable_path_runs() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("my editor.sh");
        let output = dir.path().join("args.txt");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n",
                output.display()
            ),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&script, permissions).unwrap();

        let file = dir.path().join("note.md");
        std::fs::write(&file, "x").unwrap();
        let cfg = Editor {
            command: format!("'{}'", script.display()),
            args: Vec::new(),
        };
        open(&file, 12, &cfg).unwrap();
        let written = std::fs::read_to_string(&output).unwrap();
        assert_eq!(written, format!("+12\n{}\n", file.display()));
    }

    #[test]
    fn editor_argument_substitution_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file with space.md");
        std::fs::write(&path, "x").unwrap();
        let cfg = Editor {
            command: "sh".into(),
            args: vec![
                "-c".into(),
                "printf %s \"$1\" > \"$2\"".into(),
                "sh".into(),
                "{line}".into(),
                "{file}".into(),
            ],
        };
        open(&path, 7, &cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "7");
    }
}
