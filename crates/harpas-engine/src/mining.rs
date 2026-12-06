//! Mining speed and harvest rules for vanilla pickaxes, shovels and axes.

use std::io;

use harpas_core::block::block_states;
use harpas_worldgen::{WorldgenData, WorldgenDataError};

use crate::inventory::ItemStack;
use crate::item_data::ItemCodec;
use crate::world::World;

/// Mining rules resolved from the installed block tags.
#[derive(Debug)]
pub struct MiningRules {
    pickaxe_blocks: Vec<bool>,
    shovel_blocks: Vec<bool>,
    axe_blocks: Vec<bool>,
    incorrect_wooden: Vec<bool>,
    incorrect_stone: Vec<bool>,
    incorrect_iron: Vec<bool>,
    incorrect_diamond: Vec<bool>,
    incorrect_gold: Vec<bool>,
    incorrect_netherite: Vec<bool>,
}

/// How the selected item breaks a block before player modifiers are applied.
#[derive(Debug, Clone, Copy)]
pub struct Mining {
    /// Base mining speed.
    pub speed: f32,
    /// Whether the player can collect this block's drops.
    pub can_harvest: bool,
    durability: Option<i32>,
}

impl Mining {
    pub(crate) fn by_hand(state: u32) -> Self {
        Self {
            speed: 1.0,
            can_harvest: !block_states().requires_correct_tool(state),
            durability: None,
        }
    }

    /// Applies the wear from a completed break to the corresponding tool. Returns whether it broke.
    pub fn wear(self, codec: &ItemCodec, tool: &mut ItemStack) -> io::Result<bool> {
        self.durability
            .map_or(Ok(false), |maximum| codec.wear_tool(tool, maximum))
    }
}

impl MiningRules {
    /// Resolves the mineable and tool-tier tags, including their nested block tags.
    pub fn new(data: &WorldgenData) -> Result<Self, WorldgenDataError> {
        Ok(Self {
            pickaxe_blocks: data.block_tag_states("minecraft:mineable/pickaxe")?,
            shovel_blocks: data.block_tag_states("minecraft:mineable/shovel")?,
            axe_blocks: data.block_tag_states("minecraft:mineable/axe")?,
            incorrect_wooden: data.block_tag_states("minecraft:incorrect_for_wooden_tool")?,
            incorrect_stone: data.block_tag_states("minecraft:incorrect_for_stone_tool")?,
            incorrect_iron: data.block_tag_states("minecraft:incorrect_for_iron_tool")?,
            incorrect_diamond: data.block_tag_states("minecraft:incorrect_for_diamond_tool")?,
            incorrect_gold: data.block_tag_states("minecraft:incorrect_for_gold_tool")?,
            incorrect_netherite: data.block_tag_states("minecraft:incorrect_for_netherite_tool")?,
        })
    }

    /// Determines speed and harvest eligibility for a held item with its default mining rules.
    pub fn for_block(&self, state: u32, tool: &ItemStack) -> Mining {
        let mut mining = Mining::by_hand(state);
        if tool.is_empty() {
            return mining;
        }
        let Some((material, kind)) = tool
            .name()
            .and_then(|name| name.strip_prefix("minecraft:"))
            .and_then(|name| name.rsplit_once('_'))
        else {
            return mining;
        };
        let blocks = match kind {
            "pickaxe" => &self.pickaxe_blocks,
            "shovel" => &self.shovel_blocks,
            "axe" => &self.axe_blocks,
            _ => return mining,
        };
        let (speed, durability, incorrect) = match material {
            "wooden" => (2.0, 59, &self.incorrect_wooden),
            "stone" => (4.0, 131, &self.incorrect_stone),
            "iron" => (6.0, 250, &self.incorrect_iron),
            "diamond" => (8.0, 1561, &self.incorrect_diamond),
            "golden" => (12.0, 32, &self.incorrect_gold),
            "netherite" => (9.0, 2031, &self.incorrect_netherite),
            _ => return mining,
        };
        if block_states().hardness(state) > 0.0 {
            mining.durability = Some(durability);
        }
        let state = state as usize;
        if blocks.get(state) == Some(&true) {
            mining.speed = speed;
            mining.can_harvest |= !incorrect[state];
        }
        mining
    }
}

impl World {
    pub(crate) fn mining(&self, state: u32, tool: &ItemStack) -> Mining {
        self.mining
            .as_deref()
            .filter(|_| {
                !self
                    .block_item_codec()
                    .component_removed(tool, "minecraft:tool")
            })
            .map_or_else(
                || Mining::by_hand(state),
                |rules| rules.for_block(state, tool),
            )
    }
}
