//! Filling and emptying buckets of water and lava, as vanilla's `BucketItem.use`, `LiquidBlock`,
//! `SimpleWaterloggedBlock` and `ItemUtils.createFilledResult` do it.
//!
//! A bucket acts on the block the player looks at within reach (`getPlayerPOVHitResult`): an empty bucket sees
//! fluid sources and takes the first one, from a liquid block, a bubble column or a waterlogged block. A full
//! bucket looks past fluids and puts its source beside the face it sees, or into the block itself when water
//! goes into a waterloggable block. A replaceable block in the way breaks and drops its items first. In Survival
//! the held bucket turns into the other kind, a stack of empty buckets giving one up to the inventory; in Creative
//! it stays, and a filled bucket the inventory lacks is added. Not done yet: the sounds, statistics and
//! advancements, fish, axolotl and powder snow buckets, and water evaporating in the Nether.

use std::array;

use harpas_core::block::block_states;
use harpas_core::block_behavior::block_behavior;
use harpas_core::item::items;
use harpas_core::math::{cos_f32, sin_f32};
use harpas_worldgen::shape_update::Direction;

use crate::block::BlockPos;
use crate::fluid::{FluidState, FluidType};
use crate::inventory::ItemStack;
use crate::neighbor::{self, step};
use crate::place::{property, with};
use crate::world::World;
use crate::{Game, player};

/// The direction a player with `pitch` and `yaw` looks (`Entity.calculateViewVector`).
fn view_vector(pitch: f32, yaw: f32) -> [f64; 3] {
    let x_rot = pitch * (std::f32::consts::PI / 180.0);
    let y_rot = -yaw * (std::f32::consts::PI / 180.0);
    let (h, i) = (cos_f32(y_rot), sin_f32(y_rot));
    let (j, k) = (cos_f32(x_rot), sin_f32(x_rot));
    [f64::from(i * j), f64::from(-k), f64::from(h * j)]
}

/// Where a ray from `from` to `to` first enters any of `boxes` in the block at `pos` (`AABB.clip`): the fraction
/// of the ray and the face it enters.
fn clip_boxes(
    boxes: &[[f64; 6]],
    from: [f64; 3],
    to: [f64; 3],
    pos: BlockPos,
) -> Option<(f64, Direction)> {
    let delta: [f64; 3] = array::from_fn(|axis| to[axis] - from[axis]);
    let origin = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let mut scale = 1.0;
    let mut face = None;
    for bounds in boxes {
        let min: [f64; 3] = array::from_fn(|axis| origin[axis] + bounds[axis]);
        let max: [f64; 3] = array::from_fn(|axis| origin[axis] + bounds[axis + 3]);
        // X, then Y, then Z, each from the side the ray comes from (`AABB.getDirection`).
        for (axis, [low, high]) in [
            (0, [Direction::West, Direction::East]),
            (1, [Direction::Down, Direction::Up]),
            (2, [Direction::North, Direction::South]),
        ] {
            let (plane, entered) = if delta[axis] > 1.0e-7 {
                (min[axis], low)
            } else if delta[axis] < -1.0e-7 {
                (max[axis], high)
            } else {
                continue;
            };
            let t = (plane - from[axis]) / delta[axis];
            let inside = (1..3).all(|offset| {
                let other = (axis + offset) % 3;
                let at = from[other] + t * delta[other];
                min[other] - 1.0e-7 < at && at < max[other] + 1.0e-7
            });
            if 0.0 < t && t < scale && inside {
                scale = t;
                face = Some(entered);
            }
        }
    }
    face.map(|face| (scale, face))
}

/// The block a ray from `from` to `to` hits first, and the face it hits, as `BlockGetter.clip` finds it with
/// `ClipContext.Block.OUTLINE`; with `sources`, the fluid sources it crosses count too (`Fluid.SOURCE_ONLY`).
fn clip(
    world: &World,
    from: [f64; 3],
    to: [f64; 3],
    sources: bool,
) -> Option<(BlockPos, Direction)> {
    // shortcut: blocks are hit by their collision shapes cut at the block's top, not their outline shapes, so
    // rays pass through torches and plants; upgrade when the block data carries outline shapes.
    let hit = |cell: [i32; 3]| {
        let pos = BlockPos {
            x: cell[0],
            y: cell[1],
            z: cell[2],
        };
        let state = world.block_state(pos)?;
        let boxes: Vec<[f64; 6]> = block_behavior()
            .collision_shape(state)
            .iter()
            .map(|shape| {
                let corner = |i: usize| {
                    if i < 3 {
                        shape.min[i]
                    } else {
                        shape.max[i - 3]
                    }
                };
                array::from_fn(|i| f64::from(corner(i).clamp(0, 32)) / 32.0)
            })
            .filter(|bounds: &[f64; 6]| (0..3).all(|axis| bounds[axis] < bounds[axis + 3]))
            .collect();
        let block = clip_boxes(&boxes, from, to, pos);
        let fluid = FluidState::of(state);
        let liquid = if sources && fluid.is_source() {
            // A source is 8/9 of a block high, or full under more of the same fluid (`FlowingFluid.getShape`).
            let above = FluidState::of(world.block_state(step(pos, Direction::Up)).unwrap_or(0));
            let height = if above.kind().is_some() && above.is_water() == fluid.is_water() {
                1.0
            } else {
                8.0 / 9.0
            };
            clip_boxes(&[[0.0, 0.0, 0.0, 1.0, height, 1.0]], from, to, pos)
        } else {
            None
        };
        match (block, liquid) {
            (Some(block), Some(liquid)) if liquid.0 < block.0 => Some((pos, liquid.1)),
            (None, Some(liquid)) => Some((pos, liquid.1)),
            (block, _) => block.map(|block| (pos, block.1)),
        }
    };
    if from == to {
        return None;
    }
    // `BlockGetter.traverseBlocks`, from just before `from` to just past `to`.
    let start: [f64; 3] = array::from_fn(|axis| from[axis] + -1.0e-7 * (to[axis] - from[axis]));
    let end: [f64; 3] = array::from_fn(|axis| to[axis] + -1.0e-7 * (from[axis] - to[axis]));
    let mut cell = start.map(|c| c.floor() as i32);
    if let Some(found) = hit(cell) {
        return Some(found);
    }
    let delta: [f64; 3] = array::from_fn(|axis| end[axis] - start[axis]);
    let sign = delta.map(|d| {
        if d == 0.0 {
            0
        } else if d > 0.0 {
            1
        } else {
            -1
        }
    });
    let step_t: [f64; 3] = array::from_fn(|axis| {
        if sign[axis] == 0 {
            f64::MAX
        } else {
            f64::from(sign[axis]) / delta[axis]
        }
    });
    let mut t: [f64; 3] = array::from_fn(|axis| {
        let frac = start[axis] - start[axis].floor();
        step_t[axis] * if sign[axis] > 0 { 1.0 - frac } else { frac }
    });
    while t.iter().any(|&t| t <= 1.0) {
        let axis = if t[0] < t[1] {
            if t[0] < t[2] { 0 } else { 2 }
        } else if t[1] < t[2] {
            1
        } else {
            2
        };
        cell[axis] += sign[axis];
        t[axis] += step_t[axis];
        if let Some(found) = hit(cell) {
            return Some(found);
        }
    }
    None
}

/// A waterloggable block (`SimpleWaterloggedBlock`), which takes water from a bucket.
fn waterloggable(state: u32) -> bool {
    property(state, "waterlogged").is_some()
}

impl World {
    /// Takes the fluid source at `pos` (`BucketPickup.pickupBlock`), returning the bucket it fills.
    fn pick_up_fluid(&mut self, pos: BlockPos) -> Option<&'static str> {
        let state = self.block_state(pos)?;
        let air = || block_states().default_state("minecraft:air").expect("air");
        let filled = match block_states().name(state)? {
            "minecraft:water" | "minecraft:lava" if property(state, "level") == Some("0") => {
                self.set_block(pos, air(), neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT);
                if FluidState::of(state).is_water() {
                    "minecraft:water_bucket"
                } else {
                    "minecraft:lava_bucket"
                }
            }
            "minecraft:bubble_column" => {
                self.set_block(pos, air(), neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT);
                "minecraft:water_bucket"
            }
            _ if property(state, "waterlogged") == Some("true") => {
                // shortcut: a block that cannot stay without its water keeps standing; upgrade with coral fans.
                let dry = with(state, &[("waterlogged", "false")]);
                self.set_block(pos, dry, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT);
                "minecraft:water_bucket"
            }
            _ => return None,
        };
        Some(filled)
    }

    /// Puts a fluid source at `pos` (`BucketItem.emptyContents`), or beside `hit`'s face when it does not fit there.
    /// Returns whether the bucket was emptied.
    fn empty_bucket(
        &mut self,
        kind: FluidType,
        pos: BlockPos,
        sneaking: bool,
        hit: Option<(BlockPos, Direction)>,
    ) -> bool {
        let Some(state) = self.block_state(pos) else {
            return false;
        };
        let behavior = block_behavior();
        let name = block_states().name(state).unwrap_or_default();
        let replaceable = !matches!(name, "minecraft:end_portal" | "minecraft:end_gateway")
            && (behavior.can_be_replaced(state) || !behavior.is_solid(state));
        let water_into_block = waterloggable(state) && kind == FluidType::Water;
        let can_place = block_states().is_air(state)
            || ((replaceable || water_into_block) && (!sneaking || hit.is_none()));
        if !can_place {
            return hit.is_some_and(|(hit, face)| {
                self.empty_bucket(kind, step(hit, face), sneaking, None)
            });
        }
        if water_into_block {
            // `SimpleWaterloggedBlock.placeLiquid`: the bucket empties even into a block already waterlogged.
            if property(state, "waterlogged") == Some("false") {
                let wet = with(state, &[("waterlogged", "true")]);
                self.set_block(pos, wet, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT);
                self.schedule_fluid_tick(pos, kind, kind.tick_delay());
            }
            return true;
        }
        if replaceable && !behavior.is_liquid(state) {
            self.destroy_block(pos, true, neighbor::UPDATE_LIMIT);
        }
        let source = FluidState::source_of(kind).legacy_block();
        self.set_block(pos, source, neighbor::UPDATE_ALL, neighbor::UPDATE_LIMIT)
            || FluidState::of(state).is_source()
    }
}

impl Game {
    /// Uses a bucket in a hand (`BucketItem.use` through `ServerPlayerGameMode.useItem`). Returns whether the
    /// held item is a bucket this handles.
    pub(crate) fn use_bucket(&mut self, index: usize, off_hand: bool) -> bool {
        let player = &self.players[index];
        let slot = player.inventory.hand_slot(off_hand);
        let content = match player.inventory.slots[slot].name() {
            Some("minecraft:bucket") => None,
            Some("minecraft:water_bucket") => Some(FluidType::Water),
            Some("minecraft:lava_bucket") => Some(FluidType::Lava),
            _ => return false,
        };
        let Some(world) = &self.world else {
            return true;
        };
        let eye = player.eye_position();
        let view = view_vector(player.player.position.pitch, player.player.position.yaw);
        let reach = player.block_interaction_range();
        let to = array::from_fn(|axis| eye[axis] + view[axis] * reach);
        let Some((hit, face)) = clip(world, eye, to, content.is_none()) else {
            return true;
        };
        let mode = player.player.profile.game_mode;
        let sneaking = player.secondary_use;
        // `mayInteract` and `mayUseItemAt`: spawn protection, and building, which Adventure lacks.
        if self.spawn_protects(index, hit) || mode == player::GameMode::Adventure {
            return true;
        }
        let world = self.world.as_mut().expect("checked above");
        let filled = match content {
            None => match world.pick_up_fluid(hit) {
                Some(filled) => filled,
                None => return true,
            },
            Some(kind) => {
                let clicked = world.block_state(hit).unwrap_or(0);
                let target = if waterloggable(clicked) && kind == FluidType::Water {
                    hit
                } else {
                    step(hit, face)
                };
                if !world.empty_bucket(kind, target, sneaking, Some((hit, face))) {
                    return true;
                }
                // In Creative the full bucket is kept, and is already in the inventory.
                "minecraft:bucket"
            }
        };
        let mut result = ItemStack {
            item: items().id(filled).expect("a vanilla bucket"),
            count: 1,
            ..ItemStack::empty()
        };
        let inventory = &mut self.players[index].inventory;
        if mode == player::GameMode::Creative {
            let held = inventory.slots[5..].iter().any(|stack| {
                !stack.is_empty()
                    && stack.item == result.item
                    && stack.components == result.components
            });
            if content.is_none() && !held {
                inventory.add(&mut result, true);
            }
            return true;
        }
        let held = &mut inventory.slots[slot];
        held.count -= 1;
        if held.count <= 0 {
            *held = result;
            return true;
        }
        inventory.add(&mut result, false);
        if !result.is_empty() {
            self.drop_item(index, result);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_enters_the_nearest_face_of_a_box() {
        let pos = BlockPos { x: 2, y: 0, z: 0 };
        let full = [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
        let (t, face) = clip_boxes(&full, [0.5, 0.5, 0.5], [4.5, 0.5, 0.5], pos).unwrap();
        assert_eq!((t, face), (0.375, Direction::West));
        let (_, face) = clip_boxes(&full, [2.5, 3.0, 0.5], [2.5, -1.0, 0.5], pos).unwrap();
        assert_eq!(face, Direction::Up);
        assert!(clip_boxes(&full, [0.5, 1.5, 0.5], [4.5, 1.5, 0.5], pos).is_none());
        // A ray that does not reach the box misses it.
        assert!(clip_boxes(&full, [0.5, 0.5, 0.5], [1.5, 0.5, 0.5], pos).is_none());
    }

    #[test]
    fn looking_down_and_south_faces_down_and_south() {
        let [x, y, z] = view_vector(90.0, 0.0);
        assert!(x.abs() < 1e-6 && (y + 1.0).abs() < 1e-6 && z.abs() < 1e-6);
        let [x, y, z] = view_vector(0.0, 0.0);
        assert!(x.abs() < 1e-6 && y.abs() < 1e-6 && (z - 1.0).abs() < 1e-6);
        let [x, _, _] = view_vector(0.0, 90.0);
        assert!((x + 1.0).abs() < 1e-6);
    }
}
