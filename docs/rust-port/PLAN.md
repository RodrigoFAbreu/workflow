# Plan of the Rust port

The Workflow, the Workflow Manager and the Workflow Controller are ported from Python to Rust. The Python programs stay in use
until each Rust program is switched on by the owner. Decisions with their reasons are in [DECISIONS.md](DECISIONS.md); the state
of the work is in issue #477. This page has the order of the work and the conditions between the steps.

## Order

1. **Port.** Every behaviour is written in Rust and compared with recordings of the Python program. Intended differences go into
   a register; it does not yet name every one. The Workflow and the Manager come first, then the Controller.
2. **Review.** Findings of the reviews are handled first.
3. **Packaging.** The Rust programs get their own packages, release steps and checks on GitHub before their first release.
4. **Trial.** All three programs run beside the Python ones on real work, in one shared trial of at least four weeks
   and ten finished work items. Rust changes nothing there; its answers are compared.
5. **Switch.** One program at a time. After each switch follow one week and two finished work items before the next one. The way
   back to the Python program stays open.
6. **After the port.** Improvements and defects that are not urgent become issues.

## Conditions

| Before | What must hold |
|---|---|
| A piece is merged | Both reviewers approved the exact commit, and its checks are green |
| A Rust program works on a real repository | Both reviewers agree that it is ready, and the owner approves it |
| The first Rust release | Packaging and its checks exist, and the owner approves the release |
| A switch | The trial of that program is finished, and the owner approves the switch |
| The Python tests are removed | Something else checks the documents and records that they check today |

## Coverage

Which Python test is covered by what: [Workflow](COVERAGE.md), [Manager](MANAGER_COVERAGE.md),
[Controller](CONTROLLER_COVERAGE.md). How the recordings are made: [GOLDENS.md](GOLDENS.md). How the trial of the Workflow
compares: [SHADOW.md](SHADOW.md).
