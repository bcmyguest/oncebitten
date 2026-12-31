//! Replays on this machine, without a sandbox. [`Bounded`] runs
//! `oncebitten-checker` as a child process per file with limits on time, memory
//! and output. [`InProcess`] runs the same check in this process, for `gate pr`,
//! which needs no second binary. Neither starts a command that a rule names.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

use super::openshell::CORPUS_IN_SANDBOX;
use super::{Backend, RawRun, ReplaySpec};
use crate::checker;
use crate::rule::example_name;

const POLL: Duration = Duration::from_millis(10);
/// How long the checker may run while its memory use cannot be read.
const MEMORY_UNREAD: Duration = Duration::from_secs(1);
/// Reads over the limit in a row that stop the checker. On Linux the first read
/// can show this process's memory, until the child's `exec` has replaced it.
const READS_OVER: u32 = 2;
/// The main thread's stack on Linux, so a deep tree fails no sooner in the gate.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// What one replay may use on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Time for one file.
    pub file: Duration,
    /// Time for all files of the rule.
    pub rule: Duration,
    /// Resident memory of the checker.
    pub memory_bytes: u64,
    /// Output the checker may print, per stream.
    pub output_bytes: u64,
}

pub const LIMITS: Limits = Limits {
    file: Duration::from_secs(10),
    rule: Duration::from_secs(120),
    memory_bytes: 1024 * 1024 * 1024,
    output_bytes: 8 * 1024 * 1024,
};

/// The path a rule's globs see for a fixture: the sandbox's, so a verdict does
/// not depend on where the repository lives.
pub fn shown(index: usize, file: &Path) -> String {
    format!("{CORPUS_IN_SANDBOX}/{}", shown_name(index, file))
}

/// The file name in [`shown`], without the folder.
pub fn shown_name(index: usize, file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    format!("{index}-{}", example_name(&name))
}

/// Runs the checker binary on this machine under [`Limits`].
pub struct Bounded(pub Limits);

impl Backend for Bounded {
    fn run(&self, spec: &ReplaySpec, files: &[PathBuf]) -> Result<Vec<RawRun>, String> {
        let end = Instant::now() + self.0.rule;
        files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let shown = shown(index, file);
                let mut command = Command::new(&spec.checker);
                command
                    .args(["--as", &shown])
                    .args(spec.kind.checker_args())
                    .arg(&spec.rule)
                    .arg(file);
                run_bounded(command, shown.clone(), &self.0, end)
                    .map_err(|error| format!("{shown}: {error}"))
            })
            .collect()
    }
}

fn run_bounded(
    mut command: Command,
    target: String,
    limits: &Limits,
    end: Instant,
) -> Result<RawRun, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("starting the checker: {error}"))?;
    let stdout = capped(child.stdout.take(), limits.output_bytes);
    let stderr = capped(child.stderr.take(), limits.output_bytes);
    let waited = wait(&mut child, limits, end);
    if waited.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let status = waited?;
    let text = |reader: JoinHandle<Vec<u8>>| {
        let bytes = reader.join().unwrap_or_default();
        if bytes.len() as u64 > limits.output_bytes {
            return Err(format!(
                "the checker printed more than {} MiB",
                mib(limits.output_bytes)
            ));
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok(RawRun {
        target,
        exit_code: status.code(),
        stdout: text(stdout)?,
        stderr: text(stderr)?,
    })
}

/// Waits for the child, or says which limit it broke.
fn wait(child: &mut Child, limits: &Limits, end: Instant) -> Result<ExitStatus, String> {
    let started = Instant::now();
    let pid = Pid::from_u32(child.id());
    let mut system = System::new().map_err(|error| format!("reading process memory: {error}"))?;
    let mut seen = started;
    let mut over = 0;
    loop {
        let status = child
            .try_wait()
            .map_err(|error| format!("waiting for the checker: {error}"))?;
        if let Some(status) = status {
            return Ok(status);
        }
        if started.elapsed() >= limits.file {
            return Err(format!(
                "the checker ran longer than {:?} on this file",
                limits.file
            ));
        }
        if Instant::now() >= end {
            return Err(format!("the replay ran longer than {:?}", limits.rule));
        }
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        match system.process(pid) {
            Some(process) => {
                seen = Instant::now();
                over = reads_over(over, process.memory(), limits.memory_bytes);
                if over >= READS_OVER {
                    return Err(format!(
                        "the checker used more than {} MiB of memory",
                        mib(limits.memory_bytes)
                    ));
                }
            }
            None if seen.elapsed() >= MEMORY_UNREAD => {
                return Err(
                    "cannot read the checker's memory use, so its limit cannot hold".into(),
                );
            }
            None => {}
        }
        std::thread::sleep(POLL);
    }
}

/// The reads over `limit` in a row, `before` of them before this one.
fn reads_over(before: u32, bytes: u64, limit: u64) -> u32 {
    match bytes > limit {
        true => before + 1,
        false => 0,
    }
}

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

/// Reads one byte past `limit` at most, then closes the pipe.
fn capped<R: Read + Send + 'static>(pipe: Option<R>, limit: u64) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(limit + 1).read_to_end(&mut bytes);
        }
        bytes
    })
}

/// Runs the check on a thread of this process, with the time limits only. The
/// gate runs the same rule on the pull request's files the same way.
pub struct InProcess(pub Limits);

impl Backend for InProcess {
    fn needs_checker(&self) -> bool {
        false
    }

    fn run(&self, spec: &ReplaySpec, files: &[PathBuf]) -> Result<Vec<RawRun>, String> {
        let end = Instant::now() + self.0.rule;
        files
            .iter()
            .enumerate()
            .map(|(index, file)| {
                let target = shown(index, file);
                let (send, receive) = mpsc::channel();
                let (kind, rule, input, name) =
                    (spec.kind, spec.rule.clone(), file.clone(), target.clone());
                std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn(move || {
                        let _ = send.send(checker::report(kind, &rule, &input, &name));
                    })
                    .map_err(|error| format!("starting the check: {error}"))?;
                let left = end.saturating_duration_since(Instant::now());
                let report = receive
                    .recv_timeout(self.0.file.min(left))
                    .map_err(|error| match error {
                        mpsc::RecvTimeoutError::Timeout => {
                            format!("{target}: the check took too long")
                        }
                        mpsc::RecvTimeoutError::Disconnected => {
                            format!("{target}: the check crashed")
                        }
                    })?;
                Ok(RawRun {
                    target,
                    exit_code: Some(0),
                    stdout: format!("{report}\n"),
                    stderr: String::new(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: u64 = 10;

    fn stops(reads: &[u64]) -> bool {
        let mut over = 0;
        reads.iter().any(|bytes| {
            over = reads_over(over, *bytes, LIMIT);
            over >= READS_OVER
        })
    }

    #[test]
    fn one_read_over_the_limit_does_not_stop_the_checker() {
        assert!(!stops(&[LIMIT + 1, 1, LIMIT, LIMIT + 1, 1]));
    }

    #[test]
    fn two_reads_over_the_limit_in_a_row_stop_the_checker() {
        assert!(stops(&[1, LIMIT + 1, LIMIT + 1]));
    }
}
