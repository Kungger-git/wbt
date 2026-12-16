//! Narrow sudo fallback for privileged operations that D-Bus/polkit denied.
//!
//! The TUI process never runs as root. Only a single hidden helper invocation
//! is elevated, with the request and any secret passed over stdin.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use zeroize::{Zeroize, Zeroizing};

use crate::backend::{BackendError, BackendResult, HelperRequest, HelperResponse};
use crate::config::home_dir;

#[derive(Debug, Clone)]
pub struct EnvStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub secure: bool,
    pub has_password: bool,
    pub detail: String,
}

pub fn env_file_path() -> Result<PathBuf, String> {
    Ok(home_dir()?.join(".env"))
}

fn parse_env_value(text: &str) -> Option<Zeroizing<String>> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != "SUDO_PASS" {
            continue;
        }
        let value = value.trim();
        let value = if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            &value[1..value.len() - 1]
        } else {
            value
        };
        if value.is_empty() {
            return None;
        }
        return Some(Zeroizing::new(value.to_string()));
    }
    None
}

fn check_metadata(path: &std::path::Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let meta =
        std::fs::metadata(path).map_err(|e| format!("cannot access {}: {}", path.display(), e))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let euid = unsafe { libc::geteuid() };
    if meta.uid() != euid {
        return Err(format!(
            "{} is not owned by the current user",
            path.display()
        ));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "{} is accessible by other users; run: chmod 600 {}",
            path.display(),
            path.display()
        ));
    }
    Ok(())
}

/// Used by `wbt doctor`; never includes the secret value in its result.
pub fn env_status() -> EnvStatus {
    let path = match env_file_path() {
        Ok(p) => p,
        Err(e) => {
            return EnvStatus {
                path: PathBuf::from("~/.env"),
                exists: false,
                secure: false,
                has_password: false,
                detail: e,
            }
        }
    };
    if !path.exists() {
        return EnvStatus {
            path,
            exists: false,
            secure: false,
            has_password: false,
            detail: "not found; sudo fallback disabled".to_string(),
        };
    }
    if let Err(e) = check_metadata(&path) {
        return EnvStatus {
            path,
            exists: true,
            secure: false,
            has_password: false,
            detail: e,
        };
    }
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let has = parse_env_value(&text).is_some();
            EnvStatus {
                path,
                exists: true,
                secure: true,
                has_password: has,
                detail: if has {
                    "secure file, SUDO_PASS found".to_string()
                } else {
                    "secure file, but SUDO_PASS is missing or empty".to_string()
                },
            }
        }
        Err(e) => EnvStatus {
            path,
            exists: true,
            secure: false,
            has_password: false,
            detail: format!("cannot read: {}", e),
        },
    }
}

fn read_sudo_pass() -> Result<Zeroizing<String>, String> {
    let path = env_file_path()?;
    if !path.exists() {
        return Err(format!("{} not found", path.display()));
    }
    check_metadata(&path)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;
    parse_env_value(&text)
        .ok_or_else(|| format!("SUDO_PASS missing or empty in {}", path.display()))
}

fn last_line(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output");
    // Never echo anything that looks like a long secret; sudo normally prints
    // short diagnostics, so cap the length defensively.
    let cleaned: String = line.chars().filter(|c| !c.is_control()).collect();
    if cleaned.len() > 200 {
        format!("{}...", &cleaned[..200])
    } else {
        cleaned
    }
}

/// Run one privileged operation through the hidden helper mode.
///
/// Step 1 authenticates/caches sudo credentials with the password on stdin.
/// Step 2 uses `sudo -n` so only the JSON request is on the helper's stdin.
/// This avoids ambiguity when sudo has a valid timestamp and does not read a
/// password from stdin.
pub async fn run_helper(request: &HelperRequest) -> BackendResult<()> {
    let password = read_sudo_pass()
        .map_err(|e| BackendError::Message(format!("sudo fallback unavailable: {}", e)))?;
    let exe = std::env::current_exe()
        .map_err(|e| BackendError::Message(format!("cannot locate wbt executable: {}", e)))?;

    // Step 1: authenticate. Ignore broken pipe when credentials are cached.
    let mut auth = Command::new("sudo")
        .args(["-S", "-p", "", "-v"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| BackendError::Message(format!("cannot run sudo: {}", e)))?;

    if let Some(mut stdin) = auth.stdin.take() {
        let mut line = Zeroizing::new(Vec::with_capacity(password.len() + 1));
        line.extend_from_slice(password.as_bytes());
        line.push(b'\n');
        let _ = stdin.write_all(&line).await;
        let _ = stdin.shutdown().await;
        line.zeroize();
    }
    let auth_out =
        match tokio::time::timeout(Duration::from_secs(15), auth.wait_with_output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(BackendError::Message(format!("sudo failed: {}", e))),
            Err(_) => {
                return Err(BackendError::Message(
                    "sudo authentication timed out".to_string(),
                ))
            }
        };
    if !auth_out.status.success() {
        return Err(BackendError::Message(format!(
            "sudo authentication failed ({}); check SUDO_PASS in ~/.env",
            last_line(&auth_out.stderr)
        )));
    }

    // Step 2: run only the hidden helper with the request on stdin.
    let payload = serde_json::to_vec(request)
        .map_err(|e| BackendError::Message(format!("cannot encode helper request: {}", e)))?;
    let mut helper = Command::new("sudo")
        .arg("-n")
        .arg("--")
        .arg(&exe)
        .arg("__helper")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| BackendError::Message(format!("cannot run sudo helper: {}", e)))?;
    if let Some(mut stdin) = helper.stdin.take() {
        let _ = stdin.write_all(&payload).await;
        let _ = stdin.shutdown().await;
    }
    let helper_out =
        match tokio::time::timeout(Duration::from_secs(45), helper.wait_with_output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(e)) => return Err(BackendError::Message(format!("sudo helper failed: {}", e))),
            Err(_) => {
                return Err(BackendError::Message(
                    "privileged helper timed out".to_string(),
                ))
            }
        };

    match serde_json::from_slice::<HelperResponse>(&helper_out.stdout) {
        Ok(resp) if resp.ok && helper_out.status.success() => Ok(()),
        Ok(resp) => Err(BackendError::Message(
            resp.error
                .unwrap_or_else(|| "privileged helper failed".to_string()),
        )),
        Err(_) => Err(BackendError::Message(format!(
            "privileged helper failed ({})",
            last_line(&helper_out.stderr)
        ))),
    }
}

/// Returns true if an executable exists in PATH.
pub fn command_in_path(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join(name);
        p.is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_variants() {
        assert_eq!(
            parse_env_value("SUDO_PASS=secret123\n")
                .as_deref()
                .map(String::as_str),
            Some("secret123")
        );
        assert_eq!(
            parse_env_value("export SUDO_PASS='quoted pass'\n")
                .as_deref()
                .map(String::as_str),
            Some("quoted pass")
        );
        assert_eq!(
            parse_env_value("# SUDO_PASS=nope\nOTHER=1\n")
                .as_deref()
                .map(String::as_str),
            None
        );
        assert_eq!(
            parse_env_value("SUDO_PASS=\"\"\n")
                .as_deref()
                .map(String::as_str),
            None
        );
    }

    #[test]
    fn secret_debug_never_leaks() {
        let req = HelperRequest::new(
            crate::backend::HelperOp::WifiConnect {
                ssid: b"x".to_vec(),
                saved_uuid: None,
            },
            Some("very-secret-value".into()),
        );
        assert!(!format!("{:?}", req).contains("very-secret-value"));
    }
}
