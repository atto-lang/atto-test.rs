//! What had to happen in the order of a trace, and what only happened to.
//!
//! `causal` holds the orders that every run of the program keeps: the steps of
//! one receive, a send before its receive, one sender's mail in order. A pair
//! of conflicting turns that it does not order is a race, and `reversals` says
//! what the scheduler can run instead to get the other order. Sleeping orders
//! nothing. This is dynamic partial-order reduction (Flanagan and Godefroid,
//! POPL 2005) with time as one more thing that can be scheduled.

use super::trace::{
    Access, Event, Role, Trace, MAIN, TIME, WAIT_ACTOR_DONE, WAIT_ACTOR_READY, WAIT_CHANNEL_READ,
    WAIT_CHANNEL_WRITE, WAIT_SLEEP, WAIT_TASK,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Longer runs are explored without this analysis.
pub const MAX_TURNS: usize = 4000;
/// A new task of main starts before one that is ready goes on.
const NEW_TASK: i64 = -2;

#[derive(Clone, Debug)]
struct Bits(Vec<u64>);

impl Bits {
    fn new(n: usize) -> Self {
        return Self(vec![0; n.div_ceil(64)]);
    }
    fn set(&mut self, at: usize) {
        self.0[at / 64] |= 1 << (at % 64);
    }
    fn has(&self, at: usize) -> bool {
        return self.0[at / 64] >> (at % 64) & 1 == 1;
    }
    fn join(&mut self, other: &Self) {
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }
}

/// One message: the actor it went to and its sequence number there.
pub type Mail = (i64, i64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    /// Two receives of one actor use the same field.
    State {
        actor: i64,
        field: usize,
    },
    /// Two messages to one actor, and handling them conflicts.
    Mail {
        first: Mail,
        second: Mail,
    },
    /// A message or a receive against the end of its actor.
    Stop {
        actor: i64,
    },
    /// A send against a full mailbox.
    Full {
        actor: i64,
    },
    Channel {
        channel: i64,
    },
    /// A receive that fails resets the state that the others use.
    Failure {
        actor: i64,
    },
    Time,
    Opaque,
}

#[derive(Clone, Debug)]
pub struct Race {
    pub first: usize,
    pub second: usize,
    pub cause: Cause,
}

/// What a turn, or all turns of a frame, touched.
#[derive(Clone, Debug, Default)]
struct Touch {
    mail: Vec<Mail>,
    reads: BTreeSet<(i64, usize)>,
    writes: BTreeSet<(i64, usize)>,
    channels: BTreeSet<i64>,
    /// Actors whose life this ends, and actors it needs to be alive.
    stops: BTreeSet<i64>,
    lives: BTreeSet<i64>,
    full: BTreeSet<i64>,
    begins: BTreeSet<i64>,
    failed: BTreeSet<i64>,
    arms: bool,
    opaque: bool,
}

/// A mailbox that could overflow: the turns that put a message into it and the
/// turns that took one out, once for each message.
#[derive(Clone, Debug, Default)]
struct Inbox {
    limit: usize,
    sent: Vec<usize>,
    taken: Vec<usize>,
}

pub struct Order<'a> {
    trace: &'a Trace,
    causal: Vec<Bits>,
    /// `causal` without the value or the room that a channel operation got:
    /// it could have come earlier and got another one, or waited.
    asked: Vec<Bits>,
    /// `causal` and every conflict, in the order of this run.
    full: Vec<Bits>,
    turns: Vec<Touch>,
    frames: HashMap<i64, Touch>,
    /// Turns that go on after a sleep, by the time step that ended the sleep.
    woken: BTreeMap<usize, Vec<usize>>,
    handled: HashMap<Mail, i64>,
    /// Only of actors that got more messages than fit at once.
    inboxes: BTreeMap<i64, Inbox>,
    pub races: Vec<Race>,
    /// Equal for runs that differ only in the order of independent turns.
    pub class: u64,
}

fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    return z ^ (z >> 31);
}
pub fn hash(parts: &[u64]) -> u64 {
    return parts
        .iter()
        .fold(0x5bd1_e995, |sum, part| mix(sum ^ mix(*part)));
}
fn text_hash(text: &str) -> u64 {
    return text.bytes().fold(7, |sum, byte| mix(sum ^ u64::from(byte)));
}

fn inboxes(trace: &Trace) -> BTreeMap<i64, Inbox> {
    let mut out: BTreeMap<i64, Inbox> = BTreeMap::new();
    for (at, turn) in trace.turns.iter().enumerate() {
        for event in &turn.events {
            match *event {
                Event::Deliver { actor, .. } | Event::Send { actor, code: 1, .. } => {
                    out.entry(actor).or_default().sent.push(at)
                }
                Event::Begin {
                    actor,
                    role: Role::Receive,
                    ..
                } => out.entry(actor).or_default().taken.push(at),
                _ => {}
            }
        }
    }
    out.retain(|actor, inbox| {
        inbox.limit = trace.mailbox(*actor).unwrap_or(usize::MAX / 2);
        return inbox.sent.len() > inbox.limit;
    });
    return out;
}

impl<'a> Order<'a> {
    /// None when the run is too long to analyze.
    pub fn new(trace: &'a Trace) -> Option<Self> {
        let n = trace.turns.len();
        if n > MAX_TURNS {
            return None;
        }
        let mut out = Self {
            trace,
            causal: Vec::with_capacity(n),
            asked: Vec::with_capacity(n),
            full: Vec::with_capacity(n),
            turns: Vec::with_capacity(n),
            frames: HashMap::new(),
            woken: BTreeMap::new(),
            handled: HashMap::new(),
            inboxes: inboxes(trace),
            races: Vec::new(),
            class: 0,
        };
        for (frame, info) in &trace.frames {
            if info.role == Role::Receive {
                out.handled.insert((info.actor, info.seq), *frame);
            }
        }
        out.touches();
        let direct = out.causal_order();
        out.find_races(&direct);
        return Some(out);
    }

    /// The turns that had to come before `second` could try what it did.
    fn past(&self, second: usize, cause: &Cause) -> &Bits {
        return if matches!(cause, Cause::Channel { .. }) {
            &self.asked[second]
        } else {
            &self.causal[second]
        };
    }

    fn causally_before(&self, first: usize, second: usize) -> bool {
        return first == second || (first < second && self.causal[second].has(first));
    }

    fn touches(&mut self) {
        for turn in &self.trace.turns {
            let mut touch = Touch::default();
            for event in &turn.events {
                let mut one = Touch::default();
                let owner = event.frame().and_then(|frame| self.trace.actor_of(frame));
                match *event {
                    Event::Deliver { actor, seq } => {
                        one.mail.push((actor, seq));
                        one.lives.insert(actor);
                    }
                    Event::Send { actor, code, .. } => {
                        if code != 0 {
                            one.lives.insert(actor);
                        }
                        if code == 1 {
                            one.full.insert(actor);
                        }
                    }
                    Event::Begin {
                        actor,
                        role: Role::Receive,
                        ..
                    } => {
                        one.begins.insert(actor);
                        one.lives.insert(actor);
                    }
                    Event::Stop { actor, .. } | Event::Ended { actor } => {
                        one.stops.insert(actor);
                    }
                    Event::Read { field, .. } => {
                        one.reads.extend(owner.map(|actor| (actor, field)));
                    }
                    Event::Write { field, .. } => {
                        one.writes.extend(owner.map(|actor| (actor, field)));
                    }
                    Event::Elements { field, access, .. } => {
                        let all = if access == Access::Read {
                            &mut one.reads
                        } else {
                            &mut one.writes
                        };
                        all.extend(owner.map(|actor| (actor, field)));
                    }
                    Event::Channel { channel, .. } => {
                        one.channels.insert(channel);
                    }
                    Event::Wait {
                        kind: WAIT_CHANNEL_READ | WAIT_CHANNEL_WRITE,
                        object,
                        ..
                    } => {
                        one.channels.insert(object);
                    }
                    Event::Wait {
                        kind: WAIT_SLEEP, ..
                    } => one.arms = true,
                    Event::End { ok: false, .. } => one.failed.extend(owner),
                    Event::Opaque => one.opaque = true,
                    _ => continue,
                }
                // A delivery is recorded without its sender, which `Send` has.
                if let Some(frame) = event.frame() {
                    self.frames.entry(frame).or_default().join(&one);
                }
                touch.join(&one);
            }
            for event in &turn.events {
                if let Event::Send {
                    frame,
                    actor,
                    seq,
                    code: 0,
                } = event
                {
                    self.frames
                        .entry(*frame)
                        .or_default()
                        .mail
                        .push((*actor, *seq));
                }
            }
            self.turns.push(touch);
        }
    }

    fn causal_order(&mut self) -> Vec<Vec<usize>> {
        let trace = self.trace;
        let n = trace.turns.len();
        let mut direct: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut last: HashMap<i64, usize> = HashMap::new();
        let (mut asked, mut ready, mut ended) = (HashMap::new(), HashMap::new(), HashMap::new());
        let (mut created, mut finished) = (HashMap::new(), HashMap::new());
        let mut delivered: HashMap<Mail, usize> = HashMap::new();
        let mut waiting: HashMap<i64, usize> = HashMap::new();
        let mut begun: HashMap<i64, Vec<(usize, i64, i64)>> = HashMap::new();
        let mut written: HashMap<i64, std::collections::VecDeque<usize>> = HashMap::new();
        let mut read: HashMap<i64, usize> = HashMap::new();
        let mut asleep: BTreeMap<i64, i64> = BTreeMap::new();
        let mut fired: HashMap<i64, usize> = HashMap::new();
        for (t, turn) in trace.turns.iter().enumerate() {
            let mut before: Vec<usize> = Vec::new();
            let mut got: Vec<usize> = Vec::new();
            let mut barrier = false;
            if let Some(clock) = turn.clock {
                asleep.retain(|frame, deadline| {
                    if *deadline > clock {
                        return true;
                    }
                    fired.insert(*frame, t);
                    return false;
                });
            }
            for event in &turn.events {
                if let Some(frame) = event.frame() {
                    match last.insert(frame, t) {
                        Some(at) => before.push(at),
                        None => before.extend(created.get(&frame)),
                    }
                    if let Some(time) = fired.remove(&frame) {
                        self.woken.entry(time).or_default().push(t);
                    }
                    // It can also go on without the clock: a sleep for no time
                    // at all, or the cleanup of a receive whose actor stops.
                    asleep.remove(&frame);
                }
                match *event {
                    Event::Deliver { actor, seq } => {
                        delivered.insert((actor, seq), t);
                    }
                    Event::StartAsked { actor, .. } => {
                        asked.insert(actor, t);
                    }
                    Event::Ready { actor } => {
                        ready.insert(actor, t);
                    }
                    Event::Ended { actor } => {
                        ended.insert(actor, t);
                    }
                    Event::Task { task, .. } => {
                        created.insert(task, t);
                    }
                    Event::TaskEnd { task } => {
                        finished.insert(task, t);
                    }
                    Event::Begin {
                        frame,
                        actor,
                        role,
                        seq,
                    } => match role {
                        Role::Start => before.extend(asked.get(&actor)),
                        Role::Receive => {
                            before.extend(ready.get(&actor));
                            let sent = delivered.get(&(actor, seq)).copied();
                            before.extend(sent);
                            let serial = trace.actors.get(&actor).is_some_and(|info| info.serial);
                            let earlier = begun.entry(actor).or_default();
                            for (at, seq, other) in earlier.iter() {
                                let kept = sent.zip(delivered.get(&(actor, *seq))).is_some_and(
                                    |(sent, first)| *first == sent || self.causal[sent].has(*first),
                                );
                                if kept {
                                    before.push(if serial {
                                        last.get(other).copied().unwrap_or(*at)
                                    } else {
                                        *at
                                    });
                                }
                            }
                            earlier.push((t, seq, frame));
                        }
                        Role::TearDown => {
                            for (_, _, frame) in begun.get(&actor).into_iter().flatten() {
                                before.extend(last.get(frame));
                            }
                        }
                    },
                    Event::Wait {
                        frame,
                        kind,
                        object,
                    } => {
                        waiting.insert(frame, t);
                        if kind == WAIT_SLEEP {
                            asleep.insert(frame, object);
                        }
                    }
                    Event::Resume {
                        frame,
                        kind,
                        object,
                    } => match kind {
                        WAIT_ACTOR_READY => before.extend(ready.get(&object)),
                        WAIT_ACTOR_DONE => before.extend(ended.get(&object)),
                        WAIT_TASK => before.extend(finished.get(&object)),
                        WAIT_SLEEP => {}
                        WAIT_CHANNEL_READ | WAIT_CHANNEL_WRITE => {
                            // A write that had to wait needed room.
                            if kind == WAIT_CHANNEL_WRITE
                                && waiting.get(&frame).is_some_and(|at| *at != t)
                            {
                                got.extend(read.get(&object));
                            }
                        }
                        _ => barrier = true,
                    },
                    Event::Channel { write, channel, .. } => {
                        if write {
                            written.entry(channel).or_default().push_back(t);
                        } else {
                            got.extend(written.entry(channel).or_default().pop_front());
                            read.insert(channel, t);
                        }
                    }
                    Event::Opaque => barrier = true,
                    _ => {}
                }
            }
            if barrier {
                before = (0..t).collect();
            }
            let mut row = Bits::new(n);
            let add = |row: &mut Bits, from: &[usize]| {
                for at in from.iter().filter(|at| **at != t) {
                    row.set(*at);
                    row.join(&self.causal[*at]);
                }
            };
            add(&mut row, &before);
            self.asked.push(row.clone());
            add(&mut row, &got);
            before.extend(got);
            before.sort_unstable();
            before.dedup();
            before.retain(|at| *at != t);
            self.causal.push(row);
            direct[t] = before;
        }
        return direct;
    }

    fn find_races(&mut self, direct: &[Vec<usize>]) {
        let n = self.trace.turns.len();
        let woken_by: HashMap<usize, usize> = self
            .woken
            .iter()
            .flat_map(|(time, turns)| turns.iter().map(|turn| (*turn, *time)))
            .collect();
        let names = self.names();
        let mut hashes = Vec::with_capacity(n);
        for second in 0..n {
            let mut row = Bits::new(n);
            let mut parents = Vec::new();
            for first in (0..second).rev() {
                if row.has(first) {
                    continue;
                }
                let needed = direct[second].binary_search(&first).is_ok()
                    || woken_by.get(&second) == Some(&first);
                let cause = self.conflict(first, second);
                if !needed && cause.is_none() {
                    continue;
                }
                if let Some(cause) = cause {
                    if !self.past(second, &cause).has(first) {
                        self.races.push(Race {
                            first,
                            second,
                            cause,
                        });
                    }
                }
                row.set(first);
                row.join(&self.full[first]);
                parents.push(hashes[first]);
            }
            self.full.push(row);
            parents.sort_unstable();
            let label = self.label(second, &names);
            hashes.push(if label == 0 {
                hash(&parents)
            } else {
                mix(label ^ hash(&parents))
            });
            if label != 0 {
                self.class = self.class.wrapping_add(mix(hashes[second]));
            }
        }
    }

    fn conflict(&self, first: usize, second: usize) -> Option<Cause> {
        let (a, b) = (&self.turns[first], &self.turns[second]);
        let time = |t: usize| self.trace.turns[t].lane == TIME;
        if time(first) || time(second) {
            return ((time(first) || a.arms) && (time(second) || b.arms)).then_some(Cause::Time);
        }
        if a.opaque || b.opaque {
            return Some(Cause::Opaque);
        }
        for one in &a.mail {
            for two in &b.mail {
                if one.0 == two.0 && self.mail_conflicts(*one, *two) {
                    return Some(Cause::Mail {
                        first: *one,
                        second: *two,
                    });
                }
            }
        }
        if let Some(actor) = self.overflows_without(first, second) {
            return Some(Cause::Full { actor });
        }
        return a.conflict(b, self.trace);
    }

    /// The actor whose mailbox would have been full for a send of `second` if
    /// the receive that `first` began had not taken its message out yet.
    fn overflows_without(&self, first: usize, second: usize) -> Option<i64> {
        return self.inboxes.iter().find_map(|(actor, inbox)| {
            if inbox.taken.binary_search(&first).is_err()
                || inbox.sent.binary_search(&second).is_err()
            {
                return None;
            }
            let sent = inbox.sent.partition_point(|turn| *turn <= second);
            let taken = inbox.taken.partition_point(|turn| *turn < first);
            return (sent > inbox.limit + taken).then_some(*actor);
        });
    }

    /// Whether it can matter which of two messages to one actor is first.
    fn mail_conflicts(&self, one: Mail, two: Mail) -> bool {
        let handled = |mail: Mail| {
            self.handled
                .get(&mail)
                .and_then(|frame| self.frames.get(frame))
        };
        let (Some(a), Some(b)) = (handled(one), handled(two)) else {
            return true;
        };
        if a.conflict(b, self.trace).is_some() || (a.arms && b.arms) {
            return true;
        }
        let touched = |touch: &Touch| {
            touch
                .mail
                .iter()
                .map(|mail| mail.0)
                .collect::<BTreeSet<_>>()
        };
        if !touched(a).is_disjoint(&touched(b)) {
            return true;
        }
        // A serial actor uses its state in one receive at a time.
        let state = |x: &Touch, y: &Touch| {
            x.writes
                .iter()
                .any(|at| y.reads.contains(at) || y.writes.contains(at))
        };
        return state(a, b) || state(b, a);
    }

    /// The state that makes the order of two messages matter.
    pub fn shared_state(&self, one: Mail, two: Mail) -> Option<(i64, usize)> {
        let frame = |mail: Mail| {
            self.handled
                .get(&mail)
                .and_then(|frame| self.frames.get(frame))
        };
        let (a, b) = (frame(one)?, frame(two)?);
        let shared = |x: &Touch, y: &Touch| {
            x.writes
                .iter()
                .find(|at| y.reads.contains(at) || y.writes.contains(at))
                .copied()
        };
        return shared(a, b).or_else(|| shared(b, a));
    }
    /// The lanes that lead to the other order when one runs instead of `first`.
    pub fn reversals(&self, race: &Race) -> Vec<i64> {
        let turns = &self.trace.turns;
        let (i, j) = (race.first, race.second);
        let enabled = &turns[i].lanes;
        let mut out = BTreeSet::new();
        if turns[j].lane == TIME {
            if enabled.contains(&TIME) {
                return vec![TIME];
            }
            for m in i + 1..j {
                if self.turns[m].arms && !self.causally_before(i, m) {
                    self.leads_to(i, m, &race.cause, &mut out);
                }
            }
            return out.into_iter().collect();
        }
        if turns[i].lane == TIME
            && self
                .woken
                .get(&i)
                .is_some_and(|woken| woken.iter().any(|turn| self.causally_before(*turn, j)))
        {
            return Vec::new();
        }
        self.leads_to(i, j, &race.cause, &mut out);
        if out.is_empty() && lane(turns[i].lane) != lane(turns[j].lane) {
            out.extend(enabled.iter().copied().filter(|at| *at != turns[i].lane));
        }
        return out.into_iter().collect();
    }

    fn leads_to(&self, i: usize, j: usize, cause: &Cause, out: &mut BTreeSet<i64>) {
        let turns = &self.trace.turns;
        let enabled = &turns[i].lanes;
        for q in i + 1..=j {
            if q != j && !self.past(j, cause).has(q) {
                continue;
            }
            for candidate in [turns[q].lane, lane(turns[q].lane)] {
                if candidate != turns[i].lane && enabled.contains(&candidate) {
                    out.insert(candidate);
                }
            }
            if lane(turns[q].lane) == MAIN && turns[i].lane == MAIN && enabled.contains(&NEW_TASK) {
                out.insert(NEW_TASK);
            }
            if enabled.contains(&TIME)
                && turns[i].lane != TIME
                && self
                    .woken
                    .range(i + 1..j)
                    .any(|(_, woken)| woken.contains(&q))
            {
                out.insert(TIME);
            }
        }
    }

    /// Names for frames, actors and messages that do not depend on the order
    /// in which the runtime numbered them.
    fn names(&self) -> Names {
        let mut names = Names::default();
        names.frames.insert(MAIN, 1);
        let mut counts: HashMap<(i64, u64), u64> = HashMap::new();
        let mut next = |frame: i64, kind: u64| {
            let count = counts.entry((frame, kind)).or_default();
            *count += 1;
            return *count;
        };
        for event in self.trace.turns.iter().flat_map(|turn| &turn.events) {
            let of = |names: &Names, frame: i64| names.frames.get(&frame).copied().unwrap_or(0);
            match *event {
                Event::Spawn { frame, actor } => {
                    let ty = text_hash(self.trace.type_name(actor));
                    let name = hash(&[2, of(&names, frame), ty, next(frame, ty)]);
                    names.actors.insert(actor, name);
                }
                Event::Task { frame, task } => {
                    let name = hash(&[3, of(&names, frame), next(frame, 3)]);
                    names.frames.insert(task, name);
                }
                Event::Send {
                    frame,
                    actor,
                    seq,
                    code: 0,
                } => {
                    let name = hash(&[4, of(&names, frame), next(frame, 4)]);
                    names.mail.insert((actor, seq), name);
                }
                Event::Begin {
                    frame,
                    actor,
                    role,
                    seq,
                } => {
                    let message = match role {
                        Role::Start => 5,
                        Role::TearDown => 6,
                        Role::Receive => names.mail.get(&(actor, seq)).copied().unwrap_or(0),
                    };
                    let name = hash(&[7, names.actors.get(&actor).copied().unwrap_or(0), message]);
                    names.frames.insert(frame, name);
                }
                _ => {}
            }
        }
        return names;
    }

    fn label(&self, turn: usize, names: &Names) -> u64 {
        let turn = &self.trace.turns[turn];
        if turn.lane == TIME {
            return 11;
        }
        let frame = |id: i64| names.frames.get(&id).copied().unwrap_or(0);
        let actor = |id: i64| names.actors.get(&id).copied().unwrap_or(0);
        let mail = |id: Mail| names.mail.get(&id).copied().unwrap_or(0);
        let parts: Vec<u64> = turn
            .events
            .iter()
            .map(|event| match *event {
                Event::Spawn { frame: f, actor: a } => hash(&[1, frame(f), actor(a)]),
                Event::StartAsked { frame: f, actor: a } => hash(&[2, frame(f), actor(a)]),
                Event::Begin { frame: f, .. } => hash(&[3, frame(f)]),
                Event::Wait { frame: f, kind, .. } => hash(&[4, frame(f), kind.into()]),
                Event::Resume { frame: f, kind, .. } => hash(&[5, frame(f), kind.into()]),
                Event::End { frame: f, ok, cut } => {
                    hash(&[6, frame(f), u64::from(ok) + 2 * u64::from(cut)])
                }
                Event::Task { frame: f, task } => hash(&[7, frame(f), frame(task)]),
                Event::TaskEnd { task } => hash(&[8, frame(task)]),
                Event::Ready { actor: a } => hash(&[9, actor(a)]),
                Event::Ended { actor: a } => hash(&[10, actor(a)]),
                Event::Send {
                    frame: f,
                    actor: a,
                    seq,
                    code,
                } => hash(&[11, frame(f), actor(a), mail((a, seq)), code.into()]),
                Event::Deliver { actor: a, seq } => hash(&[12, mail((a, seq))]),
                Event::Drop { actor: a, seq } => hash(&[13, mail((a, seq))]),
                Event::Stop { frame: f, actor: a } => hash(&[14, frame(f), actor(a)]),
                Event::Read {
                    frame: f, field, ..
                } => hash(&[15, frame(f), field as u64]),
                Event::Write {
                    frame: f, field, ..
                } => hash(&[16, frame(f), field as u64]),
                Event::Elements {
                    frame: f,
                    field,
                    access,
                    first,
                    last,
                } => hash(&[
                    19,
                    frame(f),
                    field as u64,
                    access as u64,
                    first as u64,
                    last as u64,
                ]),
                Event::Channel {
                    frame: f,
                    write,
                    channel,
                } => hash(&[17, frame(f), write.into(), channel as u64]),
                Event::Opaque => 18,
            })
            .collect();
        return if parts.is_empty() {
            0
        } else {
            hash(&parts) | 1
        };
    }
}

fn lane(id: i64) -> i64 {
    return if id == NEW_TASK { MAIN } else { id };
}

#[derive(Default)]
struct Names {
    frames: HashMap<i64, u64>,
    actors: HashMap<i64, u64>,
    mail: HashMap<Mail, u64>,
}

impl Touch {
    fn join(&mut self, other: &Self) {
        self.mail.extend(&other.mail);
        self.reads.extend(&other.reads);
        self.writes.extend(&other.writes);
        self.channels.extend(&other.channels);
        self.stops.extend(&other.stops);
        self.lives.extend(&other.lives);
        self.full.extend(&other.full);
        self.begins.extend(&other.begins);
        self.failed.extend(&other.failed);
        self.arms |= other.arms;
        self.opaque |= other.opaque;
    }

    fn conflict(&self, other: &Self, trace: &Trace) -> Option<Cause> {
        let one_way = |a: &Self, b: &Self| {
            if let Some(actor) = a
                .stops
                .iter()
                .find(|at| b.lives.contains(at) || b.stops.contains(at))
            {
                return Some(Cause::Stop { actor: *actor });
            }
            let uses = |actor: &i64| {
                b.reads.iter().chain(&b.writes).any(|at| at.0 == *actor) || b.failed.contains(actor)
            };
            if let Some(actor) = a.failed.iter().find(|actor| uses(actor)) {
                return Some(Cause::Failure { actor: *actor });
            }
            // The receives of a serial actor never overlap, so only the order
            // of its messages can change.
            let shared = a.writes.iter().find(|at| {
                (b.reads.contains(at) || b.writes.contains(at))
                    && !trace.actors.get(&at.0).is_some_and(|info| info.serial)
            });
            if let Some((actor, field)) = shared {
                return Some(Cause::State {
                    actor: *actor,
                    field: *field,
                });
            }
            let full = a
                .full
                .iter()
                .find(|at| b.begins.contains(at) || b.mail.iter().any(|mail| mail.0 == **at));
            return full.map(|actor| Cause::Full { actor: *actor });
        };
        return one_way(self, other)
            .or_else(|| one_way(other, self))
            .or_else(|| {
                self.channels
                    .intersection(&other.channels)
                    .next()
                    .map(|id| Cause::Channel { channel: *id })
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two senders of two messages each to a mailbox of three. Turn 3 takes
    /// one out, so everything fits, but only just.
    const TIGHT: &str = "atto-schedule 1\nN 1 Sink\nn 1 mailbox 3\nD 0 M 0\nA 1 1 0 1 1\nA 2 2 0 2 2\nA 3 3 0 3 3\n\
        L 0 1\nD 2 A 2 3\nB 20 2 1 0 0\nS 20 1 0 0 0\nS 20 1 1 1 0\nP 1 0\nP 1 1\nE 20 1\n\
        D 1 A 1 3\nB 10 1 1 0 0\nE 10 1\nD 3 A 1 3\nB 30 3 1 0 0\nS 30 1 2 0 0\nS 30 1 3 1 0\nP 1 2\nP 1 3\nE 30 1\n\
        D 1 A 1\nB 11 1 1 1 1\nE 11 1\n";

    #[test]
    fn a_send_that_only_just_fits_races_with_the_receive_that_made_room() {
        let full = |text: &str| -> Vec<(usize, usize)> {
            let trace = Trace::parse(text).unwrap();
            let order = Order::new(&trace).unwrap();
            order
                .races
                .iter()
                .filter(|race| matches!(race.cause, Cause::Full { actor: 1 }))
                .map(|race| (race.first, race.second))
                .collect()
        };
        assert_eq!(full(TIGHT), [(2, 3)]);
        assert!(full(&TIGHT.replace("mailbox 3", "mailbox 4")).is_empty());
    }

    /// Turn 0 creates the actor, a receive sleeps until 100, and the clock
    /// gets there in the turn before the last. The receive goes on in the last
    /// turn, after `between`.
    fn woken(between: &str) -> Vec<(usize, Vec<usize>)> {
        let text = format!(
            "atto-schedule 1\nN 0 A\nn 0 state let x:int;\nD 0 m 0\nA 1 1 0 0 0\nL 0 1\nP 1 0\n\
             D 1 m 1\nB 9 1 1 0 0\nK 9 {WAIT_SLEEP} 100\n{between}D -1 T -1\nC 100\nD 1 w 1\nW 9 0 5\nE 9 1\n"
        );
        return Order::new(&Trace::parse(&text).unwrap())
            .unwrap()
            .woken
            .into_iter()
            .collect();
    }

    #[test]
    fn only_a_receive_that_still_sleeps_is_woken_by_the_clock() {
        assert_eq!(woken(""), [(2, vec![3])]);
        // It went on before, because its actor stops or the sleep was for no
        // time at all, and waits for something else when the clock moves.
        assert_eq!(woken(&format!("D 1 w 1\nR 9 0 1\nK 9 {WAIT_TASK} 7\n")), []);
        assert_eq!(
            woken(&format!("D 1 w 1\nR 9 0 1\nK 9 {WAIT_SLEEP} 400\n")),
            []
        );
    }
}
