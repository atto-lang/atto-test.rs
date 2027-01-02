//! A selected named test is compiled as a source root. The runtime controls
//! the actual worker lanes and records the guest's receive events.
use super::run::{Input, Plan, Program, Run};
use super::toolchain::{digest, NamedBinary, Toolchain, Wanted};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

// Adapted from atto-dst.rs c84d26b83721912e01c42efa5a32e9465daf763a.
// The vendored codec differs only in its import of these definitions.
mod trace_codec;
const TRACE_VERSION: u32 = 1;
const MAX_OPTIONS: usize = 65_536;
#[derive(Debug, PartialEq, Eq)]
struct Decision {
    site: String,
    options: Vec<u64>,
    selected: u64,
}
#[derive(Debug, PartialEq, Eq)]
struct Trace {
    version: u32,
    decisions: Vec<Decision>,
}

pub(crate) struct Native {
    pub compiler: String,
    tools: Toolchain,
    seed: Option<u64>,
    timeout: Duration,
    record: Option<PathBuf>,
    replay: Option<PathBuf>,
}

fn read_trace(path: &Path) -> Result<Trace, String> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    if !file.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("expected regular replay file".into());
    }
    let mut bytes = vec![];
    file.take(trace_codec::MAX_TRACE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    trace_codec::decode(&bytes).map_err(|e| format!("invalid ATTODST trace: {e}"))
}

fn schedule(trace: &Trace, key: &str) -> Result<Plan, String> {
    let mut picks = vec![];
    if trace.decisions.is_empty() {
        return Err("empty native replay".into());
    }
    for (step, decision) in trace.decisions.iter().enumerate() {
        if !decision.site.starts_with(&format!("native/{key}/{step}/")) {
            return Err(format!("replay source or site mismatch at turn {step}"));
        }
        if decision.options.len() > 1 {
            picks.push((step as u64, decision.selected as i64));
        }
    }
    if picks.len() > 4096 {
        return Err("native replay exceeds 4096 choices".into());
    }
    Ok(Plan { seed: None, picks })
}

fn capture(run: &Run, key: &str) -> Result<Trace, String> {
    if run.trace.opaque || !run.trace.missed.is_empty() {
        return Err("incomplete or divergent native trace".into());
    }
    let mut decisions = Vec::new();
    let mut size = 16;
    for (step, turn) in run.trace.turns.iter().enumerate() {
        let mut options: Vec<_> = turn.lanes.iter().map(|&lane| lane as u64).collect();
        options.sort_unstable();
        // Include actual receiver IDs and message sequences, even for
        // singleton choices. A different event stream fails exact replay.
        let facts = digest(format!("{:?}/{:?}", turn.clock, turn.events).as_bytes());
        let site = format!("native/{key}/{step}/{facts}");
        size += 16 + site.len() + options.len() * 8;
        if size > trace_codec::MAX_TRACE_BYTES {
            return Err("native trace size limit".into());
        }
        decisions.push(Decision {
            site,
            options,
            selected: turn.lane as u64,
        });
    }
    let trace = Trace {
        version: TRACE_VERSION,
        decisions,
    };
    schedule(&trace, key)?;
    Ok(trace)
}

impl Native {
    pub fn new(
        compiler: &str,
        runtime: Option<&str>,
        root: &Path,
        seed: Option<i64>,
        timeout: Duration,
        record: Option<&str>,
        replay: Option<&str>,
    ) -> Result<Self, String> {
        let tools = Toolchain::find(Wanted {
            compiler: Some(compiler.into()),
            runtime: runtime.map(PathBuf::from),
        })?;
        Ok(Self {
            compiler: tools
                .compiler
                .to_str()
                .ok_or("invalid compiler path")?
                .to_owned(),
            tools,
            seed: seed.map(|s| s as u64),
            timeout,
            record: record.map(|p| root.join(p)),
            replay: replay.map(|p| root.join(p)),
        })
    }

    pub fn execute(
        &self,
        selected: &str,
        run_plain: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        let key = digest(selected.as_bytes());
        let expected = self.replay.as_deref().map(read_trace).transpose()?;
        let plan = match &expected {
            Some(trace) => schedule(trace, &key)?,
            None => Plan {
                picks: vec![],
                seed: self.seed,
            },
        };
        let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
        let dir = temp.path().canonicalize().map_err(|e| e.to_string())?;
        let source = dir.join("selected.atto");
        std::fs::write(&source, selected).map_err(|e| e.to_string())?;
        let binary = match self.tools.build_named(&source, &dir)? {
            NamedBinary::Controlled(path) => path,
            NamedBinary::Plain(path) => {
                if self.record.is_some() || expected.is_some() {
                    return Err("recording and replay require a scheduled actor test".into());
                }
                return run_plain(&path);
            }
        };
        let program = Program {
            binary,
            work: dir,
            input: Input::default(),
            timeout: self.timeout,
            turns: 20000,
            coverage: false,
            idle: Default::default(),
        };
        let run = program.run(&plan)?;
        if self.record.is_some() || expected.is_some() {
            let actual = capture(&run, &key)?;
            if let Some(expected) = expected {
                if actual != expected {
                    let step = actual
                        .decisions
                        .iter()
                        .zip(&expected.decisions)
                        .take_while(|(a, b)| a == b)
                        .count();
                    return Err(format!("actor replay diverged at turn {step}"));
                }
            }
            if let Some(path) = &self.record {
                let bytes = trace_codec::encode(&actual).map_err(|e| e.to_string())?;
                let mut file =
                    tempfile::NamedTempFile::new_in(path.parent().ok_or("invalid trace path")?)
                        .map_err(|e| e.to_string())?;
                file.write_all(&bytes).map_err(|e| e.to_string())?;
                file.persist_noclobber(path)
                    .map_err(|e| format!("cannot save trace: {e}"))?;
            }
        }
        if run.outcome.failed() {
            let timeline = super::report::steps_of(&run.trace).join("\n");
            return Err(format!(
                "schedule {plan}, exit {}\n{timeline}\n{}\n{}\n{}",
                run.outcome.exit,
                run.outcome.failures.join("\n"),
                run.outcome.state.join("\n"),
                run.stderr
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Trace {
        Trace {
            version: TRACE_VERSION,
            decisions: vec![
                Decision {
                    site: "native/a/0/start".into(),
                    options: vec![1],
                    selected: 1,
                },
                Decision {
                    site: "native/a/1/mail".into(),
                    options: vec![1, 2],
                    selected: 2,
                },
            ],
        }
    }

    #[test]
    fn replay_preserves_turn_numbers_and_checks_source() {
        let mut trace = sample();
        assert_eq!(schedule(&trace, "a").unwrap().picks, [(1, 2)]);
        assert!(schedule(&trace, "b").is_err());
        trace.decisions.reverse();
        assert!(schedule(&trace, "a").is_err());
        trace.decisions.clear();
        assert!(schedule(&trace, "a").is_err());
    }

    #[test]
    fn replay_requires_complete_canonical_records() {
        let trace = sample();
        let mut bytes = trace_codec::encode(&trace).unwrap();
        assert_eq!(trace_codec::decode(&bytes).unwrap(), trace);
        for end in 0..bytes.len() {
            assert!(trace_codec::decode(&bytes[..end]).is_err());
        }
        bytes.push(0);
        assert!(trace_codec::decode(&bytes).is_err());
        bytes.pop();
        *bytes.last_mut().unwrap() = 1;
        assert!(trace_codec::decode(&bytes).is_err());
        let mut duplicate = trace;
        duplicate.decisions[1].options.push(2);
        assert!(trace_codec::encode(&duplicate).is_err());
    }
}
