//! One running copy of the program that forks for every run
//! (`--schedule-serve`), which is far cheaper than starting it each time.

use super::run::Plan;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub struct Server {
    child: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
    dir: PathBuf,
    request: String,
    coverage: bool,
}

/// What a run left behind.
pub struct Raw {
    pub exit: String,
    pub trace: String,
    pub stdout: String,
    pub stderr: String,
    pub coverage: Option<Vec<u8>>,
}

const FILES: [&str; 5] = ["plan", "trace", "in", "out", "err"];

impl Server {
    pub fn start(binary: &Path, args: &[String], dir: PathBuf, coverage: bool) -> Result<Self, String> {
        let fail = |error: std::io::Error| format!("the program under test: {error}");
        std::fs::create_dir_all(&dir).map_err(fail)?;
        let mut command = Command::new(binary);
        command.arg("--schedule-serve").arg("--").args(args).env_clear().env("ATTO_TEST_GUEST", "1");
        if coverage {
            command.env("ATTO_FUZZ_COVERAGE", dir.join("map"));
        }
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(fail)?;
        let requests = child.stdin.take().ok_or("no pipe")?;
        let answers = BufReader::new(child.stdout.take().ok_or("no pipe")?);
        let paths: Vec<String> = FILES.iter().map(|name| dir.join(name).display().to_string()).collect();
        return Ok(Self { child, requests, answers, request: paths.join("\t") + "\n", dir, coverage });
    }

    /// None when the run was still going at the limit and was stopped.
    pub fn run(&mut self, plan: &Plan, turns: u64, stdin: &[u8], timeout: Duration) -> Result<Option<Raw>, String> {
        let fail = |error: std::io::Error| format!("the program under test: {error}");
        let file = |name: &str| self.dir.join(name);
        std::fs::write(file("plan"), plan.directives(turns)).map_err(fail)?;
        std::fs::write(file("in"), stdin).map_err(fail)?;
        std::fs::write(file("trace"), "").map_err(fail)?;
        if self.coverage {
            // The mapping is shared, so this clears it for the next run.
            if let Ok(mut map) = std::fs::OpenOptions::new().write(true).open(file("map")) {
                map.write_all(&vec![0; super::fuzz::MAP]).map_err(fail)?;
            }
        }
        self.requests.write_all(self.request.as_bytes()).and_then(|()| self.requests.flush()).map_err(fail)?;
        let pid: i32 = self.answer()?.parse().map_err(|_| "the program under test does not serve runs; use a newer runtime")?;
        let limit = Instant::now() + timeout;
        let mut stopped = false;
        if self.answers.buffer().is_empty() && !self.readable(limit) {
            // SAFETY: the server has not reaped this child, so the id is its.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            stopped = true;
        }
        let exit = self.answer()?;
        if stopped {
            return Ok(None);
        }
        let read = |name: &str| std::fs::read(self.dir.join(name)).unwrap_or_default();
        let text = |name: &str| String::from_utf8_lossy(&read(name)).into_owned();
        return Ok(Some(Raw {
            exit: exit.strip_prefix("exit ").map_or(exit.clone(), str::to_owned),
            trace: text("trace"),
            stdout: text("out"),
            stderr: text("err"),
            coverage: self.coverage.then(|| read("map")).filter(|map| map.len() == super::fuzz::MAP),
        }));
    }

    fn answer(&mut self) -> Result<String, String> {
        let mut line = String::new();
        self.answers.read_line(&mut line).map_err(|error| error.to_string())?;
        return if line.ends_with('\n') { Ok(line.trim_end().to_owned()) } else { Err("the program under test stopped serving runs".into()) };
    }

    fn readable(&self, limit: Instant) -> bool {
        use std::os::fd::AsRawFd;
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            let mut poll = libc::pollfd { fd: self.answers.get_ref().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid descriptor entry.
            let ready = unsafe { libc::poll(&raw mut poll, 1, i32::try_from(left.as_millis()).unwrap_or(i32::MAX)) };
            if ready > 0 {
                return true;
            }
            if left.is_zero() {
                return false;
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
