# Vanilla gameplay coverage

This inventory records individual behaviors on `main`. A check covers only the cases described in its
entry. [Parity](parity.md#coverage) records what the comparisons measure and where Harpas still differs.
See the [completed milestones](milestones/completed.md) for networking, world generation and storage.

The [M4 scenarios](milestones/m4.md) define what blocks 0.3.0. Open entries here can span several releases.
When a scenario needs part of an entry, schedule that part in the [backlog](../BACKLOG.md) and keep the
remaining cases here. Add evidence to the relevant section as support grows.

## Blocks and mining

- [x] Breaking blocks in Creative: reach and height checks, the fluid left behind, heightmaps, block
      entities, saving, block changes sent to the players who have the chunk, world events and
      acknowledgements.
- [x] Breaking blocks in Survival, with each block's destroy speed and the destroy progress others see.
- [x] Wooden and stone pickaxes use block tags for mining speed and harvest tier. Tool wear persists with
      the inventory. Stone, coal, iron and other representative blocks are compared with vanilla (`mining_parity`).
- [x] Iron pickaxes harvest diamond, gold and redstone ore, with speed, harvest eligibility and wear
      compared with vanilla (`mining_parity`).
- [x] Diamond pickaxes harvest obsidian. Mining speed, harvest eligibility and wear are compared with
      vanilla (`mining_parity`), and the Survival test checks that wear persists on reconnect.
- [x] Gold and netherite pickaxes: compare mining speed, harvest eligibility, progress and wear with
      vanilla across representative blocks (`mining_parity`).
- [x] All six shovel materials: compare mining speed, harvest eligibility, progress and wear with
      vanilla on shovel blocks and unrelated blocks (`mining_parity`).
- [x] All six axe materials: compare mining speed, harvest eligibility, progress and wear with vanilla
      on axe blocks and unrelated blocks (`mining_parity`).
- [ ] Mining with the remaining tool types, enchantments and player effects.
- [x] Shape updates: the neighbors of a changed block take their new shapes in vanilla's order, and those
      that can no longer stand break, with the rules ported for world generation.
- [x] Neighbor updates (`neighborChanged`) in vanilla's order, which liquids react to.
- [ ] The other blocks that react to their neighbors, with redstone.
- [x] Placing blocks from the Creative inventory and the hotbar (`BlockItem.place`), for blocks without
      properties, pillars, slabs, stairs, blocks that face the player and connecting blocks.
- [ ] The placements of the other blocks, and clicks on blocks that react to being used.
- [x] Water and lava buckets take the source a player looks at, also from waterlogged blocks and bubble
      columns, and empty beside the block looked at or into a waterloggable block (`BucketItem.use`). The
      water two Java players see flow and drain, the lava left to settle, its light and the buckets are
      compared with vanilla before and after a restart (`shelter_parity`).
- [x] Scheduled ticks in vanilla's order (`LevelTicks`), saved with their chunks, and the fluid ticks of
      water and lava flowing, falling into holes and hardening into obsidian, cobblestone, stone and basalt.
- [x] Redstone lamp ticks run before fluid ticks and keep their remaining delay across a chunk reload.
- [ ] Run ticks for the remaining block types. Their saved tick entries are preserved.

### Random ticks

- [x] Run `random_tick_speed` random blocks per section in the chunks within 128 blocks of a player, with
      vanilla's block picker, and grow sugar cane up to three blocks. Saved columns are compared with vanilla
      after a Java client stands nearby (`random_tick_parity`).
- [x] Wheat, carrots, potatoes and beetroots grow in raw light of 9 or more, faster on moist farmland and
      slower beside crops of their kind, until they ripen (`random_tick_parity`).
- [x] Cactus ages and grows up to three blocks, with a chance of a flower at age 8, and kelp grows into the
      water above it, the old tip becoming a kelp plant (`random_tick_parity`).
- [ ] The other randomly ticking blocks and fluids, and ice and snow from precipitation.

## Lighting

See the [engine design](engine-core.md) for the order of changes within a tick.

- [x] Light chunks again on the workers when a block changes its light within 15 blocks of them, write the new
      light into their sections, save it, and send it to the players at whose view's edge each chunk is. A
      chunk saved before it is lit again is saved without `isLightOn`, so that vanilla lights it.
- [x] Players track the chunks within their view distance of the 5×5 chunks around them, including the ring
      adjacent to the view's border (`ChunkTrackingView`): 7×7 chunks at a view distance of 2. The chunks two
      Java players hold, and the light sent to the one at whose view edge a torch is lit, are compared with
      vanilla (`shelter_parity`).
- [x] Torches, soul torches and copper torches place on floors and walls from a Java client, break with
      their support and drop like their standing form, as wall signs, banners, heads and coral fans also do.
      The block light they leave in the saved chunks and send to a rejoining player after a restart is
      compared with vanilla (`shelter_parity`).
- [ ] Compare the timing of light updates against vanilla's light engine.

## Redstone and block events

- [x] A lever directly beside a lamp powers it immediately. After power is removed the lamp turns off
      four game ticks later, including after a save and reload (`lever_lamp_delay_survives_reload`).
- [x] A lever powers lamps through the conducting block it is attached to. Stone conducts, glass does
      not, and removing the powered lever leaves the same four-tick delay across a save and reload
      (`lever_lamp_delay_survives_reload`).
- [x] Redstone dust placed on supported, level surfaces carries lever power across loaded chunk borders.
      Wire states, the fifteen-block reach, breaking wire or its support, stacked lamps, and the lamp's
      four-tick turn-off delay are compared with vanilla (`flat_wire_powers_a_lamp_across_a_chunk_border`).
      Engine tests cover switching isolated dust between a cross and a dot, and restoring the correct
      power when an affected neighboring chunk reloads.
- [x] Redstone dust crosses one-block steps between loaded chunks. The wire arms, power in both directions
      on stone and only uphill on glass, cutting and restoring the connection with a block above the lower
      wire, and the four-tick lamp delay are compared with vanilla (`wire_powers_a_lamp_up_and_down_a_step`).
- [x] Floor and wall redstone torches invert the signal from their support after two game ticks. Dust,
      power through the block above, loss of support and lamp timing are compared with vanilla
      (`redstone_torches_invert_with_a_two_tick_delay`), with both pending torch ticks reloaded in Harpas.
- [x] A redstone torch burns out after eight turn-offs within 60 game ticks and retries after 160.
      The rapid-switching and recovery sequence and the 60/61-tick cutoff are compared with vanilla
      (`redstone_parity`).
- [x] Redstone repeaters send power in one direction and cycle through four delays when clicked.
      Compare all four delays, short pulses, locking by another repeater, and pending ticks
      across a save and reload (`redstone_parity`).
- [x] Redstone comparators compare or subtract side power and can read a simple chest directly
      or through one conducting block. Output strengths, two-tick updates and pending ticks
      across a save and reload are compared with vanilla (`redstone_parity`).
- [x] Stone buttons attach to floors, walls and ceilings. A click powers nearby dust and the
      support for 20 game ticks. Repeated clicks and the remaining delay across a save and reload
      are compared with vanilla (`stone_button_parity`).
- [x] Wooden buttons send a 30-game-tick pulse when clicked. Repeated clicks and the saved delay
      are compared with vanilla (`stone_button_parity`). Activation by projectiles is pending.
- [x] Stone pressure plates power redstone when a player or a supported mob stands on them.
      Pig activation, dropped items, the 20-tick occupancy check and the saved delay across a chunk reload
      are compared with vanilla (`pressure_plate_parity`).
- [x] Wooden pressure plates also detect dropped items. Item activation, the 20-tick recheck and
      release after reloading a pending tick are compared with vanilla (`pressure_plate_parity`).
- [x] Light and heavy weighted pressure plates count entities and recheck every 10 game ticks.
      Direct and conducted signal strength, stacked items and pending rechecks across a chunk reload
      are compared with vanilla (`pressure_plate_parity`).
- [x] Observers detect changes in front and emit a two-game-tick pulse out the back after two game
      ticks. Compare a pulse across a chunk border, conducted power and pending ticks after a reload
      (`redstone_parity`).
- [x] Iron trapdoors take their orientation, half and initial power from placement and open and close with
      redstone. Java client placement, clicks, and lever and pressure plate signals across chunk borders
      are compared with vanilla (`iron_trapdoor_parity`).
- [x] Iron doors place both halves with the same facing, hinge and initial power. Power at either height
      opens them. Java placement, clicks and removal of a half or its support are compared with vanilla
      (`iron_door_parity`).
- [x] Hand-openable doors and trapdoors (wooden and copper variants) place, pair hinges across door types,
      toggle by hand from either half without consuming held items, allow sneak-placing against them, react
      to redstone and preserve manual overrides while powered, schedule water ticks when waterlogged, and
      drop once on Survival removal or none in Creative. Two-player shelter placement, use and Survival
      removal (planks, stone, stairs, double slabs, glass, fence, doors and trapdoors) are compared with
      vanilla (`shelter_parity`).
- [x] Note blocks take their instrument from the block below or a head above, and play through block
      events queued for their phase of the tick. Placement, tuning clicks, redstone power and hits in
      Survival are compared with vanilla, sounds and block events included (`note_block_parity`).

## Items and containers

- [x] The item registry, item stacks, and the player's inventory menu in Creative, with its changes sent to
      the client.
- [x] Player inventory persistence: main inventory, hotbar, armor, offhand and selected slot loaded and
      saved in vanilla player data on workers, on autosave, departure and shutdown; latest snapshots on
      rapid reconnects, preserved unrelated NBT and backup recovery. Players always receive their selected
      hotbar slot on join, including slot 0. The supported item components and saved inventory/equipment
      format are compared with vanilla (`player_inventory_parity`), and the full Survival progression from
      an empty inventory through obsidian and server restart is compared on the network (`progression_parity`).
- [x] Block loot tables, evaluated as vanilla does for a broken block, drawing from the world's random
      sequences.
- [x] Clicks in the inventory menu in Survival, every click type, and the 2x2 crafting grid with the shaped
      and shapeless recipes of the vanilla data pack.
- [x] Crafting tables: opening the 3x3 menu, shaped and shapeless recipes, clicks and shift-crafting,
      synchronized inventory slots, and returning ingredients when the menu closes or the table is no
      longer reachable; native recipe and shift-click comparisons (`crafting_table_parity`).
- [x] Simple chests: placement, opening a shared 27-slot menu, item drops on breaking, and vanilla-compatible
      contents saved in Anvil. Shift-click transfers and the saved chest block entity are checked against
      vanilla (`chest_parity`).
- [x] Double chests: pairing by placement, a shared 54-slot menu, and separating on break with the other
      half's items intact. Slot order, shift-click transfers and Anvil storage are compared with vanilla
      across a chunk boundary (`chest_parity`).
- [x] Dungeon chests roll their loot on first opening and save the resulting slots in Anvil. The item stacks,
      enchanted books and slot order are compared with vanilla for eight seeds (`chest_parity`).
- [x] Breaking an unopened dungeon chest rolls and drops its contents. The dropped stacks are compared against
      vanilla with a saved loot seed and with the world's random sequence (`chest_parity`).
- [x] Desert pyramid chests roll their loot when opened or broken unopened. Menu slots, saved contents and
      dropped stacks match vanilla, including enchanted books and Dune armor trim templates (`chest_parity`).
- [x] Buried treasure chests roll their loot when opened or broken unopened, including hearts of the sea and
      potions of Water Breathing. Menu slots, saved contents and dropped stacks match vanilla (`chest_parity`).
- [x] Shipwreck treasure chests roll their loot when opened or broken unopened. Menu slots, saved contents
      and dropped stacks match vanilla, including Coast armor trim templates and nautilus armor (`chest_parity`).
- [x] Shipwreck supply chests roll their loot when opened or broken unopened. Menu slots, saved contents
      and dropped stacks match vanilla, including suspicious stew effects and enchanted leather armor (`chest_parity`).
- [x] Shipwreck map chests roll their loot when opened or broken unopened. The buried treasure target, initial
      coastline preview, saved map data and named empty map fallback are compared with vanilla (`chest_parity`).
- [x] Small and big ocean ruin chests roll their loot when opened or broken unopened. Only chests whose loot
      includes the treasure map search for buried treasure and take a map ID. Menu slots, saved contents,
      dropped stacks and map data match vanilla (`chest_parity`).
- [x] Normal furnaces open a three-slot menu, smelt on the game tick, and save their slots and timers in Anvil.
      Fuel values, blocked output and resumed iron smelting are compared with vanilla (`furnace_parity`).
- [ ] The other chest loot tables, containers and recipe types, furnace experience and recipe-book placement.
- [ ] Data components, which loot functions copy into items and conditions read, and the other loot tables.

## Java Play packets

The last 21 packets from M2 include [hand-written types](protocol-codecs.md#hand-written-exceptions)
for item stacks, their 110 components, entity metadata, particles and the command tree, plus debug subscriptions.

- [x] Item stacks, with their component values kept as bytes, and Set Container Content, Set Container Slot
      and Set Creative Mode Slot.
- [x] Set Entity Metadata, with the serializers item entities use.
- [x] Click Container, with stacks hashed as the client predicts them, and Set Cursor Item.
- [x] Saved-NBT/network conversion for 29 item component values, including damage, names, lore, custom
      data, enchantments, stored enchantments, potion contents without custom effects and suspicious stew
      effects, map decorations, and removed components. Unsupported values are refused without overwriting the player's data.
- [x] The Commands packet encodes the permission-filtered Brigadier tree sent to Java players.
- [x] Level Particles carries the type ID and its options as wire bytes. Sword sweep particles are compared
      with vanilla (`sweeping_attacks_match_vanilla`).
- [ ] The remaining data component values, particle options, the other serializers, and the other 13 packets.

## Entity physics and persistence

- [x] Entity storage as the design describes, and item entities: gravity, collisions with blocks, friction,
      floating, burning in lava, merging and despawning, sent to the players who see them, and dropped by
      players.
- [x] Block drops from the vanilla block loot tables, and players picking items up.
- [x] Item entity persistence: stacks and supported components, UUIDs, movement, age and pickup delay
      survive autosave, chunk unload and shutdown in vanilla entity regions. Other saved entities keep
      their NBT. The format round trip is compared with vanilla (`item_entity_parity`).
- [x] Saved adult pigs load from Overworld entity regions and appear to Java players tracking their chunk.
      UUID, position, rotation, health and appearance are compared with vanilla through a save and reopen
      (`saved_adult_pig_matches_vanilla`). Engine tests cover tracking changes and chunk unload and reload.
- [x] Saved adult pigs fall and land on solid ground, with motion sent to Java viewers
      (`falling_adult_pig_matches_vanilla`). A pig that crosses a chunk boundary saves in its new chunk
      and reloads once. Pigs with `NoAI` remain suspended in air as in vanilla.
- [x] A saved adult cow can be tracked and punched in Java Survival. Health persists across a restart,
      and a lethal hit rolls the cow loot table (`saved_cow_combat_and_drops_match_vanilla`).
- [ ] The other entity types and their persistence.

## Mob AI and spawning

- [x] Saved adult cows follow nearby players holding wheat on open, flat ground. A Java Survival client
      compares approach and stopping after a hotbar switch with vanilla (`saved_cow_follows_wheat_matches_vanilla`).
- [x] A saved adult cow follows wheat around a two-block-high wall on flat ground and stops pursuing when
      the player hides the wheat, compared with vanilla (`saved_cow_walks_around_a_wall_matches_vanilla`).
- [x] A saved adult cow jumps up a dry one-block step to follow wheat and stops pursuing when it is hidden.
      The jump, landing and saved position are compared with vanilla (`saved_cow_jumps_up_a_step_matches_vanilla`).
- [x] A saved adult cow walks down a dry one-block step to follow wheat. The drop, landing, stopping when
      the wheat is hidden and position after restart are compared with vanilla (`saved_cow_walks_down_a_step_matches_vanilla`).
- [x] A saved adult cow follows wheat across a dry one-block-deep trench between banks at the same height.
      The descent, jump back up, stopping when the wheat is hidden and position after restart are compared
      with vanilla (`saved_cow_crosses_a_dry_trench_matches_vanilla`).
- [x] A saved adult cow walks down dry ledges two or three blocks high to follow wheat. The fall, landing,
      stopping when the wheat is hidden and position after restart are compared with vanilla
      (`saved_cow_walks_down_larger_steps_matches_vanilla`).
- [x] A saved adult cow swims across a one-block-deep trench of still water and climbs onto the far bank
      to follow wheat, even with a longer dry route. Both courses and the position after restart are compared
      with vanilla. The test also checks that the cow stops when the wheat is hidden in Harpas
      (`saved_cow_swims_across_a_shallow_trench_matches_vanilla`).
- [ ] Navigation across other height changes, deep or flowing water and other liquids, broader obstacle
      parity and other animal goals.
- [x] Temperate adult cows spawn naturally on grassy plains in the Overworld. The comparison uses fixed
      platforms in clear daylight, with darkness and the creature cap checked separately
      (`natural_cows_spawn_on_grass_matches_vanilla`).
- [ ] Natural spawning in other biomes, other species, local creature caps and exact pack distribution.

## Combat and survival

- [x] Java Survival fall damage on ordinary terrain, saved health on reconnect, and death and respawn at the
      Overworld spawn. Safe, damaging and lethal falls and Creative immunity are compared with vanilla
      (`fall_damage_and_respawn_match_vanilla`).
- [x] Java Survival sprinting spends saturation and food, apples can be eaten from either hand, and natural
      regeneration uses the saved world rule. Hunger, saturation, exhaustion and the regeneration timer persist.
      Sprinting, cancelled and completed apple use, reconnects and both food-based regeneration rates are
      compared with vanilla (`food_and_natural_regeneration_match_vanilla`).
- [x] Java Survival starvation uses the saved food timer and the world's difficulty. The first hit after a
      reconnect, the health thresholds, Peaceful food recovery and death and respawn on Hard are compared with
      vanilla (`starvation_matches_vanilla`).
- [x] Basic foods use the locally generated item defaults for nutrition, saturation and use duration. Bread,
      steak and dried kelp are compared with vanilla, including the inventory on reconnect
      (`food_and_natural_regeneration_match_vanilla`).
- [x] Mushroom stew, rabbit stew and beetroot soup return a bowl when eaten. Bowls from either hand,
      cancelling use and the inventory on reconnect are compared with vanilla
      (`food_and_natural_regeneration_match_vanilla`).
- [x] Rotten flesh and raw chicken can apply Hunger from their default item components. Applying the
      effect, reconnecting, expiry and the resulting exhaustion are compared with vanilla
      (`food_hunger_effect_matches_vanilla`).
- [x] Spider eyes and poisonous potatoes can apply Poison from their default item components. Effect
      application, magic damage, reconnecting, expiry and the health limit are compared with vanilla
      (`food_poison_matches_vanilla`).
- [x] Pufferfish apply Poison II, Hunger III and Nausea together. Effect packets, remaining durations on
      reconnect and the Poison II damage interval are compared with vanilla (`food_pufferfish_matches_vanilla`).
- [x] Normal golden apples can be eaten at full hunger and grant Regeneration II and Absorption. Healing,
      absorbed fall damage, eating again, reconnecting and expiry are compared with vanilla
      (`food_golden_apple_matches_vanilla`).
- [x] Enchanted golden apples grant Regeneration II, Resistance, Fire Resistance and Absorption IV at full
      hunger. Fall damage, lava and the fire it leaves, expiry and reconnects are compared with vanilla
      (`food_enchanted_golden_apple_matches_vanilla`).
- [x] Suspicious stew can be eaten at full hunger, returns a bowl and applies the supported effects stored on
      the stack. Regeneration and Poison are compared with vanilla, including both hands and reconnects
      (`food_suspicious_stew_matches_vanilla`).
- [x] Milk can be drunk from either hand at full hunger. A finished drink returns an empty bucket and
      clears active status effects, including Absorption hearts. Cancellation, effect removal and
      reconnecting are compared with vanilla (`milk_bucket_matches_vanilla`).
- [x] Honey bottles can be drunk from either hand at full hunger. A finished drink restores food and
      saturation, returns a glass bottle and removes Poison while keeping Absorption. Use duration,
      cancellation and reconnecting are compared with vanilla (`honey_bottle_matches_vanilla`).
- [x] Normal, extended and stronger Regeneration potions read their variant from the held stack and return
      a glass bottle. Both hands, full hunger, cancellation, the healing interval and remaining effect
      duration on reconnect are compared with vanilla (`regeneration_potions_match_vanilla`).
- [x] Java Survival players can punch each other with an empty main hand. Reach, damage, knockback, a
      rapid repeat attack and a player-attributed death are compared with vanilla
      (`bare_hand_combat_matches_vanilla`).
- [x] Java Survival players can punch saved adult pigs. Range, damage, knockback, rapid repeat hits,
      death and health across restarts are compared with vanilla (`bare_hand_pig_combat_matches_vanilla`).
- [x] Java Survival players can fight with swords. The locally generated item defaults supply attack damage,
      attack speed and durability. Wooden and iron swords are compared with vanilla for damage, recharge,
      switching the held item and saved wear (`sword_combat_matches_vanilla`).
- [x] Unenchanted armor reduces Java Survival melee damage between players and wears on impact. Health,
      chestplate breakage, the armor bar and saved equipment are compared with vanilla for unarmored, iron
      and diamond defenders (`armored_combat_matches_vanilla`).
- [x] Protection on equipped armor reduces melee damage between Java Survival players. The combined level,
      reduction limit, breakage on impact and interaction with Resistance and Absorption are compared with
      vanilla (`protection_matches_vanilla`).
- [x] Sharpness on the main-hand sword increases Java Survival melee damage before armor mitigation.
      Levels I and V are compared with vanilla for full and partial charge against unarmored players and
      players wearing iron chestplates (`sharpness_matches_vanilla`).
- [x] Charged punches and sword strikes can critically hit while falling in Java Survival. Damage and
      the critical animation are compared with vanilla, including sprinting, partial charge, disabled fall
      damage and Sharpness against armor (`critical_hits_match_vanilla`).
- [x] Charged punches and sword strikes while sprinting add knockback in the attacker's facing direction
      and end the sprint in Java Survival. The defender's velocity, attack charge and sprint state are
      compared with vanilla (`sprint_knockback_matches_vanilla`).
- [x] Knockback I and II on the main-hand sword add push at full and partial charge in Java Survival.
      Velocity, sprint cancellation, damage immunity and an enchanted offhand sword are compared with
      vanilla (`knockback_enchantment_matches_vanilla`).
- [x] Fire Aspect on the main-hand sword ignites Java Survival players after a successful hit. Both
      levels, a hit rejected during damage immunity and Fire Resistance are compared with vanilla
      (`fire_aspect_matches_vanilla`).
- [x] Shields raised in either hand block sword strikes from the front in Java Survival. Frontal blocks,
      rear hits, health, defender knockback, Fire Aspect, shield breakage and saved wear are compared with
      vanilla (`shield_blocking_matches_vanilla`).
- [x] Axes use their own attack damage, speed and wear, and disable a raised shield for five seconds
      when it blocks an axe strike. Wooden and iron axes at full and partial charge, shields in both
      hands, cooldown expiry and saved wear are compared with vanilla (`axe_combat_matches_vanilla`).
- [x] A charged grounded sword strike can sweep nearby players for one base damage point and extra knockback.
      Target bounds, reach, movement, partial charge, sprinting, critical hits and the sound and particles
      are compared with vanilla (`sweeping_attacks_match_vanilla`).
- [x] Sweeping Edge I–III on the attacking sword add a share of the attack's charged base damage to the
      sweep. Health of both targets, Sharpness on the same sword, Sweeping Edge in the offhand and a hit
      during an equipment change are compared with vanilla (`sweeping_attacks_match_vanilla`). An engine
      test checks which level applies before and after the equipment tick.
- [x] Adult pigs killed by a bare-hand attack drop raw porkchops from the locally installed vanilla loot
      table. The count, pickup, saved inventory, saved entities and `minecraft:mob_drops` are compared with
      vanilla (`bare_hand_pig_loot_matches_vanilla`). An engine test checks that only the lethal hit drops
      loot and that one stack reloads after a save during the death animation.
- [x] Unenchanted swords can strike saved adult pigs in Java Survival. The parity test compares full and
      partial damage, rapid repeats, saved wear and the raw porkchops from a lethal hit using wooden and
      iron swords (`sword_pig_combat_matches_vanilla`).
- [x] Looting I–III on the main-hand sword increase the raw porkchop count from adult pigs. The exact
      sequence of drops and their pickup are compared with vanilla for each level, an unenchanted sword,
      Looting in the offhand and `minecraft:mob_drops` disabled (`pig_looting_matches_vanilla`).
- [ ] Loot from other mobs, experience, other weapons and enchantments against mobs, sword sweeps with
      mobs, and combat with other mob types.

## Commands

Console and Java commands share the [Brigadier tree and permission checks](commands.md).

- [x] `list`, `list uuids` and `seed` use one tree for the console and Java clients. The command nodes,
      suggestions, replies and operator level required for `seed` are compared with vanilla (`commands_parity`).
- [x] `gamemode` changes a connected player's mode from the console or Java. Level 2 permissions, player
      selectors, live abilities and player list updates are compared with vanilla (`commands_parity`).
- [x] The current and previous game modes persist in vanilla player data across reconnects and restarts.
      Play Login, abilities and the player list reflect the saved mode or `force-gamemode`
      (`commands_parity`).

## Server access

- [x] Whitelist, player and IP bans and operators from vanilla's `whitelist.json`, `banned-players.json`,
      `banned-ips.json` and `ops.json`: checked at login in vanilla's order, managed by their commands, and
      operators bypassing `max-players` as in vanilla ([operations.md](operations.md)).
  - [x] The four files loaded and written back at startup as vanilla writes them, and logins checked in vanilla's
        order with its messages: player bans, the whitelist that operators skip, IP bans, then `max-players`,
        which operators with `bypassesPlayerLimit` skip. Logins and files are compared with vanilla on the
        network (`access_list_parity`).
  - [x] `whitelist list`, `whitelist on` and `whitelist off` run from the console and Java clients with operator
        level 3. The setting persists across restarts and `enforce-whitelist` disconnects unlisted players
        when the whitelist is enabled (`commands_parity`).
  - [x] `whitelist add`, `whitelist remove` and `whitelist reload` manage `whitelist.json` from the console
        and Java clients. Profile lookups use `usercache.json`, Mojang and the offline UUID fallback.
        Permission-filtered arguments, suggestions, saved entries and enforcement are compared with vanilla
        (`commands_parity`).
  - [x] `ban` and `pardon` manage `banned-players.json` from the console and Java clients. Bans disconnect
        connected targets and survive restarts. Commands, saved entries and new logins are compared with
        vanilla (`commands_parity`, `access_list_parity`).
  - [x] `ban-ip` and `pardon-ip` manage `banned-ips.json` from the console and Java clients. IP bans
        disconnect players at the address and survive restarts. `banlist` shows player and IP bans together
        or by type. The tree, replies, saved entries and login results are compared with vanilla
        (`commands_parity`).
  - [x] `op` and `deop` manage `ops.json` from the console and Java clients. Connected targets receive their
        new operator level and command tree, and commands use the new permissions during the same session.
        Grants, revocations and whitelist enforcement after `deop` are compared with vanilla (`commands_parity`).

## Datapacks

- [x] Override one vanilla crafting recipe by ID in a world datapack. Compare the output and ingredient
      consumption with vanilla, then disable the pack and verify the original recipe after reload. New packs
      in `world/datapacks/` load automatically and the selection persists in `level.dat`; the pack is disabled
      in `level.dat` and the servers restarted, since `datapack` and `reload` are not ported yet
      (`datapack_parity`).

## Further coverage

The [roadmap](../ROADMAP.md) assigns dimension travel and bosses to M7. Other extensions can land
alongside any milestone. Examples include projectile activation of wooden buttons, additional analog
sources for comparators, more food effects, structure-specific mobs and spawners, archaeology, chest
minecarts, additional commands and live datapack reloads. Check the [known differences](parity.md#known-differences)
before choosing a case.
