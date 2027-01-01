//! Cloudflare Turnstile token minting by launching `idlix_turnstile.exe`.
//!
//! WebView2 never loads inside the main process: the helper opens the
//! challenge, prints the token on stdout and exits. The helper is looked up
//! beside the exe and in the Cargo workspace (`turnstile_helper/`).

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const HELPER_EXE: &str = "idlix_turnstile.exe";

/// Candidate helper locations, most specific first.
pub fn helper_candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join(HELPER_EXE));
            out.push(dir.join("turnstile_helper").join(HELPER_EXE));
            out.push(dir.join("turnstile_helper").join("target").join("release").join(HELPER_EXE));
            if let Some(p) = dir.parent().and_then(|p| p.parent()) {
                out.push(
                    p.join("turnstile_helper")
                        .join("target")
                        .join("release")
                        .join(HELPER_EXE),
                );
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    out.push(
        manifest
            .join("turnstile_helper")
            .join("target")
            .join("release")
            .join(HELPER_EXE),
    );
    out.push(manifest.join("turnstile_helper").join(HELPER_EXE));
    out
}

fn find_in(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.is_file()).cloned()
}

/// Path of the verification helper, if present.
pub fn find_helper() -> Option<PathBuf> {
    find_in(&helper_candidates())
}

pub fn helper_available() -> bool {
    find_helper().is_some()
}

/// Mint a Turnstile token for `action` (e.g. `"play"`), waiting up to 60s.
/// The helper is killed if `cancel` is set or the timeout elapses.
pub fn mint_token(action: &str, cancel: Option<&AtomicBool>) -> Result<String, String> {
    mint_token_with_timeout(action, cancel, DEFAULT_TIMEOUT)
}

pub fn mint_token_with_site_key(
    action: &str,
    site_key: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    mint_token_with_timeout_and_site_key(action, site_key, cancel, DEFAULT_TIMEOUT)
}

pub fn mint_token_with_timeout(
    action: &str,
    cancel: Option<&AtomicBool>,
    timeout: Duration,
) -> Result<String, String> {
    mint_token_with_timeout_and_site_key(action, None, cancel, timeout)
}

pub fn mint_token_with_timeout_and_site_key(
    action: &str,
    site_key: Option<&str>,
    cancel: Option<&AtomicBool>,
    timeout: Duration,
) -> Result<String, String> {
    let helper = find_helper().ok_or_else(|| {
        "Verification helper idlix_turnstile.exe was not found. Rebuild with \
         scripts\\build.ps1 or place idlix_turnstile.exe next to idlix_windows.exe."
            .to_string()
    })?;
    let action = if action.trim().is_empty() { "play" } else { action.trim() };
    let site_key = site_key.map(str::trim).filter(|s| !s.is_empty());
    let helper_str = helper.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec![action];
    if let Some(key) = site_key {
        args.push(key);
    }
    run_process(&helper_str, &args, cancel, timeout, "verification")
}

fn spawn_reader(
    pipe: Option<impl Read + Send + 'static>,
    name: &str,
) -> Option<thread::JoinHandle<String>> {
    thread::Builder::new()
        .name(name.into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut buf = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                buf = String::from_utf8_lossy(&bytes).into_owned();
            }
            buf
        })
        .ok()
}

fn run_process(
    program: &str,
    args: &[&str],
    cancel: Option<&AtomicBool>,
    timeout: Duration,
    label: &str,
) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);
    let mut child: Child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch {label} helper {program}: {e}"))?;

    let reader = spawn_reader(child.stdout.take(), "turnstile-stdout");
    let err_reader = spawn_reader(child.stderr.take(), "turnstile-stderr");

    let started = Instant::now();
    let status = loop {
        if let Some(flag) = cancel {
            if flag.load(Ordering::Relaxed) {
                kill_and_reap(&mut child);
                if let Some(r) = reader {
                    let _ = r.join();
                }
                if let Some(r) = err_reader {
                    let _ = r.join();
                }
                return Err(format!("{label} cancelled"));
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                kill_and_reap(&mut child);
                if let Some(r) = reader {
                    let _ = r.join();
                }
                if let Some(r) = err_reader {
                    let _ = r.join();
                }
                return Err(format!("{label} helper wait failed: {e}"));
            }
        }
        if started.elapsed() >= timeout {
            kill_and_reap(&mut child);
            if let Some(r) = reader {
                let _ = r.join();
            }
            if let Some(r) = err_reader {
                let _ = r.join();
            }
            return Err(format!(
                "{label} timed out after {}s",
                timeout.as_secs_f64().round() as u64
            ));
        }
        thread::sleep(POLL_INTERVAL);
    };

    let output = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    let diagnostics = err_reader
        .and_then(|r| r.join().ok())
        .unwrap_or_default()
        .trim()
        .to_string();
    let token = output.trim().to_string();
    if !status.success() {
        let base = format!(
            "{label} helper exited with {}",
            status
                .code()
                .map(|c| format!("code {c}"))
                .unwrap_or_else(|| "an unknown status".into())
        );
        return Err(if diagnostics.is_empty() {
            base
        } else {
            format!("{base}: {diagnostics}")
        });
    }
    if token.is_empty() {
        return Err(format!("{label} helper produced no token"));
    }
    Ok(token)
}

fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Convenience for callers that only have an `Arc<AtomicBool>`.
pub fn mint_token_cancel(action: &str, cancel: Arc<AtomicBool>) -> Result<String, String> {
    mint_token(action, Some(cancel.as_ref()))
}

pub fn mint_token_cancel_with_site_key(
    action: &str,
    site_key: Option<&str>,
    cancel: Arc<AtomicBool>,
) -> Result<String, String> {
    mint_token_with_site_key(action, site_key, Some(cancel.as_ref()))
}

/// Whether a path looks like the built helper (used by tests/diagnostics).
pub fn is_helper_path(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case(HELPER_EXE))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_include_manifest_helper_and_find_it() {
        let candidates = helper_candidates();
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let expected = manifest
            .join("turnstile_helper")
            .join("target")
            .join("release")
            .join("idlix_turnstile.exe");
        assert!(candidates.contains(&expected));
        if expected.is_file() {
            let found = find_helper().expect("helper should be found");
            assert!(is_helper_path(&found));
            assert!(found.is_file());
        }
    }

    #[test]
    fn missing_helper_is_reported() {
        assert_eq!(find_in(&[PathBuf::from("Z:/nope/idlix_turnstile.exe")]), None);
        assert!(is_helper_path(Path::new("C:/x/idlix_turnstile.exe")));
        assert!(!is_helper_path(Path::new("C:/x/other.exe")));
    }

    #[test]
    fn timeout_kills_and_reports_error() {
        // `ping -n 20 127.0.0.1` sleeps roughly 19 seconds without output.
        let err = run_process(
            "ping.exe",
            &["-n", "20", "127.0.0.1"],
            None,
            Duration::from_millis(120),
            "verification",
        )
        .expect_err("should time out");
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }

    #[test]
    fn cancel_flag_stops_child() {
        let cancel = AtomicBool::new(true);
        let err = run_process(
            "ping.exe",
            &["-n", "20", "127.0.0.1"],
            Some(&cancel),
            Duration::from_secs(5),
            "verification",
        )
        .expect_err("should be cancelled");
        assert!(err.contains("cancelled"), "unexpected error: {err}");
    }

    #[test]
    fn successful_process_returns_trimmed_stdout() {
        // cmd /C echo prints the token and exits 0.
        let out = run_process(
            "cmd.exe",
            &["/C", "echo  tok-abc-123  "],
            None,
            Duration::from_secs(5),
            "verification",
        )
        .expect("cmd echo should succeed");
        assert_eq!(out, "tok-abc-123");
    }

    #[test]
    fn non_zero_exit_and_empty_output_are_errors() {
        let err = run_process(
            "cmd.exe",
            &["/C", "exit 3"],
            None,
            Duration::from_secs(5),
            "verification",
        )
        .expect_err("exit 3 should fail");
        assert!(err.contains("code 3"), "unexpected error: {err}");

        let empty = run_process(
            "cmd.exe",
            &["/C", "echo."],
            None,
            Duration::from_secs(5),
            "verification",
        )
        .expect_err("empty stdout should fail");
        assert!(empty.contains("no token"), "unexpected error: {empty}");
    }
}
