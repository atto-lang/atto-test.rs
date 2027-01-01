//! Overlaps that a single trace proves: a receive that acts on state it read
//! before a wait, after another receive changed that state.

use super::trace::{Event, Trace};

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
    value: i64,
    changed: bool,
}

pub fn overlaps(trace: &Trace) -> Vec<Overlap> {
    let mut fields: std::collections::BTreeMap<(i64, usize), Vec<Access>> = std::collections::BTreeMap::new();
    let mut effects: Vec<(i64, usize)> = Vec::new();
    for (turn, step) in trace.turns.iter().enumerate() {
        for event in &step.events {
            let (frame, field, write, value) = match *event {
                Event::Read { frame, field, value } => (frame, field, false, value),
                Event::Write { frame, field, value } => (frame, field, true, value),
                Event::Send { frame, .. } | Event::Stop { frame, .. } | Event::End { frame, ok: false } => {
                    effects.push((frame, turn));
                    continue;
                }
                _ => continue,
            };
            if write {
                effects.push((frame, turn));
            }
            let Some(actor) = trace.actor_of(frame) else { continue };
            if trace.actors.get(&actor).is_none_or(|info| info.serial) {
                continue;
            }
            let all = fields.entry((actor, field)).or_default();
            let changed = write && all.last().is_none_or(|last| last.value != value);
            all.push(Access { turn, frame, write, value, changed });
        }
    }
    let mut out: Vec<Overlap> = Vec::new();
    for ((actor, field), all) in &fields {
        for (at, read) in all.iter().enumerate().filter(|(_, access)| !access.write) {
            // The first change by another receive while this one was waiting.
            let Some(other) = all[at + 1..]
                .iter()
                .find(|access| access.frame != read.frame && access.changed && access.turn > read.turn)
            else {
                continue;
            };
            let own = all[at + 1..].iter().find(|access| access.frame == read.frame && access.turn > read.turn);
            let over = own.filter(|own| own.write && own.turn > other.turn);
            let visible = over.is_some_and(|own| {
                // What it writes over is the last value before its write.
                let before = all.iter().rev().skip_while(|access| !std::ptr::eq(*access, own)).nth(1);
                before.is_some_and(|before| before.frame != read.frame && before.value != own.value)
            });
            let acts = effects.iter().any(|(frame, turn)| *frame == read.frame && *turn > other.turn);
            let kind = match (over.is_some(), acts) {
                (true, _) => Kind::LostUpdate,
                (false, true) => Kind::StaleDecision,
                _ => continue,
            };
            out.push(Overlap { kind, actor: *actor, field: *field, visible });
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
        return overlaps(&Trace::parse(&text).unwrap()).into_iter().map(|overlap| overlap.kind).collect();
    }

    #[test]
    fn finds_a_write_over_a_newer_value() {
        let steps = "R 9 0 1\nD 1 m 1\nR 10 0 1\nW 10 0 2\nD 1 w 1\nW 9 0 5\n";
        assert_eq!(run(0, steps), [Kind::LostUpdate]);
        assert_eq!(run(1, steps), [], "a serial actor has no overlapping receives");
    }

    #[test]
    fn reading_again_is_at_most_a_stale_decision() {
        assert_eq!(run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\nR 9 0 2\nW 9 0 5\n"), [Kind::StaleDecision]);
    }

    #[test]
    fn harmless_overlaps_are_not_reported() {
        assert_eq!(run(0, "R 9 0 1\nW 9 0 2\nD 1 m 1\nR 10 0 2\nW 10 0 3\n"), [], "one step each");
        assert_eq!(run(0, "R 9 0 1\nD 1 m 1\nW 10 0 1\nD 1 w 1\nW 9 0 5\n"), [], "the other write changed nothing");
        assert_eq!(run(0, "R 9 0 1\nD 1 m 1\nW 10 0 2\nD 1 w 1\n"), [], "nothing is done with the old value");
    }
}
