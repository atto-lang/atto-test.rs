//! Evidence from the executed trace, independent of the requested plan.
use super::report::quote;
use super::run::Plan;
use super::trace::{Event, Role, Trace};
use std::fmt::Write;

/// Record all non-singleton choices, even when the preferred lane won.
/// The native schedule control accepts at most 4096 explicit choices.
pub(super) fn recorded_plan(trace: &Trace) -> Option<Plan> {
    if !trace.missed.is_empty() || trace.opaque {
        return None;
    }
    let mut picks = vec![];
    for (index, turn) in trace.turns.iter().enumerate() {
        if turn.lanes.len() > 1 {
            if picks.len() == 4096 {
                return None;
            }
            picks.push((index as u64, turn.lane));
        }
    }
    Some(Plan { picks, seed: None })
}

/// Mail publication (Event::Deliver) happens on the sender's turn. A
/// receiver starts processing that message later, on its own lane.
pub(super) fn deliveries(trace: &Trace) -> impl Iterator<Item = (usize, i64, i64)> + '_ {
    trace.turns.iter().enumerate().flat_map(|(step, turn)| {
        turn.events.iter().filter_map(move |event| match *event {
            Event::Begin {
                role: Role::Receive,
                actor,
                seq,
                ..
            } => Some((step, actor, seq)),
            _ => None,
        })
    })
}

pub(super) fn evidence(trace: &Trace) -> String {
    let schedule = recorded_plan(trace)
        .map(|p| quote(&p.to_string()))
        .unwrap_or_else(|| "null".into());
    let mut output = format!(r#""recorded_schedule":{schedule},"deliveries":["#);
    let mut separator = "";
    for (step, actor, seq) in deliveries(trace) {
        write!(
            output,
            r#"{separator}{{"step":{step},"actor":{actor},"seq":{seq}}}"#
        )
        .unwrap();
        separator = ",";
    }
    output.push(']');
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::trace::Turn;

    #[test]
    fn choices_preserve_indices_and_delivery_order() {
        let mut trace = Trace::default();
        let single = Turn {
            lane: 0,
            lanes: vec![0],
            clock: None,
            events: vec![],
        };
        let choice = Turn {
            lane: 2,
            lanes: vec![1, 2],
            clock: None,
            events: vec![
                Event::Deliver { actor: 1, seq: 1 },
                Event::Deliver { actor: 2, seq: 3 },
                Event::Begin {
                    actor: 2,
                    seq: 3,
                    role: Role::Receive,
                    frame: 7,
                },
                Event::Begin {
                    actor: 1,
                    seq: 1,
                    role: Role::Receive,
                    frame: 8,
                },
            ],
        };
        trace.turns = vec![single, choice.clone()];
        assert_eq!(
            evidence(&trace),
            r#""recorded_schedule":"1:2","deliveries":[{"step":1,"actor":2,"seq":3},{"step":1,"actor":1,"seq":1}]"#
        );
        trace.missed.push(1);
        assert!(recorded_plan(&trace).is_none());
        trace.missed.clear();
        trace.turns = vec![choice; 4097];
        assert!(recorded_plan(&trace).is_none());
    }
}
