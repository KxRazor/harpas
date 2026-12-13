//! Redstone signal sources, dust and the scheduled ticks of buttons, torches, diodes, observers and lamps.

use std::collections::VecDeque;

use harpas_core::block::block_states;
use harpas_core::block_behavior::{Face, block_behavior};
use harpas_core::nbt::{Compound, Nbt};
use harpas_worldgen::java_hash::sort_small_block_positions;
use harpas_worldgen::shape_update::{Direction, face_attachment_direction, supports_torch};

use crate::block::{BlockPos, MAX_Y, MIN_Y};
use crate::chest::CHEST;
use crate::container_storage::new_tag;
use crate::entity::Aabb;
use crate::fluid::FluidType;
use crate::neighbor::{
    LevelEvent, UPDATE_ALL, UPDATE_CLIENTS, UPDATE_KNOWN_SHAPE, UPDATE_LIMIT, step,
};
use crate::place::{property, with};
use crate::player::PlayerState;
use crate::world::{ChunkPos, ChunkState, World};

pub(crate) const LEVER: &str = "minecraft:lever";
pub(crate) const STONE_BUTTON: &str = "minecraft:stone_button";
pub(crate) const STONE_PRESSURE_PLATE: &str = "minecraft:stone_pressure_plate";
const LIGHT_WEIGHTED_PRESSURE_PLATE: &str = "minecraft:light_weighted_pressure_plate";
const HEAVY_WEIGHTED_PRESSURE_PLATE: &str = "minecraft:heavy_weighted_pressure_plate";
pub(crate) const LAMP: &str = "minecraft:redstone_lamp";
const IRON_DOOR: &str = "minecraft:iron_door";
const IRON_TRAPDOOR: &str = "minecraft:iron_trapdoor";
pub(crate) const WIRE: &str = "minecraft:redstone_wire";
pub(crate) const TORCH: &str = "minecraft:redstone_torch";
pub(crate) const WALL_TORCH: &str = "minecraft:redstone_wall_torch";
pub(crate) const REPEATER: &str = "minecraft:repeater";
pub(crate) const COMPARATOR: &str = "minecraft:comparator";
pub(crate) const OBSERVER: &str = "minecraft:observer";
pub(crate) const REDSTONE_BLOCK: &str = "minecraft:redstone_block";
const REPEATER_DELAYS: [&str; 4] = ["1", "2", "3", "4"];
const NORMAL: i32 = 0;
const HIGH: i32 = -1;
const VERY_HIGH: i32 = -2;
const EXTREMELY_HIGH: i32 = -3;
const PRESSURE_PLATE_RECHECK: i32 = 20;

const HORIZONTAL: [(Direction, Face); 4] = [
    (Direction::North, Face::North),
    (Direction::East, Face::East),
    (Direction::South, Face::South),
    (Direction::West, Face::West),
];
const POWER: [&str; 16] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
];

const TORCH_BURNOUT_WINDOW: i64 = 60;
const TORCH_BURNOUT_TOGGLES: usize = 8;
const TORCH_BURNOUT_RETRY: i32 = 160;
const REDSTONE_TORCH_BURNOUT: i32 = 1502;

/// Vanilla keeps recent turn-offs per level, not in the chunk save.
#[derive(Default)]
pub(crate) struct TorchHistory(VecDeque<(BlockPos, i64)>);

impl TorchHistory {
    fn expire(&mut self, time: i64) {
        while self
            .0
            .front()
            .is_some_and(|&(_, tick)| time - tick > TORCH_BURNOUT_WINDOW)
        {
            self.0.pop_front();
        }
    }

    fn burned_out(&self, pos: BlockPos) -> bool {
        self.0
            .iter()
            .filter(|&&(at, _)| at == pos)
            .nth(TORCH_BURNOUT_TOGGLES - 1)
            .is_some()
    }
}

pub(crate) fn tick_id(id: &str) -> Option<&'static str> {
    match id {
        LAMP | "redstone_lamp" => Some(LAMP),
        TORCH | "redstone_torch" => Some(TORCH),
        WALL_TORCH | "redstone_wall_torch" => Some(WALL_TORCH),
        REPEATER | "repeater" => Some(REPEATER),
        COMPARATOR | "comparator" => Some(COMPARATOR),
        OBSERVER | "observer" => Some(OBSERVER),
        _ => button_id(id).or_else(|| pressure_plate_id(id)),
    }
}

/// Supported buttons, including every member of the wooden_buttons tag.
pub(crate) fn button_id(name: &str) -> Option<&'static str> {
    if !name.ends_with("_button") {
        return None;
    }
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    [
        STONE_BUTTON,
        "minecraft:oak_button",
        "minecraft:spruce_button",
        "minecraft:birch_button",
        "minecraft:jungle_button",
        "minecraft:acacia_button",
        "minecraft:cherry_button",
        "minecraft:dark_oak_button",
        "minecraft:pale_oak_button",
        "minecraft:mangrove_button",
        "minecraft:bamboo_button",
        "minecraft:crimson_button",
        "minecraft:warped_button",
    ]
    .into_iter()
    .find(|id| id.strip_prefix("minecraft:") == Some(name))
}

/// Supported pressure plates, including every member of the wooden_pressure_plates tag.
pub(crate) fn pressure_plate_id(name: &str) -> Option<&'static str> {
    if !name.ends_with("_pressure_plate") {
        return None;
    }
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    [
        STONE_PRESSURE_PLATE,
        LIGHT_WEIGHTED_PRESSURE_PLATE,
        HEAVY_WEIGHTED_PRESSURE_PLATE,
        "minecraft:oak_pressure_plate",
        "minecraft:spruce_pressure_plate",
        "minecraft:birch_pressure_plate",
        "minecraft:jungle_pressure_plate",
        "minecraft:acacia_pressure_plate",
        "minecraft:cherry_pressure_plate",
        "minecraft:dark_oak_pressure_plate",
        "minecraft:pale_oak_pressure_plate",
        "minecraft:mangrove_pressure_plate",
        "minecraft:bamboo_pressure_plate",
        "minecraft:crimson_pressure_plate",
        "minecraft:warped_pressure_plate",
    ]
    .into_iter()
    .find(|id| id.strip_prefix("minecraft:") == Some(name))
}

pub(crate) fn powered_switch(state: u32) -> bool {
    switch_power(state) != 0
}

fn weighted_plate_divisor(plate: &str) -> Option<usize> {
    match plate {
        LIGHT_WEIGHTED_PRESSURE_PLATE => Some(1),
        HEAVY_WEIGHTED_PRESSURE_PLATE => Some(10),
        _ => None,
    }
}

fn switch_power(state: u32) -> usize {
    let Some(name) = block_states().name(state) else {
        return 0;
    };
    if weighted_plate_divisor(name).is_some() {
        property(state, "power")
            .and_then(|power| power.parse().ok())
            .unwrap_or(0)
    } else if (name == LEVER || button_id(name).is_some() || pressure_plate_id(name).is_some())
        && property(state, "powered") == Some("true")
    {
        15
    } else {
        0
    }
}

fn switch_support(state: u32) -> Option<Direction> {
    if block_states()
        .name(state)
        .and_then(pressure_plate_id)
        .is_some()
    {
        Some(Direction::Down)
    } else {
        face_attachment_direction(state).map(Direction::opposite)
    }
}

pub(crate) fn supports_pressure_plate(state: u32) -> bool {
    let behavior = block_behavior();
    behavior.is_top_rigid(state) || behavior.is_face_center_sturdy(state, Face::Up)
}

fn plate_detects(pos: BlockPos, bounds: Aabb) -> bool {
    let origin = [pos.x, pos.y, pos.z].map(f64::from);
    let min = [0.125, 0.0, 0.125];
    let max = [0.875, 0.25, 0.875];
    (0..3).all(|i| bounds[0][i] < origin[i] + max[i] && bounds[1][i] > origin[i] + min[i])
}

pub(crate) fn supports_wire(state: u32) -> bool {
    block_behavior().is_face_sturdy(state, Face::Up)
        || block_states().name(state) == Some("minecraft:hopper")
}

/// The direction from a redstone torch to the block it reads and attaches to.
pub(crate) fn torch_support(state: u32) -> Direction {
    property(state, "facing")
        .and_then(Direction::from_name)
        .map_or(Direction::Down, Direction::opposite)
}

fn torch_outputs(state: u32, to: Direction) -> bool {
    matches!(block_states().name(state), Some(TORCH | WALL_TORCH))
        && property(state, "lit") == Some("true")
        && to != torch_support(state)
}

// Diodes and observers face their input.
pub(crate) fn input_direction(state: u32) -> Direction {
    property(state, "facing")
        .and_then(Direction::from_name)
        .expect("a directional redstone component has a facing")
}

pub(crate) fn is_door(name: &str) -> bool {
    name.ends_with("_door")
}

pub(crate) fn is_trapdoor(name: &str) -> bool {
    name.ends_with("_trapdoor")
}

pub(crate) fn can_open_by_hand(name: &str) -> bool {
    name != IRON_DOOR && name != IRON_TRAPDOOR
}

pub(crate) fn is_diode(name: Option<&str>) -> bool {
    matches!(name, Some(REPEATER | COMPARATOR))
}

fn repeater_delay(state: u32) -> usize {
    match property(state, "delay") {
        Some("2") => 2,
        Some("3") => 3,
        Some("4") => 4,
        _ => 1,
    }
}

fn wire_power(state: u32) -> usize {
    if block_states().name(state) == Some(WIRE) {
        property(state, "power")
            .and_then(|p| p.parse().ok())
            .unwrap_or(0)
    } else {
        0
    }
}

fn with_connections(state: u32, connections: [&str; 4]) -> u32 {
    let arms: [_; 4] = std::array::from_fn(|i| (HORIZONTAL[i].0.name(), connections[i]));
    with(state, &arms)
}

fn saved_comparator_output(tag: Option<&Compound>) -> usize {
    match tag.and_then(|tag| tag.get("OutputSignal")) {
        Some(Nbt::Int(value)) => (*value).clamp(0, 15) as usize,
        _ => 0,
    }
}

impl World {
    pub(crate) fn toggle_lever(&mut self, pos: BlockPos, state: u32) {
        self.set_switch_power(pos, state, if powered_switch(state) { 0 } else { 15 });
    }

    pub(crate) fn press_button(&mut self, pos: BlockPos, state: u32, button: &'static str) {
        if !powered_switch(state) && self.set_switch_power(pos, state, 15) {
            let delay = if button == STONE_BUTTON { 20 } else { 30 };
            self.schedule_redstone(button, pos, delay, NORMAL);
        }
    }

    pub(crate) fn tick_button(&mut self, pos: BlockPos, state: u32) {
        if powered_switch(state) {
            self.set_switch_power(pos, state, 0);
        }
    }

    pub(crate) fn touch_pressure_plates(
        &mut self,
        bounds: Aabb,
        is_item: bool,
        players: &[PlayerState],
    ) {
        let [min, max] = bounds.map(|corner| corner.map(|p| p.floor() as i32));
        for x in min[0]..=max[0] {
            for z in min[2]..=max[2] {
                for y in min[1]..=max[1] {
                    let pos = BlockPos { x, y, z };
                    if let Some(state) = self.block_state(pos)
                        && let Some(plate) = block_states().name(state).and_then(pressure_plate_id)
                        && (!is_item || plate != STONE_PRESSURE_PLATE)
                        && !powered_switch(state)
                        && plate_detects(pos, bounds)
                    {
                        self.check_pressure_plate(pos, state, plate, players);
                    }
                }
            }
        }
    }

    pub(crate) fn tick_pressure_plate(
        &mut self,
        pos: BlockPos,
        state: u32,
        plate: &'static str,
        players: &[PlayerState],
    ) {
        if powered_switch(state) {
            self.check_pressure_plate(pos, state, plate, players);
        }
    }

    fn check_pressure_plate(
        &mut self,
        pos: BlockPos,
        state: u32,
        plate: &'static str,
        players: &[PlayerState],
    ) {
        let divisor = weighted_plate_divisor(plate);
        let occupants = players
            .iter()
            .filter_map(PlayerState::pressure_plate_bounds)
            .chain(
                self.entities
                    .pressure_plate_boxes(plate != STONE_PRESSURE_PLATE),
            )
            .filter(|&bounds| plate_detects(pos, bounds))
            .take(divisor.map_or(1, |divisor| 15 * divisor))
            .count();
        let power = divisor.map_or(15 * occupants, |divisor| occupants.div_ceil(divisor));
        if power != switch_power(state) {
            self.set_switch_power(pos, state, power);
        }
        if power != 0 {
            let delay = if divisor.is_some() {
                10
            } else {
                PRESSURE_PLATE_RECHECK
            };
            self.schedule_redstone(plate, pos, delay, NORMAL);
        }
    }

    fn set_switch_power(&mut self, pos: BlockPos, state: u32, power: usize) -> bool {
        let plate = block_states().name(state).and_then(pressure_plate_id);
        let signal = if plate.and_then(weighted_plate_divisor).is_some() {
            ("power", POWER[power])
        } else {
            ("powered", if power == 0 { "false" } else { "true" })
        };
        let state = with(state, &[signal]);
        let flags = if plate.is_some() {
            UPDATE_CLIENTS
        } else {
            UPDATE_ALL
        };
        let changed = self.set_block(pos, state, flags, UPDATE_LIMIT);
        if changed {
            self.update_switch_neighbors(pos, state);
        }
        changed
    }

    /// Notify the neighbors of the switch and its support after a power change or removal.
    pub(crate) fn update_switch_neighbors(&mut self, pos: BlockPos, state: u32) {
        if let Some(direction) = switch_support(state) {
            self.update_neighbors_at(pos);
            self.update_neighbors_at(step(pos, direction));
        }
    }

    fn wire_has_clear_top(&self, pos: BlockPos) -> bool {
        !self
            .block_state(step(pos, Direction::Up))
            .is_some_and(|state| block_behavior().is_redstone_conductor(state))
    }

    /// `RedStoneWireBlock.getConnectionState`; a new wire starts as a cross.
    fn wire_connections(&self, pos: BlockPos, state: u32, starts_cross: bool) -> [&'static str; 4] {
        let clear_top = self.wire_has_clear_top(pos);
        let wire_at = |pos| {
            self.block_state(pos)
                .and_then(|state| block_states().name(state))
                == Some(WIRE)
        };
        let mut connections = HORIZONTAL.map(|(direction, face)| {
            let neighbor = step(pos, direction);
            let Some(neighbor_state) = self.block_state(neighbor) else {
                return if matches!(self.chunk(neighbor.chunk()), Some(ChunkState::Missing)) {
                    "none"
                } else {
                    property(state, direction.name()).unwrap_or("none")
                };
            };
            let behavior = block_behavior();
            let name = block_states().name(neighbor_state);
            if clear_top && supports_wire(neighbor_state) && wire_at(step(neighbor, Direction::Up))
            {
                if behavior.is_face_sturdy(neighbor_state, face.opposite()) {
                    "up"
                } else {
                    "side"
                }
            } else if matches!(
                name,
                Some(WIRE | LEVER | TORCH | WALL_TORCH | REDSTONE_BLOCK)
            ) || name.and_then(button_id).is_some()
                || name.and_then(pressure_plate_id).is_some()
                || (is_diode(name) && {
                    let facing = input_direction(neighbor_state);
                    facing == direction || facing == direction.opposite()
                })
                || (name == Some(OBSERVER) && input_direction(neighbor_state) == direction)
                || (!behavior.is_redstone_conductor(neighbor_state)
                    && wire_at(step(neighbor, Direction::Down)))
            {
                "side"
            } else {
                "none"
            }
        });
        let [north, east, south, west] = connections.map(|side| side != "none");
        if !starts_cross
            && connections == ["none"; 4]
            && HORIZONTAL
                .iter()
                .all(|(direction, _)| property(state, direction.name()) == Some("none"))
        {
            return connections;
        }
        let extend = [
            !(east || west),
            !(north || south),
            !(east || west),
            !(north || south),
        ];
        for (side, extend) in connections.iter_mut().zip(extend) {
            if *side == "none" && extend {
                *side = "side";
            }
        }
        connections
    }

    pub(crate) fn wire_shape(&self, pos: BlockPos, state: u32, starts_cross: bool) -> u32 {
        with_connections(state, self.wire_connections(pos, state, starts_cross))
    }

    pub(crate) fn toggle_wire(&mut self, pos: BlockPos, state: u32) -> bool {
        let arms =
            HORIZONTAL.map(|(direction, _)| property(state, direction.name()) != Some("none"));
        if arms.contains(&true) && arms.contains(&false) {
            return false;
        }
        let dot = with_connections(state, ["none"; 4]);
        let new = self.wire_shape(pos, dot, !arms[0]);
        if self.set_block(pos, new, UPDATE_ALL, UPDATE_LIMIT) {
            self.update_wire_neighbors(pos);
            true
        } else {
            false
        }
    }

    pub(crate) fn wire_neighbor_changed(&mut self, pos: BlockPos, state: u32) {
        if !self
            .block_state(step(pos, Direction::Down))
            .is_some_and(supports_wire)
        {
            self.drop_resources(state, pos, &crate::inventory::ItemStack::empty());
            self.set_block(pos, crate::block::removed(state), UPDATE_ALL, UPDATE_LIMIT);
        } else {
            self.update_wire_power(pos, state);
        }
    }

    /// `DefaultRedstoneWireEvaluator`: dust does not count as a block source, even through a conductor.
    pub(crate) fn update_wire_power(&mut self, pos: BlockPos, state: u32) -> bool {
        // shortcut: unread neighbors supply no power, reconcile their borders on load until redstone can request chunks.
        let source = self
            .signal_strength(pos, Direction::ALL, false)
            .unwrap_or(0);
        let power = if source == 15 {
            source
        } else {
            let clear_top = self.wire_has_clear_top(pos);
            HORIZONTAL
                .iter()
                .filter_map(|&(direction, _)| {
                    let neighbor = step(pos, direction);
                    let state = self.block_state(neighbor)?;
                    // Reading power from the upper wire requires a conducting step, even when its arm is visible.
                    let diagonal = if block_behavior().is_redstone_conductor(state) {
                        clear_top.then(|| step(neighbor, Direction::Up))
                    } else {
                        Some(step(neighbor, Direction::Down))
                    };
                    let diagonal_power = diagonal
                        .and_then(|pos| self.block_state(pos))
                        .map_or(0, wire_power);
                    Some(wire_power(state).max(diagonal_power))
                })
                .max()
                .unwrap_or(0)
                .saturating_sub(1)
                .max(source)
        };
        if power != wire_power(state)
            && self.set_block(
                pos,
                with(state, &[("power", POWER[power])]),
                UPDATE_CLIENTS | UPDATE_KNOWN_SHAPE,
                0,
            )
        {
            self.update_wire_neighbors(pos);
            true
        } else {
            false
        }
    }

    /// The default evaluator notifies the wire and its six neighbors in Java's HashSet order.
    pub(crate) fn update_wire_neighbors(&mut self, pos: BlockPos) {
        let origin = [pos.x, pos.y, pos.z];
        let mut positions = [origin; 7];
        for (neighbor, direction) in positions[1..].iter_mut().zip(Direction::ALL) {
            *neighbor = direction.step(origin);
        }
        sort_small_block_positions(&mut positions);
        for [x, y, z] in positions {
            self.notify_neighbors(BlockPos { x, y, z }, None);
        }
    }

    fn wire_signal(
        &self,
        source: BlockPos,
        state: u32,
        to: Direction,
        include_wire: bool,
    ) -> usize {
        if !include_wire {
            return 0;
        }
        let power = wire_power(state);
        if power == 0 {
            return 0;
        }
        match to {
            Direction::Down => power,
            Direction::Up => 0,
            horizontal => HORIZONTAL
                .into_iter()
                .zip(self.wire_connections(source, state, false))
                .find(|((direction, _), _)| *direction == horizontal)
                .map_or(0, |(_, side)| if side == "none" { 0 } else { power }),
        }
    }

    pub(crate) fn reconcile_redstone_edges(&mut self, pos: ChunkPos) {
        if !matches!(
            self.chunk(pos),
            Some(ChunkState::Loaded(_) | ChunkState::Missing)
        ) {
            return;
        }
        for dz in -1..=1 {
            for dx in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let other = ChunkPos {
                    x: pos.x + dx,
                    z: pos.z + dz,
                };
                if matches!(
                    self.chunk(other),
                    Some(ChunkState::Loaded(_) | ChunkState::Missing)
                ) {
                    self.reconcile_redstone_edge(pos, dx, dz);
                    self.reconcile_redstone_edge(other, -dx, -dz);
                }
            }
        }
    }

    fn reconcile_redstone_edge(&mut self, chunk_pos: ChunkPos, dx: i32, dz: i32) {
        let Some(ChunkState::Loaded(chunk)) = self.chunk(chunk_pos) else {
            return;
        };
        // A conductor can relay across two blocks, including diagonally through a chunk corner.
        let width = if dx != 0 && dz != 0 { 1 } else { 2 };
        let edge = |offset| match offset {
            -1 => 0..width,
            1 => 16 - width..16,
            _ => 0..16,
        };
        let reacts_to_signal = |state| {
            let name = block_states().name(state);
            matches!(
                name,
                Some(WIRE | LAMP | TORCH | WALL_TORCH | REPEATER | COMPARATOR)
            ) || name.is_some_and(|name| is_door(name) || is_trapdoor(name))
        };
        let mut positions = Vec::new();
        for section in &chunk.sections {
            let y_base = i32::from(section.y) * 16;
            let Some(blocks) = &section.section else {
                continue;
            };
            if !(MIN_Y..=MAX_Y).contains(&y_base)
                || blocks
                    .block_states()
                    .palette()
                    .is_some_and(|palette| !palette.iter().copied().any(reacts_to_signal))
            {
                continue;
            }
            for y in 0..16 {
                for z in edge(dz) {
                    for x in edge(dx) {
                        let state = blocks.block_state(x, y, z);
                        if reacts_to_signal(state) {
                            positions.push(BlockPos {
                                x: chunk_pos.x * 16 + x as i32,
                                y: y_base + y as i32,
                                z: chunk_pos.z * 16 + z as i32,
                            });
                        }
                    }
                }
            }
        }
        for pos in positions {
            let Some(state) = self.block_state(pos) else {
                continue;
            };
            match block_states().name(state) {
                Some(WIRE) => {
                    let new = self.wire_shape(pos, state, false);
                    if self.set_block(pos, new, UPDATE_CLIENTS | UPDATE_KNOWN_SHAPE, 0) {
                        self.update_wire_neighbors(pos);
                    }
                    if let Some(current) = self.block_state(pos)
                        && block_states().name(current) == Some(WIRE)
                    {
                        self.wire_neighbor_changed(pos, current);
                    }
                }
                Some(LAMP) => self.update_lamp(pos, state),
                Some(name) if is_door(name) => self.update_door(pos, state),
                Some(name) if is_trapdoor(name) => self.update_trapdoor(pos, state),
                Some(COMPARATOR) => self.comparator_neighbor_changed(pos, state),
                Some(REPEATER) => {
                    let new = self.repeater_shape(pos, state);
                    self.set_block(pos, new, UPDATE_CLIENTS, UPDATE_LIMIT);
                    if self.block_state(pos) == Some(new) {
                        self.repeater_neighbor_changed(pos, new);
                    }
                }
                Some(kind @ (TORCH | WALL_TORCH)) => {
                    let direction = torch_support(state);
                    let support = step(pos, direction);
                    if self
                        .block_state(support)
                        .is_some_and(|state| !supports_torch(state, direction))
                        || matches!(self.chunk(support.chunk()), Some(ChunkState::Missing))
                    {
                        self.destroy_block(pos, true, UPDATE_LIMIT);
                    } else {
                        self.update_torch(pos, state, kind);
                    }
                }
                _ => {}
            }
        }
    }

    /// Returns `None` when an unloaded chunk could still supply power.
    pub(crate) fn has_signal(&self, pos: BlockPos, include_wire: bool) -> Option<bool> {
        self.signal_from(pos, Direction::ALL, include_wire)
    }

    fn signal_from(
        &self,
        pos: BlockPos,
        directions: impl IntoIterator<Item = Direction>,
        include_wire: bool,
    ) -> Option<bool> {
        self.signal_strength(pos, directions, include_wire)
            .map(|strength| strength != 0)
    }

    fn signal_strength(
        &self,
        pos: BlockPos,
        directions: impl IntoIterator<Item = Direction>,
        include_wire: bool,
    ) -> Option<usize> {
        let mut waiting_on_chunk = false;
        let mut block_at = |pos: BlockPos| {
            let state = self.block_state(pos);
            waiting_on_chunk |= state.is_none() && self.signal_chunk_pending(pos);
            state
        };
        let mut power = 0;
        for direction in directions {
            let neighbor = step(pos, direction);
            let Some(state) = block_at(neighbor) else {
                continue;
            };
            let to = direction.opposite();
            let weak =
                if torch_outputs(state, to) || block_states().name(state) == Some(REDSTONE_BLOCK) {
                    15
                } else {
                    switch_power(state)
                        .max(self.directional_signal(neighbor, state, to))
                        .max(self.wire_signal(neighbor, state, to, include_wire))
                };
            power = power.max(weak);
            if power < 15 && block_behavior().is_redstone_conductor(state) {
                for side in Direction::ALL {
                    let source = step(neighbor, side);
                    if let Some(state) = block_at(source) {
                        power = power.max(self.direct_signal(
                            source,
                            state,
                            side.opposite(),
                            include_wire,
                        ));
                    }
                    if power == 15 {
                        break;
                    }
                }
            }
            if power == 15 {
                break;
            }
        }
        (power != 0 || !waiting_on_chunk).then_some(power)
    }

    fn signal_chunk_pending(&self, pos: BlockPos) -> bool {
        (MIN_Y..=MAX_Y).contains(&pos.y)
            && !matches!(self.chunk(pos.chunk()), Some(ChunkState::Missing))
    }

    fn direct_signal(
        &self,
        source: BlockPos,
        state: u32,
        to: Direction,
        include_wire: bool,
    ) -> usize {
        let power = switch_power(state);
        if power != 0 && switch_support(state) == Some(to) {
            power
        } else if to == Direction::Up && torch_outputs(state, to) {
            15
        } else {
            self.directional_signal(source, state, to)
                .max(self.wire_signal(source, state, to, include_wire))
        }
    }

    fn directional_signal(&self, pos: BlockPos, state: u32, to: Direction) -> usize {
        let name = block_states().name(state);
        if !matches!(name, Some(REPEATER | COMPARATOR | OBSERVER))
            || property(state, "powered") != Some("true")
            || input_direction(state).opposite() != to
        {
            return 0;
        }
        if name == Some(COMPARATOR) {
            self.comparator_output(pos)
        } else {
            15
        }
    }

    pub(crate) fn observer_shape_changed(
        &mut self,
        pos: BlockPos,
        state: u32,
        direction: Direction,
    ) {
        if direction == input_direction(state) && property(state, "powered") == Some("false") {
            self.schedule_redstone(OBSERVER, pos, 2, NORMAL);
        }
    }

    pub(crate) fn tick_observer(&mut self, pos: BlockPos, state: u32) {
        let powered = property(state, "powered") == Some("true");
        if !powered {
            self.schedule_redstone(OBSERVER, pos, 2, NORMAL);
        }
        let new = with(
            state,
            &[("powered", if powered { "false" } else { "true" })],
        );
        if self.set_block(pos, new, UPDATE_CLIENTS, UPDATE_LIMIT) {
            self.update_directional_output(pos, new);
        }
    }

    pub(crate) fn update_trapdoor(&mut self, pos: BlockPos, state: u32) {
        let Some(powered) = self.has_signal(pos, true) else {
            return;
        };
        let powered = if powered { "true" } else { "false" };
        if property(state, "powered") == Some(powered) {
            return;
        }
        let new = with(state, &[("powered", powered), ("open", powered)]);
        if self.set_block(pos, new, UPDATE_CLIENTS, UPDATE_LIMIT)
            && property(new, "waterlogged") == Some("true")
        {
            self.schedule_fluid_tick(pos, FluidType::Water, FluidType::Water.tick_delay());
        }
    }

    pub(crate) fn toggle_trapdoor(&mut self, pos: BlockPos, state: u32) {
        let open = if property(state, "open") == Some("true") {
            "false"
        } else {
            "true"
        };
        let new = with(state, &[("open", open)]);
        if self.set_block(pos, new, UPDATE_CLIENTS, UPDATE_LIMIT)
            && property(new, "waterlogged") == Some("true")
        {
            self.schedule_fluid_tick(pos, FluidType::Water, FluidType::Water.tick_delay());
        }
    }

    pub(crate) fn door_signal(&self, first: BlockPos, second: BlockPos) -> Option<bool> {
        match (self.has_signal(first, true), self.has_signal(second, true)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        }
    }

    pub(crate) fn update_door(&mut self, pos: BlockPos, state: u32) {
        let direction = if property(state, "half") == Some("lower") {
            Direction::Up
        } else {
            Direction::Down
        };
        let Some(powered) = self.door_signal(pos, step(pos, direction)) else {
            return;
        };
        let powered = if powered { "true" } else { "false" };
        if property(state, "powered") == Some(powered) {
            return;
        }
        // The vertical shape update copies this state to the other half.
        self.set_block(
            pos,
            with(state, &[("powered", powered), ("open", powered)]),
            UPDATE_CLIENTS,
            UPDATE_LIMIT,
        );
    }

    pub(crate) fn toggle_door(&mut self, pos: BlockPos, state: u32) {
        let open = if property(state, "open") == Some("true") {
            "false"
        } else {
            "true"
        };
        // The vertical shape update copies this state to the other half.
        self.set_block(
            pos,
            with(state, &[("open", open)]),
            UPDATE_CLIENTS,
            UPDATE_LIMIT,
        );
    }

    pub(crate) fn update_lamp(&mut self, pos: BlockPos, state: u32) {
        let powered = self.has_signal(pos, true) == Some(true);
        if powered == (property(state, "lit") == Some("true")) {
            return;
        }
        if powered {
            self.set_block(
                pos,
                with(state, &[("lit", "true")]),
                UPDATE_CLIENTS,
                UPDATE_LIMIT,
            );
        } else {
            self.schedule_redstone(LAMP, pos, 4, NORMAL);
        }
    }

    pub(crate) fn tick_lamp(&mut self, pos: BlockPos, state: u32) {
        if property(state, "lit") != Some("true") {
            return;
        }
        match self.has_signal(pos, true) {
            Some(true) => {}
            Some(false) => {
                self.set_block(
                    pos,
                    with(state, &[("lit", "false")]),
                    UPDATE_CLIENTS,
                    UPDATE_LIMIT,
                );
            }
            // shortcut: retry each tick, switch to load-driven retries if waiting lamps become a hot path.
            None => self.schedule_redstone(LAMP, pos, 1, NORMAL),
        }
    }

    pub(crate) fn update_torch(&mut self, pos: BlockPos, state: u32, kind: &'static str) {
        if self.signal_from(pos, [torch_support(state)], true)
            == Some(property(state, "lit") == Some("true"))
        {
            self.schedule_redstone(kind, pos, 2, NORMAL);
        }
    }

    pub(crate) fn tick_torch(&mut self, pos: BlockPos, state: u32, kind: &'static str) {
        let Some(powered) = self.signal_from(pos, [torch_support(state)], true) else {
            self.schedule_redstone(kind, pos, 1, NORMAL);
            return;
        };
        let lit = property(state, "lit") == Some("true");
        self.torch_history.expire(self.game_time);
        if lit && powered {
            self.set_block(
                pos,
                with(state, &[("lit", "false")]),
                UPDATE_ALL,
                UPDATE_LIMIT,
            );
            self.torch_history.0.push_back((pos, self.game_time));
            if self.torch_history.burned_out(pos) {
                self.level_events.push(LevelEvent {
                    event: REDSTONE_TORCH_BURNOUT,
                    pos,
                    data: 0,
                });
                self.schedule_redstone(kind, pos, TORCH_BURNOUT_RETRY, NORMAL);
            }
        } else if !lit && !powered && !self.torch_history.burned_out(pos) {
            self.set_block(
                pos,
                with(state, &[("lit", "true")]),
                UPDATE_ALL,
                UPDATE_LIMIT,
            );
        }
    }

    fn schedule_redstone(&mut self, kind: &'static str, pos: BlockPos, delay: i32, priority: i32) {
        if self
            .block_ticks
            .schedule_with_priority(kind, pos, self.game_time, delay, priority)
        {
            self.mark_changed(pos.chunk());
        }
    }

    pub(crate) fn cycle_repeater_delay(&mut self, pos: BlockPos, state: u32) {
        let next = REPEATER_DELAYS[repeater_delay(state) % REPEATER_DELAYS.len()];
        self.set_block(
            pos,
            with(state, &[("delay", next)]),
            UPDATE_ALL,
            UPDATE_LIMIT,
        );
    }

    pub(crate) fn repeater_shape(&self, pos: BlockPos, state: u32) -> u32 {
        let locked = self.repeater_locked(pos, state);
        with(state, &[("locked", if locked { "true" } else { "false" })])
    }

    pub(crate) fn diode_shape_changed(
        &self,
        pos: BlockPos,
        state: u32,
        direction: Direction,
        neighbor: u32,
    ) -> u32 {
        let input = input_direction(state);
        if direction == Direction::Down && !block_behavior().is_top_rigid(neighbor) {
            crate::block::removed(state)
        } else if block_states().name(state) == Some(REPEATER)
            && direction != input
            && direction != input.opposite()
        {
            self.repeater_shape(pos, state)
        } else {
            state
        }
    }

    fn repeater_locked(&self, pos: BlockPos, state: u32) -> bool {
        let side = input_direction(state).clockwise();
        [side, side.opposite()].into_iter().any(|direction| {
            self.block_state(step(pos, direction)).is_some_and(|state| {
                is_diode(block_states().name(state))
                    && self.directional_signal(step(pos, direction), state, direction.opposite())
                        != 0
            })
        })
    }

    fn repeater_input(&self, pos: BlockPos, state: u32) -> Option<bool> {
        let direction = input_direction(state);
        if self
            .block_state(step(pos, direction))
            .is_some_and(|state| wire_power(state) != 0)
        {
            Some(true)
        } else {
            self.signal_from(pos, [direction], true)
        }
    }

    pub(crate) fn repeater_placed_by_player(&mut self, pos: BlockPos, state: u32) {
        if self.repeater_input(pos, state) == Some(true) {
            self.schedule_redstone(REPEATER, pos, 1, NORMAL);
        }
    }

    fn check_diode_support(&mut self, pos: BlockPos, state: u32) -> bool {
        if self
            .block_state(step(pos, Direction::Down))
            .is_some_and(|below| block_behavior().is_top_rigid(below))
        {
            return true;
        }
        self.drop_resources(state, pos, &crate::inventory::ItemStack::empty());
        self.set_block(pos, crate::block::removed(state), UPDATE_ALL, UPDATE_LIMIT);
        for direction in Direction::ALL {
            self.notify_neighbors(step(pos, direction), None);
        }
        false
    }

    pub(crate) fn repeater_neighbor_changed(&mut self, pos: BlockPos, state: u32) {
        if !self.check_diode_support(pos, state) {
            return;
        }
        let powered = property(state, "powered") == Some("true");
        if self.repeater_locked(pos, state)
            || self.due_diodes.contains(&(pos, REPEATER))
            || self.repeater_input(pos, state) != Some(!powered)
        {
            return;
        }
        let priority = if self.feeds_diode(pos, state) {
            EXTREMELY_HIGH
        } else if powered {
            VERY_HIGH
        } else {
            HIGH
        };
        let delay = (repeater_delay(state) * 2) as i32;
        self.schedule_redstone(REPEATER, pos, delay, priority);
    }

    pub(crate) fn tick_repeater(&mut self, pos: BlockPos, state: u32) {
        if self.repeater_locked(pos, state) {
            return;
        }
        let Some(input) = self.repeater_input(pos, state) else {
            self.schedule_redstone(REPEATER, pos, 1, NORMAL);
            return;
        };
        let powered = property(state, "powered") == Some("true");
        if powered && input {
            return;
        }
        let new = with(
            state,
            &[("powered", if powered { "false" } else { "true" })],
        );
        if self.set_block(pos, new, UPDATE_CLIENTS, UPDATE_LIMIT) && !powered && !input {
            // Once a turn-on is scheduled, it emits a pulse even if the input fell before that tick.
            let delay = (repeater_delay(state) * 2) as i32;
            self.schedule_redstone(REPEATER, pos, delay, VERY_HIGH);
        }
    }

    fn feeds_diode(&self, pos: BlockPos, state: u32) -> bool {
        let output = input_direction(state).opposite();
        self.block_state(step(pos, output)).is_some_and(|next| {
            is_diode(block_states().name(next)) && input_direction(next) != output
        })
    }

    fn comparator_output(&self, pos: BlockPos) -> usize {
        saved_comparator_output(self.container_tag(pos, COMPARATOR).ok().flatten())
    }

    fn comparator_input(&self, pos: BlockPos, state: u32) -> Option<usize> {
        let direction = input_direction(state);
        let rear = step(pos, direction);
        let Some(input) = self.block_state(rear) else {
            return (!self.signal_chunk_pending(rear)).then_some(0);
        };
        if block_states().name(input) == Some(CHEST) {
            return Some(self.simple_chest_signal(rear, input));
        }
        let strength = self
            .signal_strength(pos, [direction], true)?
            .max(wire_power(input));
        if strength < 15 && block_behavior().is_redstone_conductor(input) {
            let beyond = step(rear, direction);
            match self.block_state(beyond) {
                Some(chest) if block_states().name(chest) == Some(CHEST) => {
                    return Some(self.simple_chest_signal(beyond, chest));
                }
                None if self.signal_chunk_pending(beyond) => return None,
                _ => {}
            }
        }
        Some(strength)
    }

    fn comparator_target(&self, pos: BlockPos, state: u32) -> Option<usize> {
        let rear = self.comparator_input(pos, state)?;
        if rear == 0 {
            return Some(0);
        }
        let side = input_direction(state).clockwise();
        let mut lateral = 0;
        for direction in [side, side.opposite()] {
            let source = step(pos, direction);
            if let Some(state) = self.block_state(source) {
                let strength = if block_states().name(state) == Some(REDSTONE_BLOCK) {
                    15
                } else {
                    self.direct_signal(source, state, direction.opposite(), false)
                        .max(wire_power(state))
                };
                lateral = lateral.max(strength);
            } else if self.signal_chunk_pending(source) {
                return None;
            }
        }
        Some(if property(state, "mode") == Some("subtract") {
            rear.saturating_sub(lateral)
        } else if rear >= lateral {
            rear
        } else {
            0
        })
    }

    pub(crate) fn comparator_placed_by_player(&mut self, pos: BlockPos, state: u32) {
        if self
            .comparator_target(pos, state)
            .is_some_and(|power| power != 0)
        {
            self.schedule_redstone(COMPARATOR, pos, 1, NORMAL);
        }
    }

    pub(crate) fn comparator_neighbor_changed(&mut self, pos: BlockPos, state: u32) {
        if !self.check_diode_support(pos, state) || self.due_diodes.contains(&(pos, COMPARATOR)) {
            return;
        }
        if let Some(power) = self.comparator_target(pos, state)
            && (power != self.comparator_output(pos)
                || (power != 0) != (property(state, "powered") == Some("true")))
        {
            let priority = if self.feeds_diode(pos, state) {
                HIGH
            } else {
                NORMAL
            };
            self.schedule_redstone(COMPARATOR, pos, 2, priority);
        }
    }

    pub(crate) fn toggle_comparator_mode(&mut self, pos: BlockPos, state: u32) {
        let mode = if property(state, "mode") == Some("subtract") {
            "compare"
        } else {
            "subtract"
        };
        let state = with(state, &[("mode", mode)]);
        if self.set_block(pos, state, UPDATE_CLIENTS, UPDATE_LIMIT) {
            self.tick_comparator(pos, state);
        }
    }

    pub(crate) fn tick_comparator(&mut self, pos: BlockPos, state: u32) {
        let Some(power) = self.comparator_target(pos, state) else {
            self.schedule_redstone(COMPARATOR, pos, 1, NORMAL);
            return;
        };
        let Ok(tag) = self.container_tag(pos, COMPARATOR) else {
            return;
        };
        let old_power = saved_comparator_output(tag);
        if power != old_power || tag.is_none() {
            let mut tag = tag.cloned().unwrap_or_else(|| new_tag(pos, COMPARATOR));
            tag.insert("OutputSignal", power as i32);
            self.store_container_tag(pos, tag);
        }
        if power != old_power || property(state, "mode") == Some("compare") {
            let powered = if power == 0 { "false" } else { "true" };
            if property(state, "powered") != Some(powered) {
                self.set_block(
                    pos,
                    with(state, &[("powered", powered)]),
                    UPDATE_CLIENTS,
                    UPDATE_LIMIT,
                );
            }
            self.update_directional_output(pos, state);
        }
    }
}
