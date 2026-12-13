//! Using an item on a block, as vanilla's `handleUseItemOn`, `ServerPlayerGameMode.useItemOn` and
//! `BlockItem.place` do it, and the Creative inventory.
//!
//! A block item places its block next to the clicked face, or in the clicked block when that block can be
//! replaced. The block takes the state vanilla gives it for that placement (`getStateForPlacement`), must survive
//! where it is placed and leave the players' boxes clear, and is set with neighbor and shape updates. Whatever
//! happens, the clicked block and the one beside the clicked face are sent back, which corrects the client's
//! prediction, and the click is acknowledged.
//!
//! The placements ported so far are those of blocks without properties, of pillars (their axis follows the
//! clicked face), slabs (a second slab of the same kind makes a double slab), stairs, blocks that face the
//! player (furnaces, carved pumpkins, glazed terracotta, looms and stonecutters), and fences, walls, panes and
//! bars, which connect to their neighbors, and chests. Crafting tables, chests and furnaces open a menu
//! when used. Other interactive blocks, placement sounds and the message at the top of the world remain.

use harpas_core::block::block_states;
use harpas_core::block_behavior::{Face, block_behavior};
use harpas_core::item::items;
use harpas_worldgen::BlockGetter;
use harpas_worldgen::shape_update::{Direction, supports_face_attachment, supports_torch};

use crate::block::{self, BlockPos};
use crate::block_menu::Backing;
use crate::chest::{self, CHEST, Chest};
use crate::fluid::{FluidState, FluidType};
use crate::furnace::{FURNACE, Furnace};
use crate::inventory::{self, ItemStack};
use crate::item_data::ItemCodec;
use crate::neighbor::step;
use crate::note_block::NOTE_BLOCK;
use crate::redstone::{self, COMPARATOR, LAMP, LEVER, OBSERVER, REPEATER, TORCH, WALL_TORCH, WIRE};
use crate::world::World;
use crate::{Game, neighbor, player};

/// What a click with an item did (`InteractionResult`): only a placement consumes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Placed {
    Yes,
    No,
}

enum SharedSlots {
    Chest(Chest, Vec<ItemStack>),
    Furnace(Furnace),
}

impl SharedSlots {
    fn items(&self) -> &[ItemStack] {
        match self {
            Self::Chest(_, items) => items,
            Self::Furnace(furnace) => &furnace.slots,
        }
    }
}

fn direction(face: Face) -> Direction {
    match face {
        Face::Down => Direction::Down,
        Face::Up => Direction::Up,
        Face::North => Direction::North,
        Face::South => Direction::South,
        Face::West => Direction::West,
        Face::East => Direction::East,
    }
}

/// The horizontal direction a player with `yaw` faces (`Direction.fromYRot`).
fn horizontal_direction(yaw: f32) -> Direction {
    let index = (f64::from(yaw) / 90.0 + 0.5).floor() as i32 & 3;
    [
        Direction::South,
        Direction::West,
        Direction::North,
        Direction::East,
    ][index as usize]
}

/// The state with some properties set to other values.
pub(crate) fn with(state: u32, changes: &[(&str, &str)]) -> u32 {
    let states = block_states();
    let Some((name, properties)) = states.properties(state) else {
        return state;
    };
    let properties = properties.into_iter().map(|(key, value)| {
        changes
            .iter()
            .find(|(k, _)| *k == key)
            .map_or((key, value), |&(k, v)| (k, v))
    });
    states
        .state(name, properties)
        .map_or(state, |(state, _)| state)
}

pub(crate) fn property(state: u32, key: &str) -> Option<&'static str> {
    block_states()
        .properties(state)?
        .1
        .into_iter()
        .find(|(k, _)| *k == key)
        .map(|(_, value)| value)
}

/// The blocks that react to being used, which a click opens, toggles or changes instead of placing against:
/// those with a block entity, and the others vanilla gives a use.
fn reacts_to_use(state: u32) -> bool {
    if block_behavior().has_block_entity(state) {
        return true;
    }
    let Some(name) = block_states().name(state) else {
        return false;
    };
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    (name.ends_with("_door") && name != "iron_door")
        || (name.ends_with("_trapdoor") && name != "iron_trapdoor")
        || name.ends_with("_fence_gate")
        || name.ends_with("_button")
        || name.ends_with("anvil")
        || name.ends_with("cake")
        || matches!(
            name,
            "lever"
                | "repeater"
                | "comparator"
                | "note_block"
                | "crafting_table"
                | "grindstone"
                | "stonecutter"
                | "loom"
                | "cartography_table"
                | "smithing_table"
                | "respawn_anchor"
                | "composter"
                | "cauldron"
                | "water_cauldron"
                | "lava_cauldron"
                | "powder_snow_cauldron"
                | "dragon_egg"
                | "pumpkin"
                | "sweet_berry_bush"
                | "cave_vines"
                | "cave_vines_plant"
                | "flower_pot"
                | "tnt"
        )
        || name.starts_with("potted_")
}

/// The block an item places, when it is a block item whose placement is ported: the item and the block have the
/// same name except for redstone dust, which places wire.
fn placed_block(stack: &ItemStack) -> Option<u32> {
    let name = stack.name()?;
    if name == "minecraft:redstone" {
        return block_states().default_state(WIRE);
    }
    block_states().default_state(name)
}

/// The wall variant a torch item places against a side (`StandingAndWallBlockItem`).
fn wall_torch(name: &str) -> Option<&'static str> {
    match name {
        TORCH => Some(WALL_TORCH),
        "minecraft:torch" => Some("minecraft:wall_torch"),
        "minecraft:soul_torch" => Some("minecraft:soul_wall_torch"),
        "minecraft:copper_torch" => Some("minecraft:copper_wall_torch"),
        _ => None,
    }
}

/// Where and against what a block is placed (`BlockPlaceContext`).
struct Context {
    face: Direction,
    replace_clicked: bool,
    /// Where the click hit, in the world.
    location: [f64; 3],
    /// Where the block is placed (`getClickedPos`).
    pos: BlockPos,
    /// The player's horizontal direction.
    facing: Direction,
    yaw: f32,
    pitch: f32,
    secondary_use: bool,
}

impl Context {
    /// Whether the click was in the upper half of the block the block is placed in.
    fn upper_half(&self) -> bool {
        self.location[1] - f64::from(self.pos.y) > 0.5
    }

    /// Directions in order of how closely they match the player's look direction.
    fn look_directions(&self) -> [Direction; 6] {
        let (yaw_sin, yaw_cos) = self.yaw.to_radians().sin_cos();
        let (pitch_sin, pitch_cos) = self.pitch.to_radians().sin_cos();
        let [look_x, look_y, look_z] = [-yaw_sin * pitch_cos, -pitch_sin, yaw_cos * pitch_cos];
        let score = |direction: Direction| {
            let [x, y, z] = direction.offset();
            x as f32 * look_x + y as f32 * look_y + z as f32 * look_z
        };
        let mut directions = Direction::ALL;
        directions.sort_by(|&a, &b| score(b).total_cmp(&score(a)));
        directions
    }

    /// When placing against a face, its support takes precedence over where the player is looking.
    fn support_directions(&self) -> [Direction; 6] {
        let mut directions = self.look_directions();
        if !self.replace_clicked {
            let support = self.face.opposite();
            let index = directions.iter().position(|&dir| dir == support).unwrap();
            directions[..=index].rotate_right(1);
        }
        directions
    }
}

/// `BlockState.canBeReplaced(BlockPlaceContext)`: a replaceable block, unless the stack is its own item; a slab
/// by a slab of its kind on its open half.
fn can_be_replaced(
    state: u32,
    item: u32,
    face: Direction,
    location: [f64; 3],
    at: BlockPos,
    clicked: bool,
) -> bool {
    let states = block_states();
    let name = states.name(state).unwrap_or_default();
    let same_item = items().id(name) == Some(item);
    if name.ends_with("_slab") && property(state, "type").is_some() {
        let kind = property(state, "type");
        if kind == Some("double") || !same_item {
            return false;
        }
        if clicked {
            let upper = location[1] - f64::from(at.y) > 0.5;
            let horizontal = !matches!(face, Direction::Up | Direction::Down);
            return if kind == Some("bottom") {
                face == Direction::Up || (upper && horizontal)
            } else {
                face == Direction::Down || (!upper && horizontal)
            };
        }
        return true;
    }
    block_behavior().can_be_replaced(state) && !same_item
}

impl Game {
    /// A click with an item on a block (`handleUseItemOn`).
    pub(crate) fn use_item_on(
        &mut self,
        index: usize,
        off_hand: bool,
        pos: BlockPos,
        face: Face,
        cursor: [f32; 3],
        sequence: i32,
    ) {
        if !self.players[index].acknowledge_block_changes(sequence) {
            return;
        }
        let state = &self.players[index];
        let range = state.block_interaction_range() + 1.0;
        if pos.distance_squared(state.eye_position()) < range * range {
            let inside = cursor
                .iter()
                .all(|c| (f64::from(*c) - 0.5).abs() < 1.000_000_1);
            if inside {
                if pos.y <= block::MAX_Y
                    && self.players[index].awaiting_teleport.is_none()
                    && !self.spawn_protects(index, pos)
                {
                    self.players[index].pending_map_chest = None;
                    self.use_item_on_block(index, off_hand, pos, face, cursor);
                }
                self.send_block(index, pos);
                self.send_block(index, step(pos, direction(face)));
            } else {
                log::warn!(
                    "Rejecting UseItemOnPacket from {}: Location too far away from hit block {pos:?}.",
                    self.players[index].player.profile.name
                );
            }
        }
    }

    /// `ServerPlayerGameMode.useItemOn`.
    fn use_item_on_block(
        &mut self,
        index: usize,
        off_hand: bool,
        hit: BlockPos,
        face: Face,
        cursor: [f32; 3],
    ) -> Placed {
        let mode = self.players[index].player.profile.game_mode;
        let clicked = self.block_at(hit);
        if mode == player::GameMode::Spectator {
            match block_states().name(clicked) {
                Some(CHEST) => self.open_chest(index, hit),
                Some(FURNACE) => self.open_furnace(index, hit),
                _ => {}
            }
            return Placed::No;
        }
        let player = &self.players[index];
        let has_item = !player.inventory.slots[player.inventory.hand_slot(false)].is_empty()
            || !player.inventory.slots[player.inventory.hand_slot(true)].is_empty();
        let secondary = player.secondary_use && has_item;
        // `NoteBlock.useItemOn` passes a head placed on top (`#note_block_top_instruments`) to the item.
        let head_on_top = face == Face::Up
            && items()
                .name(player.inventory.slots[player.inventory.hand_slot(off_hand)].item)
                .is_some_and(|item| {
                    matches!(
                        item.strip_prefix("minecraft:").unwrap_or(item),
                        "zombie_head"
                            | "skeleton_skull"
                            | "creeper_head"
                            | "dragon_head"
                            | "wither_skeleton_skull"
                            | "piglin_head"
                            | "player_head"
                    )
                });
        if !secondary && !(head_on_top && block_states().name(clicked) == Some(NOTE_BLOCK)) {
            match block_states().name(clicked) {
                Some(LEVER) => {
                    if let Some(world) = &mut self.world {
                        world.toggle_lever(hit, clicked);
                    }
                    return Placed::No;
                }
                Some(button) if redstone::button_id(button).is_some() => {
                    if let Some(world) = &mut self.world {
                        world.press_button(hit, clicked, button);
                    }
                    return Placed::No;
                }
                Some(door) if redstone::is_door(door) && redstone::can_open_by_hand(door) => {
                    if let Some(world) = &mut self.world {
                        world.toggle_door(hit, clicked);
                    }
                    return Placed::No;
                }
                Some(trapdoor)
                    if redstone::is_trapdoor(trapdoor) && redstone::can_open_by_hand(trapdoor) =>
                {
                    if let Some(world) = &mut self.world {
                        world.toggle_trapdoor(hit, clicked);
                    }
                    return Placed::No;
                }
                Some(WIRE) if mode != player::GameMode::Adventure => {
                    if self
                        .world
                        .as_mut()
                        .is_some_and(|world| world.toggle_wire(hit, clicked))
                    {
                        return Placed::No;
                    }
                }
                Some(REPEATER) if mode != player::GameMode::Adventure => {
                    if let Some(world) = &mut self.world {
                        world.cycle_repeater_delay(hit, clicked);
                    }
                    return Placed::No;
                }
                Some(NOTE_BLOCK) => {
                    if let Some(world) = &mut self.world {
                        world.tune_note_block(hit, clicked);
                    }
                    return Placed::No;
                }
                Some(COMPARATOR) if mode != player::GameMode::Adventure => {
                    if let Some(world) = &mut self.world {
                        world.toggle_comparator_mode(hit, clicked);
                    }
                    return Placed::No;
                }
                Some("minecraft:crafting_table") => self.open_crafting_table(index, hit),
                Some(CHEST) => self.open_chest(index, hit),
                Some(FURNACE) => self.open_furnace(index, hit),
                _ => {}
            }
            if reacts_to_use(clicked) {
                return Placed::No;
            }
        }
        let slot = self.players[index].inventory.hand_slot(off_hand);
        let stack = self.players[index].inventory.slots[slot].clone();
        // Adventure may only place where a component allows it.
        if stack.is_empty() || mode == player::GameMode::Adventure {
            return Placed::No;
        }
        let placed = self.place(index, &stack, hit, face, cursor);
        if placed == Placed::Yes && mode != player::GameMode::Creative {
            let held = &mut self.players[index].inventory.slots[slot];
            held.count -= 1;
            if held.count <= 0 {
                *held = ItemStack::empty();
            }
        }
        placed
    }

    /// `BlockItem.place`.
    fn place(
        &mut self,
        index: usize,
        stack: &ItemStack,
        hit: BlockPos,
        face: Face,
        cursor: [f32; 3],
    ) -> Placed {
        let Some(block) = placed_block(stack) else {
            return Placed::No;
        };
        let Some(world) = &self.world else {
            return Placed::No;
        };
        if !stack.components.added.is_empty()
            && !world
                .item_codec()
                .can_place_with_components(stack, block_behavior().has_block_entity(block))
        {
            return Placed::No;
        }
        let face = direction(face);
        let location = [
            f64::from(hit.x) + f64::from(cursor[0]),
            f64::from(hit.y) + f64::from(cursor[1]),
            f64::from(hit.z) + f64::from(cursor[2]),
        ];
        let replace_clicked =
            can_be_replaced(self.block_at(hit), stack.item, face, location, hit, true);
        let pos = if replace_clicked {
            hit
        } else {
            step(hit, face)
        };
        if self.spawn_protects(index, pos) {
            return Placed::No;
        }
        let position = self.players[index].player.position;
        let context = Context {
            face,
            replace_clicked,
            location,
            pos,
            facing: horizontal_direction(position.yaw),
            yaw: position.yaw,
            pitch: position.pitch,
            secondary_use: self.players[index].secondary_use,
        };
        let can_place = replace_clicked
            || can_be_replaced(self.block_at(pos), stack.item, face, location, pos, false);
        if !can_place {
            return Placed::No;
        }
        if block_states().name(block).is_some_and(redstone::is_door) {
            return self.place_door(block, &context);
        }
        let Some(state) = self.placement_state(block, &context) else {
            return Placed::No;
        };
        let Some(state) = self.settle(state, pos) else {
            // It cannot survive there.
            return Placed::No;
        };
        if !self.unobstructed(state, pos) {
            return Placed::No;
        }
        let Some(world) = &mut self.world else {
            return Placed::No;
        };
        if !world.set_block(pos, state, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT) {
            return Placed::No;
        }
        if let Some(current) = world.block_state(pos) {
            match block_states().name(current) {
                Some(REPEATER) => world.repeater_placed_by_player(pos, current),
                Some(COMPARATOR) => world.comparator_placed_by_player(pos, current),
                _ => {}
            }
        }
        Placed::Yes
    }

    fn place_door(&mut self, block: u32, context: &Context) -> Placed {
        let pos = context.pos;
        let above = step(pos, Direction::Up);
        let world = self.world.as_ref().unwrap();
        let behavior = block_behavior();
        if !world
            .block_state(step(pos, Direction::Down))
            .is_some_and(|below| behavior.is_face_sturdy(below, Face::Up))
            || !world
                .block_state(above)
                .is_some_and(|old| behavior.can_be_replaced(old))
        {
            return Placed::No;
        }
        let right = context.facing.clockwise();
        let left_pos = step(pos, right.opposite());
        let right_pos = step(pos, right);
        let obstructed = |pos| {
            i32::from(behavior.is_collision_shape_full(self.block_at(pos)))
                + i32::from(
                    behavior.is_collision_shape_full(self.block_at(step(pos, Direction::Up))),
                )
        };
        let lower_door = |pos| {
            let state = self.block_at(pos);
            block_states().name(state).is_some_and(redstone::is_door)
                && property(state, "half") == Some("lower")
        };
        let balance = obstructed(right_pos) - obstructed(left_pos);
        let (left_door, right_door) = (lower_door(left_pos), lower_door(right_pos));
        let hinge = if (left_door && !right_door) || balance > 0 {
            "right"
        } else if (right_door && !left_door) || balance < 0 {
            "left"
        } else {
            let [x, _, z] = right.offset();
            let side = (context.location[0] - f64::from(pos.x) - 0.5) * f64::from(x)
                + (context.location[2] - f64::from(pos.z) - 0.5) * f64::from(z);
            if side > 0.0 { "right" } else { "left" }
        };
        let powered = world.door_signal(pos, above) == Some(true);
        let powered = if powered { "true" } else { "false" };
        let lower = with(
            block,
            &[
                ("half", "lower"),
                ("facing", context.facing.name()),
                ("hinge", hinge),
                ("open", powered),
                ("powered", powered),
            ],
        );
        let upper = with(lower, &[("half", "upper")]);
        if !self.unobstructed(lower, pos) || !self.unobstructed(upper, above) {
            return Placed::No;
        }
        let Some(crate::world::ChunkState::Loaded(chunk)) = world.chunk(pos.chunk()) else {
            return Placed::No;
        };
        if block::section_at(chunk, above)
            .is_some_and(|section| !section.can_store_block_state(upper))
        {
            return Placed::No;
        }
        let world = self.world.as_mut().unwrap();
        if !world.set_block(pos, lower, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT) {
            return Placed::No;
        }
        world.set_block(above, upper, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT);
        Placed::Yes
    }

    /// `Block.getStateForPlacement` for the blocks ported so far; none for the others.
    fn placement_state(&self, block: u32, context: &Context) -> Option<u32> {
        let states = block_states();
        let name = states.name(block)?;
        if let Some(wall_torch) = wall_torch(name) {
            return context
                .support_directions()
                .into_iter()
                .find_map(|support| {
                    let neighbor = self.block_at(step(context.pos, support));
                    if !supports_torch(neighbor, support) {
                        return None;
                    }
                    if support == Direction::Down {
                        Some(block)
                    } else {
                        let wall = states.default_state(wall_torch)?;
                        Some(with(wall, &[("facing", support.opposite().name())]))
                    }
                });
        }
        if name == NOTE_BLOCK {
            return Some(
                self.world
                    .as_ref()?
                    .note_block_instrument(context.pos, block),
            );
        }
        if name == OBSERVER {
            return Some(with(
                block,
                &[("facing", context.look_directions()[0].name())],
            ));
        }
        if redstone::is_diode(Some(name)) {
            let world = self.world.as_ref()?;
            let below = world.block_state(step(context.pos, Direction::Down))?;
            return block_behavior().is_top_rigid(below).then(|| {
                let state = with(block, &[("facing", context.facing.opposite().name())]);
                if name == REPEATER {
                    world.repeater_shape(context.pos, state)
                } else {
                    state
                }
            });
        }
        let short = name.strip_prefix("minecraft:").unwrap_or(name);
        let (_, properties) = states.properties(block)?;
        let keys: Vec<&str> = properties.iter().map(|(key, _)| *key).collect();
        let water = || {
            if FluidState::of(self.block_at(context.pos)).kind() == Some(FluidType::Water) {
                "true"
            } else {
                "false"
            }
        };
        let half = || {
            let bottom = context.face != Direction::Down
                && (context.face == Direction::Up || !context.upper_half());
            if bottom { "bottom" } else { "top" }
        };
        if name == LEVER || redstone::button_id(name).is_some() {
            let attached = |outward| {
                let (face, facing) = match outward {
                    Direction::Up => ("floor", context.facing),
                    Direction::Down => ("ceiling", context.facing),
                    direction => ("wall", direction),
                };
                with(block, &[("face", face), ("facing", facing.name())])
            };
            if name == LEVER {
                return Some(attached(context.face));
            }
            return context
                .support_directions()
                .into_iter()
                .find_map(|support| {
                    let outward = support.opposite();
                    supports_face_attachment(self.block_at(step(context.pos, support)), outward)
                        .then(|| attached(outward))
                });
        }
        if redstone::pressure_plate_id(name).is_some() {
            let below = self
                .world
                .as_ref()?
                .block_state(step(context.pos, Direction::Down))?;
            return redstone::supports_pressure_plate(below).then_some(block);
        }
        if name == WIRE {
            let world = self.world.as_ref()?;
            let below = world.block_state(step(context.pos, Direction::Down))?;
            return redstone::supports_wire(below)
                .then(|| world.wire_shape(context.pos, block, true));
        }
        if name == LAMP {
            let powered = self.world.as_ref()?.has_signal(context.pos, true) == Some(true);
            return Some(with(
                block,
                &[("lit", if powered { "true" } else { "false" })],
            ));
        }
        if redstone::is_trapdoor(name) {
            let (facing, half) = if !context.replace_clicked
                && !matches!(context.face, Direction::Up | Direction::Down)
            {
                (context.face, half())
            } else {
                let half = if context.face == Direction::Up {
                    "bottom"
                } else {
                    "top"
                };
                (context.facing.opposite(), half)
            };
            let powered = self.world.as_ref()?.has_signal(context.pos, true) == Some(true);
            let powered = if powered { "true" } else { "false" };
            return Some(with(
                block,
                &[
                    ("facing", facing.name()),
                    ("half", half),
                    ("open", powered),
                    ("powered", powered),
                    ("waterlogged", water()),
                ],
            ));
        }
        if keys.is_empty() {
            return Some(block);
        }
        if keys == ["axis"] {
            let axis = match context.face {
                Direction::West | Direction::East => "x",
                Direction::Down | Direction::Up => "y",
                Direction::North | Direction::South => "z",
            };
            return Some(with(block, &[("axis", axis)]));
        }
        if short.ends_with("_slab") && keys == ["type", "waterlogged"] {
            let existing = self.block_at(context.pos);
            if states.name(existing) == Some(name) {
                return Some(with(
                    existing,
                    &[("type", "double"), ("waterlogged", "false")],
                ));
            }
            return Some(with(block, &[("type", half()), ("waterlogged", water())]));
        }
        if short.ends_with("_stairs") && keys == ["facing", "half", "shape", "waterlogged"] {
            // The shape follows from the stairs around it once placed, as `settle` asks of every block.
            return Some(with(
                block,
                &[
                    ("facing", context.facing.name()),
                    ("half", half()),
                    ("waterlogged", water()),
                ],
            ));
        }
        if name == CHEST {
            let (facing, kind) = chest::placement(
                context.pos,
                context.face,
                context.facing.opposite(),
                context.secondary_use,
                |pos| self.block_at(pos),
            );
            return Some(with(
                block,
                &[
                    ("facing", facing.name()),
                    ("type", kind),
                    ("waterlogged", water()),
                ],
            ));
        }
        let faces_player = matches!(
            short,
            "furnace"
                | "blast_furnace"
                | "smoker"
                | "carved_pumpkin"
                | "jack_o_lantern"
                | "loom"
                | "stonecutter"
        ) || short.ends_with("_glazed_terracotta");
        if faces_player && keys.first() == Some(&"facing") {
            return Some(with(block, &[("facing", context.facing.opposite().name())]));
        }
        let connects = (short.ends_with("_fence")
            || short.ends_with("_wall")
            || short.ends_with("_pane")
            || short == "iron_bars")
            && keys.iter().all(|key| {
                matches!(
                    *key,
                    "north" | "east" | "south" | "west" | "up" | "waterlogged"
                )
            });
        if connects {
            return Some(with(block, &[("waterlogged", water())]));
        }
        None
    }

    /// The state once it has taken its shape against each neighbor, as placement computes it for connecting
    /// blocks and stairs, or none when it cannot survive there (`canSurvive`, with the rules ported for shape
    /// updates).
    fn settle(&self, mut state: u32, pos: BlockPos) -> Option<u32> {
        let world = self.world.as_ref()?;
        let Some(shapes) = world.shape_updates.clone() else {
            return Some(state);
        };
        struct Blocks<'a>(&'a crate::world::World);
        impl BlockGetter for Blocks<'_> {
            fn block_state(&self, x: i32, y: i32, z: i32) -> u32 {
                self.0
                    .block_state(BlockPos { x, y, z })
                    .unwrap_or_else(block::void_air)
            }
        }
        for direction in Direction::ALL {
            let neighbor = self.block_at(step(pos, direction));
            state = shapes.update(
                &Blocks(world),
                state,
                [pos.x, pos.y, pos.z],
                direction,
                neighbor,
            );
            if block_states().is_air(state) {
                return None;
            }
        }
        Some(state)
    }

    /// Whether no player but spectators stands in the block's collision shape at `pos` (`isUnobstructed`).
    fn unobstructed(&self, state: u32, pos: BlockPos) -> bool {
        let boxes = block_behavior().collision_shape(state);
        self.players.iter().all(|player| {
            if player.disconnecting
                || player.player.profile.game_mode == player::GameMode::Spectator
            {
                return true;
            }
            let p = &player.player.position;
            let entity = [
                [p.x - 0.3, p.y, p.z - 0.3],
                [p.x + 0.3, p.y + 1.8, p.z + 0.3],
            ];
            !boxes.iter().any(|b| {
                (0..3).all(|axis| {
                    let origin = [pos.x, pos.y, pos.z][axis];
                    let min = f64::from(origin) + f64::from(b.min[axis]) / 32.0;
                    let max = f64::from(origin) + f64::from(b.max[axis]) / 32.0;
                    min < entity[1][axis] && entity[0][axis] < max
                })
            })
        })
    }

    /// A stack the client puts in a slot in Creative (`handleSetCreativeModeSlot`). A stack the client may not
    /// send disconnects it, as a stack vanilla cannot read; a negative slot drops the stack within the budget.
    pub(crate) fn set_creative_slot(&mut self, index: usize, slot: i16, mut stack: ItemStack) {
        let state = &mut self.players[index];
        if state.player.profile.game_mode != player::GameMode::Creative
            || (slot < 0 && state.creative_drop_spam >= 200)
        {
            return;
        }
        let codec = self.world.as_ref().map(World::item_codec);
        if !stack.is_empty()
            && let Err(error) = codec
                .as_deref()
                .unwrap_or_else(|| ItemCodec::fallback())
                .normalize(&mut stack)
        {
            if error.kind() == std::io::ErrorKind::Unsupported {
                if (1..=45).contains(&slot) {
                    let state_id = state.inventory.next_state_id();
                    state.send(player::Output::SetSlot {
                        container_id: 0,
                        state_id,
                        slot,
                        stack: state.inventory.slots[slot as usize].clone(),
                    });
                }
                return;
            }
            log::warn!(
                "Refusing an invalid Creative item from {}: {error}",
                state.player.profile.name
            );
            state.send(player::Output::Disconnect(
                "Unsupported item data component",
            ));
            state.disconnecting = true;
            return;
        }
        if !stack.is_valid() {
            state.disconnecting = true;
            state.send(player::Output::Disconnect("Network Protocol Error"));
            return;
        }
        if (1..=45).contains(&slot) {
            let stack = if stack.is_empty() {
                ItemStack::empty()
            } else {
                stack
            };
            state.inventory.set_by_client(slot as usize, stack);
        } else if slot < 0 && !stack.is_empty() {
            state.creative_drop_spam += 20;
            self.drop_item(index, stack);
        }
    }

    /// Sends each player the slots of its inventory that changed (`broadcastChanges`, in the player's tick).
    pub(crate) fn send_inventory_changes(&mut self) {
        self.close_removed_crafting_tables();
        for index in 0..self.players.len() {
            if self.players[index].disconnecting || !self.players[index].data_ready {
                continue;
            }
            self.validate_block_menu(index);
            self.broadcast_changes(index);
        }
    }

    /// `AbstractContainerMenu.broadcastChanges` for one player: the slots and cursor the client was not told of.
    fn broadcast_changes(&mut self, index: usize) {
        let state = &mut self.players[index];
        if state.disconnecting {
            return;
        }
        let container_id = state.container_id();
        let outputs = state.with_menu(|menu| {
            let mut outputs = Vec::new();
            for (slot, stack) in menu.changes() {
                outputs.push(player::Output::SetSlot {
                    container_id,
                    state_id: menu.next_state_id(),
                    slot: slot as i16,
                    stack,
                });
            }
            if let Some(carried) = menu.carried_change() {
                outputs.push(player::Output::SetCarried(carried));
            }
            outputs
        });
        for output in outputs {
            state.send(output);
        }
        if container_id != 0 {
            // Slots absent from the block menu (armor, off hand and the inventory's 2x2 grid).
            for (slot, stack) in state.inventory.changes() {
                let state_id = state.inventory.next_state_id();
                state.send(player::Output::SetSlot {
                    container_id: 0,
                    state_id,
                    slot: slot as i16,
                    stack,
                });
            }
        }
    }

    /// `AbstractContainerMenu.broadcastFullState`: every slot and the cursor, as the client must start over.
    pub(crate) fn broadcast_full_state(&mut self, index: usize) {
        let state = &mut self.players[index];
        let container_id = state.container_id();
        let output = state.with_menu(|menu| {
            let state_id = menu.next_state_id();
            menu.mark_all_sent();
            player::Output::InventoryContent {
                container_id,
                state_id,
                slots: menu.slots[..menu.kind.visible_slots()].to_vec(),
                carried: menu.carried.clone(),
            }
        });
        state.send(output);
        if let Some(menu) = &state.block_menu
            && let Backing::Furnace(properties) = menu.backing
        {
            for (property, value) in properties.into_iter().enumerate() {
                state.send(player::Output::ContainerProperty {
                    container_id,
                    property: property as i16,
                    value,
                });
            }
        }
    }

    /// A click in a container (`handleContainerClick`). The ID must name the active menu.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn click_container(
        &mut self,
        index: usize,
        container_id: i32,
        state_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
        changed: Vec<(i16, Option<crate::inventory::HashedStack>)>,
        carried: Option<crate::inventory::HashedStack>,
    ) {
        self.close_removed_crafting_tables();
        self.validate_block_menu(index);
        if container_id != self.players[index].container_id() {
            return;
        }
        let mode_now = self.players[index].player.profile.game_mode;
        if mode_now == player::GameMode::Spectator {
            self.broadcast_full_state(index);
            return;
        }
        let state = &self.players[index];
        let visible_slots = state
            .block_menu
            .as_ref()
            .map_or(inventory::SLOTS, |menu| menu.contents.kind.visible_slots());
        let valid = slot == -1 || slot == -999 || (0..visible_slots as i16).contains(&slot);
        if !valid || !(0..=6).contains(&mode) {
            return;
        }
        let shared = match state
            .block_menu
            .as_ref()
            .map(|menu| (menu.position, menu.backing))
        {
            Some((_, Backing::Chest(chest))) => {
                let world = self.world.as_ref().expect("an open chest is in the world");
                let Ok((items, _)) = world.chest_menu(chest) else {
                    self.close_block_menu(index);
                    return;
                };
                self.synchronize_chest(chest, &items);
                Some(SharedSlots::Chest(chest, items))
            }
            Some((pos, Backing::Furnace(_))) => {
                let world = self
                    .world
                    .as_ref()
                    .expect("an open furnace is in the world");
                let furnace = match world.furnace(pos) {
                    Ok(furnace) => furnace,
                    Err(error) => {
                        log::warn!("Cannot load furnace at {pos:?}: {error}");
                        self.close_block_menu(index);
                        return;
                    }
                };
                self.synchronize_furnace(pos, &furnace);
                Some(SharedSlots::Furnace(furnace))
            }
            _ => None,
        };
        let recipes = self.world.as_ref().and_then(|w| w.recipes.clone());
        let codec = self.world.as_ref().map(World::item_codec);
        let context = crate::menu::Context {
            recipes: recipes.as_deref(),
            codec: codec.as_deref().unwrap_or_else(|| ItemCodec::fallback()),
            creative: mode_now == player::GameMode::Creative,
        };
        let state = &mut self.players[index];
        let before = shared.as_ref().map(|_| {
            let menu = state
                .block_menu
                .as_ref()
                .expect("container viewer has a menu");
            (state.inventory.clone(), menu.contents.clone())
        });
        let (mismatch, drops) = state.with_menu(|inventory| {
            let mismatch = state_id != inventory.state_id();
            let drops = inventory.click(slot, button, mode, &context);
            // The client's prediction is what it holds now (`setRemoteSlotUnsafe`, `setRemoteCarried`).
            for (slot, stack) in changed {
                if let Some(slot) = usize::try_from(slot).ok().filter(|&s| s < visible_slots) {
                    inventory.remote[slot] = inventory::Remote::Hashed(stack);
                }
            }
            inventory.remote_carried = inventory::Remote::Hashed(carried);
            (mismatch, drops)
        });
        if let Some(mut shared) = shared {
            let menu = state
                .block_menu
                .as_mut()
                .expect("container viewer has a menu");
            let updated = &menu.contents.slots[..shared.items().len()];
            if updated != shared.items() {
                let world = self
                    .world
                    .as_mut()
                    .expect("an open container is in the world");
                let position = menu.position;
                let mut reward = None;
                let result = match &mut shared {
                    SharedSlots::Chest(chest, items) => {
                        world.save_chest_menu(*chest, items, updated)
                    }
                    SharedSlots::Furnace(furnace) => {
                        if updated[crate::furnace::RESULT].count
                            < furnace.slots[crate::furnace::RESULT].count
                            && let Some(recipes) = &recipes
                        {
                            let mut random = state.random.clone();
                            let points = furnace.claim_experience(recipes, &mut random);
                            reward = Some((points, random));
                        }
                        let slots = std::array::from_fn(|i| updated[i].clone());
                        furnace.set_slots(slots, recipes.as_deref());
                        world.save_furnace(position, furnace)
                    }
                };
                if let Err(error) = result {
                    log::warn!("Cannot update container at {position:?}: {error}");
                    let (inventory, contents) =
                        before.expect("shared container clicks have a rollback snapshot");
                    state.inventory = inventory;
                    menu.contents = contents;
                    self.broadcast_full_state(index);
                    return;
                }
                match shared {
                    SharedSlots::Chest(chest, _) => {
                        let updated = updated.to_vec();
                        self.synchronize_chest(chest, &updated);
                    }
                    SharedSlots::Furnace(furnace) => {
                        self.synchronize_furnace(position, &furnace);
                    }
                }
                if let Some((points, random)) = reward {
                    let state = &mut self.players[index];
                    state.random = random;
                    state.award_furnace_experience(points);
                }
            }
        }
        for stack in drops {
            self.drop_item(index, stack);
        }
        if mismatch {
            self.broadcast_full_state(index);
        } else {
            self.broadcast_changes(index);
        }
    }

    /// Closing a container screen (`handleContainerClose`): its cursor and crafting grid go back into the
    /// player's inventory.
    pub(crate) fn close_container(&mut self, index: usize, container_id: i32) {
        if container_id != self.players[index].container_id() {
            return;
        }
        let recipes = self.world.as_ref().and_then(|w| w.recipes.clone());
        let context = crate::menu::Context {
            recipes: recipes.as_deref(),
            codec: ItemCodec::fallback(),
            creative: self.players[index].player.profile.game_mode == player::GameMode::Creative,
        };
        let drops = self.players[index].with_menu(|menu| menu.close(&context));
        self.players[index].block_menu = None;
        for stack in drops {
            self.drop_item(index, stack);
        }
    }
}

/// The inventory's contents for a player who joins (`initMenu`, `sendAllDataToRemote`).
pub(crate) fn initial_contents(inventory: &mut inventory::Inventory) -> player::Output {
    let state_id = inventory.next_state_id();
    player::Output::InventoryContent {
        container_id: 0,
        state_id,
        slots: inventory.slots.clone(),
        carried: ItemStack::empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_gives_the_horizontal_direction() {
        assert_eq!(horizontal_direction(0.0), Direction::South);
        assert_eq!(horizontal_direction(90.0), Direction::West);
        assert_eq!(horizontal_direction(180.0), Direction::North);
        assert_eq!(horizontal_direction(-90.0), Direction::East);
        assert_eq!(horizontal_direction(44.0), Direction::South);
        assert_eq!(horizontal_direction(46.0), Direction::West);
    }
}
