//! Builds a program for controlled runs: an Atto compiler makes an object, and
//! the runtime of an atto-source.llvm checkout is linked to it.

use std::path::{Path, PathBuf};
use std::process::Command;

const SCRIPT: &str = "scripts/build-native-source-cli.sh";
const RUNTIME: &str = "src/main/cpp/oreslang/runtime";
const COVERAGE: &str = include_str!("coverage.c");
/// What a program with an array in the state of an actor calls.
const STATE_ARRAYS: &[u8] = b"ores_source_mail_state_arrays";

#[derive(Clone, Debug)]
pub struct Toolchain {
    pub compiler: PathBuf,
    runtime: PathBuf,
    clang: String,
    objects: PathBuf,
    programs: PathBuf,
    /// The runtime can tell which elements of an array a turn used.
    elements: bool,
}

#[derive(Debug, Default)]
pub struct Wanted {
    pub compiler: Option<PathBuf>,
    pub runtime: Option<PathBuf>,
}

fn on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    return std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|file| file.is_file());
}

fn stamp(dir: &Path, sum: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            stamp(&entry.path(), sum)?;
        } else {
            let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            sum.push(format!("{} {} {}", entry.path().display(), meta.len(), time.as_nanos()));
        }
    }
    return Ok(());
}

pub fn digest(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    return Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect();
}

impl Toolchain {
    pub fn find(wanted: Wanted) -> Result<Self, String> {
        let env = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        let compiler = wanted
            .compiler
            .or_else(|| env("ATTO_COMPILER"))
            .or_else(|| on_path("atto-llvm"))
            .or_else(|| on_path("orescranelift"))
            .ok_or("no Atto compiler found: pass --compiler PATH, set ATTO_COMPILER or [toolchain].compiler, or put atto-llvm on PATH")?;
        let compiler = compiler.canonicalize().map_err(|error| format!("{}: {error}", compiler.display()))?;
        let beside = || compiler.ancestors().find(|dir| dir.join(SCRIPT).is_file()).map(Path::to_owned);
        let runtime = wanted.runtime.or_else(|| env("ATTO_RUNTIME_DIR")).or_else(beside).ok_or(
            "no runtime found: pass --runtime DIR (a checkout of atto-source.llvm), or set ATTO_RUNTIME_DIR or [toolchain].runtime",
        )?;
        let runtime = runtime.canonicalize().map_err(|error| format!("{}: {error}", runtime.display()))?;
        let Ok(control) = std::fs::read_to_string(runtime.join(RUNTIME).join("AttoScheduleControlV1.h")) else {
            return Err(format!("{} has no schedule control (AttoScheduleControlV1.h); use a newer atto-source.llvm", runtime.display()));
        };
        let elements = control.contains("atto_schedule_on_access");
        // The runtime takes most of the build, so its objects are shared by
        // every project, one directory for each state of its sources.
        let mut state = Vec::new();
        stamp(&runtime.join("src/main/cpp/oreslang"), &mut state).map_err(|error| error.to_string())?;
        state.sort();
        state.push(std::fs::read_to_string(runtime.join(SCRIPT)).map_err(|error| error.to_string())?);
        let clang = std::env::var("CLANG").unwrap_or_else(|_| "clang".into());
        state.push(clang.clone());
        let cache = env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|home| home.join(".cache"))).ok_or("HOME is not set")?;
        let objects = cache.join("atto-test/runtime").join(&digest(state.join("\n").as_bytes())[..16]);
        return Ok(Self { compiler, runtime, clang, objects, programs: cache.join("atto-test/programs"), elements });
    }

    pub fn cranelift(&self) -> bool {
        return self.compiler.file_name().is_some_and(|name| name.to_string_lossy().contains("cranelift"));
    }

    pub fn name(&self) -> String {
        return self.compiler.file_name().unwrap_or_default().to_string_lossy().into_owned();
    }

    /// Links `source` in `dir` and returns the program. With `coverage` the
    /// program reports the edges and comparisons that a run reaches. With
    /// `arrays` it reports the elements of arrays in state that it uses, if
    /// there are any.
    pub fn build(&self, source: &Path, dir: &Path, coverage: bool, arrays: bool) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        let mut object = dir.join("guest.o");
        let has_arrays = |code: &[u8]| arrays && code.windows(STATE_ARRAYS.len()).any(|at| at == STATE_ARRAYS);
        let unseen = |what: &str| eprintln!("atto test: {what} cannot show reads of arrays in state, so a lost update of an array can look like something else or be missed; use a newer one");
        if self.cranelift() {
            let emit = |mode: &str| run("the compiler", Command::new(&self.compiler).arg(mode).arg(source));
            let plain = if coverage { "emit-fuzz-nominal-object-v1" } else { "emit-hosted-nominal-object-v1" };
            let mut bytes = emit(plain).map_err(|error| if coverage && error.contains("usage:") { "--fuzz needs a newer orescranelift (emit-fuzz-nominal-object-v1)".into() } else { error })?;
            if has_arrays(&bytes) && self.elements {
                match emit(if coverage { "emit-fuzz-race-nominal-object-v1" } else { "emit-race-nominal-object-v1" }) {
                    Ok(hooked) => bytes = hooked,
                    Err(error) if error.contains("usage:") => unseen("this orescranelift"),
                    Err(error) => return Err(error),
                }
            } else if has_arrays(&bytes) {
                unseen("this runtime");
            }
            std::fs::write(&object, bytes).map_err(|error| error.to_string())?;
        } else {
            let ir = dir.join("guest.ll");
            run("the compiler", Command::new(&self.compiler).arg("--emit-nominal-llvm-v1").arg(source).arg("-o").arg(&ir))?;
            let found = has_arrays(&std::fs::read(&ir).map_err(|error| error.to_string())?);
            if found && !self.elements {
                unseen("this runtime");
            }
            let mut command = Command::new(&self.clang);
            command.args(["-Wno-override-module", "-O1", "-c"]).arg(&ir).arg("-o").arg(&object);
            match (coverage, found && self.elements) {
                (true, true) => _ = command.arg("-fsanitize-coverage=edge,trace-pc-guard,trace-cmp,trace-loads,trace-stores"),
                (true, false) => _ = command.arg("-fsanitize-coverage=edge,trace-pc-guard,trace-cmp"),
                // Clang ignores these two without a place to put them.
                (false, true) => _ = command.arg("-fsanitize-coverage=func,trace-loads,trace-stores"),
                (false, false) => {}
            }
            run("clang", &mut command)?;
        }
        if coverage {
            let (code, hooks, joined) = (dir.join("coverage.c"), dir.join("coverage.o"), dir.join("joined.o"));
            std::fs::write(&code, COVERAGE).map_err(|error| error.to_string())?;
            let mut command = Command::new(&self.clang);
            command.args(["-O2", "-std=c11", "-c"]).arg(&code).arg("-o").arg(&hooks);
            if self.cranelift() {
                command.arg("-DATTO_OBJECT_GUARDS");
            }
            run("clang", &mut command)?;
            run("ld", Command::new("ld").arg("-r").arg(&object).arg(&hooks).arg("-o").arg(&joined))?;
            object = joined;
        }
        // macOS checks a new program for seconds when it first starts, so an
        // unchanged one is kept.
        let bytes = std::fs::read(&object).map_err(|error| error.to_string())?;
        let key = digest(format!("{} {}", self.objects.display(), digest(&bytes)).as_bytes());
        let kept = self.programs.join(&key[..24]);
        if kept.is_file() {
            let _ = std::fs::File::open(&kept).and_then(|file| file.set_modified(std::time::SystemTime::now()));
            return Ok(kept);
        }
        let mut link = Command::new("bash");
        link.arg(self.runtime.join(SCRIPT)).arg(&object).arg(dir);
        link.env("ATTO_SCHEDULE_CONTROL", if self.elements { "2" } else { "1" }).env("ATTO_RUNTIME_OBJECTS", &self.objects).env("SANITIZE", "0");
        link.env_remove("ATTO_ACTOR_UPGRADE");
        run("the runtime build", &mut link)?;
        return self.keep(&dir.join("native-cli"), &kept).map_err(|error| format!("{}: {error}", kept.display()));
    }

    fn keep(&self, program: &Path, kept: &Path) -> std::io::Result<PathBuf> {
        const MOST: usize = 128;
        std::fs::create_dir_all(&self.programs)?;
        let mut old: Vec<_> = std::fs::read_dir(&self.programs)?
            .filter_map(|entry| entry.ok().and_then(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path()))))
            .collect();
        old.sort();
        for (_, path) in old.iter().rev().skip(MOST) {
            let _ = std::fs::remove_file(path);
        }
        let new = kept.with_extension(std::process::id().to_string());
        std::fs::copy(program, &new)?;
        std::fs::rename(&new, kept)?;
        return Ok(kept.to_owned());
    }

    /// Whether the next build also has to compile the runtime.
    pub fn cold(&self) -> bool {
        return !self.objects.is_dir();
    }
}

fn run(what: &str, command: &mut Command) -> Result<Vec<u8>, String> {
    let out = command.output().map_err(|error| format!("{what}: {error}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    let text = String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).take(6).collect();
    return Err(format!("{what} failed ({}): {}", out.status, lines.join("\n  ")));
}
