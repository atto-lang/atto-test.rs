> **AI agent instructions (organization-wide):** Before working on code, issues, or pull requests, read and follow the [organization `AGENTS.md`](https://github.com/atto-lang/.github/blob/main/AGENTS.md), including its **merge-first stealth-development policy**. Honor any repository-local `AGENTS.md`, explicit holds, and GitHub-enforced rules.

# atto-test.rs

Command-line testing tools and execution harnesses for AttoLang programs.

`atto test --race FILE.atto` finds races by running a compiled program in every order that can matter, and `atto test --fuzz FILE.atto` searches for inputs that break it. See [docs/SCHEDULE_RACES_V1.md](docs/SCHEDULE_RACES_V1.md).

## Naming migration and language authority

This repository is maintained at [atto-lang/atto-test.rs](https://github.com/atto-lang/atto-test.rs); use `https://github.com/atto-lang/atto-test.rs.git` for Git remotes and canonical `.atto` source examples. The normative language contract is [atto-spec](https://github.com/atto-lang/atto-spec), with executable guest evidence tracked by [atto-platform-conformance](https://github.com/atto-lang/atto-platform-conformance). Follow current ownership, borrowing, effects, actor, and syntax rules there; do not infer implemented features from a README or unexecuted CI.

## Purpose

Test discovery, harnesses, and reporting for compiler/runtime tests.

## Verification model

- Keep fixtures and expected results versioned with the repository.
- Track exact backend, toolchain, commit SHA, and executed test command.
- Report each feature as **passed**, **failed**, **unsupported**, or **not executed**; never infer guest execution from host-only tests.
- Use [AttoLang's language specification](https://github.com/atto-lang/atto-spec) as the portable semantic contract.

## Development

Use actual source and checked-in CI workflows to determine build and test commands. Changes should include positive, negative, and boundary cases appropriate to the tested behavior.

## Status

This README documents intended scope; current conformance must be established from executable fixtures and CI evidence.

## Related

- [AttoLang](https://github.com/atto-lang)
- [Platform conformance](https://github.com/atto-lang/atto-platform-conformance)

## Repository ownership and contribution routing

**Belongs here:** Test discovery, assertion/reporting CLI, reproducible guest harness, receipt capture and explicit backend execution classification.

**Belongs elsewhere:** Conformance fixtures belong in atto-platform-conformance; differential comparisons in atto-compilers-parity-testing; building programs in atto-cli.

**Security and portability boundary:** A green workflow with zero executed steps is not a passing test. Distinguish host unit, source-free canary, compiled guest and actual guest execution.

AttoLang is the canonical project name; new source, examples and documentation use `.atto` and the `atto-lang` repository organization. This README defines scope, not feature readiness.

**Acceptance:** name the exact source SHA/tree, runtime/toolchain, positive and negative checks and execution receipt before claiming support. Host-only tests and empty CI steps do not prove guest execution.

## Source-free execution receipt gate (host-side prototype)

`python3 -m atto_test_cli.receipt path/to/receipt.json` validates v1 receipt metadata and emits `{"gate_pass":false,"host_only":0,"passed_guest":0,"total":0}`-shaped JSON. Exit codes: 0 only when **all** cases report a successful guest execution with exact source SHA, command, runtime, case exit and evidence digest; 1 for a well-formed non-passing receipt; 2 for invalid input. Duplicate JSON keys, skipped/pending surrogate claims, missing digests and zero-case receipts are rejected. Run `python3 -m unittest discover -s tests -v` to exercise positive and adversarial host tests.

This is a **metadata validator, not cryptographic attestation or guest execution**. A fabricated digest is not evidence of real runtime execution. A trusted verifier must independently bind recorded digests to executed artifacts, guest identity and exact commit before accepting parity or release claims.

## Legacy migration and verification gates

The historical predecessor was `ores-truffle-oreslang/oreslang-test.cli`. This repository is now maintained in `atto-lang`; naming or imported history does not establish preservation of the original numeric repository ID, code parity or compiler support. Preserve working legacy `.ores` inputs and historical package/CLI aliases until replacement paths have been verified; new source follows canonical `.atto` contracts.

Native test CLI, assertion semantics, test receipts and runner integration belong here; fabricated guest execution evidence does not. [atto-lang](https://github.com/atto-lang) owns language, tooling and portable libraries; [atto-co](https://github.com/atto-co) separately governs commercial deployment, tenant infrastructure, identity, registry and billing. Any further original-ID transfer or managed-product carve-out requires separate owner authorization. This document authorizes no direct legacy-org transfer to atto-co.

Before an actual transfer, coordinate through [migration issue #26](https://github.com/ores-truffle-oreslang/.github/issues/26) and authorized source/target administrators and independent security reviewers. Inventory repository numeric ID, exact head/tree, history, visibility, access, rulesets, open PRs, releases, packages, CI/runners, secrets, deploy keys, apps, webhooks, Pages, consumers and rollback ownership. Never mirror private source without authorization. Verify unchanged ID/history/tree and restored controls after transfer, then execute exact-head tests before changing consumer references. Zero-step CI is NOT_EXECUTED; host-only and source-free tests are not compiled guest evidence.

## CLI crate layout

All Rust library files now live under `src/` and entry points under `cli/src/`. The root package retains its historical four binary targets and locked integration tests. The standalone CLI workspace shares the library and preserves its four invocation modes; the root lockfile is retained and the candidate standalone lockfile derives from it. Shell launchers, Python tools and fixtures are unchanged. The CLI descriptor is inventory, not release admission.

## CLI contract

Intended command: `atto test`; v1 records an external harness and legacy alias. Keep fuzz and race testing within `atto test --fuzz` and `atto test --race`; support must be demonstrated per backend, not inferred from the spelling. Unsupported operations must not succeed as no-ops. Preserve fixture, exit, report and guest evidence contracts during Rust CLI migration. The canonical repository is `atto-test.rs`; older `.cli` names are historical compatibility references.

### Specification and qualification

Candidate v1 sources: [commands](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/commands-v1.md), [dispatch](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/dispatch-v1.md), [manifest/distribution](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/cli-manifest-v1.md), [Rust repository layout](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/repository-layout-v1.md), [conformance](https://github.com/atto-lang/atto-cli-spec.md/blob/35de2dfed406db2ad4b74a78ce99ae7b6ff81362/spec/conformance-v1.md). These are contract requirements, not release evidence. The component owns its parser; generic dispatch preserves native arguments and structured stdout. Managed installation requires a reviewed exact-version catalog, verified artifacts and qualified direct/launcher operation tests; layout/help alone is not qualification. Record unsupported and not-executed cases explicitly.

### Detailed arguments and options

The merged [repository-local command reference](docs/CLI_REFERENCE.md) (PR #21) records source-observed arguments, options, and remaining qualification gaps. Keep it synchronized with the [central recovered command reference](https://github.com/atto-lang/atto-cli-spec.md/pull/6). Neither documentation nor layout alone establishes release or launcher qualification; do not independently redefine flag semantics.


<!-- atto-cli-bootstrap:begin -->

## AttoLang CLI component

AttoLang testing and verification CLI.

### Responsibilities

Unit, integration, fuzz, race, property and differential testing.

### Command-line interface

Target launcher interface:

```bash
atto test --help
```

Command availability depends on implementation,
launcher registration and release qualification.

### Architecture requirements

- All user-facing executables must be written in Rust.
- Use flags-2-env for command-line argument parsing.
- Maintain a versioned .cli-flags.toml.
- Use atto-cli-core.rs for shared CLI infrastructure.
- Support independent installation and versioning.
- Support delegation from the canonical atto launcher.
- Preserve argument ordering, boundaries and exit codes.
- Do not require Python for CLI execution.
- Preserve explicit error handling.
- Reject unsupported operations instead of silently succeeding.

### Installation and distribution

Qualified components should support:

- Atto managed component catalogs.
- Versioned HTTPS release archives.
- Homebrew, where an approved package exists.
- Local Rust source builds.

Installation instructions must distinguish available
release channels from planned distribution methods.

### Testing and conformance

Maintain appropriate:

- Rust unit tests.
- Integration tests.
- CLI argument parsing tests.
- Positive and negative acceptance tests.
- Property-based tests.
- Direct executable conformance tests.
- Launcher-mediated conformance tests.
- Cross-backend equivalence tests.
- Formal models and verification where applicable.

Tests must distinguish:

- PASSED
- FAILED
- UNSUPPORTED
- NOT_EXECUTED
- INCONCLUSIVE

A source-only check, skipped test or zero-step CI
workflow does not establish executable conformance.

### Repository metadata

| Property | Desired value |
| --- | --- |
| Repository | atto-lang/atto-test.rs |
| Language | Rust |
| Category | testing |
| Homepage | https://atto-lang.github.io |
| Topics | atto-lang, rust, cli, developer-tools, testing |

### Related repositories

- [AttoLang](https://github.com/atto-lang)
- [atto-cli](https://github.com/atto-lang/atto-cli)
- [atto-cli-core.rs](https://github.com/atto-lang/atto-cli-core.rs)
- [atto-spec](https://github.com/atto-lang/atto-spec)
- [atto-cli-spec.md](https://github.com/atto-lang/atto-cli-spec.md)
- [atto-cli-conformance](https://github.com/atto-lang/atto-cli-conformance)
- [atto-platform-conformance](https://github.com/atto-lang/atto-platform-conformance)
- [atto-tooling-conformance](https://github.com/atto-lang/atto-tooling-conformance)
- [atto-formal-verification](https://github.com/atto-lang/atto-formal-verification)
- [flags-2-env](https://github.com/flags-2-env/flags-2-env)

### Implementation status

Consult the repository implementation, exact-commit
test evidence and qualified release catalog.

This documentation does not independently establish
feature availability or backend parity.

<!-- atto-cli-bootstrap:end -->

## Named test blocks

Set `ATTO_TESTKIT_BIN` to a trusted executable that implements the compiler
TestKit protocol. From the project root, run the following commands.

```sh
atto test --blocks --list
atto test --blocks --jobs 2 --seed 77 --timeout 60
atto test --blocks --case 'two ready actors' --seed 77 --record run.dst
atto test --blocks --case 'two ready actors' --replay run.dst
```

```atto
describe "a basket" { b ->
  let mut basket = new Basket(2);

  test "can be filled" { t ->
    basket.put(40);
    t.assert_true(basket.count() == 42);
  }
  test "needs no parameter" { -> check(basket); }
}
```

The parameter of a test is named `t` or left out, and that of a describe `b` or
left out. The statements of a describe go before its first test and run again for
each test. `b` can only be called, as in `b.name()`, and only in the statements
of its own describe. It cannot be stored, passed on or read in part, and a test
or an inner describe cannot use it: `set x <- b` and `set x <- b.part` would
still reach the block when an inner `b` hides it. The full name of a test
includes its describes: run one with
`--case 'a basket/can be filled'`.

The runner scans `tests/` recursively for `test_*` and `*_test` sources with
an `.atto` or `.ores` extension. Each selected case runs in a separate process.
Names are exact. Recording and replay require one match. Trace paths are
relative to the project root unless absolute. A timeout applies separately
to discovery and to each execution. A missing match is inconclusive.

The executable receives `--list FILE` and prints one tab-separated
`ATTO_TEST_CASE` and name per line. It receives scheduling flags followed by
`--case NAME FILE` to run one test. Only after successful execution and cleanup
does it emit a final tab-separated `ATTO_TEST_PASS` and name. This local
protocol relies on a trusted launcher and is separate from authenticated
lifecycle receipts. The Java ActorTestKit main class implements this protocol.

On Unix, use a trusted LLVM or Cranelift compiler and the matching LLVM
runtime checkout directly for native named tests.

```sh
atto test --blocks --compiler "$ATTO_COMPILER" --runtime "$ATTO_RUNTIME_DIR" \
  --case workers --seed 77 --record run.dst
atto test --blocks --compiler "$ATTO_COMPILER" --runtime "$ATTO_RUNTIME_DIR" \
  --case workers --replay run.dst
```

This route uses the compiler's `--list-tests` and `--select-test` operations
and checks the compiled object's exported symbols with `nm`. Actor tests use
the same controlled runtime as `--race`. Synchronous tests use a small C
host and the runtime's record, array and string regions. Only scheduled
tests support recording and replay.
The timeout covers discovery, selection and guest execution separately.
Compilation and linking happen outside that timeout. A receive failure
fails the test even when the process exits zero. Recording preserves the
failing schedule and refuses to replace an existing file.

ATTODST v1 captures the ready lanes and selection at every native turn.
Replay checks the selected source, the complete sequence of choices,
logical clocks and event summaries. Native recordings are limited to 8 MiB,
20,000 turns and 4,096 competing choices. Use matching compiler and runtime
versions. The Java, .NET and WASM drivers use their own scheduling sites
in the same container format. Replay those traces on the originating backend.

For named actor cases the CLI passes `--test-context` to the native emitter.
Use matching compiler and runtime revisions. The test can call
`t.run_next()` for one available turn and `t.run_until_idle()` to drain
ready actors. The former returns a Boolean, the latter the number of turns.
A turn can include actor initialization. Avoid asserting an exact count
across runtimes. The test root waits for each call to finish. The native
test driver leaves future timers pending while draining ready work.
