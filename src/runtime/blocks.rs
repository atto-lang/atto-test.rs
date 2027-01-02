//! Isolated named test cases. The selected compiler owns source parsing and
//! test semantics. Discovery never runs a case. No shell or manifest argv.
use super::*;

#[derive(Default)]
struct Options {
    filter: Option<String>,
    jobs: Option<usize>,
    record: Option<String>,
    replay: Option<String>,
    list: bool,
    seed: Option<i64>,
    compiler: Option<String>,
    runtime: Option<String>,
}

fn parse_options(args: &[OsString]) -> Result<(Settings, Options), String> {
    let mut common = vec![];
    let mut options = Options::default();
    let mut seen = BTreeSet::new();
    let mut it = args.iter();
    while let Some(word) = it.next() {
        let key = word.to_str().ok_or("invalid option")?;
        if !seen.insert(key) {
            return Err(format!("duplicate option {key}"));
        }
        let mut value = || {
            it.next()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("missing value for {key}"))
        };
        match key {
            "--blocks" => {}
            "--list" => options.list = true,
            "--case" => options.filter = Some(value()?.to_owned()),
            #[cfg(unix)]
            "--compiler" => options.compiler = Some(value()?.into()),
            #[cfg(unix)]
            "--runtime" => options.runtime = Some(value()?.into()),
            "--jobs" => {
                options.jobs = Some(
                    value()?
                        .parse()
                        .ok()
                        .filter(|j| (1..=32).contains(j))
                        .ok_or("--jobs requires 1..32")?,
                )
            }
            "--seed" => options.seed = Some(value()?.parse().map_err(|_| "invalid --seed")?),
            "--record" => options.record = Some(value()?.to_owned()),
            "--replay" => options.replay = Some(value()?.to_owned()),
            "--root" | "--timeout" => {
                common.push(word.clone());
                common.push(value()?.into());
            }
            _ => return Err(format!("unexpected named test option {key}")),
        }
    }
    if options.runtime.is_some() && options.compiler.is_none() {
        return Err("--runtime requires --compiler".into());
    }
    if options.record.is_some() && options.seed.is_none()
        || options.replay.is_some() && options.seed.is_some()
        || options.list && (options.seed.is_some() || options.replay.is_some())
    {
        return Err("choose --list, --seed N [--record PATH], or --replay PATH".into());
    }
    Ok((parse(&common)?, options))
}

fn names(output: &str) -> Result<Vec<&str>, String> {
    let mut seen = BTreeSet::new();
    let mut result = vec![];
    for line in output.lines() {
        let name = line
            .strip_prefix("ATTO_TEST_CASE\t")
            .ok_or("unexpected discovery output")?;
        if name.trim().is_empty()
            || name.len() > 4096
            || name.chars().any(char::is_control)
            || !seen.insert(name)
        {
            return Err("invalid or duplicate test name".into());
        }
        result.push(name);
    }
    Ok(result)
}

fn run_driver(root: &Path, args: &[String], timeout: Duration) -> Result<ProcessResult, String> {
    let result = invoke(sanitize_command(args, root)?, timeout, None, true)?;
    if result.output_exceeded || !result.output_utf8 || result.stderr.contains(NESTED_REFUSAL) {
        return Err("invalid, truncated or recursive test driver output".into());
    }
    Ok(result)
}

pub(super) fn run(args: &[OsString]) -> Result<i32, String> {
    if std::env::var_os(GUEST_MARKER).is_some() {
        return Err(NESTED_REFUSAL.into());
    }
    let (settings, options) = parse_options(args)?;
    let root = settings.root.canonicalize().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    let native = options
        .compiler
        .as_deref()
        .map(|compiler| {
            crate::schedule::named::Native::new(
                compiler,
                options.runtime.as_deref(),
                &root,
                options.seed,
                settings.timeout,
                options.record.as_deref(),
                options.replay.as_deref(),
            )
        })
        .transpose()?;
    let (driver, list) = match options.compiler.as_ref() {
        #[cfg(unix)]
        Some(_) => (native.as_ref().unwrap().compiler.clone(), "--list-tests"),
        _ => (
            std::env::var("ATTO_TESTKIT_BIN")
                .map_err(|_| "set ATTO_TESTKIT_BIN or pass --compiler for native tests")?,
            "--list",
        ),
    };
    let files: Vec<_> = super::super::discover(&root)?
        .into_iter()
        .filter(|path| is_native_test_path(Path::new(path)))
        .collect();
    if files.is_empty() || files.len() > 512 {
        return Err("expected 1..512 test files".into());
    }
    let mut cases = vec![];
    for file in files {
        let path = super::super::source_path(&root, &file)?;
        let source = path.to_str().ok_or("invalid file name")?.to_string();
        let result = run_driver(
            &root,
            &[driver.clone(), list.into(), source.clone()],
            settings.timeout,
        )?;
        if result.code != Some(0) || result.timed_out {
            return Err(format!("discovery failed in {file}: {}", result.stderr));
        }
        for name in names(&result.output)? {
            if options
                .filter
                .as_deref()
                .is_some_and(|wanted| wanted != name)
            {
                continue;
            }
            if cases.len() >= 4096 {
                return Err("test case limit exceeded".into());
            }
            cases.push((file.clone(), source.clone(), name.to_owned()));
        }
    }
    if cases.is_empty() {
        return Err("no matching named tests".into());
    }
    cases.sort();
    if options.list {
        for (file, _, name) in cases {
            println!("{file}\t{name}");
        }
        return Ok(0);
    }
    if cases.len() != 1 && (options.record.is_some() || options.replay.is_some()) {
        return Err("trace files require exactly one selected case".into());
    }
    let mut flags = vec![driver];
    if let Some(seed) = options.seed {
        flags.extend(["--seed".into(), seed.to_string()]);
    }
    for (key, value) in [("--record", options.record), ("--replay", options.replay)] {
        if let Some(path) = value {
            flags.extend([key.into(), path]);
        }
    }
    let mut failures = 0;
    for batch in cases.chunks(options.jobs.unwrap_or(1)) {
        thread::scope(|scope| -> Result<(), String> {
            let mut jobs = vec![];
            for (file, source, name) in batch {
                let mut command = flags.clone();
                command.extend(["--case".into(), name.clone(), source.clone()]);
                let project = &root;
                #[cfg(unix)]
                let runner = native.as_ref();
                let job = scope.spawn(move || -> Result<(), String> {
                    #[cfg(unix)]
                    if let Some(runner) = runner {
                        let args = [
                            runner.compiler.clone(),
                            "--select-test".into(),
                            name.clone(),
                            source.clone(),
                        ];
                        let selected = run_driver(project, &args, settings.timeout)?;
                        if selected.code != Some(0)
                            || selected.timed_out
                            || sanitizer_finding(&selected.stderr).is_some()
                        {
                            return Err(format!("selection failed: {}", selected.stderr));
                        }
                        return runner.execute(&selected.output, |path| {
                            let binary = path.to_str().ok_or("invalid guest path")?.to_owned();
                            let guest = run_driver(project, &[binary], settings.timeout)?;
                            if guest.code != Some(0)
                                || guest.timed_out
                                || sanitizer_finding(&guest.stderr).is_some()
                            {
                                return Err(format!(
                                    "guest test failed: {name}, timeout={} status={:?}\n{}",
                                    guest.timed_out, guest.code, guest.stderr
                                ));
                            }
                            Ok(())
                        });
                    }
                    let result = run_driver(project, &command, settings.timeout)?;
                    let receipt = format!("ATTO_TEST_PASS\t{name}");
                    if result.code == Some(0)
                        && !result.timed_out
                        && sanitizer_finding(&result.stderr).is_none()
                        && result
                            .output
                            .lines()
                            .filter(|l| l.starts_with("ATTO_TEST_PASS\t"))
                            .eq([receipt.as_str()])
                        && result.output.lines().last() == Some(receipt.as_str())
                    {
                        Ok(())
                    } else {
                        Err(format!(
                            "timeout={} status={:?}\n{}\n{}",
                            result.timed_out, result.code, result.output, result.stderr
                        ))
                    }
                });
                jobs.push((file, name, job));
            }
            for (file, name, job) in jobs {
                match job.join().map_err(|_| "test worker panicked")? {
                    Ok(()) => println!("PASS {file} {name}"),
                    Err(reason) => {
                        failures += 1;
                        eprintln!("FAIL {file} {name} {reason}");
                    }
                }
            }
            Ok(())
        })?;
    }
    println!("{} named tests, {failures} failed", cases.len());
    Ok(i32::from(failures != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_case_listing() {
        assert_eq!(
            names("ATTO_TEST_CASE\talpha beta\n").unwrap(),
            ["alpha beta"]
        );
        for output in [
            "PASS anything",
            "ATTO_TEST_CASE\t\n",
            "ATTO_TEST_CASE\ta\nATTO_TEST_CASE\ta\n",
            "ATTO_TEST_CASE\ta\tb",
        ] {
            assert!(names(output).is_err());
        }
    }
    #[test]
    fn invalid_driver_flags() {
        for words in [
            "--runtime nowhere",
            "--jobs 0",
            "--jobs 33",
            "--record x",
            "--seed 1 --replay x",
            "--list --record x",
            "--case a --case b",
        ] {
            let args: Vec<_> = words.split_whitespace().map(OsString::from).collect();
            assert!(parse_options(&args).is_err(), "{words}");
        }
    }
}
