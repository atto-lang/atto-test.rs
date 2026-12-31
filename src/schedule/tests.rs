//! Real compiled programs with planted races, and the same programs fixed.
//!
//!   ATTO_COMPILER=... ATTO_RUNTIME_DIR=... cargo test --lib schedule::tests -- --ignored

use super::explore::{explore, parallel, Class, Limits};
use super::run::{Input, Outcome, Plan, Program};
use super::toolchain::{Toolchain, Wanted};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LIMITS: Limits = Limits { schedules: 400, time: Duration::from_secs(60), jobs: 4, seed: 1 };

const PROGRAMS: [(&str, Option<(Class, &str)>); 12] = [
    ("racy/deadlock", Some((Class::Deadlock, "waits for a value in channel"))),
    ("racy/last-writer", Some((Class::Order, "Cell.value"))),
    ("racy/lost-update", Some((Class::LostUpdate, "Account.balance"))),
    ("racy/oversold", Some((Class::StaleDecision, "Seats.free"))),
    ("racy/send-after-stop", Some((Class::Shutdown, "Sink"))),
    ("racy/sleep-is-not-a-lock", Some((Class::Timing, "Worker.ready"))),
    ("racy/use-before-ready", Some((Class::Order, "Cache.value"))),
    ("safe/commuting-counter", None),
    ("safe/deadlock", None),
    ("safe/lost-update", None),
    ("safe/oversold", None),
    ("safe/use-before-ready", None),
];

fn program(tools: &Toolchain, name: &str, work: &Path) -> Program {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/programs").join(format!("{name}.atto"));
    let work = work.join(name);
    let binary = tools.build(&source, &work, false).unwrap();
    return Program { binary, work, input: Input::default(), timeout: Duration::from_secs(60), turns: 20000, env: Vec::new() };
}

/// Random orders are chosen without any analysis, so they check the claim
/// that the exploration saw everything that can come out.
fn outcomes_of_random_orders(program: &Program) -> BTreeSet<Outcome> {
    let seeds: Vec<u64> = (1..=60).collect();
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
