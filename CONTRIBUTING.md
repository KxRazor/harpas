# Contributing to Harpas

Thank you for helping. This file is the set of rules every contribution follows, and everyone in the project
follows the [code of conduct](CODE_OF_CONDUCT.md). The design behind the code is
in [docs/](docs/README.md), and the order of work is in [ROADMAP.md](ROADMAP.md).

Pick work from the [backlog](BACKLOG.md). For gameplay, record individual behaviors in
[vanilla coverage](docs/vanilla-coverage.md) and comparisons in [parity](docs/parity.md#coverage).
Update the [M4 checklist](docs/milestones/m4.md) when a whole scenario passes.

## Licensing of contributions

Contributions are licensed under the license of the component they touch, with no separate sign-off or
contributor agreement ([docs/licensing.md](docs/licensing.md#contributions)):

- a contribution to the core, the plugin API, the SDKs or the mods is licensed **MIT OR Apache-2.0**;
- a contribution to the Bukkit shim (`java/harpas-bukkit`) is licensed **GPL-3.0**.

By opening a pull request you agree to license your contribution this way. Apache-2.0 states this rule
explicitly in section 5.

Never contribute code or data copied from Mojang's game files or decompiled code. Vanilla behavior is ported
from its observable behavior and the community documentation cited in the design documents; game data is
extracted on the server owner's machine, never committed ([docs/world.md](docs/world.md)).

## Pull requests

- **One complete feature per pull request.** For gameplay, describe what a player can do and how to
  verify it. A scenario can take several features. Keep the tasks and variants needed for that outcome
  together, including changes across crates, tests, applicable parity comparisons, documentation and
  the changelog entry. Use multiple commits when they make review easier. We squash them on merge.
- **Split where the risks differ.** Separate changes that need independent review or rollback, such as
  a new shared API with other consumers. Each part should build, pass its tests and have a result that
  can be verified on its own. Keep unrelated fixes and refactors separate.
- **Use size as a guide.** A typical feature changes 200–800 lines including tests. Smaller changes are
  fine. For larger features, up to roughly 1,500 lines, explain why reviewing the pieces together helps.
  Beyond that, look again for an independent change. These are guidelines, with generated code, schemas
  and test data excluded from the count.
- **Design first for new subsystems.** A change that departs from a design document updates that document in
  the same pull request, or in an earlier one.
- **Describe the change.** Use the [pull request template](.github/pull_request_template.md) to explain
  the outcome, link the scenario or issue and report how you verified it.

### Branches and titles

Use `m<N>/<task>` for roadmap work, `fix/<name>` for bug fixes, `docs/<name>` for documentation
and `chore/<name>` for builds, CI and tooling. Choose a short, lowercase, hyphenated description
such as `m4/crop-growth` or `fix/keepalive-timeout`.

A squash merge uses the pull request title as the commit message on `main`. Write
`<area>: <what the change does>`, for example `engine: run random ticks in vanilla order`.
Use the main crate name without `harpas-` or one of `docs`, `ci`, `deps` and `workspace`.
Start the summary with a lowercase imperative verb, omit the final period and keep the title
under about 72 characters.

### Merging

When a task explicitly includes merging, verify that all required reviews and checks, including
`parity against vanilla`, have passed for the current revision. Squash that exact head SHA.
If the head changes, verify the new revision before merging.

## Issues and labels

Use the [issue forms](.github/ISSUE_TEMPLATE/) for bug reports and feature requests. Describe the
problem in plain words without an area prefix, for example "Bedrock players fall through slabs".

For issues and pull requests, choose one label from each applicable group.

| Group | Labels |
|---|---|
| Type | `bug`, `enhancement`, `documentation`, `question`, `parity` (differs from vanilla), `performance`, `security`, `dependencies` |
| Area | `area: <crate>` (the crate name without `harpas-`), `area: ci`, `area: workspace` — the same areas as pull request titles |
| Edition | `edition: java`, `edition: bedrock`, when only one edition is affected |
| Status | `needs triage` (added by the issue forms), `blocked`, `breaking`, `good first issue`, `help wanted` |

## Tests

- **Behavior changes need tests.** Every pull request that adds or changes behavior includes tests that fail
  without the change. A fix includes a test that reproduces the bug.
- **Vanilla behavior is checked against vanilla.** Ported behavior gets a parity test where a harness exists.
  Standard test runs skip comparisons that need Mojang's server. [Parity in CI](docs/parity.md#in-ci)
  covers the affected harnesses on pull requests and the full sample on `main`.
- Refactors, documentation and build changes need no new tests, but must keep the existing ones passing.

## Checks

During development, `cargo test -p harpas-engine --lib random_tick` is an example of a focused
test run. See [local parity comparisons](docs/parity.md#locally) for running a single scenario.
The default workspace members omit `harpas-nethernet`. Use `cargo build --workspace` to build every crate.

CI runs these on Linux, Windows and macOS on Intel for every pull request, and on macOS on arm64 every night; run
them locally before opening a pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo test --workspace --doc
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

With [just](https://just.systems) installed, `just check` runs them all, and `just` alone lists the other
shortcuts of the [justfile](justfile).

The tests run with [cargo-nextest](https://nexte.st) (`cargo install --locked cargo-nextest`), which runs the test
binaries at once and so takes about half the time of `cargo test`. It does not run documentation tests, hence
the second command. Without it, `cargo test --workspace` runs the same tests.

A Rust dependency is declared once, in `[workspace.dependencies]` of the root `Cargo.toml`, with its version
and the features every crate that uses it needs. A crate takes it with `name.workspace = true`, adding the
features only it needs. The entry is added with the first crate that uses it, workspace crates included: Cargo's
lints (`[workspace.lints.cargo]`) reject unused dependencies and unused workspace entries. Adding or updating one
also needs:

```sh
cargo deny check licenses bans sources
ci/third-party-notices.sh
```

The second command regenerates the Rust dependency section of [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md);
commit the result. Only licenses allowed in [deny.toml](deny.toml) are accepted; a new license needs a change
to `deny.toml` that explains why it is compatible with [docs/licensing.md](docs/licensing.md).

On a Dependabot pull request that changes `Cargo.lock`, a workflow regenerates the file and commits it to the
pull request. GitHub holds the checks of that commit until a maintainer approves them with "Approve and run" on
the pull request; until then the pull request cannot be merged.

## Changelog

Every pull request that changes behavior adds its [CHANGELOG.md](CHANGELOG.md) entry as a file in
[changelog.d/](changelog.d/README.md), `<name>.<section>.md`, so that pull requests open at the same time do not
conflict. A release moves the files into `Unreleased` ([docs/releases.md](docs/releases.md#changelog)).
