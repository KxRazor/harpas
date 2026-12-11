//! Random ticks during the chunk tick (`ServerLevel.tickChunk`): every game tick, `random_tick_speed` random
//! blocks of each section that holds a randomly ticking block, in the chunks near a player.

use harpas_core::block::block_states;
use harpas_core::nbt::{Compound, Nbt};
use harpas_core::random::RandomSource;

use crate::block::BlockPos;
use crate::neighbor::{UPDATE_ALL, UPDATE_CLIENTS, UPDATE_LIMIT};
use crate::place::{property, with};
use crate::player::PlayerState;
use crate::spawning::{CAP_RADIUS, spawning_players};
use crate::world::{ChunkPos, ChunkState, World, air_states};

pub(crate) const SUGAR_CANE: &str = "minecraft:sugar_cane";
const CACTUS: &str = "minecraft:cactus";
const KELP: &str = "minecraft:kelp";
/// The age at which kelp stops growing (`GrowingPlantHeadBlock.MAX_AGE`).
const KELP_MAX_AGE: u8 = 25;
const BEETROOTS: &str = "minecraft:beetroots";
/// The blocks that grow like wheat (`CropBlock`), with their maximum age.
const CROPS: [(&str, u8); 4] = [
    ("minecraft:wheat", 7),
    ("minecraft:carrots", 7),
    ("minecraft:potatoes", 7),
    (BEETROOTS, 3),
];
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

/// The name, age and maximum age of a crop.
fn crop(state: u32) -> Option<(&'static str, u8, u8)> {
    let name = block_states().name(state)?;
    let &(name, max) = CROPS.iter().find(|(crop, _)| *crop == name)?;
    Some((name, property(state, "age")?.parse().ok()?, max))
}

/// The `age` property of a block, or 0.
fn age(state: u32) -> u8 {
    property(state, "age")
        .and_then(|age| age.parse().ok())
        .unwrap_or(0)
}

/// Whether the block ticks randomly (`BlockBehaviour.isRandomlyTicking`): crops only until they are ripe,
/// kelp until its last age.
pub(crate) fn ticks_randomly(state: u32) -> bool {
    match block_states().name(state) {
        Some(SUGAR_CANE | CACTUS) => true,
        Some(KELP) => age(state) < KELP_MAX_AGE,
        _ => crop(state).is_some_and(|(_, age, max)| age < max),
    }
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
                    match block_states().name(state) {
                        Some(SUGAR_CANE) => self.random_tick_sugar_cane(block, state),
                        Some(CACTUS) => self.random_tick_cactus(block, state),
                        Some(KELP) => self.random_tick_kelp(block, state),
                        _ => self.random_tick_crop(block, state),
                    }
                }
            }
        }
    }

    /// The height of the column of `name` that ends at `pos`, or `None` when the block above it is not air.
    /// Above the world is void air.
    fn column_below_air(&self, pos: BlockPos, name: &str) -> Option<i32> {
        let above = BlockPos {
            y: pos.y + 1,
            ..pos
        };
        if self
            .block_state(above)
            .is_some_and(|state| !air_states().contains(&state))
        {
            return None;
        }
        let mut height = 1;
        while self
            .block_state(BlockPos {
                y: pos.y - height,
                ..pos
            })
            .and_then(|state| block_states().name(state))
            == Some(name)
        {
            height += 1;
        }
        Some(height)
    }

    /// Sugar cane with air above grows one age, and at age 15 a new cane above it, up to three blocks tall
    /// (`SugarCaneBlock.randomTick`).
    pub(crate) fn random_tick_sugar_cane(&mut self, pos: BlockPos, state: u32) {
        let above = BlockPos {
            y: pos.y + 1,
            ..pos
        };
        let Some(height) = self.column_below_air(pos, SUGAR_CANE) else {
            return;
        };
        if height >= 3 {
            return;
        }
        let age = age(state);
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

    /// Cactus with air above ages up to 15. At age 8 it may grow a flower above, more likely on a column three
    /// blocks tall; at age 15 a column shorter than three grows a new cactus above (`CactusBlock.randomTick`).
    pub(crate) fn random_tick_cactus(&mut self, pos: BlockPos, state: u32) {
        let above = BlockPos {
            y: pos.y + 1,
            ..pos
        };
        let Some(height) = self.column_below_air(pos, CACTUS) else {
            return;
        };
        let age = age(state);
        if age == 8 {
            // The flower above always survives: the cactus below it supports it.
            let chance = if height >= 3 { 0.25 } else { 0.1 };
            if self.random.next_double() <= chance {
                let flower = block_states()
                    .default_state("minecraft:cactus_flower")
                    .expect("cactus flower");
                self.set_block(above, flower, UPDATE_ALL, UPDATE_LIMIT);
            }
        } else if age == 15 && height < 3 {
            let cactus = block_states().default_state(CACTUS).expect("cactus");
            self.set_block(above, cactus, UPDATE_ALL, UPDATE_LIMIT);
            self.set_block(pos, with(state, &[("age", "0")]), 0, UPDATE_LIMIT);
        }
        // The new age is not sent to the players (flag 260), as with sugar cane.
        if age < 15 {
            let age = (age + 1).to_string();
            self.set_block(pos, with(state, &[("age", &age)]), 0, UPDATE_LIMIT);
        }
    }

    /// Kelp below its last age grows one block into the water above it with a chance of 14%, the new tip one
    /// age older; the old tip becomes a kelp plant (`GrowingPlantHeadBlock.randomTick`).
    pub(crate) fn random_tick_kelp(&mut self, pos: BlockPos, state: u32) {
        let age = age(state);
        if age >= KELP_MAX_AGE || self.random.next_double() >= 0.14 {
            return;
        }
        let above = BlockPos {
            y: pos.y + 1,
            ..pos
        };
        if self
            .block_state(above)
            .and_then(|state| block_states().name(state))
            != Some("minecraft:water")
        {
            return;
        }
        let age = (age + 1).to_string();
        self.set_block(
            above,
            with(state, &[("age", &age)]),
            UPDATE_ALL,
            UPDATE_LIMIT,
        );
    }

    /// A crop in raw light of 9 or more grows one age with a chance set by the farmland around it and the
    /// crops of its kind beside it (`CropBlock.randomTick`); beetroots first skip a third of their ticks.
    pub(crate) fn random_tick_crop(&mut self, pos: BlockPos, state: u32) {
        let Some((name, age, max)) = crop(state) else {
            return;
        };
        if name == BEETROOTS && self.random.next_int_bounded(3) == 0 {
            return;
        }
        if !self.raw_brightness(pos).is_some_and(|light| light >= 9) || age >= max {
            return;
        }
        let speed = self.crop_growth_speed(pos, name);
        if self.random.next_int_bounded((25.0 / speed) as i32 + 1) == 0 {
            let age = (age + 1).to_string();
            self.set_block(
                pos,
                with(state, &[("age", &age)]),
                UPDATE_CLIENTS,
                UPDATE_LIMIT,
            );
        }
    }

    /// `CropBlock.getGrowthSpeed`: farmland below and around the crop speeds it up, more when moist, and
    /// neighbors of the same crop in a row on both axes or diagonally halve it.
    pub(crate) fn crop_growth_speed(&self, pos: BlockPos, name: &str) -> f32 {
        let at = |x, y, z| BlockPos {
            x: pos.x + x,
            y: pos.y + y,
            z: pos.z + z,
        };
        let mut speed = 1.0f32;
        for x in -1..=1 {
            for z in -1..=1 {
                let below = self.block_state(at(x, -1, z));
                // shortcut: vanilla reads the `grows_crops` tag, which only holds farmland in vanilla data;
                // resolve the tag once datapacks can change block tags.
                let mut block_speed = match below {
                    Some(state) if block_states().name(state) == Some("minecraft:farmland") => {
                        if property(state, "moisture").is_some_and(|moisture| moisture != "0") {
                            3.0
                        } else {
                            1.0
                        }
                    }
                    _ => 0.0,
                };
                if x != 0 || z != 0 {
                    block_speed /= 4.0;
                }
                speed += block_speed;
            }
        }
        let is = |x, z| {
            self.block_state(at(x, 0, z))
                .and_then(|state| block_states().name(state))
                == Some(name)
        };
        let horizontal = is(-1, 0) || is(1, 0);
        let vertical = is(0, -1) || is(0, 1);
        if (horizontal && vertical) || is(-1, -1) || is(1, -1) || is(1, 1) || is(-1, 1) {
            speed /= 2.0;
        }
        speed
    }
}
