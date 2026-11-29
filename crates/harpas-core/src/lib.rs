//! Shared types used by every Harpas crate
//!
//! Design: `docs/engine-core.md`.

pub mod block;
pub mod block_behavior;
pub mod chunk;
pub mod item;
pub mod math;
pub mod nbt;
pub mod noise;
pub mod random;

/// A player UUID in Minecraft's lowercase, hyphenated form.
pub fn format_uuid(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}
