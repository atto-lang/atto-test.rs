//! Runs a program in different orders until every order that can matter was
//! seen or the budget is used, and compares what comes out.

use super::cover::Cover;
use super::order::{hash, Cause, Order, Race};
use super::pattern::{overlaps, Kind, Overlap};
use super::run::{Input, Outcome, Plan, Program, Run};
use super::trace::{Event, Stopped, Trace, TIME};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub schedules: usize,
    pub time: Duration,
    pub jobs: usize,
    pub seed: u64,
    /// An exit code that main returns is an answer, not a failure.
    pub any_exit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Deadlock,
    LostUpdate,
    StaleDecision,
    Shutdown,
    Overflow,
    Order,
    Timing,
    Failure,
}

impl Class {
    pub fn name(self) -> &'static str {
        return match self {
            Self::Deadlock => "deadlock",
            Self::LostUpdate => "lost-update",
            Self::StaleDecision => "stale-decision",
            Self::Shutdown => "shutdown",
            Self::Overflow => "overflow",
            Self::Order => "order",
            Self::Timing => "timing",
            Self::Failure => "failure",
        };
    }
}

/// What kind of race it is and on what, `Account.balance` or an actor type.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub class: Class,
    pub subject: String,
}

#[derive(Clone)]
struct Node {
    plan: Plan,
    text: u64,
    outcome: Outcome,
    overlaps: BTreeSet<Key>,
    /// Lost updates that this run shows without a second one to compare with.
    lost: BTreeSet<Key>,
    waits: String,
    /// The run it changes one order of, and that order.
    parent: Option<(usize, Key)>,
}

const NO_RUNS_LEFT: &str = "the schedule budget ended with more orders to try";
const NO_TIME_LEFT: &str = "the time budget ended with more orders to try";

/// A plan to run, and the run it changes one order of.
type Next = (Plan, Option<(usize, Key)>);

#[derive(Clone, Debug)]
pub struct Finding {
    pub key: Key,
    pub plan: Plan,
    pub text: u64,
    pub outcome: Outcome,
    /// A run that differs from this one in one order only.
    pub contrast: Option<(Plan, Outcome)>,
}

#[derive(Debug, Default)]
pub struct Exploration {
    pub runs: usize,
    /// Runs that differ in more than the order of independent turns.
    pub orders: usize,
    pub seen: BTreeSet<Outcome>,
    /// How each run ended and exactly what it printed.
    pub printed: BTreeSet<(String, String)>,
    /// Every order was seen that the analysis can tell apart.
    pub exhaustive: bool,
    pub findings: Vec<Finding>,
    /// Why the result covers less than it could.
    pub limits: BTreeSet<String>,
    /// Runs that failed to run as asked, so that nothing follows from them.
    pub unusable: usize,
    pub elapsed: Duration,
}

/// Runs `work` over the items on a few threads and keeps their order.
pub fn parallel<T: Sync, R: Send>(
    jobs: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, items.len().max(1)) {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(at) else { break };
                let result = work(item);
                out.lock().expect("worker").as_mut_slice()[at] = Some(result);
            });
        }
    });
    return out
        .into_inner()
        .expect("worker")
        .into_iter()
        .flatten()
        .collect();
}

/// A clean result means nothing if the runtime ran some other order than the
/// one it was asked for.
fn followed(plan: &Plan, trace: &Trace) -> Result<(), String> {
    let same = |(step, lane): &(u64, i64)| {
        trace
            .turns
            .get(*step as usize)
            .is_some_and(|turn| turn.lane == *lane)
    };
    if plan.picks.iter().all(same) {
        return Ok(());
    }
    return Err("the program did not run in the order it was asked to; does it depend on time, files or the network?".into());
}

pub fn explore(program: &Program, limits: Limits) -> Result<Exploration, String> {
    return explore_with(program, &program.input, limits);
}

pub fn explore_with(
    program: &Program,
    input: &Input,
    limits: Limits,
) -> Result<Exploration, String> {
    let started = Instant::now();
    let mut out = Exploration {
        exhaustive: true,
        ..Exploration::default()
    };
    let mut nodes: Vec<Node> = Vec::new();
    let mut random: Vec<Node> = Vec::new();
    let mut classes: HashSet<u64> = HashSet::new();
    let mut seen: HashSet<Plan> = HashSet::from([Plan::default()]);
    // By the number of choices that differ from the default order, so that the
    // first run that shows something is also a short explanation of it.
    let mut queue: BTreeMap<usize, VecDeque<Next>> = BTreeMap::new();
    let mut cover = Cover::default();
    queue
        .entry(0)
        .or_default()
        .push_back((Plan::default(), None));
    let mut wave = 0u64;
    loop {
        let waiting: usize = queue.values().map(VecDeque::len).sum();
        let left = limits.schedules.saturating_sub(out.runs);
        if waiting == 0 && cover.is_done() {
            break;
        }
        if left == 0 || (out.runs > 0 && started.elapsed() >= limits.time) {
            out.exhaustive = false;
            out.limits.insert(
                (if left == 0 {
                    NO_RUNS_LEFT
                } else {
                    NO_TIME_LEFT
                })
                .into(),
            );
            break;
        }
        let size = if out.runs == 0 { 1 } else { left.min(32) };
        let mut plans = Vec::new();
        // When there is much more to try than fits, look far away as well.
        let far = if waiting > size * 4 { size / 4 } else { 0 };
        for at in 0..far {
            let seed = hash(&[limits.seed, wave, at as u64]) >> 1;
            plans.push((
                Plan {
                    picks: Vec::new(),
                    seed: Some(seed),
                },
                None,
            ));
        }
        while plans.len() < size {
            let Some(mut first) = queue.first_entry() else {
                break;
            };
            match first.get_mut().pop_front() {
                Some(plan) => plans.push(plan),
                None => {
                    first.remove();
                }
            }
        }
        while plans.len() < size {
            let Some(plan) = cover.next() else { break };
            seen.insert(plan.clone());
            plans.push((plan, None));
        }
        if plans.is_empty() {
            break;
        }
        wave += 1;
        // Runs can take seconds, so the time can end in the middle of these.
        let first = out.runs == 0;
        let results = parallel(limits.jobs, &plans, |(plan, _)| {
            if !first && started.elapsed() >= limits.time {
                return None;
            }
            return Some(program.run_with(plan, input).and_then(|run| {
                followed(plan, &run.trace)?;
                return Ok((study(&run), run.trace, run.stdout));
            }));
        });
        for ((plan, parent), result) in plans.into_iter().zip(results) {
            let Some(result) = result else {
                out.exhaustive = false;
                out.limits.insert(NO_TIME_LEFT.into());
                continue;
            };
            out.runs += 1;
            let (study, trace, stdout) = match result {
                Ok(done) => done,
                Err(error) if nodes.is_empty() => return Err(error),
                Err(error) => {
                    out.unusable += 1;
                    out.exhaustive = false;
                    out.limits.insert(error.clone());
                    if out.unusable > 8 {
                        return Err(format!("too many runs could not be used: {error}"));
                    }
                    continue;
                }
            };
            out.printed.insert((study.outcome.exit.clone(), stdout));
            out.exhaustive &= study.limit.is_none();
            out.limits.extend(study.limit);
            let at = nodes.len();
            let node = Node {
                plan,
                text: study.text,
                outcome: study.outcome,
                overlaps: study.overlaps,
                lost: study.lost,
                waits: study.waits,
                parent,
            };
            let new = classes.insert(study.class);
            if node.plan.seed.is_some() {
                random.push(node);
                continue;
            }
            if out.exhaustive && !cover.add(&node.plan, &trace) {
                out.exhaustive = false;
                out.limits
                    .insert("a run was too long to be sure that nothing is left".into());
            }
            for (step, lane, key) in study.next.into_iter().filter(|_| new) {
                let mut picks: Vec<_> = node
                    .plan
                    .picks
                    .iter()
                    .copied()
                    .filter(|pick| pick.0 < step)
                    .collect();
                picks.push((step, lane));
                let plan = Plan { picks, seed: None };
                if seen.insert(plan.clone()) {
                    queue
                        .entry(plan.picks.len())
                        .or_default()
                        .push_back((plan, Some((at, key))));
                }
            }
            nodes.push(node);
        }
    }
    out.orders = classes.len();
    // A chain of runs that differ in one order each leads to some of them. The
    // others were found by chance or by the complete search.
    let mut chained: Vec<bool> = Vec::with_capacity(nodes.len());
    for (at, node) in nodes.iter().enumerate() {
        chained.push(
            at == 0
                || node
                    .parent
                    .as_ref()
                    .is_some_and(|(parent, _)| chained[*parent]),
        );
    }
    let mut known: BTreeSet<Outcome> = BTreeSet::new();
    let enough = started + limits.time.max(started.elapsed()) + limits.time / 2;
    for (node, chained) in nodes.iter().zip(&chained) {
        if *chained {
            known.insert(node.outcome.clone());
        } else {
            random.push(node.clone());
        }
    }
    for node in random {
        if known.insert(node.outcome.clone()) {
            // Write it as few choices, or else as it is: it is a result too.
            let node = shrink(program, input, &node, enough)?.unwrap_or(node);
            // Every choice that is left is needed. If one lets time pass, the
            // result depends on how long something slept.
            let timed = node.plan.picks.iter().any(|pick| pick.1 == TIME);
            let key = Key {
                class: if timed { Class::Timing } else { Class::Order },
                subject: String::new(),
            };
            nodes.push(Node {
                parent: Some((0, key)),
                ..node
            });
        }
    }
    out.seen = known;
    out.findings = judge(&nodes, limits.any_exit);
    out.elapsed = started.elapsed();
    return Ok(out);
}

struct Study {
    text: u64,
    outcome: Outcome,
    overlaps: BTreeSet<Key>,
    lost: BTreeSet<Key>,
    waits: String,
    class: u64,
    /// Step, lane to run there instead, and the order that this changes.
    next: Vec<(u64, i64, Key)>,
    limit: Option<String>,
}

fn study(run: &Run) -> Study {
    let trace = &run.trace;
    let mut limit = match trace.stopped {
        Some(Stopped::Turns) => Some("a run reached the turn limit (--turns)".to_owned()),
        _ if trace.opaque => {
            Some("older actor kinds (pipe, unary) run without details in the trace".to_owned())
        }
        _ => None,
    };
    let mut next = Vec::new();
    let mut class = run.text;
    if let Some(order) = Order::new(trace) {
        class = order.class;
        for race in &order.races {
            for lane in order.reversals(race) {
                next.push((race.first as u64, lane, key_of(trace, &order, race, lane)));
            }
        }
        next.sort_by_key(|one| one.0);
    } else {
        limit = Some("a run was too long to analyze".into());
    }
    let found = overlaps(trace);
    let key = |overlap: &Overlap| Key {
        class: match overlap.kind {
            Kind::LostUpdate => Class::LostUpdate,
            Kind::StaleDecision => Class::StaleDecision,
        },
        subject: subject(trace, overlap.actor, overlap.field),
    };
    return Study {
        text: run.text,
        outcome: run.outcome.clone(),
        overlaps: found.iter().map(key).collect(),
        lost: found
            .iter()
            .filter(|one| one.kind == Kind::LostUpdate && one.visible)
            .map(key)
            .collect(),
        waits: waits(trace),
        class,
        next,
        limit,
    };
}

fn subject(trace: &Trace, actor: i64, field: usize) -> String {
    let name = trace
        .field(actor, field)
        .map_or("state", |field| field.name.as_str());
    return format!("{}.{name}", trace.type_name(actor));
}

fn key_of(trace: &Trace, order: &Order, race: &Race, lane: i64) -> Key {
    let (class, subject) = match &race.cause {
        Cause::State { actor, field } => (Class::Order, subject(trace, *actor, *field)),
        Cause::Mail { first, second } => {
            let shared = order.shared_state(*first, *second);
            (
                Class::Order,
                shared.map_or(trace.type_name(first.0).to_owned(), |(actor, field)| {
                    subject(trace, actor, field)
                }),
            )
        }
        Cause::Stop { actor } => (Class::Shutdown, trace.type_name(*actor).to_owned()),
        Cause::Full { actor } => (Class::Overflow, trace.type_name(*actor).to_owned()),
        Cause::Failure { actor } => (Class::Order, trace.type_name(*actor).to_owned()),
        Cause::Channel { .. } => (Class::Order, "a channel".to_owned()),
        Cause::Time => (Class::Timing, String::new()),
        Cause::Opaque => (Class::Order, String::new()),
    };
    let timed = lane == TIME && class == Class::Order;
    return Key {
        class: if timed { Class::Timing } else { class },
        subject,
    };
}

/// What the frames that never went on are waiting for.
pub fn waits(trace: &Trace) -> String {
    if trace.stopped != Some(Stopped::Deadlock) {
        return String::new();
    }
    let mut open: BTreeMap<i64, (u32, i64)> = BTreeMap::new();
    for event in trace.turns.iter().flat_map(|turn| &turn.events) {
        match *event {
            Event::Wait {
                frame,
                kind,
                object,
            } => {
                open.insert(frame, (kind, object));
            }
            _ => {
                if let Some(frame) = event.frame() {
                    open.remove(&frame);
                }
            }
        }
    }
    let mut parts: Vec<String> = open
        .iter()
        .map(|(frame, (kind, object))| {
            let who = match trace.actor_of(*frame) {
                Some(actor) => trace.type_name(actor).to_owned(),
                None if *frame == 0 => "main".into(),
                None => format!("task {frame}"),
            };
            let what = match kind {
                3 => format!("the start of {}", trace.type_name(*object)),
                5 => format!("the end of {}", trace.type_name(*object)),
                6 => format!("task {object}"),
                7 => format!("a value in channel {object}"),
                8 => format!("room in channel {object}"),
                1 => "input".into(),
                _ => "something else".into(),
            };
            format!("{who} waits for {what}")
        })
        .collect();
    parts.sort();
    return parts.join(", ");
}

/// Writes a random run as picks and drops the ones that do not matter.
/// It tries until `enough`. The plan is then longer than it could be.
fn shrink(
    program: &Program,
    input: &Input,
    node: &Node,
    enough: Instant,
) -> Result<Option<Node>, String> {
    if Instant::now() >= enough {
        return Ok(None);
    }
    let run = program.run_with(&node.plan, input)?;
    let mut picks: Vec<(u64, i64)> = Vec::new();
    for (step, turn) in run
        .trace
        .turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| turn.lanes.len() > 1)
    {
        picks.push((step as u64, turn.lane));
    }
    if picks.len() > 4096 {
        return Ok(None);
    }
    let attempt = |picks: &[(u64, i64)]| {
        let plan = Plan {
            picks: picks.to_vec(),
            seed: None,
        };
        return program
            .run_with(&plan, input)
            .ok()
            .filter(|run| run.outcome == node.outcome)
            .map(|run| (plan, run));
    };
    let Some(mut best) = attempt(&picks) else {
        return Ok(None);
    };
    let mut size = picks.len().div_ceil(2);
    let mut tries = 0;
    while size > 0 && tries < 200 && Instant::now() < enough {
        // From the end: the later choices usually only repeat the default.
        let mut end = picks.len();
        while end > 0 && tries < 200 && Instant::now() < enough {
            let start = end.saturating_sub(size);
            let mut shorter = picks.clone();
            shorter.drain(start..end);
            tries += 1;
            if let Some(found) = attempt(&shorter) {
                picks = shorter;
                best = found;
            }
            end = start;
        }
        size = if size == 1 { 0 } else { size.div_ceil(2) };
    }
    let study = study(&best.1);
    return Ok(Some(Node {
        plan: best.0,
        text: study.text,
        outcome: study.outcome,
        overlaps: study.overlaps,
        lost: study.lost,
        waits: study.waits,
        parent: None,
    }));
}

fn judge(nodes: &[Node], any_exit: bool) -> Vec<Finding> {
    let mut found: BTreeMap<Key, Finding> = BTreeMap::new();
    let add = |found: &mut BTreeMap<Key, Finding>, key: Key, bad: &Node, good: Option<&Node>| {
        let finding = Finding {
            key: key.clone(),
            plan: bad.plan.clone(),
            text: bad.text,
            outcome: bad.outcome.clone(),
            contrast: good.map(|good| (good.plan.clone(), good.outcome.clone())),
        };
        // A failing example beats one that only differs, then a short one.
        let rank = |one: &Finding| {
            (
                !one.outcome.failed(),
                one.contrast.is_none(),
                one.plan.picks.len(),
            )
        };
        match found.get(&key) {
            Some(old) if rank(old) <= rank(&finding) => {}
            _ => {
                found.insert(key, finding);
            }
        }
    };
    let limited = |node: &Node| node.outcome.exit == "turn limit";
    for node in nodes.iter().filter(|node| !limited(node)) {
        if let Some((parent, key)) = &node.parent {
            let parent = &nodes[*parent];
            if parent.outcome != node.outcome && !limited(parent) {
                let (mut bad, mut good) = if parent.outcome.failed() && !node.outcome.failed() {
                    (parent, node)
                } else {
                    (node, parent)
                };
                if bad.outcome.failed() == good.outcome.failed()
                    && bad.overlaps.is_empty()
                    && !good.overlaps.is_empty()
                {
                    (bad, good) = (good, bad);
                }
                let key = if bad.outcome.exit == "deadlock" {
                    Key {
                        class: Class::Deadlock,
                        subject: bad.waits.clone(),
                    }
                } else if let Some(overlap) = bad
                    .overlaps
                    .difference(&good.overlaps)
                    .next()
                    .or(bad.overlaps.first())
                {
                    overlap.clone()
                } else {
                    // The field that two turns both use need not be the one that
                    // comes out different. Name that one if it is of the same actor.
                    let fields = bad.outcome.differing_fields(&good.outcome);
                    let near = |field: &&String| {
                        key.subject.is_empty()
                            || field.split('.').next() == key.subject.split('.').next()
                    };
                    let named = key.subject.is_empty() || key.subject.contains('.');
                    let better = fields
                        .iter()
                        .find(near)
                        .filter(|_| named && !fields.contains(&key.subject));
                    Key {
                        class: key.class,
                        subject: better.unwrap_or(&key.subject).clone(),
                    }
                };
                add(&mut found, key, bad, Some(good));
            }
        }
        for key in &node.lost {
            add(&mut found, key.clone(), node, None);
        }
    }
    let failed = |node: &&Node| {
        if any_exit {
            node.outcome.crash().is_some()
        } else {
            node.outcome.failed()
        }
    };
    if let Some(node) = nodes.iter().filter(|node| !limited(node)).find(failed) {
        if found.values().all(|finding| !finding.outcome.failed()) {
            let class = if node.waits.is_empty() {
                Class::Failure
            } else {
                Class::Deadlock
            };
            let subject = if node.waits.is_empty() {
                node.outcome.unlike(&Outcome {
                    exit: "0".into(),
                    ..Outcome::default()
                })
            } else {
                node.waits.clone()
            };
            add(&mut found, Key { class, subject }, node, None);
        }
    }
    // One mistake often shows in several ways. Name the most specific.
    let keys: Vec<Key> = found.keys().cloned().collect();
    found.retain(|key, _| {
        let vague = matches!(key.class, Class::Order | Class::Timing);
        let owner = |subject: &str| subject.split('.').next().unwrap_or("").to_owned();
        !keys.iter().any(|other| {
            vague
                && other != key
                && other.class < key.class
                && (key.subject.is_empty()
                    || other.subject == key.subject
                    || (!key.subject.contains('.') && owner(&other.subject) == key.subject))
        })
    });
    return found.into_values().collect();
}

#[cfg(test)]
mod follow_tests {
    use super::*;

    #[test]
    fn a_runtime_that_ignores_the_chosen_order_is_noticed() {
        let trace = Trace::parse("atto-schedule 1\nD 0 M 0\nD 2 A 1 2\nD 1 A 1\n").unwrap();
        for (plan, ok) in [
            ("default", true),
            ("1:2", true),
            ("1:2,2:1", true),
            ("1:1", false),
            ("1:2,3:1", false),
            ("random:4", true),
        ] {
            assert_eq!(
                followed(&Plan::parse(plan).unwrap(), &trace).is_ok(),
                ok,
                "{plan}"
            );
        }
    }
}
