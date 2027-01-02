//! Real compiled programs with planted races, and the same programs fixed.
//!
//!   ATTO_COMPILER=... ATTO_RUNTIME_DIR=... cargo test --lib schedule::tests -- --ignored

use super::explore::{explore, parallel, Class, Exploration, Limits};
use super::pattern::{overlaps, Kind};
use super::run::{Input, Outcome, Plan, Program};
use super::toolchain::{Toolchain, Wanted};
use super::trace::{Event, Trace, MAIN};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LIMITS: Limits = Limits {
    schedules: 20_000,
    time: Duration::from_secs(60),
    jobs: 4,
    seed: 1,
    any_exit: false,
};

const PROGRAMS: [(&str, Option<(Class, &str)>); 26] = [
    ("racy/after-columns", Some((Class::Order, "Log.last"))),
    ("racy/array-order", Some((Class::Order, "Log.lines"))),
    ("safe/array-order", None),
    (
        "racy/deadlock",
        Some((Class::Deadlock, "waits for a value in channel")),
    ),
    (
        "racy/isolated",
        Some((Class::LostUpdate, "Account.balance")),
    ),
    ("racy/last-writer", Some((Class::Order, "Cell.value"))),
    ("racy/long-sleep", Some((Class::Timing, ""))),
    (
        "racy/lost-update",
        Some((Class::LostUpdate, "Account.balance")),
    ),
    (
        "racy/lost-update-array",
        Some((Class::LostUpdate, "Stock.counts")),
    ),
    ("racy/mailbox-overflow", Some((Class::Overflow, "Sink"))),
    ("racy/oversold", Some((Class::StaleDecision, "Seats.free"))),
    (
        "racy/reentrant-array",
        Some((Class::LostUpdate, "Stock.counts")),
    ),
    (
        "racy/reentrant-scan",
        Some((Class::LostUpdate, "Stock.counts")),
    ),
    (
        "racy/restart-cleanup",
        Some((Class::Timing, "Worker.finished")),
    ),
    ("racy/send-after-stop", Some((Class::Shutdown, "Sink"))),
    (
        "racy/sleep-is-not-a-lock",
        Some((Class::Timing, "Worker.ready")),
    ),
    ("racy/use-before-ready", Some((Class::Order, "Cache.value"))),
    ("safe/array-elements", None),
    ("safe/array-scan", None),
    ("safe/commuting-counter", None),
    ("safe/deadlock", None),
    ("safe/lost-update", None),
    ("safe/mailbox-overflow", None),
    ("safe/oversold", None),
    ("safe/stop-cleanup", None),
    ("safe/use-before-ready", None),
];

fn source(name: &str) -> PathBuf {
    return PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/programs")
        .join(format!("{name}.atto"));
}

fn program(tools: &Toolchain, name: &str, work: &Path) -> Program {
    let work = work.join(name);
    let binary = tools.build(&source(name), &work, false, true).unwrap();
    return Program {
        binary,
        work,
        input: Input::default(),
        timeout: Duration::from_secs(60),
        turns: 20000,
        coverage: false,
        idle: Default::default(),
    };
}

/// Random orders are chosen without any analysis, so they check the claim
/// that the exploration saw everything that can come out.
fn outcomes_of_random_orders(program: &Program) -> BTreeSet<Outcome> {
    let seeds: Vec<u64> = (1..=300).collect();
    return parallel(4, &seeds, |seed| {
        program
            .run(&Plan {
                picks: Vec::new(),
                seed: Some(*seed),
            })
            .unwrap()
            .outcome
    })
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
        let found: Vec<_> = result
            .findings
            .iter()
            .map(|one| (one.key.class, one.key.subject.as_str()))
            .collect();
        match expected {
            None => assert!(found.is_empty(), "{name}: {found:?}"),
            Some((class, subject)) => {
                assert!(
                    matches!(found[..], [(one, on)] if one == *class && on.contains(subject)),
                    "{name}: {found:?}"
                );
                let finding = &result.findings[0];
                let again = program.run(&finding.plan).unwrap();
                assert_eq!(
                    (again.text, &again.outcome),
                    (finding.text, &finding.outcome),
                    "{name}: replay"
                );
            }
        }
        let random = outcomes_of_random_orders(&program);
        assert!(
            random.is_subset(&result.seen),
            "{name}: random orders reached more: {:?}",
            random.difference(&result.seen)
        );
        // Those lose the update in every order, so no two orders differ.
        let varies = expected.is_some() && !name.contains("reentrant");
        assert_eq!(varies, result.seen.len() > 1, "{name}");
    });
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn every_printed_text_is_kept_with_its_order() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "printed/two-orders", work.path());
    let result = explore(&program, LIMITS).unwrap();
    assert_eq!(
        super::printed(&result),
        r#"atto-printed/1 every
"\"1\"\n\"2\"\n" 3
"\"2\"\n\"1\"\n" 3
"#
    );
}

#[test]
fn printed_texts_say_whether_the_search_was_finished() {
    let mut result = Exploration::default();
    assert_eq!(super::printed(&result), "atto-printed/1 some\n");
    result.exhaustive = true;
    result.printed.insert(("deadlock".into(), String::new()));
    result.printed.insert(("0".into(), "a\\b\tc\n".into()));
    assert_eq!(
        super::printed(&result),
        "atto-printed/1 every\n\"a\\\\b\\u0009c\\n\" 0\n\"\" deadlock\n"
    );
}

/// Receives wait when main fails, or when another receive throws. They are cut
/// short, which is no failure of theirs, so the order of that is no race.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_receive_that_is_cut_short_did_not_fail() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    for name in [
        "end/main-fails",
        "end/slow-cleanup",
        "end/throw-during-cleanup",
    ] {
        let result = explore(&program(&tools, name, work.path()), LIMITS).unwrap();
        let found: Vec<_> = result.findings.iter().map(|one| one.key.class).collect();
        assert!(
            result.exhaustive && matches!(found[..], [Class::Failure]),
            "{name}: {found:?}"
        );
        assert_eq!(result.seen.len(), 1, "{name}: {:?}", result.seen);
    }
}

/// A cleanup that hangs ends at its time limit. That may not depend on how fast
/// this computer is, or a plan would not say what a run does.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_plan_means_one_run_when_cleanup_hangs() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    for name in [
        "end/cleanup-hangs",
        "end/cleanup-waits-forever",
        "end/slow-cleanup",
    ] {
        let program = program(&tools, name, work.path());
        for seed in 0..25 {
            let plan = Plan {
                picks: Vec::new(),
                seed: (seed > 0).then_some(seed),
            };
            let runs = parallel(4, &[0; 12], |_| program.run(&plan).unwrap());
            assert!(
                runs.iter().all(|run| run.text == runs[0].text),
                "{name}: plan {seed} has several runs"
            );
            assert_eq!(runs[0].trace.stopped, None, "{name}: plan {seed}");
        }
    }
}

/// What is wrong with the lives of the frames in a complete trace: a receive, a
/// hook or a task begins once, then acts, then ends once, and does nothing more.
fn bad_life(trace: &Trace) -> Option<String> {
    let mut alive: BTreeMap<i64, bool> = BTreeMap::new();
    for event in trace.turns.iter().flat_map(|turn| &turn.events) {
        let begun = match event {
            Event::Begin { frame, .. } => Some(*frame),
            Event::Task { task, .. } => Some(*task),
            _ => None,
        };
        if begun.is_some_and(|frame| alive.insert(frame, true).is_some()) {
            return Some(format!("begins twice: {event:?}"));
        }
        let Some(frame) = event.frame().filter(|frame| *frame != MAIN) else {
            continue;
        };
        match alive.get(&frame) {
            None => return Some(format!("{frame} acts before it begins: {event:?}")),
            Some(false) => return Some(format!("{frame} acts after its end: {event:?}")),
            Some(true) => {}
        }
        if matches!(event, Event::End { .. } | Event::TaskEnd { .. }) {
            alive.insert(frame, false);
        }
    }
    let left = alive.into_iter().find(|(_, alive)| *alive);
    return left.map(|(frame, _)| format!("{frame} never ends"));
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn everything_that_begins_ends_once() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let ends = [
        "end/main-fails",
        "end/slow-cleanup",
        "end/throw-during-cleanup",
        "end/cleanup-hangs",
        "end/cleanup-waits-forever",
        "end/polls",
    ];
    let names: Vec<&str> = PROGRAMS.iter().map(|one| one.0).chain(ends).collect();
    parallel(3, &names, |name| {
        let program = program(&tools, name, work.path());
        // In some orders main ends before anything else has begun.
        let mut began = false;
        for seed in 0..60 {
            let plan = Plan {
                picks: Vec::new(),
                seed: (seed > 0).then_some(seed),
            };
            let trace = program.run(&plan).unwrap().trace;
            let mut events = trace.turns.iter().flat_map(|turn| &turn.events);
            let begins = |event| matches!(event, &Event::Begin { .. } | &Event::Task { .. });
            began |= events.any(begins);
            // A run that was stopped in the middle leaves some of them open.
            if trace.stopped.is_none() {
                assert_eq!(bad_life(&trace), None, "{name}: plan {seed}");
            }
        }
        assert!(began, "{name}: nothing began");
    });
}

#[test]
fn a_life_that_makes_no_sense_is_noticed() {
    let trace = |events: &str| {
        let text = format!("atto-schedule 1\nD 1 A 1\n{events}");
        return Trace::parse(&text).unwrap();
    };
    for (events, wrong) in [
        ("B 5 1 1 1\nW 5 0 3\nE 5 1\n", ""),
        ("B 5 1 1 1\nE 5 2\nE 5 1\n", "after its end"),
        ("B 5 1 1 1\nE 5 1\nW 5 0 3\n", "after its end"),
        ("W 5 0 3\nB 5 1 1 1\nE 5 1\n", "before it begins"),
        ("B 5 1 1 1\nB 5 1 1 2\nE 5 1\n", "begins twice"),
        ("B 5 1 1 1\nT 5 6\nE 5 1\n", "6 never ends"),
        ("T 0 6\nJ 6\nJ 6\n", "after its end"),
    ] {
        let found = bad_life(&trace(events)).unwrap_or_default();
        assert_eq!(found.is_empty(), wrong.is_empty(), "{events}: {found}");
        assert!(found.contains(wrong), "{events}: {found}");
    }
}

fn fuzz_limits(jobs: usize, orders: bool) -> super::fuzz::Limits {
    return super::fuzz::Limits {
        cases: 40_000,
        time: Duration::from_secs(60),
        jobs,
        seed: 1,
        orders,
    };
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn coverage_leads_the_fuzzer_through_a_parser() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut program = program(&tools, "fuzz/parser", work.path());
    program.binary = tools
        .build(
            &source("fuzz/parser"),
            &work.path().join("covered"),
            true,
            false,
        )
        .unwrap();
    program.coverage = true;
    let text = std::fs::read_to_string(source("fuzz/parser")).unwrap();
    let found = super::fuzz::fuzz(&program, &text, Vec::new(), fuzz_limits(4, false)).unwrap();
    let failure = found.failure.expect("no input reached the panic");
    assert_eq!(failure.kind, "panic in main");
    let lines: Vec<&[u8]> = failure.input.split(|byte| *byte == b'\n').collect();
    assert!(
        matches!(lines[..], [b"strict", last] if last.starts_with(b"limit=") && last.len() == 23),
        "{lines:?}"
    );
}

/// Making a failing input smaller ends too when the time is over: each try is a
/// run, and the runs of a large input can take seconds.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_failing_input_stays_as_it_is_when_no_time_is_left() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "fuzz/parser", work.path());
    let found = super::fuzz::Failure {
        input: b"one\ntwo\nstrict\nlimit=12345678901234567\nthree\n".to_vec(),
        plan: Plan::default(),
        kind: "panic in main".into(),
    };
    let shrink = |enough| super::fuzz::shrink(&program, found.clone(), 2, enough).input;
    assert_eq!(shrink(Instant::now()), found.input);
    let small = shrink(Instant::now() + Duration::from_secs(60));
    assert!(small.starts_with(b"strict\nlimit="), "{small:?}");
    assert_eq!(small.len(), b"strict\n".len() + 23);
}

/// A step of the scheduler once looked at every wait there could be, and a run
/// like this one took minutes instead of a second.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_run_with_thousands_of_turns_is_fast() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = Program {
        timeout: Duration::from_secs(20),
        ..program(&tools, "end/polls", work.path())
    };
    let run = program.run(&Plan::default()).unwrap();
    assert_eq!(run.outcome.exit, "0");
    assert_eq!(run.outcome.state, ["Counter { polls = 6000 }"]);
    assert!(run.trace.turns.len() > 6000);
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_spent_budget_ends_the_search_after_one_run() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "racy/restart-cleanup", work.path());
    let result = super::explore::explore(
        &program,
        Limits {
            time: Duration::ZERO,
            ..LIMITS
        },
    )
    .unwrap();
    assert_eq!((result.runs, result.exhaustive), (1, false));
    assert!(
        result
            .limits
            .iter()
            .any(|limit| limit.contains("time budget")),
        "{:?}",
        result.limits
    );
}

/// Otherwise a seed does not say which inputs a search tries.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_seed_means_one_search() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    for name in ["fuzz/parser", "fuzz/commands"] {
        let mut program = program(&tools, name, work.path());
        program.binary = tools
            .build(&source(name), &work.path().join("covered"), true, false)
            .unwrap();
        program.coverage = true;
        for stdin in [&b""[..], b"strict\nlimit=1\n", b"12\n7\n"] {
            let input = Input {
                args: Vec::new(),
                stdin: stdin.to_vec(),
            };
            let learned: Vec<Vec<u64>> = (0..4)
                .map(|_| {
                    program.idle.lock().unwrap().clear(); // another copy, at other addresses
                    return super::fuzz::features(
                        &program.run_with(&Plan::default(), &input).unwrap(),
                    );
                })
                .collect();
            assert!(
                learned.iter().all(|one| *one == learned[0]),
                "{name}: copies of the program differ for {stdin:?}"
            );
        }
        let text = std::fs::read_to_string(source(name)).unwrap();
        let search = |jobs| {
            program.idle.lock().unwrap().clear();
            let found = super::fuzz::fuzz(
                &program,
                &text,
                Vec::new(),
                super::fuzz::Limits {
                    cases: 1_000,
                    time: Duration::from_secs(600),
                    ..fuzz_limits(jobs, true)
                },
            )
            .unwrap();
            return (
                found.cases,
                found.features,
                found.edges,
                found.failure.map(|failure| failure.input),
                found.corpus,
            );
        };
        let first = search(1);
        for jobs in [4, 8] {
            let again = search(jobs);
            assert_eq!(
                (again.0, again.1, again.2, &again.3),
                (first.0, first.1, first.2, &first.3),
                "{name} with {jobs} jobs"
            );
            assert!(
                again.4 == first.4,
                "{name} with {jobs} jobs: another corpus"
            );
        }
    }
}

#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn a_race_that_needs_the_right_input_is_found() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "fuzz/commands", work.path());
    assert!(
        explore(&program, LIMITS).unwrap().findings.is_empty(),
        "without input nothing happens"
    );
    let text = std::fs::read_to_string(source("fuzz/commands")).unwrap();
    let limits = super::fuzz::Limits {
        cases: 3000,
        ..fuzz_limits(4, true)
    };
    let found = super::fuzz::fuzz(&program, &text, Vec::new(), limits).unwrap();
    let races: Vec<Class> = found
        .corpus
        .iter()
        .take(16)
        .flat_map(|stdin| {
            let input = Input {
                args: Vec::new(),
                stdin: stdin.clone(),
            };
            super::explore::explore_with(
                &program,
                &input,
                Limits {
                    schedules: 200,
                    ..LIMITS
                },
            )
            .unwrap()
            .findings
        })
        .map(|finding| finding.key.class)
        .collect();
    assert!(races.contains(&Class::LostUpdate), "{races:?}");
}

/// The same program twice, with its numbers in fields and as elements of one
/// array. In every order it has to show the same overlaps.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn elements_of_an_array_are_seen_like_fields() {
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let plain = program(&tools, "random/steps", work.path());
    let mut text = std::fs::read_to_string(source("random/steps")).unwrap();
    for (from, to) in [
        (
            "let int x = 1;\n    let int y = 0;",
            "let Array<int> xy = [1, 0];",
        ),
        ("let int z = 0;", "let Array<int> zs = [0];"),
        ("s.x = s.x * 2 + 1;", "s.xy.set(0, s.xy[0] * 2 + 1);"),
        ("s.y = s.y + 1;", "s.xy.set(1, s.xy[1] + 1);"),
        ("s.x = before + 10;", "s.xy.set(0, before + 10);"),
        ("s.y = seen;", "s.xy.set(1, seen);"),
        ("s.y = now + 100;", "s.xy.set(1, now + 100);"),
        ("s.x = old + 3;", "s.xy.set(0, old + 3);"),
        ("s.y = old;", "s.xy.set(1, old);"),
        ("s.z = before + 1;", "s.zs.set(0, before + 1);"),
        ("-> s.x)", "-> s.xy[0])"),
        ("-> s.z)", "-> s.zs[0])"),
    ] {
        assert!(text.contains(from), "{from}");
        text = text.replace(from, to);
    }
    // The compilers refuse a path through a link.
    let root = work.path().canonicalize().unwrap();
    let (file, dir) = (root.join("arrays.atto"), root.join("arrays"));
    std::fs::write(&file, text).unwrap();
    let arrays = Program {
        binary: tools.build(&file, &dir, false, true).unwrap(),
        work: dir,
        ..program(&tools, "random/steps", work.path())
    };
    let of =
        |program: &Program, plan: &Plan, input: &Input| -> BTreeSet<(Kind, i64, String, bool)> {
            let run = program.run_with(plan, input).unwrap();
            let name = |actor, field| match run.trace.field(actor, field).unwrap().name.as_str() {
                "x" | "y" => "xy".into(),
                "z" => "zs".into(),
                other => other.to_owned(),
            };
            return overlaps(&run.trace)
                .iter()
                .map(|one| (one.kind, one.actor, name(one.actor, one.field), one.visible))
                .collect();
        };
    let cases: Vec<u64> = (1..=400).collect();
    let found = parallel(4, &cases, |seed| {
        let pick = |at: u64, n: u64| super::order::hash(&[*seed, at]) % n;
        let line = |at| {
            format!(
                "{}{}\n",
                ["l", "a", "b"][pick(at, 3) as usize],
                1 + pick(at + 100, if pick(at, 3) == 0 { 6 } else { 9 })
            )
        };
        let input = Input {
            args: Vec::new(),
            stdin: (0..3 + pick(0, 4))
                .map(|at| line(at + 1))
                .collect::<String>()
                .into_bytes(),
        };
        let plan = Plan {
            picks: Vec::new(),
            seed: Some(*seed),
        };
        let one = of(&plain, &plan, &input);
        assert_eq!(
            one,
            of(&arrays, &plan, &input),
            "{:?} with random:{seed}",
            String::from_utf8_lossy(&input.stdin)
        );
        return one.len();
    });
    let some = found.iter().filter(|count| **count > 0).count();
    eprintln!(
        "{some} of {} runs have overlaps, the same with arrays",
        found.len()
    );
    assert!(some >= 40, "too few overlaps to say anything: {some}");
}

/// Little programs nobody thought about. When the exploration says that it saw
/// everything, random orders must not come out any other way.
///
/// ATTO_RACE_SECONDS and ATTO_RACE_SEED choose how long and which ones.
#[test]
#[ignore = "needs ATTO_COMPILER and ATTO_RUNTIME_DIR"]
fn random_programs_have_no_results_that_the_exploration_misses() {
    let setting = |name: &str, otherwise: u64| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(otherwise)
    };
    let (time, first) = (
        Duration::from_secs(setting("ATTO_RACE_SECONDS", 30)),
        setting("ATTO_RACE_SEED", 1),
    );
    let tools = Toolchain::find(Wanted::default()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let program = program(&tools, "random/steps", work.path());
    let started = std::time::Instant::now();
    let (mut complete, mut racy, mut stopped, mut wrong) = (0, 0, 0, Vec::new());
    for seed in first.. {
        // A busy computer gets more time, up to ten times as much.
        if started.elapsed() > if complete < 5 { time * 10 } else { time } {
            break;
        }
        let pick = |at: u64, n: u64| super::order::hash(&[seed, at]) % n;
        let lines = (0..2 + pick(0, 3)).map(|at| match pick(at * 2 + 1, 11) {
            0..=2 => format!("l{}\n", 1 + pick(at * 2 + 2, 6)),
            3..=6 => format!("a{}\n", 1 + pick(at * 2 + 2, 9)),
            _ => format!("b{}\n", 1 + pick(at * 2 + 2, 9)),
        });
        let input = Input {
            args: Vec::new(),
            stdin: lines.collect::<String>().into_bytes(),
        };
        let limits = Limits {
            schedules: 20_000,
            time: Duration::from_secs(15),
            ..LIMITS
        };
        let result = super::explore::explore_with(&program, &input, limits).unwrap();
        if !result.exhaustive {
            stopped += 1;
            continue;
        }
        complete += 1;
        racy += usize::from(result.seen.len() > 1);
        assert_eq!(
            result.seen.len() > 1,
            !result.findings.is_empty(),
            "{:?}",
            String::from_utf8_lossy(&input.stdin)
        );
        let seeds: Vec<u64> = (1..=150).collect();
        let random = parallel(4, &seeds, |seed| {
            program
                .run_with(
                    &Plan {
                        picks: Vec::new(),
                        seed: Some(*seed),
                    },
                    &input,
                )
                .unwrap()
                .outcome
        });
        for (at, outcome) in random.into_iter().enumerate() {
            if !result.seen.contains(&outcome) {
                wrong.push(format!(
                    "{:?} with random:{} after {} runs: {outcome:?}",
                    String::from_utf8_lossy(&input.stdin),
                    at + 1,
                    result.runs
                ));
                break;
            }
        }
    }
    eprintln!("{complete} programs explored completely, {racy} of them with races; {stopped} were too big");
    assert!(
        wrong.is_empty(),
        "{} programs: {:#?}",
        wrong.len(),
        &wrong[..wrong.len().min(5)]
    );
    assert!(complete >= 5, "too few programs to say anything");
}
