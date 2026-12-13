# Harpas roadmap

**Current milestone · M4 · Overworld Survival · 0.3.0**

Start with the [backlog](BACKLOG.md) and use the [seven M4 stages](docs/milestones/m4.md) to
decide what blocks release. Milestones have outcomes and no deadlines. See the [design documents](docs/README.md)
and [release process](docs/releases.md#release-process) for implementation and validation.

| Milestone | Release | Outcome |
|---|---|---|
| M0 · Foundations | — | Workspace, CI and contribution rules |
| M1 · Risk prototypes | — | Measurements for the riskiest designs |
| M2 · First Java connection | 0.1.0 | Java 26.1 players join, move and chat |
| M3 · Worlds | 0.2.0 | Vanilla worlds open, generate, save and survive a round trip |
| **[M4 · Overworld Survival](docs/milestones/m4.md)** | **0.3.0** | **Players progress from wood to diamond and share a persistent base** |
| M5 · Bukkit and Paper | 0.4.0 | A fixed set of T1 plugins runs unmodified |
| M6 · Bedrock players | 0.5.0 | Bedrock and Java players share the same world |
| M7 · Dimensions and progression | 0.6.0 | Nether and End travel, advanced progression and bosses |
| M8 · Native plugin API | 0.7.0 | WASM and Java plugins on `harpas:plugin@0.1` |
| M9 · Operations and QoL | 0.8.0 | Hosting providers can deploy and manage Harpas |
| M10 · Networks and newer clients | 0.9.0 | Proxies, proxyless networks and Java 26.2 and 26.3 clients |
| M11 · Modded mode | 0.10.0 | Fabric and NeoForge mods with plugins for both editions |
| M12 · Stability and vanilla coverage | 1.0.0 target | Validated compatibility, stability and support commitments |

See [completed milestones](docs/milestones/completed.md) for the M0–M3 implementation and test history.

## M4 — Overworld Survival (0.3.0)

**Done when** Java 26.1 players can start empty-handed in a new Overworld, progress to diamond tools,
build and farm together, survive the night, fight, use redstone and resume after a server restart.
The [acceptance checklist](docs/milestones/m4.md) defines the scenarios and the evidence needed for release.

Nether and End travel belong to M7. During M4, keep the dimension explicit where world storage and player
state will meet the Bukkit and Bedrock APIs. The 0.3.0 scenarios all run in the Overworld.

## Vanilla coverage across releases

Every newly supported behavior is checked against vanilla under the [parity rules](docs/parity.md).
The [coverage inventory](docs/vanilla-coverage.md) tracks individual cases and gaps across releases.
A missing case blocks a milestone when it prevents a stated outcome. Regressions in supported behavior
still need fixes even when the affected feature lies outside the current milestone.

During M5, expand commands, entities and interactions as real plugins exercise them. During M6, run the
same inventory, container and block scenarios with both editions. Keep extending coverage alongside
later milestones and publish the comparisons and known differences with each release.

## M5 — Bukkit and Paper (0.4.0)

**Done when** a fixed suite of popular T1 plugins runs unmodified, with no setup beyond dropping the jars into
`plugins/`.

- [ ] Choose the T1 plugins and the behaviors to compare with Paper, including commands and permissions
      ([compatibility tiers](docs/jvm.md#compatibility-tiers)).
- [ ] JVM runtime provisioning: detection, pinned download, verification, atomic install, offline install
      ([docs/jvm.md](docs/jvm.md#runtime-provisioning)).
  - [ ] Reuse the provisioned runtime to generate block entity type IDs without a system Java installation,
        including installations that do not yet have the registry.
- [ ] JVM embedding: creation, logic thread attachment, signal handling.
- [ ] Shim core: plugin loading, per-plugin classloaders, `plugin.yml` and `paper-plugin.yml`.
- [ ] Synchronous event dispatch with interest masks; listener priorities; generated executors.
- [ ] Shared-memory entity views and immediate writes.
- [ ] Scheduler (sync and async), with Paper's main-thread rules.
- [ ] Commands and permissions on the shared tree and nodes ([docs/commands.md](docs/commands.md)).
- [ ] Paper APIs selected for T1 (Adventure, Brigadier commands): decide and implement.
- [ ] Folia schedulers on the logic thread.
- [ ] Floodgate API ([docs/jvm.md](docs/jvm.md#floodgate-api)).
- [ ] JVM flags: compact object headers, AOT cache, automatic GC and heap sizing.
- [ ] Plugin compatibility suite in CI, compared against Paper.
- [ ] Publish the shim as a separate GPL-3.0 artifact ([docs/licensing.md](docs/licensing.md)).

## M6 — Bedrock players (0.5.0)

**Done when** Bedrock players from the supported window join without anything installed, play with Java
players, and use clearly less memory and CPU than a proxy setup.

- [ ] NetherNet transport with robustness limits, HTTPS signaling and LAN discovery ([docs/nethernet.md](docs/nethernet.md)).
- [ ] Generated Bedrock codecs for the version window ([docs/versions.md](docs/versions.md#bedrock-window)).
- [ ] Batching and shared compression; encryption is DTLS's ([docs/nethernet.md](docs/nethernet.md)).
- [ ] Xbox Live authentication and Floodgate-compatible identity ([docs/identity.md](docs/identity.md)).
- [ ] Hashed block network IDs and Java-to-Bedrock mappings.
- [ ] Shared chunk encoding, sub-chunk requests, blob cache ([docs/bedrock-interop.md](docs/bedrock-interop.md)).
- [ ] Entities, movement validation, inventories and containers.
- [ ] Chat (mixed model), commands list, forms.
- [ ] Skins in both directions, with a signing service for Java viewers.
- [ ] `[bedrock]` settings, zero cost when disabled.
- [ ] Repeat the M4 shared-base and inventory scenarios with a Java and a Bedrock player
      ([cross-edition validation](docs/bedrock-interop.md#validation)).
- [ ] Benchmark against a proxy setup, recorded in the design document.

## M7 — Dimensions and progression (0.6.0)

**Done when** players can travel from the Overworld to the Nether and the End, complete the boss
encounters and return with their progress intact. Compare the journeys with vanilla and repeat them
with both editions.

- [ ] Generate, load and save Nether and End chunks and entities independently of the Overworld.
- [ ] Enter the Nether by portal, place a block, save, restart and return through the portal. Compare
      arrival dimension and position, the block and the return destination with vanilla.
- [ ] Obtain blaze rods, brew potions, upgrade diamond gear to netherite and locate a stronghold.
- [ ] Enter the End by portal, place a block, save and rejoin there. Compare the arrival platform, saved
      block and player position, then leave through an active exit portal and compare the destination.
- [ ] Complete the Ender Dragon and Wither encounters. Compare boss state, drops and the End exit
      portal with vanilla, including a restart.

## M8 — Native plugin API (0.7.0)

**Done when** plugins written in Rust, Go, TypeScript, Python and Java run on `harpas:plugin@0.1`, and a Kotlin
plugin runs experimentally.

- [ ] Define the scope of `harpas:plugin@0.1` in WIT ([docs/plugin-api.md](docs/plugin-api.md)), including the
      edition-aware API.
- [ ] Wasmtime host: sandbox, memory limits, epoch interruption, capabilities, hot reload.
- [ ] Synchronous base world; async world for I/O.
- [ ] Rust SDK and template, then Go, TypeScript and Python.
- [ ] WIT-to-Java generator and Java SDK on the embedded JVM.
- [ ] Kotlin/Wasm SDK with its Gradle plugin, marked experimental.
- [ ] Per-language hello-world and overhead benchmarks in CI.

## M9 — Operations and QoL (0.8.0)

**Done when** a hosting provider can deploy, monitor and administer Harpas with its usual tools.

- [ ] RCON, Query and the Server Management Protocol with the `harpas:` namespace
      ([docs/operations.md](docs/operations.md)).
- [ ] Prometheus endpoint with names compatible with existing dashboards ([docs/qol.md](docs/qol.md)).
- [ ] Health report, lag-spike monitoring, merged sampling profiler, timings.
- [ ] World pregeneration with pause, resume and trim.
- [ ] Anti-xray ([docs/world.md](docs/world.md#anti-xray)).
- [ ] Paper configuration migration notice.
- [ ] Official container image, health endpoint and hosting panel templates.

## M10 — Networks and newer clients (0.9.0)

**Done when** Harpas works behind Velocity and BungeeCord, forms proxyless networks for both editions, and
accepts Java 26.2 and 26.3 clients.

- [ ] Velocity modern, BungeeGuard and legacy forwarding ([docs/networks.md](docs/networks.md)).
- [ ] `BungeeCord` channel pass-through and Bedrock `Connect` translation.
- [ ] Proxyless network: network table, Ed25519 transfer cookies, Bedrock transfers.
- [ ] Java 26.2 and 26.3 schemas, contributed to minecraft-data ([docs/versions.md](docs/versions.md)).
- [ ] Translation tables for newer Java clients; shared encoding per protocol version.

## M11 — Modded mode (0.10.0)

**Done when** a Fabric or NeoForge 26.x modpack runs with plugins, Java players need only the Harpas client mod,
and Bedrock players need nothing.

- [ ] Mod detection in `mods/`, required mod runtime, version resolution ([docs/mod-support.md](docs/mod-support.md)).
- [ ] Provisioning of Mojang's server and the loader.
- [ ] Companion mod: registries and assets, core API implementation, forwarding.
- [ ] Bedrock translation of mod content, with the translation cache.
- [ ] Harpas client mod for Fabric and NeoForge: handshake, content registration.
- [ ] Coverage suite of popular mods per category.

## M12 — Stability and vanilla coverage (1.0.0 target)

The 0.x releases will inform the [1.0 criteria and support policy](docs/releases.md#10). Before declaring
1.0, agree on the supported gameplay, client versions, plugin APIs and upgrade paths. Validate those
commitments against the parity report, compatibility suites and stability measurements. The exact
thresholds and date remain open.

## Later

- Community adapters and the Harpas client mod's data GUIs beyond the basics
- Account linking between editions
- Custom content for the Rust engine (`content.md`)
- Older Minecraft versions
- Harpas as a proxy for both editions
