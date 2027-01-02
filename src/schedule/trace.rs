//! The trace of one controlled run (AttoScheduleControlV1.h in atto-source.llvm).

use std::collections::BTreeMap;

pub const MAIN: i64 = 0;
pub const TIME: i64 = -1;
/// Wait kinds of the runtime (`PendingKind`) that the analysis understands.
pub const WAIT_ACTOR_READY: u32 = 3;
pub const WAIT_ACTOR_DONE: u32 = 5;
pub const WAIT_TASK: u32 = 6;
pub const WAIT_CHANNEL_READ: u32 = 7;
pub const WAIT_CHANNEL_WRITE: u32 = 8;
pub const WAIT_SLEEP: u32 = 21;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Start,
    Receive,
    TearDown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Spawn {
        frame: i64,
        actor: i64,
    },
    StartAsked {
        frame: i64,
        actor: i64,
    },
    Begin {
        frame: i64,
        actor: i64,
        role: Role,
        seq: i64,
    },
    Wait {
        frame: i64,
        kind: u32,
        object: i64,
    },
    Resume {
        frame: i64,
        kind: u32,
        object: i64,
    },
    /// `cut`: it did not fail, but its actor restarts or the program ends.
    End {
        frame: i64,
        ok: bool,
        cut: bool,
    },
    Task {
        frame: i64,
        task: i64,
    },
    TaskEnd {
        task: i64,
    },
    Ready {
        actor: i64,
    },
    Ended {
        actor: i64,
    },
    Send {
        frame: i64,
        actor: i64,
        seq: i64,
        code: u32,
    },
    Deliver {
        actor: i64,
        seq: i64,
    },
    Drop {
        actor: i64,
        seq: i64,
    },
    Stop {
        frame: i64,
        actor: i64,
    },
    Read {
        frame: i64,
        field: usize,
        value: i64,
    },
    Write {
        frame: i64,
        field: usize,
        value: i64,
    },
    /// What a turn did to elements `first` to `last` of an array in state, or
    /// to its length, which is element -1.
    Elements {
        frame: i64,
        field: usize,
        access: Access,
        first: i64,
        last: i64,
    },
    Channel {
        frame: i64,
        write: bool,
        channel: i64,
    },
    Opaque,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Change,
    /// A write that left the same value.
    Keep,
}

impl Event {
    /// The frame that did it, if it is something a frame does.
    pub fn frame(&self) -> Option<i64> {
        return match self {
            Self::Spawn { frame, .. }
            | Self::StartAsked { frame, .. }
            | Self::Begin { frame, .. }
            | Self::Wait { frame, .. }
            | Self::Resume { frame, .. }
            | Self::End { frame, .. }
            | Self::Task { frame, .. }
            | Self::Send { frame, .. }
            | Self::Stop { frame, .. }
            | Self::Read { frame, .. }
            | Self::Write { frame, .. }
            | Self::Elements { frame, .. }
            | Self::Channel { frame, .. } => Some(*frame),
            Self::TaskEnd { task } => Some(*task),
            _ => None,
        };
    }
}

#[derive(Clone, Debug)]
pub struct Turn {
    pub lane: i64,
    pub lanes: Vec<i64>,
    /// The clock after a turn that let time pass.
    pub clock: Option<i64>,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: String,
}

#[derive(Clone, Debug, Default)]
pub struct ActorType {
    pub name: String,
    pub fields: Vec<Field>,
    /// How many messages its mailbox holds, if the runtime says so.
    pub mailbox: Option<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct Actor {
    pub ty: u64,
    pub lane: i64,
    pub serial: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub actor: i64,
    pub role: Role,
    pub seq: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    Deadlock,
    Turns,
}

#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub types: BTreeMap<u64, ActorType>,
    pub actors: BTreeMap<i64, Actor>,
    pub frames: BTreeMap<i64, Frame>,
    pub turns: Vec<Turn>,
    /// The last committed state of every actor that ended.
    pub finals: BTreeMap<i64, Vec<i64>>,
    pub stopped: Option<Stopped>,
    /// Steps where the plan asked for a lane that had no work.
    pub missed: Vec<u64>,
    pub opaque: bool,
}

impl Trace {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        let mut lines = text.lines();
        if lines.next() != Some("atto-schedule 1") {
            return Err(
                "this is not an atto-schedule 1 trace; build the program with a newer runtime"
                    .into(),
            );
        }
        for (at, line) in lines.enumerate() {
            out.line(line)
                .ok_or_else(|| format!("trace line {}: {line}", at + 2))?;
        }
        return Ok(out);
    }

    fn line(&mut self, line: &str) -> Option<()> {
        let (tag, rest) = line.split_once(' ')?;
        if tag == "N" {
            let (ty, name) = rest.split_once(' ')?;
            self.types.entry(ty.parse().ok()?).or_default().name = name.to_owned();
            return Some(());
        }
        if tag == "n" {
            let mut parts = rest.splitn(3, ' ');
            let ty = parts.next()?.parse().ok()?;
            let what = parts.next()?;
            let text = parts.next().unwrap_or("");
            let about = self.types.entry(ty).or_default();
            match what {
                "state" => about.fields = fields(text),
                "mailbox" => about.mailbox = Some(text.parse().ok()?),
                "cells" => about.fields = cells(&about.fields, text)?,
                _ => {}
            }
            return Some(());
        }
        let words: Vec<&str> = rest.split(' ').collect();
        let word = |at: usize| words.get(at)?.parse::<i64>().ok();
        match tag {
            "D" => {
                self.turns.push(Turn {
                    lane: word(0)?,
                    lanes: words
                        .get(2..)?
                        .iter()
                        .map(|w| w.parse().ok())
                        .collect::<Option<_>>()?,
                    clock: None,
                    events: Vec::new(),
                });
                return Some(());
            }
            "C" => {
                self.turns.last_mut()?.clock = Some(word(0)?);
                return Some(());
            }
            "V" => {
                self.missed.push(words.first()?.parse().ok()?);
                return Some(());
            }
            "Z" => {
                let state = self.finals.entry(word(0)?).or_default();
                (state.len() == usize::try_from(word(1)?).ok()?).then_some(())?;
                state.push(word(2)?);
                return Some(());
            }
            "F" => {
                self.stopped = Some(match *words.first()? {
                    "deadlock" => Stopped::Deadlock,
                    "turns" => Stopped::Turns,
                    _ => return None,
                });
                return Some(());
            }
            _ => {}
        }
        let index = |at: usize| usize::try_from(word(at)?).ok();
        let kind = |at: usize| u32::try_from(word(at)?).ok();
        let event = match tag {
            "A" => {
                let actor = word(0)?;
                let info = Actor {
                    ty: words.get(3)?.parse().ok()?,
                    lane: word(1)?,
                    serial: word(4)? & 1 != 0,
                };
                self.actors.insert(actor, info);
                Event::Spawn {
                    frame: word(2)?,
                    actor,
                }
            }
            "G" => Event::StartAsked {
                frame: word(0)?,
                actor: word(1)?,
            },
            "B" => {
                let (frame, actor, seq) = (word(0)?, word(1)?, word(3)?);
                let role = match word(2)? {
                    0 => Role::Start,
                    1 => Role::Receive,
                    2 => Role::TearDown,
                    _ => return None,
                };
                self.frames.insert(frame, Frame { actor, role, seq });
                Event::Begin {
                    frame,
                    actor,
                    role,
                    seq,
                }
            }
            "K" => Event::Wait {
                frame: word(0)?,
                kind: kind(1)?,
                object: word(2)?,
            },
            "H" => Event::Resume {
                frame: word(0)?,
                kind: kind(1)?,
                object: word(2)?,
            },
            "E" => {
                let how = word(1)?;
                (0..=2).contains(&how).then_some(())?;
                Event::End {
                    frame: word(0)?,
                    ok: how == 1,
                    cut: how == 2,
                }
            }
            "T" => Event::Task {
                frame: word(0)?,
                task: word(1)?,
            },
            "J" => Event::TaskEnd { task: word(0)? },
            "L" => match word(0)? {
                0 => Event::Ready { actor: word(1)? },
                1 => Event::Ended { actor: word(1)? },
                _ => return None,
            },
            "S" => Event::Send {
                frame: word(0)?,
                actor: word(1)?,
                seq: word(2)?,
                code: kind(4)?,
            },
            "P" => Event::Deliver {
                actor: word(0)?,
                seq: word(1)?,
            },
            "X" => Event::Drop {
                actor: word(0)?,
                seq: word(1)?,
            },
            "O" => Event::Stop {
                frame: word(0)?,
                actor: word(1)?,
            },
            "R" => Event::Read {
                frame: word(0)?,
                field: index(1)?,
                value: word(2)?,
            },
            "W" => Event::Write {
                frame: word(0)?,
                field: index(1)?,
                value: word(2)?,
            },
            "r" | "w" | "v" => {
                let access = match tag {
                    "r" => Access::Read,
                    "w" => Access::Change,
                    _ => Access::Keep,
                };
                let (first, last) = (word(2)?, word(3)?);
                (-1 <= first && first <= last).then_some(())?;
                Event::Elements {
                    frame: word(0)?,
                    field: index(1)?,
                    access,
                    first,
                    last,
                }
            }
            "Q" => Event::Channel {
                frame: word(0)?,
                write: *words.get(1)? == "w",
                channel: word(2)?,
            },
            "M" => {
                self.opaque = true;
                Event::Opaque
            }
            _ => return None,
        };
        self.turns.last_mut()?.events.push(event);
        return Some(());
    }

    pub fn type_name(&self, actor: i64) -> &str {
        return self
            .actors
            .get(&actor)
            .and_then(|info| self.types.get(&info.ty))
            .map_or("actor", |ty| ty.name.as_str());
    }

    /// Actors that got more messages than their mailbox holds at once.
    pub fn tight_mailboxes(&self) -> Vec<i64> {
        let mut sent: BTreeMap<i64, usize> = BTreeMap::new();
        for event in self.turns.iter().flat_map(|turn| &turn.events) {
            if let Event::Send { actor, .. } = event {
                *sent.entry(*actor).or_default() += 1;
            }
        }
        return sent
            .into_iter()
            .filter(|(actor, sent)| self.mailbox(*actor).is_some_and(|most| *sent > most))
            .map(|one| one.0)
            .collect();
    }

    /// The scheduler lane of an actor.
    pub fn lane(&self, actor: i64) -> i64 {
        return self.actors.get(&actor).map_or(MAIN, |info| info.lane);
    }

    pub fn mailbox(&self, actor: i64) -> Option<usize> {
        return self.types.get(&self.actors.get(&actor)?.ty)?.mailbox;
    }

    pub fn field(&self, actor: i64, field: usize) -> Option<&Field> {
        return self
            .types
            .get(&self.actors.get(&actor)?.ty)?
            .fields
            .get(field);
    }

    /// The actor whose code a frame runs; none for main and its tasks.
    pub fn actor_of(&self, frame: i64) -> Option<i64> {
        return self.frames.get(&frame).map(|frame| frame.actor);
    }
}

/// One entry for each number that the trace uses for a field. An inverted array
/// takes one for every column, and an enum with values one for every part.
fn cells(fields: &[Field], counts: &str) -> Option<Vec<Field>> {
    let counts: Vec<usize> = counts
        .split_whitespace()
        .map(|count| count.parse().ok())
        .collect::<Option<_>>()?;
    (counts.len() == fields.len()).then_some(())?;
    let mut out = Vec::new();
    for (field, count) in fields.iter().zip(counts) {
        let ty = match count {
            _ if field.ty.starts_with("class $InvertedArray.") => "[item]",
            1 => &field.ty,
            _ => "part",
        };
        out.extend(std::iter::repeat_n(
            Field {
                name: field.name.clone(),
                ty: ty.to_owned(),
            },
            count,
        ));
    }
    return Some(out);
}

/// `let balance:int;let target:ActorRef<Account>;`. Types may contain `;`
/// inside braces.
fn fields(text: &str) -> Vec<Field> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, 0);
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => {
                if let Some((name, ty)) = text[start..at].split_once(':') {
                    out.push(Field {
                        name: name.rsplit(' ').next().unwrap_or(name).to_owned(),
                        ty: ty.to_owned(),
                    });
                }
                start = at + 1;
            }
            _ => {}
        }
    }
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_types_turns_and_final_state() {
        let trace = Trace::parse(
            "atto-schedule 1\nN 0 Account\nn 0 state let balance:int;val log:Map<String,Row{a:int;b:int;}>;\n\
             n 0 messages int\nD 0 m 0\nA 1 1 0 0 1\nD -1 T -1 1\nC 5\nD 1 m 1\nB 9 1 1 0 0\nR 9 0 100\nZ 1 0 7\n",
        )
        .unwrap();
        assert_eq!(trace.type_name(1), "Account");
        assert_eq!(
            trace.field(1, 1).unwrap().ty,
            "Map<String,Row{a:int;b:int;}>"
        );
        assert!(trace.actors[&1].serial);
        assert_eq!(trace.turns.len(), 3);
        assert_eq!(trace.turns[1].clock, Some(5));
        assert_eq!(trace.actor_of(9), Some(1));
        assert_eq!(trace.finals[&1], [7]);
    }

    #[test]
    fn a_field_can_take_several_numbers() {
        let text = "atto-schedule 1\nN 0 A\nn 0 state let rows:class $InvertedArray.Row{val $a:[int];val $b:[int];};let to:ActorRef<B>;let last:int;\n";
        let trace =
            Trace::parse(&format!("{text}n 0 cells 2 1 1\nD 0 m 0\nA 1 1 0 0 0\n")).unwrap();
        let names: Vec<&str> = (0..5)
            .filter_map(|at| trace.field(1, at))
            .map(|field| field.name.as_str())
            .collect();
        assert_eq!(names, ["rows", "rows", "to", "last"]);
        assert!(Trace::parse(&format!("{text}n 0 cells 2 1\n")).is_err());
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        assert!(Trace::parse("atto-schedule 2\n").is_err());
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nY 1\n").is_err());
        assert!(
            Trace::parse("atto-schedule 1\nR 9 0 100\n").is_err(),
            "an event before the first turn"
        );
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nR 9 x 100\n").is_err());
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nr 9 0 3 4\n").is_ok());
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nr 9 0 4 3\n").is_err());
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nE 9 2\n").is_ok());
        assert!(Trace::parse("atto-schedule 1\nD 0 m 0\nE 9 3\n").is_err());
    }
}
