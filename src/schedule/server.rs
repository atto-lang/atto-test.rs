//! One running copy of the program that forks for every run
//! (`--schedule-serve`), which is far cheaper than starting it each time.
//! Plan, input, trace and output go through memory that both sides share, so
//! a run opens no files.

use super::fuzz::MAP;
use super::run::Plan;
use std::ffi::CString;
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub struct Server {
    child: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
    block: Block,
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

/// `AttoScheduleBlock`: eight sizes, then the parts, then the trace.
const SIZES: usize = 64;
const PLAN: (usize, usize) = (SIZES, 1 << 17);
const INPUT: (usize, usize) = (PLAN.0 + PLAN.1, 1 << 16);
const OUT: (usize, usize) = (INPUT.0 + INPUT.1, 1 << 20);
const ERR: (usize, usize) = (OUT.0 + OUT.1, 1 << 20);
const COVERAGE: (usize, usize) = (ERR.0 + ERR.1, 1 << 18);
const TRACE: (usize, usize) = (COVERAGE.0 + COVERAGE.1, 1 << 26);
const WHOLE: usize = TRACE.0 + TRACE.1;
const _: () = assert!(MAP <= COVERAGE.1);

struct Block {
    name: CString,
    at: *mut u8,
}
// SAFETY: the memory has one owner, which is used by one thread at a time.
unsafe impl Send for Block {}

impl Block {
    fn new() -> std::io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = CString::new(format!(
            "/atto-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
        .expect("no zero byte");
        // SAFETY: the name ends with a zero byte, the results are checked, and
        // the descriptor is owned from here on. The program under test removes
        // the name as soon as it has opened it, so nothing is left behind.
        unsafe {
            let fd = libc::shm_open(
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            );
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let memory = OwnedFd::from_raw_fd(fd);
            if libc::ftruncate(memory.as_raw_fd(), WHOLE as libc::off_t) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let at = libc::mmap(
                std::ptr::null_mut(),
                WHOLE,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                memory.as_raw_fd(),
                0,
            );
            if at == libc::MAP_FAILED {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(Self {
                name,
                at: at.cast(),
            });
        }
    }

    fn write(&mut self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= WHOLE);
        // SAFETY: in bounds, and no run is going on that could look at it.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.at.add(at), bytes.len()) };
    }

    fn read(&self, at: usize, size: usize) -> Vec<u8> {
        assert!(at + size <= WHOLE);
        let mut out = vec![0; size];
        // SAFETY: in bounds, and the run that wrote it has ended.
        unsafe { std::ptr::copy_nonoverlapping(self.at.add(at), out.as_mut_ptr(), size) };
        return out;
    }

    /// The part whose size the program under test wrote, so it is checked.
    fn part(&self, size_at: usize, part: (usize, usize)) -> Vec<u8> {
        let size = u64::from_ne_bytes(self.read(size_at * 8, 8).try_into().expect("eight bytes"));
        return self.read(part.0, usize::try_from(size).unwrap_or(0).min(part.1));
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        // SAFETY: this mapping was made in `new` and nothing points into it.
        unsafe {
            libc::munmap(self.at.cast(), WHOLE);
            libc::shm_unlink(self.name.as_ptr()); // for a program that never got to it
        }
    }
}

impl Server {
    pub fn start(binary: &Path, args: &[String], coverage: bool) -> Result<Self, String> {
        let fail = |error: std::io::Error| format!("the program under test: {error}");
        let block = Block::new().map_err(fail)?;
        let name = block.name.to_string_lossy().into_owned();
        let mut command = Command::new(binary);
        command
            .args(["--schedule-serve", &format!("shm:{name}"), "--"])
            .args(args)
            .env_clear()
            .env("ATTO_TEST_GUEST", "1");
        if coverage {
            command.env("ATTO_FUZZ_COVERAGE", format!("{}:{name}", COVERAGE.0));
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // On Linux a program cannot start while it is open for writing. Another
        // thread that starts a process holds such a file open for a moment, also
        // when this one is done with writing it.
        let busy = Instant::now() + Duration::from_secs(5);
        let mut child = loop {
            match command.spawn() {
                Err(error)
                    if error.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < busy =>
                {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => break other.map_err(fail)?,
            }
        };
        let requests = child.stdin.take().ok_or("no pipe")?;
        let answers = BufReader::new(child.stdout.take().ok_or("no pipe")?);
        return Ok(Self {
            child,
            requests,
            answers,
            block,
            coverage,
        });
    }

    /// None when the run was still going at the limit and was stopped.
    pub fn run(
        &mut self,
        plan: &Plan,
        turns: u64,
        stdin: &[u8],
        timeout: Duration,
    ) -> Result<Option<Raw>, String> {
        let plan = plan.directives(turns).into_bytes();
        if plan.len() > PLAN.1 || stdin.len() > INPUT.1 {
            return Err("the schedule or the input is too long".into());
        }
        self.block.write(0, &(plan.len() as u64).to_ne_bytes());
        self.block.write(8, &(stdin.len() as u64).to_ne_bytes());
        self.block.write(PLAN.0, &plan);
        self.block.write(INPUT.0, stdin);
        if self.coverage {
            self.block.write(COVERAGE.0, &vec![0; MAP]);
        }
        self.requests
            .write_all(b"\n")
            .and_then(|()| self.requests.flush())
            .map_err(|error| format!("the program under test: {error}"))?;
        let pid: i32 = self
            .answer()?
            .parse()
            .map_err(|_| "the program under test does not serve runs; use a newer runtime")?;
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
        let text = |size_at: usize, part| {
            String::from_utf8_lossy(&self.block.part(size_at, part)).into_owned()
        };
        return Ok(Some(Raw {
            exit: exit
                .strip_prefix("exit ")
                .map_or(exit.clone(), str::to_owned),
            trace: text(4, TRACE),
            stdout: text(2, OUT),
            stderr: text(3, ERR),
            coverage: self.coverage.then(|| self.block.read(COVERAGE.0, MAP)),
        }));
    }

    fn answer(&mut self) -> Result<String, String> {
        let mut line = String::new();
        self.answers
            .read_line(&mut line)
            .map_err(|error| error.to_string())?;
        return if line.ends_with('\n') {
            Ok(line.trim_end().to_owned())
        } else {
            Err("the program under test stopped serving runs".into())
        };
    }

    fn readable(&self, limit: Instant) -> bool {
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            let mut poll = libc::pollfd {
                fd: self.answers.get_ref().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid descriptor entry.
            let ready = unsafe {
                libc::poll(
                    &raw mut poll,
                    1,
                    i32::try_from(left.as_millis()).unwrap_or(i32::MAX),
                )
            };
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
