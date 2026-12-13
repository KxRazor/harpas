# Harpas backlog

Start with the first available row. Each row is a player goal and may take several pull requests.
The [M4 checklist](docs/milestones/m4.md) defines the release criteria. The [roadmap](ROADMAP.md)
sets the order of later milestones.

## Next work

First establish which steps already work on `main`. Each of the first five checks can start in its
own world. Use the same setup on vanilla 26.1 and Harpas. Reuse the listed tests to locate the first
difference. Choose the player action it blocks as the [scope of the pull request](CONTRIBUTING.md#pull-requests).
Cover the failure with a regression test, complete the related tasks and repeat the action.

For example, one feature in **First farm** could let a player till and hydrate soil, plant wheat,
harvest it and replant the seeds. Check the resulting blocks and inventory together. Eating bread
to restore hunger and breeding cows with wheat are separate features with their own checks.

| Order | Scenario | First result to record | Existing tests to start from |
|---|---|---|---|
| 1 | [Wood to diamond](docs/milestones/m4.md#m41--from-wood-to-diamond) | First blocked step from an empty inventory, or a crafted diamond pickaxe with the same wear after restart | `mining_parity`, `crafting_table_parity`, `furnace_parity` |
| 2 | [First home](docs/milestones/m4.md#m42--a-shared-base) | Both players see the same shelter, lighting, doors and chest contents after reload | `world_loading`, `light_parity`, `chest_parity` |
| 3 | [First farm](docs/milestones/m4.md#m43--a-sustainable-food-supply) | Wheat can be harvested, replanted and made into bread that restores hunger | `random_tick_parity`, `commands_parity` |
| 4 | [First night](docs/milestones/m4.md#m44--day-night-and-creatures) | Record the first hostile encounter, then check [death and respawn](docs/milestones/m4.md#m45--combat-death-and-recovery) | `creature_parity`, `commands_parity` |
| 5 | [Persistent server](docs/milestones/m4.md#m47--multiplayer-and-release) | Two players exchange items, restart and recover the correct inventories and shared storage | `player_inventory_parity`, `item_entity_parity`, `world_loading` |
| 6 | [Working circuits](docs/milestones/m4.md#m46--redstone-in-a-working-base) | Verify a switched lamp and door across a chunk boundary before testing movement and item transfer | `redstone_parity`, `pressure_plate_parity`, `iron_door_parity` |

## Keeping the queue useful

- Record the seed, settings, steps, expected and observed behavior, and test or PR link. If blocked,
  put the smallest reproducible blocker and its dependencies beside the affected row. Independent
  checks can proceed while it is blocked.
- When a run succeeds, link the evidence beside the corresponding [acceptance check](docs/milestones/m4.md)
  and replace the row with the next unchecked part of that stage. The final two-player run depends on
  the progression and shared-base scenarios.
- Record individual behaviors in [vanilla coverage](docs/vanilla-coverage.md) and comparison results
  in [parity](docs/parity.md). If the feature unblocks only part of a scenario, keep its row open
  and record the next blocked action.
- Once the gameplay checks pass, finish [multiplayer and release validation](docs/milestones/m4.md#m47--multiplayer-and-release).
