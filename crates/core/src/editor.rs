use std::env;
#[cfg(not(windows))]
use std::path::{Path, PathBuf};

/// Resolved external editor command and fixed leading arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl EditorCommand {
    /// Resolve the user's preferred external editor across Linux, macOS, and Windows.
    ///
    /// Order: `$VISUAL` -> `$EDITOR` -> platform fallbacks (`nano`, `vim`, `vi`, `micro`, `hx`
    /// on Unix; `notepad.exe` on Windows).
    pub fn resolve() -> Option<Self> {
        for var in ["VISUAL", "EDITOR"] {
            if let Ok(raw) = env::var(var)
                && let Some(cmd) = parse_editor_string(&raw)
            {
                return Some(cmd);
            }
        }

        #[cfg(windows)]
        {
            return Some(Self {
                program: "notepad.exe".to_string(),
                args: Vec::new(),
            });
        }

        #[cfg(not(windows))]
        {
            for candidate in ["nano", "vim", "nvim", "micro", "hx", "vi"] {
                if find_in_path(candidate).is_some() {
                    return Some(Self {
                        program: candidate.to_string(),
                        args: Vec::new(),
                    });
                }
            }
            None
        }
    }

    pub fn display_name(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// Split an editor environment variable like `code --wait` or `"C:\Program Files\...\ed.exe" -w`.
pub fn parse_editor_string(raw: &str) -> Option<EditorCommand> {
    let tokens = split_command_line(raw);
    let mut iter = tokens.into_iter();
    let program = iter.next()?;
    let args = iter.collect();
    Some(EditorCommand { program, args })
}

fn split_command_line(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

#[cfg(not(windows))]
fn find_in_path(program: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(not(windows))]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_editor_env_with_args_and_quotes() {
        let cmd = parse_editor_string("code --wait --new-window").unwrap();
        assert_eq!(cmd.program, "code");
        assert_eq!(cmd.args, vec!["--wait", "--new-window"]);

        let quoted = parse_editor_string("\"/usr/local/bin/my editor\" -n").unwrap();
        assert_eq!(quoted.program, "/usr/local/bin/my editor");
        assert_eq!(quoted.args, vec!["-n"]);

        assert!(parse_editor_string("   ").is_none());
    }
}
