//! Runs a controlled program once.

use super::server::Server;
use super::trace::{Event, Role, Stopped, Trace};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

/// The choices that differ from the runtime's own order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Plan {
    pub picks: Vec<(u64, i64)>,
    pub seed: Option<u64>,
}

impl Plan {
    /// `default`, `random:7`, or `12:1,15:-1` (at step 12 run lane 1, ...).
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = || {
            format!("invalid schedule {text:?}: use default, random:SEED or STEP:LANE,STEP:LANE")
        };
        if text == "default" {
            return Ok(Self::default());
        }
        if let Some(seed) = text.strip_prefix("random:") {
            return Ok(Self {
                picks: Vec::new(),
                seed: Some(seed.parse().map_err(|_| bad())?),
            });
        }
        let mut picks: Vec<(u64, i64)> = Vec::new();
        for part in text.split(',') {
            let (step, lane) = part.split_once(':').ok_or_else(bad)?;
            let pick = (
                step.parse().map_err(|_| bad())?,
                lane.parse().map_err(|_| bad())?,
            );
            if picks.last().is_some_and(|last| last.0 >= pick.0) {
                return Err(bad());
            }
            picks.push(pick);
        }
        return Ok(Self { picks, seed: None });
    }

    pub fn directives(&self, turns: u64) -> String {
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
        let picks: Vec<String> = self
            .picks
            .iter()
            .map(|(step, lane)| format!("{step}:{lane}"))
            .collect();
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
    /// How the run failed, if it did. An exit code that main returns is an
    /// answer, not a failure.
    pub fn crash(&self) -> Option<String> {
        let crashed = self.exit == "deadlock"
            || self.exit.starts_with("panic")
            || self.exit.starts_with("signal");
        let mut parts = self.failures.clone();
        parts.dedup();
        if crashed {
            parts.insert(0, self.exit.clone());
        }
        return (!parts.is_empty()).then(|| parts.join("; "));
    }

    pub fn failed(&self) -> bool {
        return self.exit != "0" || !self.failures.is_empty();
    }

    /// `Account.balance` and whatever else differs between the final states.
    pub fn differing_fields(&self, other: &Self) -> Vec<String> {
        let (mine, theirs) = (
            minus(&self.state, &other.state),
            minus(&other.state, &self.state),
        );
        let parts = |text: &str| {
            let (name, fields) = text.split_once(" { ")?;
            return Some((
                name.to_owned(),
                fields
                    .trim_end_matches(" }")
                    .split(", ")
                    .map(str::to_owned)
                    .collect::<Vec<_>>(),
            ));
        };
        let mut out = Vec::new();
        for (name, fields) in mine.iter().filter_map(|text| parts(text)) {
            for (_, others) in theirs
                .iter()
                .filter_map(|text| parts(text))
                .filter(|(other, _)| *other == name)
            {
                let unlike = fields
                    .iter()
                    .zip(&others)
                    .filter(|(a, b)| a != b)
                    .filter_map(|(a, _)| a.split_once(" = "));
                out.extend(unlike.map(|(field, _)| format!("{name}.{field}")));
            }
        }
        return out;
    }

    /// The parts that `other` does not have.
    pub fn unlike(&self, other: &Self) -> String {
        let mut parts = Vec::new();
        if self.exit != other.exit {
            parts.push(if self.exit == "deadlock" || self.exit.contains(' ') {
                self.exit.clone()
            } else {
                format!("exit {}", self.exit)
            });
        }
        for (mine, theirs) in [
            (&self.failures, &other.failures),
            (&self.state, &other.state),
            (&self.output, &other.output),
        ] {
            parts.extend(minus(mine, theirs));
        }
        if parts.is_empty() {
            parts.push(
                if self.failed() {
                    "nothing else"
                } else {
                    "no failure"
                }
                .into(),
            );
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
    pub stdout: String,
    pub stderr: String,
    /// The mapping that coverage.c describes.
    pub coverage: Option<Vec<u8>>,
}

pub struct Program {
    pub binary: PathBuf,
    pub work: PathBuf,
    pub input: Input,
    pub timeout: Duration,
    pub turns: u64,
    pub coverage: bool,
    /// Copies of the program that wait for the next run.
    pub idle: Mutex<Vec<Server>>,
}

impl Program {
    pub fn run(&self, plan: &Plan) -> Result<Run, String> {
        return self.run_with(plan, &self.input);
    }

    pub fn run_with(&self, plan: &Plan, input: &Input) -> Result<Run, String> {
        let idle = self.idle.lock().expect("runner").pop();
        let mut server = match idle {
            Some(server) => server,
            None => Server::start(&self.binary, &self.input.args, self.coverage)?,
        };
        let raw = server.run(plan, self.turns, &input.stdin, self.timeout)?;
        self.idle.lock().expect("runner").push(server);
        let raw = raw.ok_or_else(|| {
            format!(
                "the program was still running after {:?} (--timeout)",
                self.timeout
            )
        })?;
        if raw.trace.is_empty() {
            return Err(format!(
                "the program did not start under control: {}",
                raw.stderr.trim()
            ));
        }
        let trace = Trace::parse(&raw.trace)?;
        let exit = match (raw.exit.as_str(), trace.stopped) {
            ("97", Some(Stopped::Deadlock)) => "deadlock".to_owned(),
            ("98", Some(Stopped::Turns)) => "turn limit".to_owned(),
            // What main reports for a panic, or an error that nothing caught.
            ("1", _) if raw.stderr.lines().any(|line| line == "source root failed") => {
                "panic in main".to_owned()
            }
            (other, _) => other.to_owned(),
        };
        return Ok(Run {
            outcome: outcome(&trace, exit, &raw.stdout),
            stdout: raw.stdout,
            text: raw.trace.bytes().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
                (sum ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
            }),
            trace,
            stderr: raw.stderr,
            coverage: raw.coverage,
        });
    }
}

fn outcome(trace: &Trace, exit: String, stdout: &str) -> Outcome {
    let mut failures = Vec::new();
    let mut refused: BTreeMap<String, usize> = BTreeMap::new();
    for event in trace.turns.iter().flat_map(|turn| &turn.events) {
        match event {
            // What one that was cut short left undone shows in the state.
            Event::End {
                frame,
                ok: false,
                cut: false,
            } => failures.push(match trace.frames.get(frame) {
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
                *refused
                    .entry(format!(
                        "a message to {} was refused because it {why}",
                        trace.type_name(*actor)
                    ))
                    .or_default() += 1;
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
                    let Some(field) = trace.field(*actor, at) else {
                        return Some(format!("field {at} = {}", show("", *value)));
                    };
                    // Which number an actor got depends on the order.
                    let plain = !field.ty.contains("Ref<");
                    plain.then(|| format!("{} = {}", field.name, show(&field.ty, *value)))
                })
                .collect();
            format!("{} {{ {} }}", trace.type_name(*actor), fields.join(", "))
        })
        .filter(|text| !text.ends_with("{  }"))
        .chain(refused.into_iter().map(|(text, count)| {
            if count == 1 {
                text
            } else {
                format!("{text} ({count} times)")
            }
        }))
        .collect();
    failures.sort();
    state.sort();
    let mut output: Vec<String> = stdout
        .lines()
        .map(|line| format!("prints {line:?}"))
        .collect();
    output.sort();
    return Outcome {
        exit,
        failures,
        state,
        output,
    };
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
        let one = Outcome {
            exit: "0".into(),
            state: vec!["A { x = 1 }".into(), "B { y = 1 }".into()],
            ..Outcome::default()
        };
        let two = Outcome {
            exit: "0".into(),
            state: vec!["A { x = 2 }".into(), "B { y = 1 }".into()],
            ..Outcome::default()
        };
        assert_eq!(one.unlike(&two), "A { x = 1 }");
        assert_eq!(one.unlike(&one), "no failure");
        assert_eq!(one.differing_fields(&two), ["A.x"]);
    }
}
