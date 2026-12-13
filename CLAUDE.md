# Harpas

Harpas is a Minecraft server written in Rust for Java and Bedrock players sharing the same world.
When [engine goals](docs/engine-core.md#goals) conflict, vanilla behavior comes first, followed by
Bukkit and Paper compatibility, then performance.

## Current development

[Overworld Survival](docs/milestones/m4.md) defines the player scenarios for 0.3.0 on Java Edition 26.1.
The [backlog](BACKLOG.md) ranks the next scenarios and lists relevant tests.
The [roadmap](ROADMAP.md) sets the order of later releases.

[Vanilla coverage](docs/vanilla-coverage.md) records individual mechanics. The [parity report](docs/parity.md#coverage)
shows which cases were compared and where differences remain. For example, a crop growth test covers
one part of farming. The player also needs to harvest wheat, replant seeds, craft bread and eat it.

## Engineering principles

- Define a feature by what a player or server operator can do and how to verify it. Group the related
  changes that deliver that outcome. Separate work that needs independent review or rollback.
- Reuse existing mechanics and tests. Introduce a shared abstraction when multiple cases need the
  same behavior. Keep unrelated refactors separate.
- Vanilla is the reference for game behavior. When the result is unclear, compare the same actions
  from the same starting state, including the seed and settings where relevant.

## Architecture

The [engine](docs/engine-core.md) applies game logic on one thread in vanilla tick order. Work can
run in parallel when players and plugins observe the same events, state and ordering. For example,
a worker can save an immutable snapshot taken by the logic thread.

Keep gameplay in the engine, packet formats in the protocol crates and world storage in Anvil.
Generated Java codecs come from the [schema](crates/harpas-protocol-java/schema/) and
[generator](crates/harpas-protocol-codegen/src/). The [codec design](docs/protocol-codecs.md)
describes the handwritten exceptions.

### Crates

| Area | Responsibility |
|---|---|
| `harpas-core`, `harpas-engine` | Shared types and gameplay on the logic thread |
| `harpas-worldgen`, `harpas-anvil` | Terrain and structures, world and player storage |
| `harpas-protocol-java`, `harpas-protocol-codegen`, `harpas-protocol-bedrock` | Packet codecs and Rust code generation |
| `harpas-java`, `harpas-bedrock`, `harpas-nethernet` | Java connection state, Bedrock translation and transport |
| `harpas-server` | Server binary, configuration, connections and I/O |
| `harpas-jvm`, `harpas-bench` | Plugin bridge and benchmarks |

## Building and testing

See [building and running](README.md#building) and [workspace checks](CONTRIBUTING.md#checks).
A focused test of the affected crate gives quick feedback during development. A regression test
should reproduce the original failure. Before opening a pull request, run the full workspace checks.

The standard tests skip comparisons that need Mojang's server. For ported behavior, extend the
relevant [parity harness](docs/parity.md#adding-a-harness) where one exists. Report which checks
ran [locally](docs/parity.md#locally) and which are still pending [in CI](docs/parity.md#in-ci).

## Contributions

A feature is complete when its observable outcome is verified and the relevant tests, documentation
and [changelog](CONTRIBUTING.md#changelog) reflect it. Record individual results in the coverage and
parity reports. Mark a milestone scenario complete only when the whole scenario passes, with a link
to the evidence. If a step is still blocked, record it in the backlog.

See [contribution conventions](CONTRIBUTING.md#pull-requests) for branches, reviews and merges,
and the [design index](docs/README.md) for subsystem decisions and open questions.
