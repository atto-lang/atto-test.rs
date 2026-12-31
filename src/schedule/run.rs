//! Runs a controlled program once.

use super::trace::{Role, Stopped, Trace, Event};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_OUTPUT: u64 = 1 << 20;
pub const EXIT_DEADLOCK: i32 = 97;
pub const EXIT_TURNS: i32 = 98;

/// The choices that differ from the runtime's own order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Plan {
    pub picks: Vec<(u64, i64)>,
    pub seed: Option<u64>,
}

impl Plan {
    /// `default`, `random:7`, or `12:1,15:-1` (at step 12 run lane 1, ...).
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || format!("invalid schedule {text:?}: use default, random:SEED or STEP:LANE,STEP:LANE");
        if text == "default" {
            return Ok(Self::default());
        }
        if let Some(seed) = text.strip_prefix("random:") {
            return Ok(Self { picks: Vec::new(), seed: Some(seed.parse().map_err(|_| bad())?) });
        }
        let mut picks: Vec<(u64, i64)> = Vec::new();
        for part in text.split(',') {
            let (step, lane) = part.split_once(':').ok_or_else(bad)?;
            let pick = (step.parse().map_err(|_| bad())?, lane.parse().map_err(|_| bad())?);
            if picks.last().is_some_and(|last| last.0 >= pick.0) {
                return Err(bad());
            }
            picks.push(pick);
        }
        return Ok(Self { picks, seed: None });
    }

    fn directives(&self, turns: u64) -> String {
        let mut out = format!("turns {turns}\n");
        if let Some(seed) = self.seed {
            out += &format!("random {seed}\n");
        }
        for (step, lane) in &self.picks {
            out += &format!("pick {step} {lane}\n");
        }
        return out;
    }
}

impl std::fmt::Display for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(seed) = self.seed {
            return write!(f, "random:{seed}");
        }
        if self.picks.is_empty() {
            return f.write_str("default");
        }
        let picks: Vec<String> = self.picks.iter().map(|(step, lane)| format!("{step}:{lane}")).collect();
        return f.write_str(&picks.join(","));
    }
}

/// What the program is given besides the schedule.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
}

/// What is left of a run when the order is ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Outcome {
    pub exit: String,
    /// Receives, tasks and actors that failed.
    pub failures: Vec<String>,
    /// The last state of every actor, and messages that were refused.
    pub state: Vec<String>,
    pub output: Vec<String>,
}

impl Outcome {
    pub fn failed(&self) -> bool {
        return self.exit != "0" || !self.failures.is_empty();
    }

    /// `Account.balance` if that is what differs between the final states.
    pub fn differing_field(&self, other: &Self) -> String {
        let (mine, theirs) = (minus(&self.state, &other.state), minus(&other.state, &self.state));
        let parts = |text: &str| {
            let (name, fields) = text.split_once(" { ")?;
            return Some((name.to_owned(), fields.trim_end_matches(" }").split(", ").map(str::to_owned).collect::<Vec<_>>()));
        };
        for (name, fields) in mine.iter().filter_map(|text| parts(text)) {
            for (_, others) in theirs.iter().filter_map(|text| parts(text)).filter(|(other, _)| *other == name) {
                if let Some((field, _)) = fields.iter().zip(&others).find(|(a, b)| a != b).and_then(|(a, _)| a.split_once(" = ")) {
                    return format!("{name}.{field}");
                }
            }
        }
        return String::new();
    }

    /// The parts that `other` does not have.
    pub fn unlike(&self, other: &Self) -> String {
        let mut parts = Vec::new();
        if self.exit != other.exit {
            parts.push(if self.exit == "deadlock" { "deadlock".into() } else { format!("exit {}", self.exit) });
        }
        for (mine, theirs) in [(&self.failures, &other.failures), (&self.state, &other.state), (&self.output, &other.output)] {
            parts.extend(minus(mine, theirs));
        }
        if parts.is_empty() {
            parts.push(if self.failed() { "nothing else" } else { "no failure" }.into());
        }
        return parts.join("; ");
    }
}

fn minus(mine: &[String], theirs: &[String]) -> Vec<String> {
    let mut left = theirs.to_vec();
    return mine
        .iter()
        .filter(|item| match left.iter().position(|other| other == *item) {
            Some(at) => {
                left.swap_remove(at);
                false
            }
            None => true,
        })
        .cloned()
        .collect();
}

#[derive(Clone, Debug)]
pub struct Run {
    pub trace: Trace,
    pub text: u64,
    pub outcome: Outcome,
    pub stderr: String,
}

pub struct Program {
    pub binary: PathBuf,
    pub work: PathBuf,
    pub input: Input,
    pub timeout: Duration,
    pub turns: u64,
    pub env: Vec<(String, PathBuf)>,
}

static NEXT: AtomicU64 = AtomicU64::new(0);

impl Program {
    pub fn run(&self, plan: &Plan) -> Result<Run, String> {
        return self.run_with(plan, &self.input);
    }

    pub fn run_with(&self, plan: &Plan, input: &Input) -> Result<Run, String> {
        let at = self.work.join(format!("run-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let (plan_file, trace_file) = (at.with_extension("plan"), at.with_extension("trace"));
        let result = self.run_files(plan, input, &plan_file, &trace_file);
        let _ = std::fs::remove_file(&plan_file);
        let _ = std::fs::remove_file(&trace_file);
        return result;
    }

    fn run_files(&self, plan: &Plan, input: &Input, plan_file: &Path, trace_file: &Path) -> Result<Run, String> {
        let io = |what: &str, error: std::io::Error| format!("{what}: {error}");
        std::fs::write(plan_file, plan.directives(self.turns)).map_err(|error| io("schedule plan", error))?;
        let mut command = Command::new(&self.binary);
        command.arg("--schedule-plan").arg(plan_file).arg("--schedule-trace").arg(trace_file).arg("--").args(&input.args);
        command.env_clear().env("ATTO_TEST_GUEST", "1");
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command.stdin(filled_pipe(&input.stdin)?).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| io("program under test", error))?;
        let out = child.stdout.take().map(reader);
        let err = child.stderr.take().map(reader);
        let limit = Instant::now() + self.timeout;
        let mut pause = Duration::from_micros(500);
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|error| io("wait", error))? {
                break Some(status);
            }
            if Instant::now() >= limit {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            std::thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(10));
        };
        let text_of = |handle: Option<std::thread::JoinHandle<Vec<u8>>>| {
            String::from_utf8_lossy(&handle.and_then(|one| one.join().ok()).unwrap_or_default()).into_owned()
        };
        let (stdout, stderr) = (text_of(out), text_of(err));
        let Some(status) = status else {
            return Err(format!("the program was still running after {:?} (--timeout)", self.timeout));
        };
        let text = std::fs::read_to_string(trace_file)
            .map_err(|_| format!("the program did not start under control: {}", stderr.trim()))?;
        let trace = Trace::parse(&text)?;
        let exit = match (status.code(), trace.stopped) {
            (Some(EXIT_DEADLOCK), Some(Stopped::Deadlock)) => "deadlock".to_owned(),
            (Some(EXIT_TURNS), Some(Stopped::Turns)) => "turn limit".to_owned(),
            (Some(code), _) => code.to_string(),
            (None, _) => signal_name(status),
        };
        return Ok(Run {
            outcome: outcome(&trace, exit, &stdout),
            text: text.bytes().fold(0xcbf2_9ce4_8422_2325, |sum, byte| (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)),
            trace,
            stderr,
        });
    }
}

#[cfg(unix)]
fn signal_name(status: std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    return format!("signal {}", status.signal().unwrap_or(0));
}
#[cfg(not(unix))]
fn signal_name(_: std::process::ExitStatus) -> String {
    return "signal".into();
}

fn reader(stream: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    return std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut stream = stream;
        let _ = (&mut stream).take(MAX_OUTPUT).read_to_end(&mut out);
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
        out
    });
}

/// All input is there before the program starts, so when it arrives is not
/// one more thing that varies.
fn filled_pipe(data: &[u8]) -> Result<Stdio, String> {
    if data.is_empty() {
        return Ok(Stdio::null());
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::fd::{FromRawFd, OwnedFd};
        let mut ends = [0i32; 2];
        // SAFETY: `ends` has room for the two descriptors, which are owned below.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return Err("pipe failed".into());
        }
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        for fd in ends {
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        unsafe { libc::fcntl(ends[1], libc::F_SETFL, libc::O_NONBLOCK) };
        std::fs::File::from(write).write_all(data).map_err(|_| "the input is larger than a pipe holds".to_owned())?;
        return Ok(Stdio::from(read));
    }
    #[cfg(not(unix))]
    return Err("program input needs a Unix host".into());
}

fn outcome(trace: &Trace, exit: String, stdout: &str) -> Outcome {
    let mut failures = Vec::new();
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    for event in trace.turns.iter().flat_map(|turn| &turn.events) {
        match event {
            Event::End { frame, ok: false } => failures.push(match trace.frames.get(frame) {
                Some(info) => {
                    let name = trace.type_name(info.actor);
                    match info.role {
                        Role::Start => format!("{name} failed to start"),
                        Role::Receive => format!("a receive of {name} failed"),
                        Role::TearDown => format!("tear_down of {name} failed"),
                    }
                }
                None => "a task failed".into(),
            }),
            Event::Send { actor, code, .. } if *code != 0 => {
                let why = match code {
                    1 => "is full",
                    2 => "was closed",
                    _ => "had ended",
                };
                *refused.entry(format!("a message to {} was refused because it {why}", trace.type_name(*actor))).or_default() += 1;
            }
            _ => {}
        }
    }
    let mut state: Vec<String> = trace
        .finals
        .iter()
        .map(|(actor, values)| {
            let fields: Vec<String> = values
                .iter()
                .enumerate()
                .filter_map(|(at, value)| {
                    let field = trace.field(*actor, at)?;
                    // Which number an actor got depends on the order.
                    let plain = !field.ty.contains("Ref<");
                    plain.then(|| format!("{} = {}", field.name, show(&field.ty, *value)))
                })
                .collect();
            format!("{} {{ {} }}", trace.type_name(*actor), fields.join(", "))
        })
        .filter(|text| !text.ends_with("{  }"))
        .chain(refused.into_iter().map(|(text, count)| if count == 1 { text } else { format!("{text} ({count} times)") }))
        .collect();
    failures.sort();
    state.sort();
    let mut output: Vec<String> = stdout.lines().map(|line| format!("prints {line:?}")).collect();
    output.sort();
    return Outcome { exit, failures, state, output };
}

pub fn show(ty: &str, value: i64) -> String {
    return match ty {
        "bool" => (value != 0).to_string(),
        "int" | "i64" | "long" | "i32" => value.to_string(),
        "String" | "string" => format!("text #{:06x}", value & 0xff_ffff),
        _ => format!("#{value:x}"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_are_read_back_as_they_are_written() {
        for text in ["default", "random:7", "3:1", "3:1,9:-1,12:-2"] {
            assert_eq!(Plan::parse(text).unwrap().to_string(), text);
        }
        for text in ["", "3", "3:1,3:2", "9:1,3:1", "random:x", "3:1,"] {
            assert!(Plan::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn outcomes_name_only_what_differs() {
        let one = Outcome { exit: "0".into(), state: vec!["A { x = 1 }".into(), "B { y = 1 }".into()], ..Outcome::default() };
        let two = Outcome { exit: "0".into(), state: vec!["A { x = 2 }".into(), "B { y = 1 }".into()], ..Outcome::default() };
        assert_eq!(one.unlike(&two), "A { x = 1 }");
        assert_eq!(one.unlike(&one), "no failure");
        assert_eq!(one.differing_field(&two), "A.x");
    }
}
