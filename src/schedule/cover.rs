//! Every order, without guessing.
//!
//! `order` looks at a run and proposes the few changes that are likely to
//! matter. That finds races quickly, but it can overlook one. This search
//! backs the claim that nothing is left: at every step of every run it takes
//! every other lane that could have run, unless that leads to a point that
//! some run already passed through.
//!
//! Two runs are at the same point if they made the same turns and ordered all
//! dependent pairs of them the same way (happens-before caching, Musuvathi and
//! Qadeer, 2007). So everything rests on `Foot::depends`: two turns may be
//! called independent only if swapping them changes nothing. It errs on the
//! other side, which costs runs and not results.

use super::order::hash;
use super::run::Plan;
use super::trace::{
    Event, Role, Trace, MAIN, TIME, WAIT_ACTOR_DONE, WAIT_ACTOR_READY, WAIT_CHANNEL_READ,
    WAIT_CHANNEL_WRITE, WAIT_SLEEP, WAIT_TASK,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;

/// Runs longer than this are not worth a try: there are too many points.
const MAX_TURNS: usize = 10_000;

/// What a turn did that another lane could notice.
#[derive(Clone, Debug, Default)]
struct Foot {
    lane: i64,
    /// Starts a sleep, whose end depends on the clock.
    sleeps: bool,
    /// Lanes that got a continuation to run. Those go before new messages.
    wakes: BTreeSet<i64>,
    /// Actors that got a message, or took one out.
    mail: BTreeSet<i64>,
    takes: BTreeSet<i64>,
    /// Actors that refused a message, and those of them that were full.
    refused: BTreeSet<i64>,
    full: BTreeSet<i64>,
    /// Actors that were told to stop, or ended.
    stops: BTreeSet<i64>,
    channels: BTreeSet<i64>,
    /// Creates an actor or a task, and with it the next free number.
    creates: bool,
    /// Ends an actor, and with it frees its place.
    ends: bool,
    opaque: bool,
}

/// What a turn can do to something, and the kinds of it that do not commute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Touch {
    Runs,
    Wakes,
    Mail,
    Takes,
    Refused,
    Full,
    Stops,
    Channel,
    Creates,
    Ends,
    Sleeps,
    Any,
    Opaque,
}

impl Touch {
    /// `tight` is about a mailbox that may overflow: then putting in and
    /// taking out depend on each other.
    fn against(self, tight: bool) -> &'static [Self] {
        return match self {
            Self::Runs => &[Self::Runs, Self::Wakes, Self::Sleeps],
            Self::Wakes => &[Self::Runs, Self::Wakes],
            Self::Mail if tight => &[Self::Mail, Self::Stops, Self::Full, Self::Takes],
            Self::Mail => &[Self::Mail, Self::Stops, Self::Full],
            Self::Takes if tight => &[Self::Stops, Self::Full, Self::Mail],
            Self::Takes => &[Self::Stops, Self::Full],
            Self::Refused => &[Self::Stops],
            Self::Full => &[Self::Takes, Self::Mail],
            Self::Stops => &[Self::Stops, Self::Mail, Self::Takes, Self::Refused],
            Self::Channel => &[Self::Channel],
            Self::Creates => &[Self::Creates, Self::Ends],
            Self::Ends => &[Self::Creates],
            Self::Sleeps => &[Self::Runs],
            Self::Any => &[Self::Opaque],
            Self::Opaque => &[Self::Any],
        };
    }
}

impl Foot {
    fn touches(&self) -> Vec<(Touch, i64)> {
        let mut out = vec![(Touch::Any, 0), (Touch::Runs, self.lane)];
        let sets = [
            (Touch::Wakes, &self.wakes),
            (Touch::Mail, &self.mail),
            (Touch::Takes, &self.takes),
            (Touch::Refused, &self.refused),
            (Touch::Full, &self.full),
            (Touch::Stops, &self.stops),
            (Touch::Channel, &self.channels),
        ];
        for (touch, set) in sets {
            out.extend(set.iter().map(|on| (touch, *on)));
        }
        // A sleep meets the turns in which time passes.
        let flags = [
            (self.creates, Touch::Creates, 0),
            (self.ends, Touch::Ends, 0),
            (self.sleeps, Touch::Sleeps, TIME),
            (self.opaque, Touch::Opaque, 0),
        ];
        out.extend(
            flags
                .into_iter()
                .filter(|flag| flag.0)
                .map(|flag| (flag.1, flag.2)),
        );
        return out;
    }

    fn depends(&self, other: &Self) -> bool {
        let theirs = other.touches();
        return self.touches().iter().any(|(touch, on)| {
            theirs
                .iter()
                .any(|(their, at)| on == at && touch.against(false).contains(their))
        });
    }
}

fn feet(trace: &Trace) -> Vec<Foot> {
    let lane_of = |frame: i64| {
        trace
            .actor_of(frame)
            .map_or(MAIN, |actor| trace.lane(actor))
    };
    let mut out: Vec<Foot> = Vec::with_capacity(trace.turns.len());
    let mut asleep: BTreeMap<i64, i64> = BTreeMap::new();
    let (mut ready, mut ended, mut finished) = (HashMap::new(), HashMap::new(), HashMap::new());
    let (mut wrote, mut read) = (HashMap::new(), HashMap::new());
    for (t, turn) in trace.turns.iter().enumerate() {
        let mut foot = Foot {
            lane: if turn.lane == TIME {
                TIME
            } else {
                turn.lane.max(MAIN)
            },
            ..Foot::default()
        };
        if let Some(clock) = turn.clock {
            asleep.retain(|frame, deadline| {
                if *deadline <= clock {
                    foot.wakes.insert(lane_of(*frame));
                }
                return *deadline > clock;
            });
        }
        out.push(foot);
        for event in &turn.events {
            let foot = &mut out[t];
            match *event {
                Event::Spawn { .. } | Event::Task { .. } => foot.creates = true,
                Event::StartAsked { actor, .. } => {
                    foot.wakes.insert(trace.lane(actor));
                }
                Event::Begin {
                    actor,
                    role: Role::Receive,
                    ..
                } => {
                    foot.takes.insert(actor);
                }
                Event::Deliver { actor, .. } => {
                    foot.mail.insert(actor);
                }
                Event::Send { actor, code, .. } if code != 0 => {
                    foot.refused.insert(actor);
                    if code == 1 {
                        foot.full.insert(actor);
                    }
                }
                Event::Stop { actor, .. } => {
                    foot.stops.insert(actor);
                    foot.wakes.insert(trace.lane(actor));
                }
                Event::Ended { actor } => {
                    foot.stops.insert(actor);
                    foot.ends = true;
                    ended.insert(actor, t);
                }
                Event::Ready { actor } => {
                    ready.insert(actor, t);
                }
                Event::TaskEnd { task } => {
                    finished.insert(task, t);
                }
                Event::Channel { write, channel, .. } => {
                    foot.channels.insert(channel);
                    if write { &mut wrote } else { &mut read }.insert(channel, t);
                }
                Event::Wait {
                    frame,
                    kind,
                    object,
                } => match kind {
                    WAIT_SLEEP => {
                        foot.sleeps = true;
                        asleep.insert(frame, object);
                    }
                    WAIT_CHANNEL_READ | WAIT_CHANNEL_WRITE => {
                        foot.channels.insert(object);
                    }
                    _ => {}
                },
                Event::Resume {
                    frame,
                    kind,
                    object,
                } => {
                    let source: Option<&usize> = match kind {
                        WAIT_ACTOR_READY => ready.get(&object),
                        WAIT_ACTOR_DONE => ended.get(&object),
                        WAIT_TASK => finished.get(&object),
                        WAIT_CHANNEL_READ => wrote.get(&object),
                        WAIT_CHANNEL_WRITE => read.get(&object),
                        _ => None,
                    };
                    if let Some(at) = source.copied().filter(|at| *at != t) {
                        out[at].wakes.insert(lane_of(frame));
                    }
                }
                Event::Opaque => foot.opaque = true,
                _ => {}
            }
        }
    }
    return out;
}

/// A lane that could have run at some point and did not yet.
struct Open {
    plan: Plan,
    point: u64,
    lane: i64,
    /// The point before, and the lane that led from there to here.
    before: Option<(u64, i64)>,
}

#[derive(Default)]
pub struct Cover {
    /// Where running a lane at a point led to, and what that turn did.
    steps: HashMap<(u64, i64), (u64, Rc<Foot>)>,
    planned: HashSet<(u64, i64)>,
    expanded: HashSet<u64>,
    /// By step: with the early ones done, many later ones turn out to be known.
    open: BTreeMap<usize, VecDeque<Open>>,
}

impl Cover {
    /// Learns from a run. False if it is too long to be compared.
    pub fn add(&mut self, plan: &Plan, trace: &Trace) -> bool {
        let n = trace.turns.len();
        if n > MAX_TURNS {
            return false;
        }
        let feet: Vec<Rc<Foot>> = feet(trace).into_iter().map(Rc::new).collect();
        let tight = trace.tight_mailboxes();
        // For each thing the turns so far that touched it, as one number.
        let mut past: HashMap<(Touch, i64), u64> = HashMap::new();
        let mut points: Vec<u64> = Vec::with_capacity(n + 1);
        let (mut sum, mut clock) = (0u64, 0);
        for t in 0..=n {
            let lanes = trace.turns.get(t).map_or(&[][..], |turn| &turn.lanes);
            let mut parts = vec![sum, clock as u64];
            parts.extend(lanes.iter().map(|lane| *lane as u64));
            points.push(hash(&parts));
            if t == n {
                break;
            }
            let touches = feet[t].touches();
            let mut before = vec![trace.turns[t].lane as u64];
            for (touch, on) in &touches {
                for other in touch.against(tight.contains(on)) {
                    before.extend([
                        *touch as u64,
                        *other as u64,
                        *on as u64,
                        past.get(&(*other, *on)).copied().unwrap_or(0),
                    ]);
                }
            }
            let turn = hash(&[hash(&before)]);
            for touch in touches {
                let sum = past.entry(touch).or_default();
                *sum = sum.wrapping_add(turn);
            }
            sum = sum.wrapping_add(turn);
            clock = trace.turns[t].clock.unwrap_or(clock);
        }
        for t in 0..n {
            let step = (points[t], trace.turns[t].lane);
            self.planned.insert(step);
            self.steps
                .entry(step)
                .or_insert_with(|| (points[t + 1], feet[t].clone()));
        }
        for t in 0..n {
            if !self.expanded.insert(points[t]) {
                continue;
            }
            for lane in trace.turns[t].lanes.iter().copied() {
                if !self.planned.insert((points[t], lane)) {
                    continue;
                }
                let mut picks: Vec<(u64, i64)> = plan
                    .picks
                    .iter()
                    .copied()
                    .filter(|pick| pick.0 < t as u64)
                    .collect();
                picks.push((t as u64, lane));
                let before = (t > 0).then(|| (points[t - 1], trace.turns[t - 1].lane));
                let plan = Plan { picks, seed: None };
                self.open.entry(t).or_default().push_back(Open {
                    plan,
                    point: points[t],
                    lane,
                    before,
                });
            }
        }
        return true;
    }

    /// A run that goes somewhere new, if there is one left.
    pub fn next(&mut self) -> Option<Plan> {
        loop {
            let mut first = self.open.first_entry()?;
            let Some(open) = first.get_mut().pop_front() else {
                first.remove();
                continue;
            };
            match self.known(&open) {
                Some(step) => {
                    self.steps.insert((open.point, open.lane), step);
                }
                None => return Some(open.plan),
            }
        }
    }

    /// Where the lane leads, when it could as well have run one turn earlier
    /// and a run that did so went on with the turn in between.
    fn known(&self, open: &Open) -> Option<(u64, Rc<Foot>)> {
        let (point, between) = open.before?;
        let (_, other) = self.steps.get(&(point, between))?;
        let (after, foot) = self.steps.get(&(point, open.lane))?;
        // Sending and receiving change places freely here: both orders were seen
        // this far, and a send that found the mailbox full depends on the receive.
        if foot.depends(other) {
            return None;
        }
        let (target, _) = self.steps.get(&(*after, between))?;
        return Some((*target, foot.clone()));
    }

    pub fn is_done(&self) -> bool {
        return self.open.is_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::Touch;

    #[test]
    fn dependence_goes_both_ways() {
        let all = [
            Touch::Runs,
            Touch::Wakes,
            Touch::Mail,
            Touch::Takes,
            Touch::Refused,
            Touch::Full,
            Touch::Stops,
            Touch::Channel,
            Touch::Creates,
            Touch::Ends,
            Touch::Sleeps,
            Touch::Any,
            Touch::Opaque,
        ];
        for tight in [false, true] {
            for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (a, b))) {
                assert_eq!(
                    a.against(tight).contains(b),
                    b.against(tight).contains(a),
                    "{a:?} {b:?}"
                );
            }
        }
    }
}
