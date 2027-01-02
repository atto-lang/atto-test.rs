//! `atto test --race FILE.atto` and `atto test --fuzz FILE.atto`: compiled
//! programs, run in chosen orders and with chosen input.

mod cover;
mod explore;
mod fuzz;
mod order;
mod pattern;
mod report;
mod run;
mod server;
#[cfg(test)]
mod tests;
mod toolchain;
mod trace;

use explore::{Exploration, Limits};
use report::Explained;
use run::{Input, Plan, Program};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;
use toolchain::{Toolchain, Wanted};

#[derive(Debug)]
struct Options {
    root: PathBuf,
    files: Vec<PathBuf>,
    wanted: Wanted,
    schedule: Option<Plan>,
    limits: Limits,
    timeout: Duration,
    turns: u64,
    input: Input,
    stdin: Option<PathBuf>,
    report: Option<PathBuf>,
    printed: Option<PathBuf>,
    index: bool,
    json: bool,
    allow: Vec<String>,
    race: bool,
    fuzz: bool,
    cases: usize,
    corpus: Option<PathBuf>,
}

fn is_source(arg: &OsString) -> bool {
    let path = Path::new(arg);
    return path
        .extension()
        .is_some_and(|ext| ext == "atto" || ext == "ores");
}

/// Whether these arguments name programs to run under control. The older
/// forms of `--race` and `--fuzz` take no source files.
pub fn wanted(args: &[OsString]) -> bool {
    let own: Vec<&OsString> = args.iter().take_while(|arg| *arg != "--").collect();
    return own.iter().any(|arg| *arg == "--race" || *arg == "--fuzz")
        && own.iter().enumerate().any(|(at, arg)| {
            let value = at > 0
                && own[at - 1]
                    .to_str()
                    .is_some_and(|before| before.starts_with("--") && !SWITCHES.contains(&before));
            is_source(arg) && !value
        });
}

const SWITCHES: [&str; 4] = ["--race", "--fuzz", "--json", "--no-index"];

fn number(name: &str, value: &str, most: u64) -> Result<u64, String> {
    return value
        .parse::<u64>()
        .ok()
        .filter(|number| (1..=most).contains(number))
        .ok_or_else(|| format!("{name} must be 1..{most}"));
}

fn parse(args: &[OsString]) -> Result<Options, String> {
    let cores = std::thread::available_parallelism().map_or(2, usize::from);
    let mut out = Options {
        root: PathBuf::from("."),
        files: Vec::new(),
        wanted: Wanted::default(),
        schedule: None,
        limits: Limits {
            schedules: 50_000,
            time: Duration::from_secs(30),
            jobs: (cores / 2).clamp(1, 8),
            seed: 1,
            any_exit: false,
        },
        timeout: Duration::from_secs(20),
        turns: 20000,
        input: Input::default(),
        stdin: None,
        report: None,
        printed: None,
        index: true,
        json: false,
        allow: Vec::new(),
        race: false,
        fuzz: false,
        cases: 1_000_000,
        corpus: None,
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut at = 0;
    while at < args.len() {
        let word = args[at].to_str().ok_or("non-UTF-8 argument")?;
        if word == "--" {
            for arg in &args[at + 1..] {
                out.input
                    .args
                    .push(arg.to_str().ok_or("non-UTF-8 argument")?.to_owned());
            }
            break;
        }
        at += 1;
        if !word.starts_with("--") {
            if !is_source(&args[at - 1]) {
                return Err(format!("{word} is not an .atto file"));
            }
            out.files.push(PathBuf::from(word));
            continue;
        }
        let (name, inline) = word
            .split_once('=')
            .map_or((word, None), |(name, value)| (name, Some(value.to_owned())));
        if !seen.insert(name.to_owned()) {
            return Err(format!("duplicate test option: {name}"));
        }
        if SWITCHES.contains(&name) && inline.is_none() {
            match name {
                "--race" => out.race = true,
                "--fuzz" => out.fuzz = true,
                "--json" => out.json = true,
                "--no-index" => out.index = false,
                _ => {}
            }
            continue;
        }
        let mut value = || -> Result<String, String> {
            if let Some(value) = &inline {
                return Ok(value.clone());
            }
            at += 1;
            return args
                .get(at - 1)
                .and_then(|arg| arg.to_str())
                .map(str::to_owned)
                .ok_or_else(|| format!("{name} needs a value"));
        };
        match name {
            "--root" => out.root = value()?.into(),
            "--compiler" => out.wanted.compiler = Some(value()?.into()),
            "--runtime" => out.wanted.runtime = Some(value()?.into()),
            "--schedule" => out.schedule = Some(Plan::parse(&value()?)?),
            "--max-schedules" => {
                out.limits.schedules = number(name, &value()?, 1_000_000)? as usize
            }
            "--budget" => out.limits.time = Duration::from_secs(number(name, &value()?, 86400)?),
            "--jobs" => out.limits.jobs = number(name, &value()?, 256)? as usize,
            "--timeout" => out.timeout = Duration::from_secs(number(name, &value()?, 600)?),
            "--turns" => out.turns = number(name, &value()?, 1_000_000)?,
            "--seed" => out.limits.seed = value()?.parse().map_err(|_| "invalid --seed")?,
            "--cases" => out.cases = number(name, &value()?, 1_000_000_000)? as usize,
            "--corpus" => out.corpus = Some(value()?.into()),
            "--stdin" => out.stdin = Some(value()?.into()),
            "--report" => out.report = Some(value()?.into()),
            "--printed" => out.printed = Some(value()?.into()),
            _ => {
                return Err(format!(
                    "unsupported option for a program under test: {name}"
                ))
            }
        }
    }
    if !out.fuzz && (seen.contains("--cases") || seen.contains("--corpus")) {
        return Err("--cases and --corpus need --fuzz".into());
    }
    if out.printed.is_some() && (out.fuzz || out.schedule.is_some() || out.files.len() != 1) {
        return Err("--printed needs --race and exactly one file".into());
    }
    if out.fuzz && (out.schedule.is_some() || out.stdin.is_some()) {
        return Err("--fuzz makes the input and the schedule itself; use --race with --stdin and --schedule".into());
    }
    return Ok(out);
}

/// Settings from the project's test manifest; arguments go first.
fn configure(options: &mut Options) -> Result<(), String> {
    let config = crate::runtime::manifest(&options.root)?;
    let table = |name: &str| config.get(name).and_then(|value| value.as_table());
    let path = |name: &str| {
        table("toolchain")
            .and_then(|table| table.get(name))
            .and_then(|value| value.as_str())
            .map(|text| options.root.join(text))
    };
    options.wanted.compiler = options.wanted.compiler.take().or_else(|| path("compiler"));
    options.wanted.runtime = options.wanted.runtime.take().or_else(|| path("runtime"));
    if let Some(list) = table("race").and_then(|table| table.get("allow")) {
        let texts = list.as_array().and_then(|list| {
            list.iter()
                .map(|one| one.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        });
        options.allow =
            texts.ok_or("[race].allow must be a list of names such as \"Account.balance\"")?;
    }
    return Ok(());
}

struct Tested {
    file: PathBuf,
    digest: String,
    result: Result<Exploration, String>,
    findings: Vec<Explained>,
    fuzzed: Option<fuzz::Fuzzed>,
    /// Files with the input of each finding that needs one.
    inputs: Vec<Option<PathBuf>>,
}

impl Tested {
    fn code(&self) -> i32 {
        if self.findings.iter().any(|one| !one.allowed) {
            return 1;
        }
        let unusable = self
            .result
            .as_ref()
            .map_or(true, |result| result.unusable > 0);
        return i32::from(unusable) * 2;
    }
}

pub fn run(args: &[OsString]) -> i32 {
    match command(args) {
        Ok(code) => return code,
        Err(error) => {
            eprintln!("atto test: {error}");
            return 2;
        }
    }
}

fn command(args: &[OsString]) -> Result<i32, String> {
    if std::env::var_os("ATTO_TEST_GUEST").is_some() {
        return Err("nested `atto test` from inside a test guest refused".into());
    }
    let mut options = parse(args)?;
    configure(&mut options)?;
    if let Some(file) = &options.stdin {
        options.input.stdin =
            std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    if options.files.iter().any(|file| !file.is_file()) {
        let missing = options
            .files
            .iter()
            .find(|file| !file.is_file())
            .map(|file| file.display().to_string());
        return Err(format!("{}: no such file", missing.unwrap_or_default()));
    }
    let tools = Toolchain::find(std::mem::take(&mut options.wanted))?;
    let work = tempfile::Builder::new()
        .prefix("atto-test-")
        .tempdir()
        .map_err(|error| error.to_string())?;
    if tools.cold() {
        eprintln!("building the runtime for tests (once for each version of it)");
    }
    let mut programs = builds(&options, &tools, work.path());
    if let Some(plan) = &options.schedule {
        let program = programs
            .pop()
            .filter(|_| programs.is_empty())
            .ok_or("--schedule needs exactly one file")??;
        return replay(&options, &program, plan);
    }
    let mut tested = Vec::new();
    for (file, program) in options.files.iter().zip(programs) {
        let one = if options.fuzz {
            fuzzed(&options, file, program)?
        } else {
            race(&options, file, program)?
        };
        if let (Some(file), Ok(result)) = (&options.printed, &one.result) {
            std::fs::write(file, printed(result))
                .map_err(|error| format!("{}: {error}", file.display()))?;
        }
        if !options.json {
            print!("{}", summary(&options, &tools, &one));
        }
        tested.push(one);
    }
    let mode = match (options.fuzz, options.race) {
        (true, true) => "fuzz-race",
        (true, false) => "fuzz",
        _ => "race",
    };
    let json = document(mode, &options, &tools, &tested);
    if options.json {
        println!("{json}");
    }
    save(&options, &json)?;
    let code = tested.iter().map(Tested::code).fold(0, |all, one| {
        if all == 1 || one == 1 {
            1
        } else {
            all.max(one)
        }
    });
    return Ok(code);
}

fn builds(options: &Options, tools: &Toolchain, work: &Path) -> Vec<Result<Program, String>> {
    let build = |at: usize| -> Result<Program, String> {
        let dir = work.join(at.to_string());
        let binary = tools.build(&options.files[at], &dir, options.fuzz, options.race)?;
        let program = Program {
            binary,
            work: dir,
            input: options.input.clone(),
            timeout: options.timeout,
            turns: options.turns,
            coverage: options.fuzz,
            idle: Default::default(),
        };
        // The first start can be slow, so it is made here, beside the others.
        program.run(&Plan::default())?;
        return Ok(program);
    };
    // The first one also builds the runtime that the others then share.
    let all: Vec<usize> = (0..options.files.len()).collect();
    let mut out: Vec<_> = all.iter().take(1).map(|at| build(*at)).collect();
    out.extend(explore::parallel(
        options.limits.jobs.min(4),
        all.get(1..).unwrap_or(&[]),
        |at| build(*at),
    ));
    return out;
}

fn race(
    options: &Options,
    file: &Path,
    program: Result<Program, String>,
) -> Result<Tested, String> {
    let bytes = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let source = String::from_utf8_lossy(&bytes).into_owned();
    let mut findings = Vec::new();
    let result = program.and_then(|program| {
        let mut result = explore::explore(&program, options.limits)?;
        let found = std::mem::take(&mut result.findings);
        findings = explore::parallel(options.limits.jobs, &found, |one| {
            report::explain(
                &program,
                &source,
                &program.input,
                one.clone(),
                &options.allow,
            )
        });
        return Ok(result);
    });
    let inputs = findings.iter().map(|_| options.stdin.clone()).collect();
    return Ok(Tested {
        file: file.to_owned(),
        digest: toolchain::digest(&bytes),
        result,
        findings,
        fuzzed: None,
        inputs,
    });
}

fn read_all(dir: &Path) -> Vec<Vec<u8>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    files.sort();
    return files
        .iter()
        .take(1024)
        .filter_map(|file| std::fs::read(file).ok())
        .filter(|data| data.len() <= 4096)
        .collect();
}

/// Leaves out lines of the input while the same race is still found.
fn shorter(
    program: &Program,
    finding: explore::Finding,
    input: &Input,
    limits: Limits,
) -> Result<(explore::Finding, Input), String> {
    let limits = Limits {
        schedules: 200,
        time: Duration::from_secs(2),
        ..limits
    };
    let started = std::time::Instant::now();
    let mut best = (finding, input.clone());
    let mut size = best.1.stdin.split_inclusive(|byte| *byte == b'\n').count();
    while size > 0 && started.elapsed() < Duration::from_secs(10) {
        let lines: Vec<&[u8]> = best
            .1
            .stdin
            .split_inclusive(|byte| *byte == b'\n')
            .collect();
        let mut found = None;
        for at in (0..lines.len()).step_by(size) {
            let stdin = [&lines[..at], &lines[(at + size).min(lines.len())..]]
                .concat()
                .concat();
            let input = Input {
                args: input.args.clone(),
                stdin,
            };
            let explored = explore::explore_with(program, &input, limits)?;
            found = explored
                .findings
                .into_iter()
                .find(|one| one.key == best.0.key)
                .map(|one| (one, input));
            if found.is_some() {
                break;
            }
        }
        match found {
            Some(found) => best = found,
            None => size /= 2,
        }
        size = size.min(best.1.stdin.split_inclusive(|byte| *byte == b'\n').count());
    }
    return Ok(best);
}

/// Looks for a failing input. With --race it then explores the orders of the
/// most different inputs, half of the budget each.
fn fuzzed(
    options: &Options,
    file: &Path,
    program: Result<Program, String>,
) -> Result<Tested, String> {
    let bytes = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let source = String::from_utf8_lossy(&bytes).into_owned();
    let stem = file
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let kept = options.root.join(".atto/test/corpus").join(&stem);
    let mut fuzzed = None;
    let mut findings = Vec::new();
    let result = program.and_then(|program| {
        let share = if options.race {
            options.limits.time / 2
        } else {
            options.limits.time
        };
        let mut seeds = options.corpus.as_deref().map(read_all).unwrap_or_default();
        seeds.extend(read_all(&kept));
        let limits = fuzz::Limits {
            cases: options.cases,
            time: share,
            jobs: options.limits.jobs,
            seed: options.limits.seed,
            orders: options.race,
        };
        let found = fuzz::fuzz(&program, &source, seeds, limits)?;
        let mut all = Exploration {
            exhaustive: false,
            runs: found.cases,
            ..Exploration::default()
        };
        let mut inputs: Vec<Vec<u8>> = found
            .failure
            .iter()
            .map(|failure| failure.input.clone())
            .collect();
        if options.race && inputs.is_empty() {
            inputs = found.corpus.iter().take(16).cloned().collect();
        }
        let started = std::time::Instant::now();
        let total = inputs.len() as u32;
        for (at, stdin) in inputs.into_iter().enumerate() {
            let left = share.saturating_sub(started.elapsed()) / (total - at as u32);
            let input = Input {
                args: options.input.args.clone(),
                stdin,
            };
            let one = Program {
                binary: program.binary.clone(),
                work: program.work.join(format!("input-{at}")),
                input: input.clone(),
                timeout: program.timeout,
                turns: program.turns,
                coverage: false,
                idle: Default::default(),
            };
            // Without --race the default order is enough to show the failure.
            let schedules = if options.race {
                options.limits.schedules
            } else {
                1
            };
            let limits = Limits {
                schedules,
                time: left.max(Duration::from_secs(1)),
                any_exit: true,
                ..options.limits
            };
            let explored = explore::explore(&one, limits)?;
            all.runs += explored.runs;
            all.unusable += explored.unusable;
            all.orders += explored.orders;
            all.seen.extend(explored.seen);
            all.limits.extend(explored.limits);
            for finding in explored.findings {
                if findings
                    .iter()
                    .all(|old: &Explained| old.finding.key != finding.key)
                {
                    let (finding, input) = shorter(&one, finding, &input, limits)?;
                    findings.push(report::explain(
                        &one,
                        &source,
                        &input,
                        finding,
                        &options.allow,
                    ));
                }
            }
        }
        all.elapsed = found.elapsed + started.elapsed();
        fuzzed = Some(found);
        return Ok(all);
    });
    let mut inputs = Vec::new();
    for finding in &findings {
        let dir = options.root.join(".atto/test/failures");
        let name = dir.join(format!(
            "{stem}-{}.input",
            &toolchain::digest(&finding.input.stdin)[..12]
        ));
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&name, &finding.input.stdin))
            .map_err(|error| format!("{}: {error}", name.display()))?;
        inputs.push(Some(name));
    }
    for input in fuzzed
        .iter()
        .flat_map(|found| found.corpus.iter().take(256))
    {
        let name = kept.join(&toolchain::digest(input)[..16]);
        std::fs::create_dir_all(&kept)
            .and_then(|()| std::fs::write(&name, input))
            .map_err(|error| format!("{}: {error}", name.display()))?;
    }
    return Ok(Tested {
        file: file.to_owned(),
        digest: toolchain::digest(&bytes),
        result,
        findings,
        fuzzed,
        inputs,
    });
}

fn replay_command(
    options: &Options,
    tools: &Toolchain,
    file: &Path,
    plan: &Plan,
    stdin: Option<&PathBuf>,
) -> String {
    let mut out = format!(
        "atto test --race {} --compiler {} --schedule {plan}",
        file.display(),
        tools.compiler.display()
    );
    if let Some(stdin) = stdin {
        out += &format!(" --stdin {}", stdin.display());
    }
    if !options.input.args.is_empty() {
        out += &format!(" -- {}", options.input.args.join(" "));
    }
    return out;
}

fn summary(options: &Options, tools: &Toolchain, one: &Tested) -> String {
    let file = one.file.display().to_string();
    let mut out = String::new();
    for (finding, input) in one.findings.iter().zip(&one.inputs) {
        out += &report::text(
            &file,
            finding,
            &replay_command(
                options,
                tools,
                &one.file,
                &finding.finding.plan,
                input.as_ref(),
            ),
        );
    }
    match &one.result {
        Err(error) => out += &format!("INCONCLUSIVE {file}: {error}\n"),
        Ok(result) if one.fuzzed.is_some() => {
            let word = ["ok  ", "FAIL", "INCONCLUSIVE"][one.code() as usize];
            let found = one.fuzzed.as_ref().expect("checked");
            let edges = found
                .edges
                .map_or("no coverage".into(), |edges| format!("{edges} branches"));
            out += &format!(
                "{word} {file}: {} inputs, {} kept, {edges}, {:.1}s",
                found.cases,
                found.corpus.len(),
                result.elapsed.as_secs_f64()
            );
            if options.race {
                out += &format!(
                    ", {} orders of the {} richest",
                    result.orders,
                    found.corpus.len().min(16)
                );
            }
            out += "\n";
        }
        Ok(result) => {
            let word = ["ok  ", "FAIL", "INCONCLUSIVE"][one.code() as usize];
            let scope = if result.exhaustive {
                "every order that can matter".to_owned()
            } else {
                format!("{} different orders", result.orders)
            };
            let count = one
                .findings
                .iter()
                .filter(|finding| !finding.allowed)
                .count();
            out += &format!(
                "{word} {file}: {count} race{}, {scope}, {} runs, {} different result{}, {:.1}s\n",
                if count == 1 { "" } else { "s" },
                result.runs,
                result.seen.len(),
                if result.seen.len() == 1 { "" } else { "s" },
                result.elapsed.as_secs_f64()
            );
            for limit in &result.limits {
                out += &format!("     not everything was tried: {limit}\n");
            }
        }
    }
    return out;
}

fn replay(options: &Options, program: &Program, plan: &Plan) -> Result<i32, String> {
    let run = program.run(plan)?;
    if options.json {
        println!(
            "{{\"schema\":\"atto-race-replay/1\",\"schedule\":{},\"exit\":{},\"failed\":{}}}",
            report::quote(&plan.to_string()),
            report::quote(&run.outcome.exit),
            run.outcome.failed()
        );
    } else {
        for step in report::steps_of(&run.trace) {
            println!("{step}");
        }
        for line in run
            .outcome
            .failures
            .iter()
            .chain(&run.outcome.state)
            .chain(&run.outcome.output)
        {
            println!("  {line}");
        }
        eprint!("{}", run.stderr);
        println!("exit {}", run.outcome.exit);
    }
    if !run.trace.missed.is_empty() {
        return Err("this schedule does not fit the program; was the source changed?".into());
    }
    return Ok(i32::from(run.outcome.failed()));
}

/// What every run printed, for a tool that knows what the program may print.
fn printed(result: &Exploration) -> String {
    let scope = if result.exhaustive { "every" } else { "some" };
    let mut out = format!("atto-printed/1 {scope}\n");
    for (exit, text) in &result.printed {
        out += &format!("{} {exit}\n", report::quote(text));
    }
    return out;
}

/// Relative to the root when the file is inside it, as atto-index names files.
fn named(root: &Path, file: &Path) -> String {
    let inside = match (root.canonicalize(), file.canonicalize()) {
        (Ok(root), Ok(file)) => file.strip_prefix(&root).ok().map(Path::to_path_buf),
        _ => None,
    };
    return inside.as_deref().unwrap_or(file).display().to_string();
}

fn document(mode: &str, options: &Options, tools: &Toolchain, tested: &[Tested]) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let args: Vec<String> = options
        .input
        .args
        .iter()
        .map(|arg| report::quote(arg))
        .collect();
    let input = format!(
        "\"arguments\":[{}],\"stdin\":{}",
        args.join(","),
        report::quote(&String::from_utf8_lossy(&options.input.stdin))
    );
    let programs: Vec<String> = tested
        .iter()
        .map(|one| {
            let status = ["pass", "race", "inconclusive"][one.code() as usize];
            let (runs, orders, outcomes, exhaustive, elapsed) = one.result.as_ref().map_or((0, 0, 0, false, 0), |result| {
                (result.runs, result.orders, result.seen.len(), result.exhaustive, result.elapsed.as_millis())
            });
            let limits: Vec<String> = match &one.result {
                Ok(result) => result.limits.iter().map(|limit| report::quote(limit)).collect(),
                Err(error) => vec![report::quote(error)],
            };
            let findings: Vec<String> = one.findings.iter().map(report::finding_json).collect();
            format!(
                "{{\"path\":{},\"sha256\":\"{}\",{input},\"status\":\"{status}\",\"runs\":{runs},\"orders\":{orders},\"outcomes\":{outcomes},\
                 \"exhaustive\":{exhaustive},\"elapsed_ms\":{elapsed},\"limits\":[{}],\"findings\":[{}]}}",
                report::quote(&named(&options.root, &one.file)),
                one.digest,
                limits.join(","),
                findings.join(",")
            )
        })
        .collect();
    return format!(
        "{{\"schema\":\"atto-race-report/1\",\"mode\":\"{mode}\",\"unix_ms\":{now},\"compiler\":{},\"programs\":[{}]}}",
        report::quote(&tools.name()),
        programs.join(",")
    );
}

/// Writes the report and hands it to atto-index when the project has an index.
fn save(options: &Options, json: &str) -> Result<(), String> {
    let file = options
        .report
        .clone()
        .unwrap_or_else(|| options.root.join(".atto/test/race-report.json"));
    let fail = |error: std::io::Error| format!("{}: {error}", file.display());
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    std::fs::write(&file, format!("{json}\n")).map_err(fail)?;
    if options.index && options.root.join(".atto/index").is_dir() {
        let tool = std::env::var_os("ATTO_INDEX").unwrap_or_else(|| "atto-index".into());
        let out = std::process::Command::new(tool)
            .arg("races")
            .arg("ingest")
            .arg(&file)
            .arg("--root")
            .arg(&options.root)
            .output();
        match out {
            Ok(out) if out.status.success() => eprint!("{}", String::from_utf8_lossy(&out.stdout)),
            Ok(out) => eprintln!("atto test: atto-index did not take the report: {}", String::from_utf8_lossy(&out.stderr).trim()),
            Err(error) => eprintln!("atto test: this project has an index, but atto-index could not be started: {error}"),
        }
    }
    return Ok(());
}
