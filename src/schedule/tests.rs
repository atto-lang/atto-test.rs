//! Real compiled programs with planted races, and the same programs fixed.
//!
//!   ATTO_COMPILER=... ATTO_RUNTIME_DIR=... cargo test --lib schedule::tests -- --ignored

use super::explore::{explore, parallel, Class, Limits};
use super::run::{Input, Outcome, Plan, Program};
use super::toolchain::{Toolchain, Wanted};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LIMITS: Limits = Limits { schedules: 20_000, time: Duration::from_secs(60), jobs: 4, seed: 1, any_exit: false };

const PROGRAMS: [(&str, Option<(Class, &str)>); 16] = [
    ("racy/array-order", Some((Class::Order, "Log.lines"))),
    ("safe/array-order", None),
    ("racy/deadlock", Some((Class::Deadlock, "waits for a value in channel"))),
    ("racy/last-writer", Some((Class::Order, "Cell.value"))),
    ("racy/lost-update", Some((Class::LostUpdate, "Account.balance"))),
    ("racy/mailbox-overflow", Some((Class::Overflow, "Sink"))),
    ("racy/oversold", Some((Class::StaleDecision, "Seats.free"))),
    ("racy/send-after-stop", Some((Class::Shutdown, "Sink"))),
    ("racy/sleep-is-not-a-lock", Some((Class::Timing, "Worker.ready"))),
    ("racy/use-before-ready", Some((Class::Order, "Cache.value"))),
    ("safe/commuting-counter", None),
    ("safe/deadlock", None),
    ("safe/lost-update", None),
    ("safe/mailbox-overflow", None),
    ("safe/oversold", None),
    ("safe/use-before-ready", None),
];

fn source(name: &str) -> PathBuf {
    return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/programs").join(format!("{name}.atto"));
}

fn program(tools: &Toolchain, name: &str, work: &Path) -> Program {
    let work = work.join(name);
    let binary = tools.build(&source(name), &work, false).unwrap();
    return Program { binary, work, input: Input::default(), timeout: Duration::from_secs(60), turns: 20000, coverage: false, idle: Default::default() };
}

/// Random orders are chosen without any analysis, so they check the claim
/// that the exploration saw everything that can come out.
fn outcomes_of_random_orders(program: &Program) -> BTreeSet<Outcome> {
    let seeds: Vec<u64> = (1..=300).collect();
    return parallel(4, &seeds, |seed| program.run(&Plan { picks: Vec::new(), seed: Some(*seed) }).unwrap().outcome)
        .into_iter()
        .collect();
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn planted_races_are_found_and_fixed_programs_pass() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    // The first build also compiles the runtime.
    program(&tools, PROGRAMS[0].0, work.path());
    parallel(3, &PROGRAMS, |(name, expected)| {
        let program = program(&tools, name, work.path());
        let result = explore(&program, LIMITS).unwrap();
        assert!(result.exhaustive, "{name}: {:?}", result.limits);
        let found: Vec<_> = result.findings.iter().map(|one| (one.key.class, one.key.subject.as_str())).collect();
        match expected {
            None => assert!(found.is_empty(), "{name}: {found:?}"),
            Some((class, subject)) => {
                assert!(matches!(found[..], [(one, on)] if one == *class && on.contains(subject)), "{name}: {found:?}");
                let finding = &result.findings[0];
                let again = program.run(&finding.plan).unwrap();
                assert_eq!((again.text, &again.outcome), (finding.text, &finding.outcome), "{name}: replay");
            }
        }
        let random = outcomes_of_random_orders(&program);
        assert!(random.is_subset(&result.seen), "{name}: random orders reached more: {:?}", random.difference(&result.seen));
        assert_eq!(expected.is_some(), result.seen.len() > 1, "{name}");
    });
}

fn fuzz_limits(jobs: usize, orders: bool) -> super::fuzz::Limits {
    return super::fuzz::Limits { cases: 40_000, time: Duration::from_secs(60), jobs, seed: 1, orders };
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn coverage_leads_the_fuzzer_through_a_parser() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    if tools.cranelift() {
        return; // It has no coverage, and without that this is out of reach.
    }
    let work = tempfile::tempdir().unwrap();
    let mut program = program(&tools, "fuzz/parser", work.path());
    program.binary = tools.build(&source("fuzz/parser"), &work.path().join("covered"), true).unwrap();
    program.coverage = true;
    let text = std::fs::read_to_string(source("fuzz/parser")).unwrap();
    let found = super::fuzz::fuzz(&program, &text, Vec::new(), fuzz_limits(4, false)).unwrap();
    let failure = found.failure.expect("no input reached the panic");
    assert_eq!(failure.kind, "panic in main");
    let lines: Vec<&[u8]> = failure.input.split(|byte| *byte == b'\n').collect();
    assert!(matches!(lines[..], [b"strict", last] if last.starts_with(b"limit=") && last.len() == 23), "{lines:?}");
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_race_that_needs_the_right_input_is_found() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "fuzz/commands", work.path());
    assert!(explore(&program, LIMITS).unwrap().findings.is_empty(), "without input nothing happens");
    let text = std::fs::read_to_string(source("fuzz/commands")).unwrap();
    let limits = super::fuzz::Limits { cases: 3000, ..fuzz_limits(4, true) };
    let found = super::fuzz::fuzz(&program, &text, Vec::new(), limits).unwrap();
    let races: Vec<Class> = found
        .corpus
        .iter()
        .take(16)
        .flat_map(|stdin| {
            let input = Input { args: Vec::new(), stdin: stdin.clone() };
            super::explore::explore_with(&program, &input, Limits { schedules: 200, ..LIMITS }).unwrap().findings
        })
        .map(|finding| finding.key.class)
        .collect();
    assert!(races.contains(&Class::LostUpdate), "{races:?}");
}

/// Little programs nobody thought about. When the exploration says that it saw
/// everything, random orders must not come out any other way.
///
/// ATTO_RACE_SECONDS and ATTO_RACE_SEED choose how long and which ones.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn random_programs_have_no_results_that_the_exploration_misses() {
    let setting = |name: &str, otherwise: u64| std::env::var(name).ok().and_then(|text| text.parse().ok()).unwrap_or(otherwise);
    let (time, first) = (Duration::from_secs(setting("ATTO_RACE_SECONDS", 30)), setting("ATTO_RACE_SEED", 1));
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "random/steps", work.path());
    let started = std::time::Instant::now();
    let (mut complete, mut racy, mut stopped, mut wrong) = (0, 0, 0, Vec::new());
    for seed in first.. {
        if started.elapsed() > time {
            break;
        }
        let pick = |at: u64, n: u64| super::order::hash(&[seed, at]) % n;
        let lines = (0..2 + pick(0, 3)).map(|at| match pick(at * 2 + 1, 11) {
            0..=2 => format!("l{}\n", 1 + pick(at * 2 + 2, 5)),
            3..=6 => format!("a{}\n", 1 + pick(at * 2 + 2, 8)),
            _ => format!("b{}\n", 1 + pick(at * 2 + 2, 8)),
        });
        let input = Input { args: Vec::new(), stdin: lines.collect::<String>().into_bytes() };
        let limits = Limits { schedules: 20_000, time: Duration::from_secs(15), ..LIMITS };
        let result = super::explore::explore_with(&program, &input, limits).unwrap();
        if !result.exhaustive {
            stopped += 1;
            continue;
        }
        complete += 1;
        racy += usize::from(result.seen.len() > 1);
        assert_eq!(result.seen.len() > 1, !result.findings.is_empty(), "{:?}", String::from_utf8_lossy(&input.stdin));
        let seeds: Vec<u64> = (1..=150).collect();
        let random = parallel(4, &seeds, |seed| program.run_with(&Plan { picks: Vec::new(), seed: Some(*seed) }, &input).unwrap().outcome);
        for (at, outcome) in random.into_iter().enumerate() {
            if !result.seen.contains(&outcome) {
                wrong.push(format!("{:?} with random:{} after {} runs: {outcome:?}", String::from_utf8_lossy(&input.stdin), at + 1, result.runs));
                break;
            }
        }
    }
    eprintln!("{complete} programs explored completely, {racy} of them with races; {stopped} were too big");
    assert!(wrong.is_empty(), "{} programs: {:#?}", wrong.len(), &wrong[..wrong.len().min(5)]);
    assert!(complete >= 5, "too few programs to say anything");
}
