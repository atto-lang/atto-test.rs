//! Looks for input that makes a program fail. What a run reaches decides which
//! inputs are kept, and the values it compares decide what to try next.

use super::explore::parallel;
use super::order::hash;
use super::run::{Input, Plan, Program, Run};
use super::trace::Event;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::time::{Duration, Instant};

const EDGES: usize = 1 << 16;
const COMPARES: usize = 1 << 12;
/// Edge counts, the number of comparisons, and their operands.
pub const MAP: usize = EDGES + 8 + COMPARES * 24;
const MAX_INPUT: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub cases: usize,
    pub time: Duration,
    pub jobs: usize,
    pub seed: u64,
    /// Also vary the order of each run.
    pub orders: bool,
}

#[derive(Debug, Default)]
pub struct Fuzzed {
    pub cases: usize,
    /// Inputs that reached something new, the richest first.
    pub corpus: Vec<Vec<u8>>,
    pub features: usize,
    /// Edges of the program that ran at least once; none without coverage.
    pub edges: Option<usize>,
    pub failure: Option<Failure>,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub input: Vec<u8>,
    pub plan: Plan,
    pub kind: String,
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(1);
        return hash(&[self.0]);
    }
    fn below(&mut self, end: usize) -> usize {
        return (self.next() % end.max(1) as u64) as usize;
    }
}

fn bucket(count: u64) -> u64 {
    return u64::from(64 - count.leading_zeros());
}

/// How far the operands of a comparison are apart. A check for a missing value
/// compares an address with zero, and every copy of a program has others, so
/// whatever could be an address is equally far from zero.
fn apart(a: i64, b: i64) -> u64 {
    let address = |value: i64| (1 << 32..1 << 48).contains(&value);
    if (a == 0 && address(b)) || (b == 0 && address(a)) {
        return bucket(1 << 32);
    }
    return bucket(a.abs_diff(b));
}

/// What a run did, as far as the search looks at it.
pub fn features(run: &Run) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    if let Some(map) = &run.coverage {
        out.extend(
            map[..EDGES]
                .iter()
                .enumerate()
                .filter(|(_, hits)| **hits != 0)
                .map(|(edge, hits)| hash(&[1, edge as u64, bucket((*hits).into())])),
        );
    }
    // Getting closer to an equality is progress, even on the same path.
    out.extend(
        compared(run)
            .into_iter()
            .map(|(place, a, b)| hash(&[10, place as u64, apart(a, b)])),
    );
    let mut counts: BTreeMap<u64, u64> = BTreeMap::new();
    for event in run.trace.turns.iter().flat_map(|turn| &turn.events) {
        let ty = |actor: i64| run.trace.actors.get(&actor).map_or(0, |info| info.ty + 1);
        let of = |frame: i64| run.trace.actor_of(frame).map_or(0, ty);
        let key = match *event {
            Event::Spawn { actor, .. } => hash(&[2, ty(actor)]),
            Event::Send {
                frame, actor, code, ..
            } => hash(&[3, of(frame), ty(actor), code.into()]),
            Event::Read { frame, field, .. } => hash(&[4, of(frame), field as u64]),
            Event::Write {
                frame,
                field,
                value,
            } => hash(&[
                5,
                of(frame),
                field as u64,
                bucket(value.unsigned_abs()),
                (value < 0).into(),
            ]),
            Event::Wait { frame, kind, .. } => hash(&[6, of(frame), kind.into()]),
            Event::End { frame, ok, cut } => {
                hash(&[7, of(frame), u64::from(ok) + 2 * u64::from(cut)])
            }
            Event::Stop { actor, .. } => hash(&[8, ty(actor)]),
            _ => continue,
        };
        *counts.entry(key).or_default() += 1;
    }
    out.extend(
        counts
            .into_iter()
            .map(|(key, count)| hash(&[key, bucket(count)])),
    );
    out.push(hash(&[9, text(&run.outcome.exit)]));
    return out;
}

fn text(value: &str) -> u64 {
    return value.bytes().fold(3, |sum, byte| hash(&[sum, byte.into()]));
}

/// The place of each comparison that did not hold, and both sides.
fn compared(run: &Run) -> Vec<(i64, i64, i64)> {
    let Some(map) = &run.coverage else {
        return Vec::new();
    };
    let word = |at: usize| i64::from_ne_bytes(map[at..at + 8].try_into().expect("eight bytes"));
    let count = usize::try_from(word(EDGES)).unwrap_or(0).min(COMPARES);
    let mut seen = BTreeSet::new();
    return (0..count)
        .map(|at| EDGES + 8 + at * 24)
        .map(|at| (word(at), word(at + 8), word(at + 16)))
        .filter(|one| seen.insert(*one))
        .collect();
}

/// Literals of the source: what a program checks its input against.
pub fn dictionary(source: &str) -> Vec<Vec<u8>> {
    let mut out: BTreeSet<Vec<u8>> = BTreeSet::new();
    for line in source.lines() {
        let line = line.split("//").next().unwrap_or("");
        out.extend(
            line.split('"')
                .skip(1)
                .step_by(2)
                .filter(|text| !text.is_empty() && text.len() <= 64)
                .map(|text| text.as_bytes().to_vec()),
        );
        out.extend(
            line.split(|c: char| !c.is_ascii_digit())
                .filter(|text| !text.is_empty() && text.len() < 20)
                .map(|text| text.as_bytes().to_vec()),
        );
    }
    return out.into_iter().collect();
}

fn find(data: &[u8], needle: &[u8]) -> Option<usize> {
    return data
        .windows(needle.len().max(1))
        .position(|window| window == needle);
}

fn splice(data: &[u8], at: usize, remove: usize, put: &[u8]) -> Vec<u8> {
    let at = at.min(data.len());
    let end = (at + remove).min(data.len());
    let mut out = [&data[..at], put, &data[end..]].concat();
    out.truncate(MAX_INPUT);
    return out;
}

/// Puts the other side of a comparison where this side came from.
fn guided(data: &[u8], pairs: &[(i64, i64, i64)]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (a, b) in pairs
        .iter()
        .take(256)
        .flat_map(|(_, a, b)| [(*a, *b), (*b, *a)])
    {
        let digits = a.to_string();
        if let Some(at) = find(data, digits.as_bytes()) {
            for value in [b, b.wrapping_add(1), b.wrapping_sub(1)] {
                out.push(splice(data, at, digits.len(), value.to_string().as_bytes()));
            }
        }
        if let (Ok(from), Ok(to)) = (u8::try_from(a), u8::try_from(b)) {
            for (at, _) in data
                .iter()
                .enumerate()
                .filter(|(_, byte)| **byte == from)
                .take(4)
            {
                out.push(splice(data, at, 1, &[to]));
            }
        }
    }
    return out;
}

fn mutate(data: &[u8], other: &[u8], words: &[Vec<u8>], random: &mut Random) -> Vec<u8> {
    let mut out = data.to_vec();
    for _ in 0..=random.below(4) {
        let at = random.below(out.len() + 1);
        let word = if words.is_empty() {
            &b"0"[..]
        } else {
            &words[random.below(words.len())]
        };
        out = match random.below(12) {
            0 | 1 => splice(&out, at, 0, word),
            2 => splice(&out, at, word.len(), word),
            3 => [&out[..], b"\n", word].concat(),
            4 => splice(&out, at, 1 + random.below(8), b""),
            5 => {
                let line: Vec<u8> = out
                    .split_inclusive(|byte| *byte == b'\n')
                    .nth(random.below(4))
                    .unwrap_or(b"\n")
                    .to_vec();
                splice(&out, out.len(), 0, &line)
            }
            6 => {
                let values = [
                    0i64,
                    1,
                    -1,
                    7,
                    64,
                    255,
                    256,
                    1000,
                    4096,
                    65535,
                    i64::from(i32::MAX),
                    i64::MAX,
                    i64::MIN,
                ];
                let value = if random.below(2) == 0 {
                    values[random.below(values.len())]
                } else {
                    (random.next() % 100_000) as i64
                };
                let start = out.iter().position(u8::is_ascii_digit).unwrap_or(at);
                let length = out[start.min(out.len())..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
                splice(&out, start, length, value.to_string().as_bytes())
            }
            7 => splice(&out, at, 1, &[random.next() as u8]),
            8 | 9 => {
                let lines: Vec<&[u8]> = (0..=random.below(3))
                    .filter(|_| !words.is_empty())
                    .map(|_| &words[random.below(words.len())][..])
                    .collect();
                [&out[..], &lines.join(&b"\n"[..]), b"\n"].concat()
            }
            10 => splice(&out, at, 0, &[b' ' + (random.next() % 95) as u8]),
            _ => {
                let from = random.below(other.len() + 1);
                splice(&out, at, usize::MAX / 2, &other[from..])
            }
        };
    }
    out.truncate(MAX_INPUT);
    return out;
}

pub fn fuzz(
    program: &Program,
    source: &str,
    seeds: Vec<Vec<u8>>,
    limits: Limits,
) -> Result<Fuzzed, String> {
    let started = Instant::now();
    let words = dictionary(source);
    let mut random = Random(hash(&[limits.seed, 17]));
    let mut tried: HashSet<Vec<u8>> = HashSet::new();
    let mut known: HashSet<u64> = HashSet::new();
    let mut edges: HashSet<usize> = HashSet::new();
    let mut corpus: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut next: VecDeque<Vec<u8>> = [Vec::new(), b"\n".to_vec()]
        .into_iter()
        .chain(seeds)
        .collect();
    next.extend(words.iter().take(256).cloned());
    let mut out = Fuzzed::default();
    let with = |stdin: Vec<u8>| Input {
        args: program.input.args.clone(),
        stdin,
    };
    while out.failure.is_none() && out.cases < limits.cases && started.elapsed() < limits.time {
        // The same for any number of jobs, so that a seed means one search.
        let size = 64.min(limits.cases - out.cases);
        let mut wave: Vec<(Vec<u8>, Plan)> = Vec::new();
        let mut attempts = 0;
        while wave.len() < size && attempts < size * 20 {
            attempts += 1;
            let input = match next.pop_front() {
                // Guided inputs share the wave with random ones, so that a
                // long queue of them cannot hold up the rest.
                Some(input) if corpus.is_empty() || attempts % 4 != 0 => input,
                other => {
                    next.extend(other);
                    if corpus.is_empty() {
                        break;
                    }
                    // Later inputs are deeper, so they are taken more often.
                    let pick = |random: &mut Random| {
                        corpus.len()
                            - 1
                            - random.below(corpus.len()).min(random.below(corpus.len()))
                    };
                    let (one, two) = (pick(&mut random), pick(&mut random));
                    mutate(&corpus[one].1, &corpus[two].1, &words, &mut random)
                }
            };
            let order = limits.orders && random.below(2) == 1;
            if order || tried.insert(input.clone()) {
                let seed = order.then(|| random.next() >> 1);
                wave.push((
                    input,
                    Plan {
                        picks: Vec::new(),
                        seed,
                    },
                ));
            }
        }
        if wave.is_empty() {
            break;
        }
        // Runs can take seconds, so the time can end in the middle of these.
        let first = out.cases == 0;
        let results = parallel(limits.jobs, &wave, |(input, plan)| {
            let run = first || started.elapsed() < limits.time;
            return run.then(|| program.run_with(plan, &with(input.clone())));
        });
        for ((input, plan), result) in wave.into_iter().zip(results) {
            let Some(result) = result else { continue };
            out.cases += 1;
            let run = result?;
            if let Some(kind) = run.outcome.crash() {
                let found = Failure { input, plan, kind };
                // The shortest one of this round, for a quick start.
                if out
                    .failure
                    .as_ref()
                    .is_none_or(|old| found.input.len() < old.input.len())
                {
                    out.failure = Some(found);
                }
                continue;
            }
            if let Some(map) = &run.coverage {
                edges.extend(
                    map[..EDGES]
                        .iter()
                        .enumerate()
                        .filter(|(_, hits)| **hits != 0)
                        .map(|(edge, _)| edge),
                );
                out.edges = Some(edges.len());
            }
            let new = features(&run)
                .into_iter()
                .filter(|feature| known.insert(*feature))
                .count();
            if new > 0 {
                next.extend(guided(&input, &compared(&run)));
                corpus.push((new, input));
            }
        }
    }
    if let Some(found) = out.failure.take() {
        let enough = started + limits.time.max(started.elapsed()) + limits.time / 2;
        out.failure = Some(shrink(program, found, limits.jobs, enough));
    }
    out.features = known.len();
    corpus.sort_by_key(|(new, input)| (std::cmp::Reverse(*new), input.len()));
    out.corpus = corpus.into_iter().map(|(_, input)| input).collect();
    out.elapsed = started.elapsed();
    return Ok(out);
}

/// Removes what the failure does not need, then makes bytes plain. It tries
/// until `enough`. The input is then longer than it could be, but still fails.
pub fn shrink(program: &Program, found: Failure, jobs: usize, enough: Instant) -> Failure {
    let plans: Vec<Plan> = [Plan::default(), found.plan.clone()]
        .into_iter()
        .chain((1..=6).map(|seed| Plan {
            picks: Vec::new(),
            seed: Some(seed),
        }))
        .collect();
    let plans = if found.plan == Plan::default() {
        &plans[..1]
    } else {
        &plans[..]
    };
    let fails = |input: &Vec<u8>| -> Option<Plan> {
        let input = Input {
            args: program.input.args.clone(),
            stdin: input.clone(),
        };
        return plans
            .iter()
            .find(|plan| {
                Instant::now() < enough
                    && program
                        .run_with(plan, &input)
                        .ok()
                        .and_then(|run| run.outcome.crash())
                        .as_ref()
                        == Some(&found.kind)
            })
            .cloned();
    };
    let mut best = found.clone();
    let improve = |best: &mut Failure, options: Vec<Vec<u8>>| {
        // In the order of the options, so the answer is the same every time.
        let results = parallel(jobs, &options, fails);
        let hit = options
            .into_iter()
            .zip(results)
            .find_map(|(input, plan)| plan.map(|plan| (input, plan)));
        return hit
            .map(|(input, plan)| {
                best.input = input;
                best.plan = plan;
            })
            .is_some();
    };
    let mut size = best.input.len();
    while size > 0 && Instant::now() < enough {
        let cuts = (0..best.input.len())
            .step_by(size)
            .map(|at| splice(&best.input, at, size, b""))
            .collect();
        if !improve(&mut best, cuts) {
            size /= 2;
        }
        size = size.min(best.input.len());
    }
    for at in 0..best.input.len().min(64) {
        let plain = if best.input[at].is_ascii_digit() {
            b'0'
        } else {
            b'a'
        };
        if !best.input[at].is_ascii_graphic() && best.input[at] != b'\n' && best.input[at] != b' ' {
            let option = splice(&best.input, at, 1, &[plain]);
            improve(&mut best, vec![option]);
        }
    }
    return best;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_just_far_from_zero() {
        assert_eq!(apart(0x1_0298_9b80, 0), apart(0, 0x7ffe_16f2_ae7c));
        assert_ne!(apart(100, 0), apart(3, 0));
        assert_ne!(apart(-100, 0), apart(-3, 0));
        assert_ne!(apart(1 << 40, 1 << 39), apart(1 << 40, (1 << 40) - 1));
    }

    #[test]
    fn literals_and_comparisons_become_input() {
        let words =
            dictionary("if text.starts_with(\"limit=\") && n > 4000 do // \"not this\" 17\n");
        assert_eq!(words, [b"4000".to_vec(), b"limit=".to_vec()]);
        let tries = guided(
            b"limit=12;x",
            &[(1, 12, 4000), (1, i64::from(b'x'), i64::from(b'y'))],
        );
        assert!(tries.contains(&b"limit=4001;x".to_vec()));
        assert!(tries.contains(&b"limit=12;y".to_vec()));
    }

    #[test]
    fn mutations_stay_in_bounds() {
        let mut random = Random(1);
        let long = vec![b'7'; MAX_INPUT];
        for _ in 0..2000 {
            assert!(mutate(&long, &long, &[b"word".to_vec()], &mut random).len() <= MAX_INPUT);
            mutate(b"", b"", &[], &mut random);
        }
    }
}
