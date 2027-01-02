use statusboard_domain::AgentId;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct DetectedEditor {
    pub name: String,
    pub available: bool,
}

#[derive(Debug, Clone)]
pub struct LocalToolsStatus {
    pub has_windows_terminal: bool,
    pub has_pwsh: bool,
    pub has_claude_cli: bool,
    pub has_codex_cli: bool,
    pub has_opencode_cli: bool,
    pub editors: Vec<DetectedEditor>,
}

#[derive(Debug, Clone)]
pub struct ActionFeedback {
    pub ok: bool,
    pub message: String,
    pub command: Option<String>,
}

/// Strict allowlist validator for session IDs before passing to external CLI commands.
pub fn validate_session_id(session_id: &str) -> Result<&str, String> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("Invalid session identifier length".to_string());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("Session identifier contains unsupported characters".to_string());
    }
    Ok(trimmed)
}

/// Safely quote a literal string for PowerShell single-quoted argument passing
/// (no variable expansion, no subexpressions, no escape interpretation).
pub fn ps_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "''"))
}

fn find_on_path(candidates: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        for name in candidates {
            let full = dir.join(name);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

fn find_windows_terminal() -> Option<PathBuf> {
    if let Some(p) = find_on_path(&["wt.exe"]) {
        return Some(p);
    }
    if let Some(local) = dirs::data_local_dir() {
        let candidate = local.join("Microsoft").join("WindowsApps").join("wt.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_pwsh() -> Option<PathBuf> {
    find_on_path(&["pwsh.exe"])
}

fn find_claude_cli() -> Option<(PathBuf, bool)> {
    if let Some(p) = find_on_path(&["claude.exe", "claude.cmd", "claude"]) {
        return Some((p, true));
    }
    if let Some(home) = dirs::home_dir() {
        for rel in [
            home.join(".local").join("bin").join("claude.exe"),
            home.join(".claude").join("local").join("claude.exe"),
        ] {
            if rel.is_file() {
                return Some((rel, false));
            }
        }
    }
    if let Some(roaming) = dirs::config_dir() {
        let npm_cmd = roaming.join("npm").join("claude.cmd");
        if npm_cmd.is_file() {
            return Some((npm_cmd, false));
        }
    }
    None
}

fn find_codex_cli() -> Option<(PathBuf, bool)> {
    if let Some(p) = find_on_path(&["codex.exe", "codex.cmd", "codex"]) {
        return Some((p, true));
    }
    if let Some(roaming) = dirs::config_dir() {
        let npm_cmd = roaming.join("npm").join("codex.cmd");
        if npm_cmd.is_file() {
            return Some((npm_cmd, false));
        }
    }
    None
}

fn find_opencode_cli() -> Option<(PathBuf, bool)> {
    if let Some(p) = find_on_path(&["opencode.exe", "opencode.cmd", "opencode"]) {
        return Some((p, true));
    }
    if let Some(home) = dirs::home_dir() {
        let local_bin = home.join(".opencode").join("bin").join("opencode.exe");
        if local_bin.is_file() {
            return Some((local_bin, false));
        }
    }
    None
}

fn find_editor_binary(editor_id: &str) -> Option<PathBuf> {
    let local = dirs::data_local_dir();
    match editor_id {
        "vscode" => {
            if let Some(ref l) = local {
                let exe = l
                    .join("Programs")
                    .join("Microsoft VS Code")
                    .join("Code.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
            let prog = PathBuf::from(r"C:\Program Files\Microsoft VS Code\Code.exe");
            if prog.is_file() {
                return Some(prog);
            }
            find_on_path(&["code.exe", "code.cmd"])
        }
        "cursor" => {
            if let Some(ref l) = local {
                let exe = l.join("Programs").join("cursor").join("Cursor.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
            find_on_path(&["cursor.exe", "cursor.cmd"])
        }
        "antigravity" => {
            if let Some(ref l) = local {
                let exe = l
                    .join("Programs")
                    .join("Antigravity")
                    .join("Antigravity.exe");
                if exe.is_file() {
                    return Some(exe);
                }
            }
            find_on_path(&["antigravity.exe", "antigravity.cmd"])
        }
        _ => None,
    }
}

pub fn detect_local_tools() -> LocalToolsStatus {
    let editors = vec![
        DetectedEditor {
            name: "VS Code".to_string(),
            available: find_editor_binary("vscode").is_some(),
        },
        DetectedEditor {
            name: "Cursor".to_string(),
            available: find_editor_binary("cursor").is_some(),
        },
        DetectedEditor {
            name: "Antigravity".to_string(),
            available: find_editor_binary("antigravity").is_some(),
        },
    ];

    LocalToolsStatus {
        has_windows_terminal: find_windows_terminal().is_some(),
        has_pwsh: find_pwsh().is_some(),
        has_claude_cli: find_claude_cli().is_some(),
        has_codex_cli: find_codex_cli().is_some(),
        has_opencode_cli: find_opencode_cli().is_some(),
        editors,
    }
}

pub fn resolve_existing_directory(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed == "unknown" || trimmed == "<unknown>" {
        return Err("Project directory path is unavailable for this session".to_string());
    }
    let path = PathBuf::from(trimmed);
    if path.is_dir() {
        return Ok(path);
    }
    if path.is_file() {
        if let Some(parent) = path.parent() {
            if parent.is_dir() {
                return Ok(parent.to_path_buf());
            }
        }
    }
    Err(format!("Directory does not exist on disk: {trimmed}"))
}

pub fn open_directory_in_explorer(project_path: &str) -> Result<(), String> {
    let dir = resolve_existing_directory(project_path)?;
    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("Failed to open Explorer: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("Explorer integration is only supported on Windows".to_string())
    }
}

pub fn reveal_file_in_explorer(file_path: &str) -> Result<(), String> {
    let trimmed = file_path.trim();
    if trimmed.is_empty() {
        return Err("File path is empty".to_string());
    }
    let path = PathBuf::from(trimmed);
    if !path.exists() {
        return Err(format!("File no longer exists on disk: {trimmed}"));
    }
    #[cfg(windows)]
    {
        if path.is_dir() {
            return open_directory_in_explorer(trimmed);
        }
        Command::new("explorer.exe")
            .raw_arg(format!(r#"/select,"{}""#, path.display()))
            .spawn()
            .map_err(|e| format!("Failed to reveal file in Explorer: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("Explorer integration is only supported on Windows".to_string())
    }
}

fn resolve_shell_executable(preferred_terminal: &str) -> PathBuf {
    match preferred_terminal {
        "pwsh" => find_pwsh().unwrap_or_else(|| PathBuf::from("powershell.exe")),
        "powershell" => PathBuf::from("powershell.exe"),
        _ => find_pwsh().unwrap_or_else(|| PathBuf::from("powershell.exe")),
    }
}

fn spawn_terminal_with_optional_command(
    dir: &Path,
    preferred_terminal: &str,
    ps_command: Option<&str>,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        let shell_exe = resolve_shell_executable(preferred_terminal);
        let use_wt = matches!(preferred_terminal, "auto" | "wt")
            .then(find_windows_terminal)
            .flatten();

        if let Some(wt) = use_wt {
            let mut cmd = Command::new(wt);
            cmd.arg("-d").arg(dir);
            if let Some(script) = ps_command {
                cmd.arg(&shell_exe)
                    .arg("-NoExit")
                    .arg("-Command")
                    .arg(script);
            }
            cmd.spawn()
                .map_err(|e| format!("Failed to launch Windows Terminal: {e}"))?;
            return Ok(());
        }

        let mut cmd = Command::new(&shell_exe);
        cmd.current_dir(dir).creation_flags(CREATE_NEW_CONSOLE);
        if let Some(script) = ps_command {
            cmd.arg("-NoExit").arg("-Command").arg(script);
        } else {
            cmd.arg("-NoExit");
        }
        cmd.spawn()
            .map_err(|e| format!("Failed to launch terminal: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (dir, preferred_terminal, ps_command);
        Err("Terminal launcher is only supported on Windows".to_string())
    }
}

pub fn open_directory_in_terminal(
    project_path: &str,
    preferred_terminal: &str,
) -> Result<(), String> {
    let dir = resolve_existing_directory(project_path)?;
    spawn_terminal_with_optional_command(&dir, preferred_terminal, None)
}

#[cfg(windows)]
fn editor_command(bin: &Path, dir: &Path) -> Command {
    if bin
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
    {
        // /S strips only the outside quotes. Keep both arguments quoted,
        // including ampersands, literal percent signs and trailing spaces.
        let mut cmd = Command::new("cmd.exe");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .env("STATUSBOARD_EDITOR", bin)
            .env("STATUSBOARD_PROJECT", dir)
            .args(["/D", "/V:OFF", "/S", "/C"])
            .raw_arg(r#"""%STATUSBOARD_EDITOR%" "%STATUSBOARD_PROJECT%"""#);
        cmd
    } else {
        let mut cmd = Command::new(bin);
        cmd.arg(dir);
        cmd
    }
}

#[test]
fn editor_shim_preserves_both_paths() {
    let root = std::env::temp_dir().join(format!("sb editor {}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let shim = root.join("test shim.cmd");
    std::fs::write(&shim, "@echo off\r\necho %1\r\n").unwrap();
    let dir = Path::new(r"D:\project A & B\%TEMP%!");
    let output = editor_command(&shim, dir).output().unwrap();
    std::fs::remove_file(&shim).unwrap();
    std::fs::remove_dir(&root).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("\"{}\"", dir.display())
    );
}

pub fn open_directory_in_editor(
    project_path: &str,
    preferred_editor: &str,
    agent_hint: Option<AgentId>,
) -> Result<String, String> {
    let dir = resolve_existing_directory(project_path)?;
    if preferred_editor == "explorer" {
        open_directory_in_explorer(project_path)?;
        return Ok("Explorer".to_string());
    }

    let order: Vec<&str> = match preferred_editor {
        "vscode" => vec!["vscode", "cursor", "antigravity"],
        "cursor" => vec!["cursor", "vscode", "antigravity"],
        "antigravity" => vec!["antigravity", "vscode", "cursor"],
        _ => match agent_hint {
            Some(AgentId::Cursor) => vec!["cursor", "vscode", "antigravity"],
            Some(AgentId::Antigravity) => vec!["antigravity", "vscode", "cursor"],
            _ => vec!["vscode", "cursor", "antigravity"],
        },
    };

    for id in order {
        if let Some(bin) = find_editor_binary(id) {
            let label = match id {
                "vscode" => "VS Code",
                "cursor" => "Cursor",
                "antigravity" => "Antigravity",
                _ => id,
            };
            #[cfg(windows)]
            {
                let mut cmd = editor_command(&bin, &dir);
                cmd.spawn()
                    .map_err(|e| format!("Failed to launch {label}: {e}"))?;
                return Ok(label.to_string());
            }
            #[cfg(not(windows))]
            {
                let _ = (bin, label);
            }
        }
    }

    // Graceful fallback: open in Explorer if no desktop editor is detected
    open_directory_in_explorer(project_path)?;
    Ok("Explorer".to_string())
}

/// Build a copy-ready human-readable CLI resume command for supported agents.
pub fn build_resume_command_preview(
    agent_id: AgentId,
    session_id: &str,
    project_path: &str,
) -> Result<String, String> {
    let sid = validate_session_id(session_id)?;
    let cli_part = match agent_id {
        AgentId::ClaudeCode => format!("claude --resume {sid}"),
        AgentId::Codex => format!("codex resume {sid}"),
        AgentId::OpenCode => format!("opencode -s {sid}"),
        _ => {
            return Err(format!(
                "{} does not expose a CLI session resume command",
                agent_id.display_name()
            ));
        }
    };
    let trimmed_dir = project_path.trim();
    if trimmed_dir.is_empty() || trimmed_dir == "unknown" || trimmed_dir == "<unknown>" {
        Ok(cli_part)
    } else {
        Ok(format!("cd {}; {}", ps_single_quote(trimmed_dir), cli_part))
    }
}

/// Launch a detached native terminal to resume the selected session in its project directory.
/// Deeply polished for Claude Code (`claude --resume <id>`), with generic support for Codex/OpenCode.
pub fn resume_agent_session(
    agent_id: AgentId,
    session_id: &str,
    project_path: &str,
    preferred_terminal: &str,
    preferred_editor: &str,
) -> Result<ActionFeedback, String> {
    let sid = validate_session_id(session_id)?;

    match agent_id {
        AgentId::ClaudeCode => {
            let dir = resolve_existing_directory(project_path).or_else(|_| {
                dirs::home_dir()
                    .ok_or_else(|| "Unable to resolve project or home directory".to_string())
            })?;
            let preview = build_resume_command_preview(agent_id, sid, &dir.display().to_string())?;
            let Some((bin, on_path)) = find_claude_cli() else {
                return Ok(ActionFeedback {
                    ok: false,
                    message: "Claude Code CLI (`claude`) was not found on PATH. Command copied/ready below.".to_string(),
                    command: Some(preview),
                });
            };
            let ps_script = if on_path {
                format!("claude --resume {}", ps_single_quote(sid))
            } else {
                format!(
                    "& {} --resume {}",
                    ps_single_quote(&bin.display().to_string()),
                    ps_single_quote(sid)
                )
            };
            spawn_terminal_with_optional_command(&dir, preferred_terminal, Some(&ps_script))?;
            Ok(ActionFeedback {
                ok: true,
                message: format!("Launched Claude Code session {sid}"),
                command: Some(preview),
            })
        }
        AgentId::Codex => {
            let dir = resolve_existing_directory(project_path).or_else(|_| {
                dirs::home_dir()
                    .ok_or_else(|| "Unable to resolve project or home directory".to_string())
            })?;
            let preview = build_resume_command_preview(agent_id, sid, &dir.display().to_string())?;
            let Some((bin, on_path)) = find_codex_cli() else {
                return Ok(ActionFeedback {
                    ok: false,
                    message: "Codex CLI (`codex`) was not found on PATH.".to_string(),
                    command: Some(preview),
                });
            };
            let ps_script = if on_path {
                format!("codex resume {}", ps_single_quote(sid))
            } else {
                format!(
                    "& {} resume {}",
                    ps_single_quote(&bin.display().to_string()),
                    ps_single_quote(sid)
                )
            };
            spawn_terminal_with_optional_command(&dir, preferred_terminal, Some(&ps_script))?;
            Ok(ActionFeedback {
                ok: true,
                message: format!("Launched Codex session {sid}"),
                command: Some(preview),
            })
        }
        AgentId::OpenCode => {
            let dir = resolve_existing_directory(project_path).or_else(|_| {
                dirs::home_dir()
                    .ok_or_else(|| "Unable to resolve project or home directory".to_string())
            })?;
            let preview = build_resume_command_preview(agent_id, sid, &dir.display().to_string())?;
            let Some((bin, on_path)) = find_opencode_cli() else {
                return Ok(ActionFeedback {
                    ok: false,
                    message: "OpenCode CLI (`opencode`) was not found on PATH.".to_string(),
                    command: Some(preview),
                });
            };
            let ps_script = if on_path {
                format!("opencode -s {}", ps_single_quote(sid))
            } else {
                format!(
                    "& {} -s {}",
                    ps_single_quote(&bin.display().to_string()),
                    ps_single_quote(sid)
                )
            };
            spawn_terminal_with_optional_command(&dir, preferred_terminal, Some(&ps_script))?;
            Ok(ActionFeedback {
                ok: true,
                message: format!("Launched OpenCode session {sid}"),
                command: Some(preview),
            })
        }
        AgentId::Cursor | AgentId::Antigravity => {
            let editor_used =
                open_directory_in_editor(project_path, preferred_editor, Some(agent_id))?;
            Ok(ActionFeedback {
                ok: true,
                message: format!("Opened workspace in {editor_used}"),
                command: None,
            })
        }
        _ => {
            open_directory_in_terminal(project_path, preferred_terminal)?;
            Ok(ActionFeedback {
                ok: true,
                message: "Opened terminal in project directory".to_string(),
                command: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_session_ids_and_rejects_injection_payloads() {
        assert_eq!(
            validate_session_id("30517d7e-4d59-46b6-b46c-8355b108193b").unwrap(),
            "30517d7e-4d59-46b6-b46c-8355b108193b"
        );
        assert_eq!(validate_session_id("sess_abc.123").unwrap(), "sess_abc.123");
        assert!(validate_session_id("").is_err());
        assert!(validate_session_id("abc; calc.exe").is_err());
        assert!(validate_session_id("abc && whoami").is_err());
        assert!(validate_session_id("$(malicious)").is_err());
        assert!(validate_session_id("a".repeat(200).as_str()).is_err());
    }

    #[test]
    fn powershell_single_quoting_and_claude_resume_preview() {
        assert_eq!(ps_single_quote("D:\\O'Brien\\app"), "'D:\\O''Brien\\app'");
        let cmd = build_resume_command_preview(
            AgentId::ClaudeCode,
            "9f8e7d6c-1234",
            "D:\\work\\cc-statusboard",
        )
        .unwrap();
        assert_eq!(
            cmd,
            "cd 'D:\\work\\cc-statusboard'; claude --resume 9f8e7d6c-1234"
        );
    }
}
