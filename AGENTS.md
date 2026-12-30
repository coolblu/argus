# Working in Argus

Read [CONTRIBUTING.md](CONTRIBUTING.md) before editing. Its testing, review
and privacy rules apply to every change in this repository.

## Before editing

- Inspect `git status`, the relevant code and its callers. Preserve unrelated edits.
- Identify the requested behavior and a plausible failure. For bugs, reproduce
  the failure with a test before fixing it.
- Keep audits read-only unless fixes are requested. Follow the
  [independent audit procedure](CONTRIBUTING.md#independent-audits).

## Implementation and tests

- Keep the change small. Avoid speculative traits, pass-through wrappers,
  placeholder modules, invented compatibility paths and duplicated logic.
  Explain the current need for new dependencies or abstractions.
- Exercise real code. Check observable results against independent expectations.
  Never discard the result under test, mirror the implementation, weaken a
  check or change an expectation just to make a failure disappear.
- Keep tests offline and deterministic. Never use private camera networks,
  real credentials or patient data in cloud work. Leave alarms and recorders alone.

## Home recorder triage

When authorized to inspect a recorder, start with the read-only
[agent diagnostics](docs/observability.md). Check freshness, stage sample
counts and resource scope. A successful request does not prove recorded
coverage. Keep reports private and separate inspection from remediation.

## Before finishing

- Run the affected crate's tests and `./scripts/check`. Review all changed and
  untracked files for sensitive data, unused code and unrelated changes.
- Report what ran, what could not run and why. For behavior changes, identify
  the regression each new test catches and how you verified it.
- Distinguish synthetic results from hardware measurements. Only claim support
  for camera, firmware and accelerator configurations backed by evidence.
