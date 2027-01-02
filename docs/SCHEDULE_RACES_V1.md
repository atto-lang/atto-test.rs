# Finding races in compiled programs

`atto test --race` runs a compiled Atto program again and again, each time in a
different order of its messages, tasks, channel operations and timers, until
every order that can matter has been tried. `atto test --fuzz` searches for an
input that makes a program fail. Together, `--fuzz --race` searches both.

```
atto test --race src/bank.atto
atto test --fuzz src/parser.atto
atto test --fuzz --race src/bank.atto
```

Go's race detector watches one run and reports memory accesses without an order
between them. An Atto actor owns its state, so that kind of race is rare here.
What remains are races in the logic: two receives that interleave at an `await`,
a message that arrives after the actor was stopped, tasks that wait for each
other. A single run usually looks fine. This tool makes the bad order happen and
shows it.

## What it finds

| Class | Meaning |
| --- | --- |
| `lost-update` | a receive reads a field, waits, and writes over what another receive wrote |
| `stale-decision` | a receive decides on a field, waits, and acts after it changed |
| `deadlock` | everyone waits for each other |
| `shutdown` | whether a message arrives depends on when the actor is stopped |
| `overflow` | whether a message fits in the mailbox depends on who runs first |
| `order` | the result depends on which of two unordered messages comes first |
| `timing` | only a sleep keeps two things in order |
| `failure` | the program fails in every order that was tried |

A race is reported only if it changed something: two runs that differ in one
order ended differently, a write was lost, or the program failed. Two messages
in either order with the same result are not a race.

The result of a run is its exit code, failures, refused messages, the final
state of every actor, and the set of printed lines. The order of printed lines
does not count. A receive that is cut short, because its actor restarts or the
program ends, did not fail; what it left undone shows in the state.

## Reading a report

```
RACE lost-update on Account.balance: a receive reads the field, waits, and then writes over what another receive wrote meanwhile
    src/lost-update.atto:6: read  val int before = self.handle_state(critical-read |s| -> s.balance);
    src/lost-update.atto:8: write self.handle_state(critical-write |s| -> { s.balance = before - mail.value; });
  How it happens:
    3. Account, message 1 from Teller 2: reads balance = 100, waits for a sleep
    4. Account, message 2 from Teller 3: reads balance = 100, waits for a sleep
    6. Account, message 1 from Teller 2: writes balance = 70
    7. Account, message 2 from Teller 3: writes balance = 70
  Result: Account { balance = 70 }
  In another order: Account { balance = 40 }
  Replay: atto test --race src/lost-update.atto --schedule default
```

The replay command runs that order again, exactly. Sleeps take no time, because
the clock is virtual.

The last line of each program says how much was tried. "every order that can
matter" means the search finished. Otherwise it says how many orders were tried
and which limit stopped it, and a clean result covers only those.

Exit codes: 0 nothing found, 1 a race or failure, 2 could not tell. A program that
does not follow the order it was given, or that still runs after `--timeout`, is
"could not tell", never a pass.

## Setup

It needs a compiler, `atto-llvm` or `orescranelift`, clang, and the native
runtime source, which is a checkout of atto-source.llvm.

| Setting | Option | Environment | Manifest |
| --- | --- | --- | --- |
| compiler | `--compiler PATH` | `ATTO_COMPILER` | `[toolchain] compiler` |
| runtime | `--runtime DIR` | `ATTO_RUNTIME_DIR` | `[toolchain] runtime` |

The runtime has to know `ATTO_SCHEDULE_CONTROL=2`. For a program with an array in
the state of an actor, `orescranelift` also needs `emit-race-nominal-object-v1`.
Older ones are refused: they cannot show which elements a receive read, and a
lost update could pass.

The runtime is built for tests once for each version of it and kept in
`~/.cache/atto-test`. That first build takes a minute or more.

## How it searches

Two searches share the runs. The first looks at a run, finds pairs of steps that
depend on each other and were not forced into their order, and runs the program
with such a pair the other way round. It finds most races within a few runs and
can say what each one is about, but it can overlook an order.

The second leaves nothing out: at every step of every run it takes every other
actor or task that could have run, unless that leads to a point that an earlier
run already passed through. Two runs are at the same point if they made the same
steps and ordered all dependent ones the same way. Only when this search has
nothing left does the report say "every order that can matter".

## Options

| Option | Default | |
| --- | --- | --- |
| `--budget SECONDS` | 30 | time to search in each program; shortening what it found takes up to half as long again, also with `--fuzz` |
| `--max-schedules N` | 50000 | orders for each program |
| `--jobs N` | half the cores, at most 8 | |
| `--timeout SECONDS` | 20 | one run |
| `--turns N` | 20000 | a run is given up after this many turns |
| `--seed N` | 1 | for the random part of a search |
| `--cases N` | | inputs to try with `--fuzz` |
| `--corpus DIR` | | more inputs to start from, besides those kept in `.atto/test/corpus/NAME` |
| `--stdin FILE` | empty | input for `--race` |
| `--schedule PLAN` | | run one order: `default`, `random:SEED` or the plan from a report |
| `--report PATH` | `.atto/test/race-report.json` | where the JSON goes |
| `--json` | | print the JSON |
| `--printed PATH` | | write everything that the runs printed, for `--race` with one file |
| `--no-index` | | do not hand the report to atto-index |

Arguments for the program go after `--`.

`--printed` writes a file for tools that know what the program may print, such as
`atto-model-checker --actors --every`. Its first line is `atto-printed/1 every` if
the search finished, and otherwise `atto-printed/1 some`. Then comes one line for
each different text, as a JSON string, and how that run ended: an exit code,
`deadlock`, or another reason such as `turn limit`. Unlike in the report, the order
of printed lines counts here.

To accept a race, name it in the manifest. It is still reported, as `allowed`,
and no longer fails the test:

```toml
[race]
allow = ["Account.balance", "order:Log.last"]
```

## Fuzzing

The fuzzer gives the program input on stdin and keeps every input that does
something new. It also sees which branches ran and how close each comparison came,
so it can get through magic words and nested checks. That works with `atto-llvm`
and with an `orescranelift` that has `emit-fuzz-nominal-object-v1`. A failing
input is made as short as possible and saved in `.atto/test/failures`.

The same program, `--seed` and starting inputs give the same search, with any number
of `--jobs`. Two things change it: inputs kept by an earlier run, which are tried
first, and `--budget`, which ends a search earlier on a slower machine. To repeat a
search, start from the same `.atto/test/corpus`, set `--cases` and give it enough time.
A program that looks at the time, at files or at the network can still differ.

With `--race` too, it tries the orders of the 16 inputs that made the program do
the most, and removes the input lines a race does not need.

## atto-index

If the project has an index (`.atto/index`), the report also goes there, and
`atto-index races Account.balance` answers from it later. See `RACES_V1.md` in
atto-index.rs.

## Limits

- It tests the input it was given. A race that needs other input is found only
  by `--fuzz --race`, if at all.
- An actor or `main` is interrupted only where it can wait. Two sends in a row
  by `main` without an `await` between them are one step. The normal runtime has no
  such rule for `main`: what it sends arrives at once, and another thread can act on
  it before the next line of `main`. So "every order that can matter" leaves out
  those orders. For example, `main` lets a relay send to an actor and then stops that
  actor. Here the message is always refused, but normally it can also arrive.
- Actors of the older kinds (pipe and unary) run, but what they do is not
  described in detail, so races on their state are not explained.
- Files, network and the real clock are outside its control. A program that uses
  them may not repeat exactly; the report says so when that happens.
- The runtime gives cleanup a few seconds before a restart and at the end of the
  program. A run reaches that limit only when nothing else can go on, so a cleanup
  that would be cut off on a stalled computer is not reported.
- It runs the program on one thread. It does not look for errors in the runtime's
  own threads; that is the work of ThreadSanitizer on the runtime.
- "Every order that can matter" rests on one table of which operations depend on
  each other (`Touch` in `src/schedule/cover.rs`). It errs towards more runs. It
  was checked against random orders of random programs, not proved.
- A lost update is reported even if every order has it. A decision on an old value
  is reported only if some order has another result.
- It cannot run programs that answer HTTP requests, or that are made for a tenant VM.
- The number of orders grows quickly with the number of independent senders and
  sleeps. Then the budget ends first, and the report says so.
- Tested on macOS and Linux, both on arm64. It needs clang 15 or newer.
