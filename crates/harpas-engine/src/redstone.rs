//! Lever power, direct or through the attached block, and the four-tick turn-off delay of a redstone lamp.

use harpas_core::block::block_states;
use harpas_core::block_behavior::block_behavior;
use harpas_worldgen::shape_update::Direction;

use crate::block::{BlockPos, MAX_Y, MIN_Y};
use crate::neighbor::{UPDATE_ALL, UPDATE_CLIENTS, UPDATE_LIMIT, step};
use crate::place::{property, with};
use crate::world::{ChunkState, World};

pub(crate) const LEVER: &str = "minecraft:lever";
pub(crate) const LAMP: &str = "minecraft:redstone_lamp";

pub(crate) fn lamp_id(id: &str) -> Option<&'static str> {
    matches!(id, LAMP | "redstone_lamp").then_some(LAMP)
}

pub(crate) fn powered_lever(state: u32) -> bool {
    block_states().name(state) == Some(LEVER) && property(state, "powered") == Some("true")
}

/// `FaceAttachedHorizontalDirectionalBlock.getConnectedDirection`, from the support to the lever.
fn connected_direction(state: u32) -> Option<Direction> {
    match property(state, "face")? {
        "floor" => Some(Direction::Up),
        "ceiling" => Some(Direction::Down),
        "wall" => Direction::from_name(property(state, "facing")?),
        _ => None,
    }
}

impl World {
    pub(crate) fn toggle_lever(&mut self, pos: BlockPos, state: u32) {
        let powered = if powered_lever(state) {
            "false"
        } else {
            "true"
        };
        let state = with(state, &[("powered", powered)]);
        if self.set_block(pos, state, UPDATE_ALL, UPDATE_LIMIT) {
            self.update_lever_neighbors(pos, state);
        }
    }

    /// `LeverBlock.updateNeighbours` after pulling or removing a powered lever.
    pub(crate) fn update_lever_neighbors(&mut self, pos: BlockPos, state: u32) {
        if let Some(direction) = connected_direction(state) {
            self.update_neighbors_at(pos);
            self.update_neighbors_at(step(pos, direction.opposite()));
        }
    }

    /// Returns `None` when an unloaded chunk could still supply power.
    pub(crate) fn lever_signal(&self, pos: BlockPos) -> Option<bool> {
        let mut waiting_on_chunk = false;
        let mut block_at = |pos: BlockPos| {
            let state = self.block_state(pos);
            waiting_on_chunk |= state.is_none()
                && (MIN_Y..=MAX_Y).contains(&pos.y)
                && !matches!(self.chunk(pos.chunk()), Some(ChunkState::Missing));
            state
        };
        let powered = Direction::ALL.into_iter().any(|direction| {
            let neighbor = step(pos, direction);
            block_at(neighbor).is_some_and(|state| {
                powered_lever(state)
                    || (block_behavior().is_redstone_conductor(state)
                        && Direction::ALL.into_iter().any(|side| {
                            block_at(step(neighbor, side)).is_some_and(|lever| {
                                powered_lever(lever) && connected_direction(lever) == Some(side)
                            })
                        }))
            })
        });
        (powered || !waiting_on_chunk).then_some(powered)
    }

    pub(crate) fn update_lamp(&mut self, pos: BlockPos, state: u32) {
        let powered = self.lever_signal(pos) == Some(true);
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
            self.schedule_lamp_tick(pos, 4);
        }
    }

    pub(crate) fn tick_lamp(&mut self, pos: BlockPos, state: u32) {
        if property(state, "lit") != Some("true") {
            return;
        }
        match self.lever_signal(pos) {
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
            None => self.schedule_lamp_tick(pos, 1),
        }
    }

    fn schedule_lamp_tick(&mut self, pos: BlockPos, delay: i32) {
        if self.block_ticks.schedule(LAMP, pos, self.game_time, delay) {
            self.mark_changed(pos.chunk());
        }
    }
}
