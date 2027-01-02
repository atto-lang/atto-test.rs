//! Overlaps that a single trace proves: a receive that acts on state it read
//! before a wait, after another receive changed that state.

use super::trace::{Access as Use, Event, Trace};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// It writes the field without reading it again, over the other write.
    LostUpdate,
    /// It goes on with a decision that was made on the old value.
    StaleDecision,
}

#[derive(Clone, Debug)]
pub struct Overlap {
    pub kind: Kind,
    pub actor: i64,
    pub field: usize,
    /// The value that was written over is gone: the new one is not the same.
    pub visible: bool,
}

struct Access {
    turn: usize,
    frame: i64,
    write: bool,
    /// Of a number or a text. An array has one for all its elements.
    value: i64,
    changed: bool,
}

/// What a receive can read and write on its own: a field, or of an array its
/// length and the elements from one number on.
const WHOLE: i64 = -2;
const LENGTH: i64 = -1;
type Cell = (i64, usize, i64);

/// Where the elements of each array have to be told apart. Those between two
/// of these numbers were always used together.
fn cuts(trace: &Trace) -> BTreeMap<(i64, usize), BTreeSet<i64>> {
    let mut out: BTreeMap<(i64, usize), BTreeSet<i64>> = BTreeMap::new();
    for event in trace.turns.iter().flat_map(|turn| &turn.events) {
        if let Event::Elements {
            frame,
            field,
            first,
            last,
            ..
        } = *event
        {
            if let Some(actor) = trace.actor_of(frame) {
                out.entry((actor, field))
                    .or_default()
                    .extend([first, last + 1]);
            }
        }
    }
    return out;
}

pub fn overlaps(trace: &Trace) -> Vec<Overlap> {
    let cuts = cuts(trace);
    let mut fields: BTreeMap<Cell, Vec<Access>> = BTreeMap::new();
    let mut effects: Vec<(i64, usize)> = Vec::new();
    for (turn, step) in trace.turns.iter().enumerate() {
        for event in &step.events {
            let (frame, field, write, value) = match *event {
                Event::Read {
                    frame,
                    field,
                    value,
                } => (frame, field, false, value),
                Event::Write {
                    frame,
                    field,
                    value,
                } => (frame, field, true, value),
                Event::Elements {
                    frame,
                    field,
                    access,
                    first,
                    last,
                } => {
                    let (write, changed) = (access != Use::Read, access == Use::Change);
                    if write {
                        effects.push((frame, turn));
                    }
                    let Some(actor) = trace.actor_of(frame) else {
                        continue;
                    };
                    if trace.actors.get(&actor).is_none_or(|info| info.serial) {
                        continue;
                    }
                    for cell in cuts[&(actor, field)].range(first..=last) {
                        fields
                            .entry((actor, field, *cell))
                            .or_default()
                            .push(Access {
                                turn,
                                frame,
                                write,
                                value: 0,
                                changed,
                            });
                    }
                    continue;
                }
                Event::Send { frame, .. }
                | Event::Stop { frame, .. }
                | Event::End {
                    frame,
                    ok: false,
                    cut: false,
                } => {
                    effects.push((frame, turn));
                    continue;
                }
                _ => continue,
            };
            if write {
                effects.push((frame, turn));
            }
            let Some(actor) = trace.actor_of(frame) else {
                continue;
            };
            if trace.actors.get(&actor).is_none_or(|info| info.serial)
                || cuts.contains_key(&(actor, field))
            {
                continue;
            }
            let all = fields.entry((actor, field, WHOLE)).or_default();
            let changed = write && all.last().is_none_or(|last| last.value != value);
            all.push(Access {
                turn,
                frame,
                write,
                value,
                changed,
            });
        }
    }
    let mut out: Vec<Overlap> = Vec::new();
    for ((actor, field, cell), all) in &fields {
        for (at, read) in all.iter().enumerate().filter(|(_, access)| !access.write) {
            // The first change by another receive while this one was waiting.
            let Some(other) = all[at + 1..].iter().find(|access| {
                access.frame != read.frame && access.changed && access.turn > read.turn
            }) else {
                continue;
            };
            let own = all[at + 1..]
                .iter()
                .find(|access| access.frame == read.frame && access.turn > read.turn);
            // Adding an element counts on from the length of that moment.
            let over = own.filter(|own| own.write && own.turn > other.turn && *cell != LENGTH);
            let visible = over.is_some_and(|own| {
                // What it writes over is the last value before its write.
                let before = all
                    .iter()
                    .rev()
                    .skip_while(|access| !std::ptr::eq(*access, own))
                    .nth(1);
                before.is_some_and(|before| before.frame != read.frame && own.changed)
            });
            let acts = effects
                .iter()
                .any(|(frame, turn)| *frame == read.frame && *turn > other.turn);
            let kind = match (over.is_some(), acts) {
                (true, _) => Kind::LostUpdate,
                (false, true) => Kind::StaleDecision,
                _ => continue,
            };
            out.push(Overlap {
                kind,
                actor: *actor,
                field: *field,
                visible,
            });
        }
    }
    out.sort_by_key(|overlap| (overlap.kind, overlap.actor, overlap.field));
    return out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(serial: u8, steps: &str) -> Vec<Kind> {
        let text = format!(
            "atto-schedule 1\nN 0 A\nn 0 state let x:int;\nD 0 m 0\nA 1 1 0 0 {serial}\n\
             D 1 m 1\nB 9 1 1 0 0\nB 10 1 1 1 0\n{steps}"
        );
        return overlaps(&Trace::parse(&text).unwrap())
            .into_iter()
            .map(|overlap| overlap.kind)
            .collect();
    }

    #[test]
    fn finds_a_write_over_a_newer_value() {
        let steps = "R 9 0 1\nD 1 m 1\nR 10 0 1\nW 10 0 2\nD 1 w 1\nW 9 0 5\n";
        assert_eq!(run(0, steps), [Kind::LostUpdate]);
        assert_eq!(
            run(1, steps),
            [],
            "a serial actor has no overlapping receives"
        );
        assert_eq!(
            run(2, steps),
            [Kind::LostUpdate],
            "another bit: the actor has threads of its own"
        );
    }

    #[test]
    fn elements_of_an_array_are_apart() {
        let steps = |mine: &str, other: &str| {
            format!("r 9 0 {mine}\nD 1 m 1\n{other}\nW 10 0 2\nD 1 w 1\nw 9 0 {mine}\nW 9 0 5\n")
        };
        assert_eq!(run(0, &steps("0 3", "w 10 0 2 2")), [Kind::LostUpdate]);
        assert_eq!(run(0, &steps("2 2", "w 10 0 0 9")), [Kind::LostUpdate]);
        assert_eq!(
            run(0, &steps("0 1", "w 10 0 2 9")),
            [],
            "two different elements"
        );
        assert_eq!(
            run(0, &steps("0 1", "v 10 0 0 1")),
            [],
            "the other write changed nothing"
        );
        assert_eq!(
            run(0, &steps("-1 -1", "w 10 0 -1 -1")),
            [Kind::StaleDecision],
            "both added something"
        );
    }

    #[test]
    fn reading_again_is_at_most_a_stale_decision() {
        assert_eq!(
            run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\nR 9 0 2\nW 9 0 5\n"),
            [Kind::StaleDecision]
        );
    }

    #[test]
    fn harmless_overlaps_are_not_reported() {
        assert_eq!(
            run(0, "R 9 0 1\nW 9 0 2\nD 1 m 1\nR 10 0 2\nW 10 0 3\n"),
            [],
            "one step each"
        );
        assert_eq!(
            run(0, "R 9 0 1\nD 1 m 1\nW 10 0 1\nD 1 w 1\nW 9 0 5\n"),
            [],
            "the other write changed nothing"
        );
        assert_eq!(
            run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\n"),
            [],
            "nothing is done with the old value"
        );
        assert_eq!(
            run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\nE 9 2\n"),
            [],
            "it was cut short"
        );
        assert_eq!(
            run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\nE 9 0\n"),
            [Kind::StaleDecision],
            "it failed"
        );
    }
}
