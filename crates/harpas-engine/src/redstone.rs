//! Lever power, direct or through the attached block, and the four-tick turn-off delay of a redstone lamp.

use harpas_core::block::block_states;
use harpas_core::block_behavior::block_behavior;
use harpas_worldgen::shape_update::Direction;

use crate::block::BlockPos;
use crate::neighbor::{UPDATE_ALL, UPDATE_CLIENTS, UPDATE_LIMIT, step};
use crate::place::{property, with};
use crate::world::World;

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

    pub(crate) fn lever_signal(&self, pos: BlockPos) -> bool {
        Direction::ALL.into_iter().any(|direction| {
            let neighbor = step(pos, direction);
            self.block_state(neighbor).is_some_and(|state| {
                powered_lever(state)
                    || (block_behavior().is_redstone_conductor(state)
                        && Direction::ALL.into_iter().any(|side| {
                            self.block_state(step(neighbor, side)).is_some_and(|lever| {
                                powered_lever(lever) && connected_direction(lever) == Some(side)
                            })
                        }))
            })
        })
    }

    pub(crate) fn update_lamp(&mut self, pos: BlockPos, state: u32) {
        let powered = self.lever_signal(pos);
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
        } else if self.block_ticks.schedule(LAMP, pos, self.game_time, 4) {
            self.mark_changed(pos.chunk());
        }
    }

    pub(crate) fn tick_lamp(&mut self, pos: BlockPos, state: u32) {
        if property(state, "lit") == Some("true") && !self.lever_signal(pos) {
            self.set_block(
                pos,
                with(state, &[("lit", "false")]),
                UPDATE_CLIENTS,
                UPDATE_LIMIT,
            );
        }
    }
}
