---
name: test-review
description: Review the tests a branch adds or changes for fuzz sweeps, equivalence and repetition checks, waits and slow tests, and replace each with a test of the thing itself. REQUIRED before any thread finishes work or hands over a PR, and again after changing tests in review.
---

# Test review

Finds the tests that must not reach CI, and turns each into a test that states
its answer. The rule is in `CLAUDE.md` under "A test states its answer".

## 1. List what the branch changes

```
.claude/skills/test-review/probe.sh <base>    # the branch this PR merges into
```

On a stack, `<base>` is the layer below, not `main`. The probe prints every
test the branch adds or changes and every test that uses a test helper it
edited, then the added lines that spell a known bad shape. If it lists no test, no hit and no CI change, report that and stop.

A hit is a place to read, not a verdict, and no hits is not a pass: a test
that calls a sweep somebody else wrote adds no suspicious line.

## 2. Read every listed test, and every helper it calls

Ask of each: **what does this say is true, and where in the test is that
answer written?** "Whatever the other run gives" is not an answer.

| Shape | Why it goes |
|---|---|
| Values from a random generator, a fixed seed included | It hopes to hit a bug. Nobody can say what it covers. |
| A loop over files, a grid of arguments, orders or sizes. A law checked over every pair in a list of values is one too | The same hope, spelled as loops. |
| Two runs of our own code compared: memo on and off, forward and reverse, cold and warm, used and fresh, old path and new, a dump and its round trip | Both can be wrong together, and a failure names no cause. |
| `sleep`, polling, or a deadline for something to settle | Slow when it passes, flaky when the runner is slow. |
| An assertion on elapsed time | It measures the runner. |
| `#[ignore]`, a `fuzz_` twin or a raised budget, to get a bad test out of the way | The behaviour is still untested. |

These are fine:

- a short table of cases with the expected value written in every row;
- an assertion on a work count, which is the same on every machine;
- `wait_idle()`, which drains the resolver's queue as a one-shot run does, with
  no deadline and no polling.

## 3. Time them

```
cargo nextest run --features cpp,php,python -E 'test(name_one) + test(name_two)'
```

CI's slow runners take about twice as long as its fast ones, so a test over
2 s here can hit the 5 s budget there. Find out what the time goes to. If the
engine is slow, report that as a finding; a smaller input would hide it.

## 4. Fix what you found

**Fewer rounds, a smaller grid, or one test split into five is not a fix.** The
test is still a sweep.

1. Name the one behaviour the test is after. The commit that added it, or the
   bug it followed, usually says.
2. Write the smallest input that shows it, and work out the right answer from
   what Perl (or PHP, Python, C++) does, not from what our code prints.
3. Assert that answer. If order or a memo is the point, ask the question that
   used to go wrong, in the order that broke it, and assert its written answer.
4. Break the code the test guards and see it fail, then put the code back.
5. Delete the old test. If you can't name a behaviour, it tests nothing: delete
   it and say so.

Three from this suite:

- `a_memo_answer_is_the_fresh_answer_in_any_ask_order` asked 96 questions forward
  and in reverse, and compared each answer with a memo-less one. The order that
  broke was `D::cursor` after `C::cursor`: ask those two, and assert the answer
  `D::cursor` should give.
- `a_read_of_a_wider_value_is_wider` read 40 random pairs of values 24 ways. Write
  a few pairs with their reads: key `a` of `{a: Num}` is `Num`, and of its join
  with `{a: Str}` is `Num|Str`.
- `a_used_store_answers_as_an_empty_one` compared a used store with an empty one
  over 12 random seeds. Keep the cases it found, each with its value.

If the thing waited on is background work, call the step that does the work
and assert its result.

A sweep is still a way to look for bugs while you work. Run it by hand, and
commit only the direct test for each case it finds.

## 5. Report

Put one line in the PR body, and in the thread's last message:

> Test review: 6 tests added or changed, slowest 0.6 s, 1 sweep replaced
> (`a_used_store_answers_as_an_empty_one`).

Name any test you were unsure about and why. Don't decide it silently.
A bad test that was there before your branch, one you reached through a helper
included, is named in the report and not fixed in the branch.
