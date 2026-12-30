# Contributing to Argus

Start with the [Linux setup](docs/getting-started.md) and [local checks](docs/ci.md#local-checks).
For recorder changes, the [benchmark guide](benchmarks/README.md) lists
workloads and explains how to compare results.

Argus has no project license yet. Check the licenses of any code, media
or model weights you propose to include.

## Where code belongs

Keep a feature in its owning module until there is a concrete reason to split
it. Use `crates/` for Rust packages with a clear responsibility. Every package
inherits the workspace edition, publish setting and lints. Use
[argus-timeline](crates/argus-timeline/Cargo.toml) as the example.

Keep vendor protocols, credentials and retry logic at the device boundary.
Pass ordinary values to the timeline so tests can reproduce camera failures
without a network. Add an application directory when there is an executable
to put in it. Avoid placeholder crates and shared utilities without callers.

## Tests that can catch regressions

For each behavior change, add or update a test that exercises the real code.
Put public behavior tests in the crate's `tests/` directory and private tests
beside the implementation. Use synthetic data, explicit times and deterministic
inputs. Replace external devices or services at their boundary. Never mock
the behavior being tested or rely on sleeps.

- State the observable result and the defect that would break it. For example,
  a single clip covering `2..4` in a query for `1..5` must leave exactly
  `[1..2, 4..5]`. Checking only the number of gaps would miss incorrect bounds.
- Derive expected values independently. Reject self-comparisons, copies of the
  production algorithm, source-text checks for runtime behavior and tests
  that only exercise mocks or discard the answer.
- For a bug fix, run the failing test before the fix and again afterwards.
  For critical behavior already passing, introduce a plausible defect in a
  disposable copy. Confirm the intended assertion fails, then run the original
  code. A build error or unavailable fixture does not demonstrate detection.
- Never silently skip a required test or dilute expectations to satisfy CI.
  If the contract changes, explain why the old expectation no longer applies.
  Use coverage to find missing cases. Avoid tests written only to raise a score.

## Before opening a pull request

Use a topic branch and open a pull request against `main`. The
[native and reference checks](docs/ci.md) must pass before merge.

Run `cargo fmt --all`, then `./scripts/check`. CI uses the same formatting,
Clippy, test, doctest and API documentation checks. Warnings fail CI.
Run [native Home checks](docs/ci.md) offline. Keep the FFmpeg reference
job on GitHub-hosted infrastructure. Run release checks before publishing.
Never run unreviewed changes on a recorder or grant a build access to
camera networks or credentials.
Report the behavior verified, the failure you exercised and any untested risks.
For new dependencies, explain the benefit, license and runtime or build cost.
Commit `Cargo.lock` with dependency changes.

Update the relevant [benchmark table](benchmarks/README.md) in place.
Keep runs of the same workload together and link the command that
reproduces it. State what the timer includes. Record the revision, hardware,
storage, stream count, resolution, codec, frame rate, duration and playback
checks. Separate VM and physical measurements. Report regressions alongside
gains.

## Review rules

- Keep abstractions tied to a concrete need. Remove forwarding layers with
  no responsibility, repeated implementations and comments that narrate syntax.
  Explain constraints or tradeoffs. Identify a real caller, supported format
  or reachable failure before adding compatibility code or fallback branches.
- Treat missing video as unknown. Keep detections distinct from evidence of
  continuous coverage. Require camera and time boundaries on footage queries.
- Keep capture independent of inference and notifications. Bound queues and
  define how overload is reported. Never silently drop recording intervals.
- Handle expected failures explicitly. Prefer a narrow `#[expect(..., reason = "...")]`
  when a lint truly does not apply. Do not weaken workspace checks to land a change.
- Keep credentials, stream URLs, biometric templates and private footage out
  of source control, logs, test fixtures, CI artifacts and issue reports.
  Only synthetic or explicitly public fixtures belong in cloud development.
- Leave independent alarms and recorders operational. Tests must never arm,
  disarm, reset or reconfigure a real device.

## Independent audits

Run a read-only audit before releases or after substantial architecture changes.

1. List the scope and revision, including untracked work. Review every source
   and test file in scope in full, including doctests. Record exclusions.
2. Check each candidate against the testing and review rules above. Verify
   suspected weak tests with a specific defect in a disposable copy.
3. Have a second reviewer try to defend every finding. Trace configuration,
   entry points, build scripts, dynamic loading, public APIs and downstream
   consumers. Flag any unverified callers or findings awaiting review.
4. Merge overlapping findings. Report file and line ranges, evidence, risk
   of removal and unique removable lines. Separate confirmed bugs, missing
   tests and uncertain findings. Recommend fixes separately from the audit.
