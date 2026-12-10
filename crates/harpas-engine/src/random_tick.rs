//! Random ticks during the chunk tick (`ServerLevel.tickChunk`): every game tick, `random_tick_speed` random
//! blocks of each section that holds a randomly ticking block, in the chunks near a player.

use harpas_core::block::block_states;
use harpas_core::nbt::{Compound, Nbt};
use harpas_core::random::RandomSource;

use crate::block::BlockPos;
use crate::neighbor::{UPDATE_ALL, UPDATE_LIMIT};
use crate::place::{property, with};
use crate::player::PlayerState;
use crate::spawning::{CAP_RADIUS, spawning_players};
use crate::world::{ChunkPos, ChunkState, World, air_states};

pub(crate) const SUGAR_CANE: &str = "minecraft:sugar_cane";
/// The default of the `random_tick_speed` game rule.
const DEFAULT_SPEED: u32 = 3;

pub(crate) struct RandomTicks {
    /// The `random_tick_speed` game rule, read when the world opens.
    pub(crate) speed: u32,
    /// The state of the generator that picks the blocks (`Level.randValue`), seeded randomly as in vanilla.
    rand_value: i32,
}

impl RandomTicks {
    pub(crate) fn new(game_rules: Option<&Compound>, seed: i32) -> Self {
        let speed = match game_rules.and_then(|rules| rules.get("minecraft:random_tick_speed")) {
            Some(Nbt::Int(speed)) => (*speed).max(0) as u32,
            _ => DEFAULT_SPEED,
        };
        Self {
            speed,
            rand_value: seed,
        }
    }

    /// A random block of the 16x16x16 cube at `x`, `y`, `z` (`Level.getBlockRandomPos`).
    pub(crate) fn block_pos(&mut self, x: i32, y: i32, z: i32) -> BlockPos {
        self.rand_value = self.rand_value.wrapping_mul(3).wrapping_add(1_013_904_223);
        let value = self.rand_value >> 2;
        BlockPos {
            x: x + (value & 15),
            y: y + (value >> 16 & 15),
            z: z + (value >> 8 & 15),
        }
    }
}

fn ticks_randomly(state: u32) -> bool {
    block_states().name(state) == Some(SUGAR_CANE)
}

impl World {
    /// Ticks random blocks in the chunks within 128 blocks of a player, in the order vanilla shuffles them
    /// (`ServerChunkCache.tickChunks`).
    pub(crate) fn tick_random(&mut self, players: &[PlayerState]) {
        if self.random_ticks.speed == 0 {
            return;
        }
        let players = spawning_players(players);
        if players.is_empty() {
            return;
        }
        // shortcut: without the creature data the simulation distance is unknown, so it is taken as the 8
        // chunks the 128-block limit allows; pass the server's own once the world keeps it.
        let distance = self
            .spawning
            .rules
            .as_ref()
            .map_or(CAP_RADIUS, |rules| rules.simulation_distance);
        let candidates: Vec<_> = self.wanted_set.iter().copied().collect();
        let mut chunks = self.spawning_chunks(candidates, &players, distance);
        for index in (1..chunks.len()).rev() {
            let other = self.random.next_int_bounded(index as i32 + 1) as usize;
            chunks.swap(index, other);
        }
        for chunk in chunks {
            self.tick_random_chunk(chunk);
        }
    }

    /// Ticks `random_tick_speed` random blocks in each section of the chunk that holds a randomly ticking
    /// block, from the bottom section up.
    pub(crate) fn tick_random_chunk(&mut self, pos: ChunkPos) {
        let Some(ChunkState::Loaded(chunk)) = self.chunk(pos) else {
            return;
        };
        let mut sections: Vec<i32> = chunk
            .sections
            .iter()
            .filter(|section| {
                section.section.as_ref().is_some_and(|section| {
                    let states = section.block_states();
                    // A section with global IDs has many kinds of blocks, and is always sampled.
                    states
                        .palette()
                        .is_none_or(|palette| palette.iter().any(|&state| ticks_randomly(state)))
                })
            })
            .map(|section| i32::from(section.y))
            .collect();
        sections.sort_unstable();
        for y in sections {
            for _ in 0..self.random_ticks.speed {
                let block = self.random_ticks.block_pos(pos.x * 16, y * 16, pos.z * 16);
                if let Some(state) = self.block_state(block)
                    && ticks_randomly(state)
                {
                    self.random_tick_sugar_cane(block, state);
                }
            }
        }
    }

    /// Sugar cane with air above grows one age, and at age 15 a new cane above it, up to three blocks tall
    /// (`SugarCaneBlock.randomTick`).
    pub(crate) fn random_tick_sugar_cane(&mut self, pos: BlockPos, state: u32) {
        let above = BlockPos {
            y: pos.y + 1,
            ..pos
        };
        // Above the world is void air.
        if self
            .block_state(above)
            .is_some_and(|state| !air_states().contains(&state))
        {
            return;
        }
        let mut height = 1;
        while self
            .block_state(BlockPos {
                y: pos.y - height,
                ..pos
            })
            .and_then(|state| block_states().name(state))
            == Some(SUGAR_CANE)
        {
            height += 1;
        }
        if height >= 3 {
            return;
        }
        let age: u8 = property(state, "age")
            .and_then(|age| age.parse().ok())
            .unwrap_or(0);
        // The new age is not sent to the players (flag 260), as in vanilla.
        if age == 15 {
            let cane = block_states()
                .default_state(SUGAR_CANE)
                .expect("sugar cane");
            self.set_block(above, cane, UPDATE_ALL, UPDATE_LIMIT);
            self.set_block(pos, with(state, &[("age", "0")]), 0, UPDATE_LIMIT);
        } else {
            let age = (age + 1).to_string();
            self.set_block(pos, with(state, &[("age", &age)]), 0, UPDATE_LIMIT);
        }
    }
}
