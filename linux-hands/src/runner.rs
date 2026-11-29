//! The one place that starts processes.
//!
//! Every tool goes through [`Runner`], so the whole server can run against a
//! [`Fake`] that records commands and plays back canned output. That is what
//! lets the test suite (and CI, which has no desktop) exercise every tool.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// What a finished command produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    #[must_use]
    pub fn ok(stdout: &str) -> Self {
        Self {
            success: true,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    #[must_use]
    pub fn fail(stderr: &str) -> Self {
        Self {
            success: false,
            stdout: String::new(),
            stderr: stderr.to_owned(),
        }
    }

    /// stderr if there is any, else stdout: the text worth showing on failure.
    #[must_use]
    pub fn reason(&self) -> String {
        let e = self.stderr.trim();
        if e.is_empty() {
            self.stdout.trim().to_owned()
        } else {
            e.to_owned()
        }
    }
}

/// Records commands instead of running them, and answers with canned output.
#[derive(Default)]
pub struct Fake {
    calls: Mutex<Vec<String>>,
    responses: Mutex<HashMap<String, Output>>,
}

impl Fake {
    /// Answer any command whose joined argv starts with `prefix`.
    /// The longest matching prefix wins; unmatched commands succeed silently.
    pub fn respond(&self, prefix: &str, out: Output) {
        self.responses
            .lock()
            .unwrap()
            .insert(prefix.to_owned(), out);
    }

    /// Every command run so far, argv joined with single spaces.
    #[must_use]
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn answer(&self, line: String) -> Output {
        let out = {
            let responses = self.responses.lock().unwrap();
            responses
                .iter()
                .filter(|(k, _)| line.starts_with(k.as_str()))
                .max_by_key(|(k, _)| k.len())
                .map_or_else(|| Output::ok(""), |(_, v)| v.clone())
        };
        self.calls.lock().unwrap().push(line);
        out
    }
}

#[derive(Clone)]
pub enum Runner {
    Real,
    Fake(Arc<Fake>),
}

fn join(prog: &str, args: &[&str]) -> String {
    std::iter::once(prog)
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ")
}

fn spawn_error(prog: &str, e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        anyhow!("`{prog}` is not installed")
    } else {
        anyhow!("could not start `{prog}`: {e}")
    }
}

impl Runner {
    /// Run to completion and capture output, killing it after `timeout`.
    pub async fn run(&self, prog: &str, args: &[&str], timeout: Duration) -> Result<Output> {
        self.run_input(prog, args, None, timeout).await
    }

    /// Like [`Runner::run`], writing `input` to the command's stdin first.
    pub async fn run_input(
        &self,
        prog: &str,
        args: &[&str],
        input: Option<&str>,
        timeout: Duration,
    ) -> Result<Output> {
        match self {
            Self::Fake(f) => Ok(f.answer(join(prog, args))),
            Self::Real => {
                let mut cmd = Command::new(prog);
                cmd.args(args)
                    .stdin(if input.is_some() {
                        Stdio::piped()
                    } else {
                        Stdio::null()
                    })
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                let mut child = cmd.spawn().map_err(|e| spawn_error(prog, e))?;
                if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
                    stdin
                        .write_all(text.as_bytes())
                        .await
                        .context("writing stdin")?;
                }
                let out = tokio::time::timeout(timeout, child.wait_with_output())
                    .await
                    .map_err(|_| {
                        anyhow!(
                            "`{prog}` took longer than {}s and was stopped",
                            timeout.as_secs()
                        )
                    })?
                    .with_context(|| format!("waiting for `{prog}`"))?;
                Ok(Output {
                    success: out.status.success(),
                    stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                })
            }
        }
    }

    /// Hand text to a command that forks into the background and keeps its
    /// pipes open (`wl-copy` does this). Waiting for its output would hang until
    /// the clipboard changes, so stdout/stderr go to /dev/null and only the
    /// exit status of the foreground process is awaited.
    pub async fn feed(
        &self,
        prog: &str,
        args: &[&str],
        input: &str,
        timeout: Duration,
    ) -> Result<()> {
        match self {
            Self::Fake(f) => {
                let out = f.answer(format!("{} <<< {input}", join(prog, args)));
                if out.success {
                    Ok(())
                } else {
                    Err(anyhow!(out.reason()))
                }
            }
            Self::Real => {
                let mut child = Command::new(prog)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| spawn_error(prog, e))?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin
                        .write_all(input.as_bytes())
                        .await
                        .context("writing stdin")?;
                }
                let status = tokio::time::timeout(timeout, child.wait())
                    .await
                    .map_err(|_| anyhow!("`{prog}` did not finish in time"))??;
                if status.success() {
                    Ok(())
                } else {
                    Err(anyhow!("`{prog}` failed ({status})"))
                }
            }
        }
    }

    /// Start a program that should outlive this call (an app, a browser tab).
    /// It gets its own process group so it survives the server restarting.
    pub fn spawn_detached(&self, prog: &str, args: &[&str]) -> Result<()> {
        match self {
            Self::Fake(f) => {
                let out = f.answer(join(prog, args));
                if out.success {
                    Ok(())
                } else {
                    Err(anyhow!(out.reason()))
                }
            }
            Self::Real => {
                // systemd-run would start even for a missing program, so check here.
                if !crate::on_path(prog) {
                    return Err(anyhow!("`{prog}` is not installed"));
                }
                // In a scope of its own: left in this service's cgroup, an app (Brave's tabs,
                // VS Code, Spotify) was killed whenever linux-hands restarted.
                let mut child = Command::new("systemd-run")
                    .args([
                        "--user",
                        "--scope",
                        "--slice=app.slice",
                        "--collect",
                        "--quiet",
                        "--",
                        prog,
                    ])
                    .args(args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn()
                    .map_err(|e| spawn_error(prog, e))?;
                // Reap it so a quick launcher (gtk-launch, xdg-open) never lingers as a zombie.
                tokio::spawn(async move {
                    let _ = child.wait().await;
                });
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_records_and_prefers_longest_prefix() {
        let fake = Arc::new(Fake::default());
        fake.respond("wpctl", Output::ok("short"));
        fake.respond("wpctl get-volume", Output::ok("Volume: 0.50"));
        let r = Runner::Fake(fake.clone());
        let out = r
            .run(
                "wpctl",
                &["get-volume", "@DEFAULT_AUDIO_SINK@"],
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert_eq!(out.stdout, "Volume: 0.50");
        let other = r
            .run("wpctl", &["status"], Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(other.stdout, "short");
        assert_eq!(
            fake.calls(),
            vec!["wpctl get-volume @DEFAULT_AUDIO_SINK@", "wpctl status"]
        );
    }

    #[tokio::test]
    async fn real_runner_captures_output_and_reports_missing_programs() {
        let r = Runner::Real;
        let out = r
            .run(
                "sh",
                &["-c", "printf hi; printf err >&2; exit 3"],
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert!(!out.success);
        assert_eq!(out.stdout, "hi");
        assert_eq!(out.reason(), "err");
        let err = r
            .run(
                "definitely-not-a-real-program-xyz",
                &[],
                Duration::from_secs(1),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not installed"), "{err}");
    }

    #[tokio::test]
    async fn real_runner_enforces_timeout_and_passes_stdin() {
        let r = Runner::Real;
        let err = r
            .run("sleep", &["5"], Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("stopped"), "{err}");
        let out = r
            .run_input("cat", &[], Some("piped"), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(out.stdout, "piped");
    }
}
