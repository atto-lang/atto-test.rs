//! Explains findings, as text and as `atto-race-report/1` JSON.

use super::explore::{Class, Finding};
use super::run::{show, Input, Program};
use super::trace::{Access, Event, Field, Role, Trace, MAIN, TIME};
use std::fmt::Write;

#[derive(Clone, Debug)]
pub struct Place {
    pub line: usize,
    pub write: bool,
    pub text: String,
}

/// A finding with what a reader needs to see it happen.
#[derive(Clone, Debug)]
pub struct Explained {
    pub finding: Finding,
    pub input: Input,
    /// The same schedule gave the same run again.
    pub replayed: bool,
    pub allowed: bool,
    pub steps: Vec<String>,
    pub places: Vec<Place>,
}

pub fn explain(
    program: &Program,
    source: &str,
    input: &Input,
    finding: Finding,
    allow: &[String],
) -> Explained {
    let again = program.run_with(&finding.plan, input);
    let replayed = again.as_ref().is_ok_and(|run| run.text == finding.text);
    let (actor, field) = split(&finding.key.subject);
    let steps = again
        .map(|run| steps(&run.trace, actor, finding.key.class))
        .unwrap_or_default();
    let subject = &finding.key.subject;
    let allowed = allow
        .iter()
        .any(|one| one == subject || *one == format!("{}:{subject}", finding.key.class.name()));
    return Explained {
        replayed,
        allowed,
        steps,
        places: field
            .map(|field| places(source, actor, field))
            .unwrap_or_default(),
        input: input.clone(),
        finding,
    };
}

fn split(subject: &str) -> (&str, Option<&str>) {
    return subject
        .split_once('.')
        .map_or((subject, None), |(actor, field)| (actor, Some(field)));
}

fn what(explained: &Explained) -> &'static str {
    let class = explained.finding.key.class;
    return if class == Class::Failure && !explained.input.stdin.is_empty() {
        "the program fails on this input"
    } else {
        meaning(class)
    };
}

fn meaning(class: Class) -> &'static str {
    return match class {
        Class::Deadlock => "the program can stop with everyone waiting for each other",
        Class::LostUpdate => "a receive reads the field, waits, and then writes over what another receive wrote meanwhile",
        Class::StaleDecision => "a receive decides on the field, waits, and acts on the decision after another receive changed it",
        Class::Shutdown => "whether a message still arrives depends on when the actor is stopped",
        Class::Overflow => "whether a message fits in the mailbox depends on who runs first",
        Class::Order => "the result depends on which of two unordered messages comes first",
        Class::Timing => "only a sleep keeps two things in order",
        Class::Failure => "the program fails in every order that was tried",
    };
}

/// Lines of `define actor NAME` that use the field.
fn places(source: &str, actor: &str, field: &str) -> Vec<Place> {
    let mut out = Vec::new();
    let mut inside = false;
    for (at, line) in source.lines().enumerate() {
        let words: Vec<&str> = line
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
            .collect();
        if let Some(name) = words
            .iter()
            .position(|word| *word == "actor")
            .filter(|_| words.first() == Some(&"define"))
        {
            inside = words.get(name + 1) == Some(&actor);
        } else if line.starts_with("end") || line.starts_with('}') {
            inside = false;
        }
        if !inside {
            continue;
        }
        let mut rest = line;
        let mut found: Option<bool> = None;
        while let Some(dot) = rest.find(&format!(".{field}")) {
            // `mail.value` is the message, not a field called value.
            let message = rest[..dot].ends_with("mail");
            rest = &rest[dot + field.len() + 1..];
            if message {
                continue;
            }
            if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let after = rest.trim_start();
            let writes = [
                "+=", "-=", "*=", "/=", "<-", ".set(", ".add(", ".push(", ".pop(",
            ];
            let assigns = (after.starts_with('=') && !after.starts_with("=="))
                || writes.iter().any(|op| after.starts_with(op));
            found = Some(found.unwrap_or(false) || assigns);
        }
        if let Some(write) = found {
            out.push(Place {
                line: at + 1,
                write,
                text: line.trim().to_owned(),
            });
        }
    }
    return out;
}

fn who(trace: &Trace, frame: i64) -> String {
    let Some(info) = trace.frames.get(&frame) else {
        return if frame == MAIN {
            "main".into()
        } else {
            format!("task {frame}")
        };
    };
    let name = trace.type_name(info.actor);
    return match info.role {
        Role::Start => format!("{name} (start)"),
        Role::TearDown => format!("{name} (tear_down)"),
        Role::Receive => {
            let sender = trace
                .turns
                .iter()
                .flat_map(|turn| &turn.events)
                .find_map(|event| match event {
                    Event::Send {
                        frame, actor, seq, ..
                    } if (*actor, *seq) == (info.actor, info.seq) => Some(*frame),
                    _ => None,
                });
            let from = match sender.map(|frame| (frame, trace.actor_of(frame))) {
                Some((_, Some(actor))) => format!("{} {actor}", trace.type_name(actor)),
                Some((frame, None)) => who(trace, frame),
                None => "outside".into(),
            };
            format!("{name}, message {} from {from}", info.seq + 1)
        }
    };
}

/// `counts[0], counts[4-9], length of counts`, or just `counts`.
fn elements(field: &Field, ranges: impl Iterator<Item = (i64, i64)>) -> String {
    let name = &field.name;
    let mut all: Vec<(i64, i64)> = ranges.collect();
    all.sort_unstable();
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    for (first, last) in all {
        match ranges.last_mut() {
            Some(before) if before.0 >= 0 && first <= before.1 + 1 => before.1 = before.1.max(last),
            _ => ranges.push((first, last)),
        }
    }
    // The numbers of other containers are not those of their source.
    if ranges.len() > 4 || !field.ty.starts_with('[') {
        return name.clone();
    }
    let one = |(first, last): &(i64, i64)| match first {
        -1 => format!("length of {name}"),
        _ if first == last => format!("{name}[{first}]"),
        _ => format!("{name}[{first}-{last}]"),
    };
    return ranges.iter().map(one).collect::<Vec<_>>().join(", ");
}

pub fn steps_of(trace: &Trace) -> Vec<String> {
    return steps(trace, "", Class::Order);
}

/// The turns that involve the actor type, in the order they ran.
fn steps(trace: &Trace, actor: &str, class: Class) -> Vec<String> {
    const MOST: usize = 14;
    let everyone = actor.is_empty()
        || class == Class::Deadlock
        || class == Class::Failure
        || actor.contains(' ');
    let mut out = Vec::new();
    for turn in &trace.turns {
        if turn.lane == TIME {
            if !out.is_empty() && out.last().is_some_and(|last| last != "time passes") {
                out.push("time passes".to_owned());
            }
            continue;
        }
        let mut lines: Vec<(i64, Vec<String>)> = Vec::new();
        // An array is told by its elements where the runtime names them.
        let named = |frame: i64, of: usize| {
            turn.events.iter().any(|event| matches!(event, Event::Elements { frame: at, field, .. } if (*at, *field) == (frame, of)))
        };
        for (at, event) in turn.events.iter().enumerate() {
            let Some(frame) = event.frame() else { continue };
            let about = |other: i64| trace.type_name(other) == actor;
            let own = trace.actor_of(frame).is_some_and(about);
            let name = |field: usize| {
                trace
                    .actor_of(frame)
                    .and_then(|actor| trace.field(actor, field))
            };
            let value = |field: usize, value: i64| match name(field) {
                Some(field) if !field.ty.contains("Ref<") => {
                    format!("{} = {}", field.name, show(&field.ty, value))
                }
                Some(field) => field.name.clone(),
                None => "state".into(),
            };
            let start = trace
                .frames
                .get(&frame)
                .is_some_and(|info| info.role == Role::Start);
            let text = match *event {
                Event::Read {
                    field, value: read, ..
                } if own || everyone => format!("reads {}", value(field, read)),
                Event::Write { field, .. } if named(frame, field) => continue,
                Event::Elements { field, access, .. } if own || everyone => {
                    let same = |other: &&Event| {
                        matches!(other, Event::Elements { frame: by, field: of, access: how, .. }
                        if (*by, *of) == (frame, field) && (*how == Access::Read) == (access == Access::Read))
                    };
                    if start || turn.events[..at].iter().any(|other| same(&other)) {
                        continue;
                    }
                    let what = name(field).map_or("state".into(), |field| {
                        elements(
                            field,
                            turn.events
                                .iter()
                                .filter(same)
                                .filter_map(|event| match event {
                                    Event::Elements { first, last, .. } => Some((*first, *last)),
                                    _ => None,
                                }),
                        )
                    });
                    format!(
                        "{} {what}",
                        if access == Access::Read {
                            "reads"
                        } else {
                            "writes"
                        }
                    )
                }
                Event::Write {
                    field, value: new, ..
                } if (own || everyone) && !start => format!("writes {}", value(field, new)),
                Event::Wait { kind: 21, .. } if own || everyone => "waits for a sleep".into(),
                Event::Wait {
                    kind: 7, object, ..
                } if everyone => format!("reads channel {object}"),
                Event::Wait {
                    kind: 8, object, ..
                } if everyone => format!("writes channel {object}"),
                Event::Wait { kind: 2, .. } | Event::Wait { kind: 21, .. } => continue,
                Event::Wait { .. } if own => "waits".into(),
                Event::Send { actor, code: 0, .. } if about(actor) => {
                    format!("sends to {}", trace.type_name(actor))
                }
                Event::Send { actor, .. } if about(actor) => {
                    format!("sends to {}, which is refused", trace.type_name(actor))
                }
                Event::Stop { actor, .. } if about(actor) => {
                    format!("stops {}", trace.type_name(actor))
                }
                Event::End { cut: true, .. } => "is cut short".into(),
                Event::End { ok: false, .. } => "fails".into(),
                _ => continue,
            };
            match lines.last_mut() {
                Some((last, parts)) if *last == frame => {
                    if parts.last() != Some(&text) {
                        parts.push(text);
                    }
                }
                _ => lines.push((frame, vec![text])),
            }
        }
        out.extend(
            lines
                .into_iter()
                .map(|(frame, parts)| format!("{}: {}", who(trace, frame), parts.join(", "))),
        );
    }
    while out.last().is_some_and(|last| last == "time passes") {
        out.pop();
    }
    if out.len() > MOST {
        let more = out.len() - MOST;
        out.drain(..more);
        out.insert(0, format!("({more} earlier steps)"));
    }
    return out;
}

pub fn text(file: &str, explained: &Explained, replay: &str) -> String {
    let finding = &explained.finding;
    let mut out = String::new();
    let subject = match finding.key.class {
        _ if finding.key.subject.is_empty() => String::new(),
        Class::Deadlock | Class::Failure => format!(" ({})", finding.key.subject),
        _ => format!(" on {}", finding.key.subject),
    };
    let label = if explained.allowed { "allowed" } else { "RACE" };
    let label = if finding.key.class == Class::Failure {
        "FAIL"
    } else {
        label
    };
    let _ = writeln!(
        out,
        "{label} {}{subject}: {}",
        finding.key.class.name(),
        what(explained)
    );
    for place in &explained.places {
        let _ = writeln!(
            out,
            "    {file}:{}: {} {}",
            place.line,
            if place.write { "write" } else { "read " },
            place.text
        );
    }
    if !explained.steps.is_empty() {
        let _ = writeln!(out, "  How it happens:");
        for (at, step) in explained.steps.iter().enumerate() {
            let _ = writeln!(out, "    {}. {step}", at + 1);
        }
    }
    if let Some((_, other)) = &finding.contrast {
        let _ = writeln!(out, "  Result: {}", finding.outcome.unlike(other));
        let _ = writeln!(
            out,
            "  In another order: {}",
            other.unlike(&finding.outcome)
        );
    } else if finding.outcome.failed() {
        let _ = writeln!(
            out,
            "  Result: {}",
            finding.outcome.unlike(&super::run::Outcome {
                exit: "0".into(),
                ..Default::default()
            })
        );
    }
    if !explained.input.stdin.is_empty() {
        let _ = writeln!(
            out,
            "  Input: {:?}",
            String::from_utf8_lossy(&explained.input.stdin)
        );
    }
    let _ = writeln!(out, "  Replay: {replay}");
    if !explained.replayed {
        let _ = writeln!(
            out,
            "  This schedule did not repeat exactly, so treat the finding with care."
        );
    }
    return out;
}

pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    return out;
}

fn list(items: impl Iterator<Item = String>) -> String {
    return format!("[{}]", items.collect::<Vec<_>>().join(","));
}

pub fn finding_json(explained: &Explained) -> String {
    let finding = &explained.finding;
    let (actor, field) = split(&finding.key.subject);
    let known = |name: Option<&str>| {
        name.filter(|name| !name.is_empty() && !name.contains(' '))
            .map_or("null".into(), quote)
    };
    let (other, result) = match &finding.contrast {
        Some((plan, other)) => (
            format!(
                "{{\"schedule\":{},\"result\":{}}}",
                quote(&plan.to_string()),
                quote(&other.unlike(&finding.outcome))
            ),
            finding.outcome.unlike(other),
        ),
        None => ("null".into(), finding.outcome.unlike(&Default::default())),
    };
    return format!(
        "{{\"class\":{},\"subject\":{},\"actor\":{},\"field\":{},\"message\":{},\"schedule\":{},\"arguments\":{},\"stdin\":{},\
         \"result\":{},\"failed\":{},\"other\":{other},\"replayed\":{},\"allowed\":{},\"steps\":{},\"places\":{}}}",
        quote(finding.key.class.name()),
        quote(&finding.key.subject),
        known(Some(actor)),
        known(field),
        quote(what(explained)),
        quote(&finding.plan.to_string()),
        list(explained.input.args.iter().map(|arg| quote(arg))),
        quote(&String::from_utf8_lossy(&explained.input.stdin)),
        quote(&result),
        finding.outcome.failed(),
        explained.replayed,
        explained.allowed,
        list(explained.steps.iter().map(|step| quote(step))),
        list(explained.places.iter().map(|place| format!(
            "{{\"line\":{},\"access\":\"{}\"}}",
            place.line,
            if place.write { "write" } else { "read" }
        ))),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_lines_of_a_field_in_one_actor() {
        let source = "define actor A as\n  let int x = 0;\n  a(|s| -> s.x);\n  s.x = s.xy;\n  if s.x == 1 do\nend\ndefine actor B as\n  s.x = 1;\nend\n";
        let found: Vec<(usize, bool)> = places(source, "A", "x")
            .iter()
            .map(|place| (place.line, place.write))
            .collect();
        assert_eq!(found, [(3, false), (4, true), (5, false)]);
    }

    #[test]
    fn json_text_is_escaped() {
        assert_eq!(quote("a\"b\\\n\u{1}"), "\"a\\\"b\\\\\\n\\u0001\"");
    }
}
