//! The header's "MCP ON/OFF" switch: whether AI agents may model in Nodrix over MCP.
//!
//! Off by default. Turning it on does two things:
//!
//! * writes a small flag file, which `nodrix-cli mcp` checks before every
//!   tool call, so the server works only while the switch is on;
//! * connects the agents it finds: Claude Code (`claude mcp add`, user
//!   scope) and Codex (a `[mcp_servers.nodrix]` table in its config.toml).
//!
//! Turning it off removes the flag and both connections. Nothing listens on
//! the network either way: an agent starts `nodrix-cli mcp` itself and talks
//! to it over stdin/stdout.

use std::path::{Path, PathBuf};
use std::process::Command;

const NAME: &str = "nodrix";
const CODEX_TABLE: &str = "[mcp_servers.nodrix]";

/// Folder for Nodrix's own files (autosave, settings).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("nodrix")
}

fn flag_path() -> PathBuf {
    data_dir().join("agents-on")
}

/// Whether the switch is on.
pub fn enabled() -> bool {
    flag_path().exists()
}

/// What happened to one agent when the switch changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Done,
    NotInstalled,
    Failed(String),
}

/// Result of turning the switch on or off.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub on: bool,
    pub claude: Link,
    pub codex: Link,
    /// Set when the flag file itself could not be written or removed.
    pub error: Option<String>,
}

impl Outcome {
    /// One line for the status bar.
    pub fn summary(&self) -> String {
        if let Some(e) = &self.error {
            return format!("Couldn't change MCP: {e}");
        }
        let mut done = vec![];
        let mut failed = vec![];
        for (name, link) in [("Claude Code", &self.claude), ("Codex", &self.codex)] {
            match link {
                Link::Done => done.push(name),
                Link::Failed(e) => failed.push(format!("{name} ({e})")),
                Link::NotInstalled => {}
            }
        }
        let mut s = if self.on {
            match done.len() {
                0 => "MCP on · no Claude Code or Codex found; other MCP clients can run: nodrix-cli mcp".to_string(),
                _ => format!("MCP on · connected to {}. Restart the agent to see Nodrix", done.join(" and ")),
            }
        } else {
            match done.len() {
                0 => "MCP off · agents can't use Nodrix".to_string(),
                _ => format!("MCP off · disconnected from {}", done.join(" and ")),
            }
        };
        if !failed.is_empty() {
            s.push_str(&format!(" · couldn't update {}", failed.join(", ")));
        }
        s
    }

    pub fn is_error(&self) -> bool {
        self.error.is_some() || matches!(self.claude, Link::Failed(_)) || matches!(self.codex, Link::Failed(_))
    }
}

/// Turn agent access on or off. Slow (runs the `claude` command), so the app
/// calls it on a background thread.
pub fn set(on: bool) -> Outcome {
    let error = if on {
        std::fs::create_dir_all(data_dir()).and_then(|_| std::fs::write(flag_path(), b"on\n")).err()
    } else {
        match std::fs::remove_file(flag_path()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Some(e),
            _ => None,
        }
    }
    .map(|e| e.to_string());
    if error.is_some() {
        return Outcome { on: enabled(), claude: Link::NotInstalled, codex: Link::NotInstalled, error };
    }
    let cli = cli_path();
    Outcome { on, claude: claude_code(on, &cli), codex: codex(on, &cli), error: None }
}

/// `nodrix-cli.exe` next to the running program.
pub fn cli_path() -> PathBuf {
    let exe = if cfg!(windows) { "nodrix-cli.exe" } else { "nodrix-cli" };
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(exe)))
        .unwrap_or_else(|| PathBuf::from(exe))
}

// ---- Claude Code ------------------------------------------------------------

/// Run `claude <args>`; `None` when Claude Code is not installed.
fn claude(args: &[&str]) -> Option<std::process::Output> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        // Through cmd so `claude.cmd` (npm install) is found as well as
        // `claude.exe`; no console window flashes up.
        let mut c = Command::new("cmd");
        c.arg("/C").arg("claude").args(args).creation_flags(0x0800_0000);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("claude");
        c.args(args);
        c
    };
    let out = cmd.stdin(std::process::Stdio::null()).output().ok()?;
    // cmd.exe exits with 9009 when the command doesn't exist.
    (out.status.code() != Some(9009)).then_some(out)
}

fn claude_code(on: bool, cli: &Path) -> Link {
    // Remove first, so turning on replaces an older entry (e.g. another
    // install folder) instead of failing with "already exists".
    let Some(removed) = claude(&["mcp", "remove", "--scope", "user", NAME]) else {
        return Link::NotInstalled;
    };
    if !on {
        let msg = String::from_utf8_lossy(&removed.stderr).to_lowercase() + &String::from_utf8_lossy(&removed.stdout).to_lowercase();
        return if removed.status.success() || msg.contains("no ") || msg.contains("not found") {
            Link::Done
        } else {
            Link::Failed(first_line(&msg))
        };
    }
    let cli = cli.to_string_lossy();
    match claude(&["mcp", "add", "--scope", "user", NAME, "--", &cli, "mcp"]) {
        None => Link::NotInstalled,
        Some(o) if o.status.success() => Link::Done,
        Some(o) => Link::Failed(first_line(&(String::from_utf8_lossy(&o.stderr).into_owned() + &String::from_utf8_lossy(&o.stdout)))),
    }
}

fn first_line(s: &str) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("unknown error");
    l.chars().take(120).collect()
}

// ---- Codex ------------------------------------------------------------------

fn codex_dir() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(|h| PathBuf::from(h).join(".codex")))
        .filter(|d| d.is_dir())
}

fn codex(on: bool, cli: &Path) -> Link {
    let Some(dir) = codex_dir() else { return Link::NotInstalled };
    let path = dir.join("config.toml");
    let old = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Link::Failed(e.to_string()),
    };
    let new = codex_config(&old, on.then_some(cli));
    if new == old {
        return Link::Done;
    }
    match std::fs::write(&path, new) {
        Ok(()) => Link::Done,
        Err(e) => Link::Failed(e.to_string()),
    }
}

/// `config` with the Nodrix table removed, then (if `cli` is given) added
/// back at the end. Every other line is kept as it was.
pub fn codex_config(config: &str, cli: Option<&Path>) -> String {
    let mut out: Vec<&str> = vec![];
    let mut skipping = false;
    for line in config.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            skipping = t == CODEX_TABLE || t.starts_with("[mcp_servers.nodrix.");
        }
        if !skipping {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty() || l.trim() == "# Added by Nodrix (MCP switch)") {
        out.pop();
    }
    let mut s = out.join("\n");
    if let Some(cli) = cli {
        if !s.is_empty() {
            s.push_str("\n\n");
        }
        // A TOML literal string: backslashes in Windows paths stay as they are.
        s.push_str(&format!(
            "# Added by Nodrix (MCP switch)\n{CODEX_TABLE}\ncommand = '{}'\nargs = [\"mcp\"]",
            cli.to_string_lossy().replace('\'', "")
        ));
    }
    if !s.is_empty() {
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_table_is_added_replaced_and_removed() {
        let user = "model = \"o3\"\n\n[mcp_servers.other]\ncommand = \"x\"\n";
        let cli = Path::new(r"C:\Program Files\Nodrix\nodrix-cli.exe");
        let on = codex_config(user, Some(cli));
        assert!(on.starts_with(user));
        assert!(on.contains("[mcp_servers.nodrix]\ncommand = 'C:\\Program Files\\Nodrix\\nodrix-cli.exe'\nargs = [\"mcp\"]\n"));
        // Turning on again replaces, never duplicates.
        let again = codex_config(&on, Some(Path::new(r"D:\n\nodrix-cli.exe")));
        assert_eq!(again.matches(CODEX_TABLE).count(), 1);
        assert!(again.contains(r"D:\n\nodrix-cli.exe"));
        // Off restores the user's file exactly.
        assert_eq!(codex_config(&again, None), user);
        // A table after ours, and our sub-tables, are handled.
        let mixed = "[mcp_servers.nodrix]\ncommand = 'a'\n[mcp_servers.nodrix.env]\nX = \"1\"\n\n[profile]\nname = \"p\"\n";
        assert_eq!(codex_config(mixed, None), "[profile]\nname = \"p\"\n");
        assert_eq!(codex_config("", None), "");
    }
}
