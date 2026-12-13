//! Compare the M4.1 Overworld Survival progression from an empty inventory to obsidian across a restart.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::ffi::OsStr;
use std::io::Write as _;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use gameplay::{
    Client, flat_survival_servers, move_player, play_packet, start_flat_harpas, start_flat_vanilla,
    stop,
};
use harpas_anvil::{Chunk, dimension_dir, read_chunk};
use harpas_core::block::block_states;
use harpas_core::item::items;
use harpas_core::nbt::{Compound, List, Nbt};
use harpas_java::offline_uuid;
use harpas_protocol_java::codec;
use harpas_protocol_java::v26_1::play::{self, BlockFace, BlockPos, clientbound::Packet};
use reference::{Folder, Reference, Server};

const PLAYER_NAME: &str = "Miner";
const TABLE_POS: BlockPos = BlockPos { x: 2, y: -60, z: 1 };
const FURNACE_POS: BlockPos = BlockPos { x: 4, y: -60, z: 1 };
const FINAL_HOTBAR_SLOT: i16 = 4;

const OAK_LOGS: [BlockPos; 4] = [
    BlockPos { x: 2, y: -60, z: 4 },
    BlockPos { x: 3, y: -60, z: 4 },
    BlockPos { x: 4, y: -60, z: 4 },
    BlockPos { x: 5, y: -60, z: 4 },
];
const FIRST_STONE: [BlockPos; 3] = [
    BlockPos { x: 2, y: -60, z: 6 },
    BlockPos { x: 3, y: -60, z: 6 },
    BlockPos { x: 4, y: -60, z: 6 },
];
const MORE_STONE: [BlockPos; 12] = [
    BlockPos { x: 5, y: -60, z: 6 },
    BlockPos { x: 6, y: -60, z: 6 },
    BlockPos { x: 7, y: -60, z: 6 },
    BlockPos { x: 8, y: -60, z: 6 },
    BlockPos { x: 9, y: -60, z: 6 },
    BlockPos {
        x: 10,
        y: -60,
        z: 6,
    },
    BlockPos {
        x: 11,
        y: -60,
        z: 6,
    },
    BlockPos {
        x: 12,
        y: -60,
        z: 6,
    },
    BlockPos {
        x: 13,
        y: -60,
        z: 6,
    },
    BlockPos { x: 2, y: -60, z: 8 },
    BlockPos { x: 3, y: -60, z: 8 },
    BlockPos { x: 4, y: -60, z: 8 },
];
const COAL_ORES: [BlockPos; 2] = [
    BlockPos {
        x: 2,
        y: -60,
        z: 10,
    },
    BlockPos {
        x: 3,
        y: -60,
        z: 10,
    },
];
const IRON_ORES: [BlockPos; 4] = [
    BlockPos {
        x: 5,
        y: -60,
        z: 10,
    },
    BlockPos {
        x: 6,
        y: -60,
        z: 10,
    },
    BlockPos {
        x: 7,
        y: -60,
        z: 10,
    },
    BlockPos {
        x: 8,
        y: -60,
        z: 10,
    },
];
const DIAMOND_ORES: [BlockPos; 3] = [
    BlockPos {
        x: 2,
        y: -60,
        z: 12,
    },
    BlockPos {
        x: 3,
        y: -60,
        z: 12,
    },
    BlockPos {
        x: 4,
        y: -60,
        z: 12,
    },
];
const OBSIDIAN_POS: BlockPos = BlockPos {
    x: 6,
    y: -60,
    z: 12,
};

fn item_id(name: &str) -> i32 {
    items()
        .id(name)
        .unwrap_or_else(|| panic!("unknown item {name}")) as i32
}

struct OpenMenu {
    window_id: i32,
    state_id: i32,
    slots: Vec<play::ItemStack>,
}

struct Player {
    label: &'static str,
    client: Client,
    pos: [f64; 3],
    slots: Vec<play::ItemStack>,
    state_id: i32,
    selected_hotbar: i16,
    open: Option<OpenMenu>,
    sequence: i32,
}

impl Player {
    fn join(port: u16, label: &'static str) -> Self {
        let client = Client::join(port, PLAYER_NAME);
        let mut player = Self {
            label,
            client,
            pos: [0.5, -60.0, 0.5],
            slots: Vec::new(),
            state_id: 0,
            selected_hotbar: 0,
            open: None,
            sequence: 0,
        };
        let mut positioned = false;
        let mut chunk_zero = false;
        let mut inventory_ready = false;
        let mut held_ready = false;
        player.pump(
            "initial join state",
            Duration::from_secs(30),
            |packet, state| {
                match packet {
                    Packet::SynchronizePlayerPosition(_) => positioned = true,
                    Packet::ChunkDataAndUpdateLight(chunk) if chunk.x == 0 && chunk.z == 0 => {
                        chunk_zero = true;
                    }
                    Packet::SetContainerContent(content) if content.window_id == 0 => {
                        inventory_ready = true;
                    }
                    Packet::SetHeldItem(_) => held_ready = true,
                    _ => {}
                }
                let _ = state;
                (positioned && chunk_zero && inventory_ready && held_ready).then_some(())
            },
        );
        play_packet(
            &mut player.client,
            play::serverbound::SetPlayerRotation {
                yaw: 0.0,
                pitch: 0.0,
                flags: play::MovementFlags {
                    on_ground: true,
                    ..Default::default()
                },
            },
        );
        player
    }

    fn next_sequence(&mut self) -> i32 {
        self.sequence += 1;
        self.sequence
    }

    fn pump<T>(
        &mut self,
        what: &str,
        timeout: Duration,
        mut check: impl FnMut(&Packet, &PlayerStateView<'_>) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let bytes = self.client.next(&format!("{}: {what}", self.label));
            let Ok(packet) = decode_packet(&bytes) else {
                continue;
            };
            match &packet {
                Packet::KeepAlive(keep_alive) => {
                    play_packet(
                        &mut self.client,
                        play::serverbound::KeepAlive { id: keep_alive.id },
                    );
                }
                Packet::ChunkBatchFinished(_) => {
                    play_packet(
                        &mut self.client,
                        play::serverbound::ChunkBatchReceived {
                            chunks_per_tick: 25.0,
                        },
                    );
                }
                Packet::SynchronizePlayerPosition(pos) => {
                    self.pos = [pos.x, pos.y, pos.z];
                    play_packet(
                        &mut self.client,
                        play::serverbound::ConfirmTeleportation {
                            teleport_id: pos.teleport_id,
                        },
                    );
                    play_packet(&mut self.client, play::serverbound::PlayerLoaded);
                }
                Packet::SetHeldItem(held) => {
                    self.selected_hotbar = held.slot as i16;
                }
                Packet::SetContainerContent(content) => {
                    if content.window_id == 0 {
                        self.state_id = content.state_id;
                        self.slots = content.slots.clone();
                    } else if let Some(open) = &mut self.open
                        && open.window_id == content.window_id
                    {
                        open.state_id = content.state_id;
                        open.slots = content.slots.clone();
                    }
                }
                Packet::SetContainerSlot(update) => {
                    let slot = usize::try_from(update.slot).ok();
                    if update.window_id == 0 {
                        self.state_id = update.state_id;
                        if let Some(slot) = slot
                            && slot < self.slots.len()
                        {
                            self.slots[slot] = update.item.clone();
                        }
                    } else if let Some(open) = &mut self.open
                        && open.window_id == update.window_id
                    {
                        open.state_id = update.state_id;
                        if let Some(slot) = slot
                            && slot < open.slots.len()
                        {
                            open.slots[slot] = update.item.clone();
                        }
                    }
                }
                _ => {}
            }
            let view = PlayerStateView {
                slots: &self.slots,
                open: self.open.as_ref(),
            };
            if let Some(value) = check(&packet, &view) {
                return value;
            }
        }
        panic!("{}: timed out waiting for {what}", self.label);
    }

    fn sync(&mut self) {
        self.client.send_command("list");
        self.pump(
            "list sync",
            Duration::from_secs(15),
            |packet, _| match packet {
                Packet::SystemChatMessage(reply)
                    if matches!(&reply.content, codec::Nbt::Compound(text)
                    if text.get("translate") == Some(&codec::Nbt::from("commands.list.players"))) =>
                {
                    Some(())
                }
                _ => None,
            },
        );
    }

    /// Walks along clear lanes without exceeding the per-tick movement limit.
    fn walk_to(&mut self, target: [f64; 3]) {
        let dz = (self.pos[2] - target[2]).abs();
        if dz > 1.5 {
            self.walk_segment([0.5, target[1], self.pos[2]]);
            self.walk_segment([0.5, target[1], target[2]]);
        } else if dz > 0.1 {
            self.walk_segment([self.pos[0], target[1], target[2]]);
        }
        self.walk_segment(target);
    }

    fn walk_segment(&mut self, target: [f64; 3]) {
        let dx = target[0] - self.pos[0];
        let dy = target[1] - self.pos[1];
        let dz = target[2] - self.pos[2];
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        if dist < 1e-4 {
            return;
        }
        let steps = (dist / 4.0).ceil() as usize;
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let next = [
                self.pos[0] + dx * t,
                self.pos[1] + dy * t,
                self.pos[2] + dz * t,
            ];
            move_player(&mut self.client, next, true);
            if step < steps {
                thread::sleep(Duration::from_millis(60));
            }
        }
        self.pos = target;
        // Let the server finish this tick before the next movement segment starts.
        thread::sleep(Duration::from_millis(60));
    }

    fn count_in_player(&self, name: &str) -> i32 {
        let id = item_id(name);
        self.slots
            .iter()
            .skip(9)
            .take(36)
            .filter(|stack| stack.count > 0 && stack.item == id)
            .map(|stack| stack.count)
            .sum()
    }

    fn find_player_slot(&self, name: &str) -> i16 {
        let id = item_id(name);
        self.slots
            .iter()
            .enumerate()
            .skip(9)
            .take(36)
            .find(|(_, stack)| stack.count > 0 && stack.item == id)
            .map(|(slot, _)| slot as i16)
            .unwrap_or_else(|| panic!("{}: missing {name} in inventory", self.label))
    }

    fn find_open_player_slot(&self, name: &str, player_start: usize) -> i16 {
        let id = item_id(name);
        let open = self.open.as_ref().expect("open menu");
        open.slots
            .iter()
            .enumerate()
            .skip(player_start)
            .take(36)
            .find(|(_, stack)| stack.count > 0 && stack.item == id)
            .map(|(slot, _)| slot as i16)
            .unwrap_or_else(|| panic!("{}: missing {name} in open menu", self.label))
    }

    fn click_window(&mut self, window_id: i32, slot: i16, button: i8, mode: i32) {
        let current_state = if window_id == 0 {
            self.state_id
        } else {
            self.open.as_ref().expect("open menu").state_id
        };
        // Force a state ID mismatch so both servers reply with an authoritative full snapshot.
        let mismatch = (current_state + 1000) & 32_767;
        play_packet(
            &mut self.client,
            play::serverbound::ClickContainer {
                container_id: window_id,
                state_id: mismatch,
                slot,
                button,
                mode,
                changed_slots: Vec::new(),
                carried: None,
            },
        );
        self.pump(
            "click sync",
            Duration::from_secs(15),
            |packet, _| match packet {
                Packet::SetContainerContent(content) if content.window_id == window_id => Some(()),
                _ => None,
            },
        );
    }

    fn select_hotbar(&mut self, hotbar_slot: i16) {
        assert!((0..9).contains(&hotbar_slot));
        play_packet(
            &mut self.client,
            play::serverbound::SetHeldItem { slot: hotbar_slot },
        );
        self.selected_hotbar = hotbar_slot;
    }

    fn hold_item(&mut self, name: &str) {
        let slot = self.find_player_slot(name);
        if (36..45).contains(&slot) {
            self.select_hotbar(slot - 36);
        } else {
            // Swap with hotbar slot 0 (mode 2 = SWAP, button = hotbar index).
            self.click_window(0, slot, 0, 2);
            self.select_hotbar(0);
        }
    }

    fn hold_item_in_slot(&mut self, name: &str, hotbar_slot: i16) {
        let slot = self.find_player_slot(name);
        let target_menu_slot = 36 + hotbar_slot;
        if slot != target_menu_slot {
            self.click_window(0, slot, hotbar_slot as i8, 2);
        }
        self.select_hotbar(hotbar_slot);
    }

    fn mine_and_collect(&mut self, pos: BlockPos, expected_drop: &str) {
        self.walk_to([f64::from(pos.x) + 0.5, -60.0, f64::from(pos.z) - 0.5]);
        let before = self.count_in_player(expected_drop);
        let drop_id = item_id(expected_drop);
        let start_seq = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::PlayerAction {
                status: play::PlayerActionStatus::StartedDigging,
                position: pos,
                face: 1,
                sequence: start_seq,
            },
        );
        let finish_seq = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::PlayerAction {
                status: play::PlayerActionStatus::FinishedDigging,
                position: pos,
                face: 1,
                sequence: finish_seq,
            },
        );
        let air = block_states().default_state("minecraft:air").unwrap();
        let mut broken = false;
        let mut moved = false;
        let mut dropped_entity = None;
        let mut picked_up = false;
        self.pump(
            &format!("mine {expected_drop} at {pos:?}"),
            Duration::from_secs(30),
            |packet, view| {
                if block_became(packet, pos, air) {
                    broken = true;
                }
                if let Packet::SetEntityMetadata(meta) = packet {
                    for entry in &meta.metadata.entries {
                        if let (8, play::MetadataValue::ItemStack(stack)) = entry
                            && stack.item == drop_id
                            && stack.count == 1
                        {
                            dropped_entity = Some(meta.entity_id);
                        }
                    }
                }
                if let Packet::PickupItem(pickup) = packet
                    && dropped_entity == Some(pickup.collected)
                {
                    assert_eq!(pickup.count, 1);
                    picked_up = true;
                }
                let count: i32 = view
                    .slots
                    .iter()
                    .skip(9)
                    .take(36)
                    .filter(|s| s.count > 0 && s.item == drop_id)
                    .map(|s| s.count)
                    .sum();
                if broken && !moved {
                    moved = true;
                    return Some(false);
                }
                (broken && picked_up && count == before + 1).then_some(true)
            },
        );
        // Step onto the broken block to collect the drop once the pickup delay expires.
        let center = [f64::from(pos.x) + 0.5, -60.0, f64::from(pos.z) + 0.5];
        move_player(&mut self.client, center, true);
        self.pos = center;
        if !(picked_up && self.count_in_player(expected_drop) == before + 1) {
            self.pump(
                &format!("collect {expected_drop} from {pos:?}"),
                Duration::from_secs(15),
                |packet, view| {
                    if let Packet::SetEntityMetadata(meta) = packet {
                        for entry in &meta.metadata.entries {
                            if let (8, play::MetadataValue::ItemStack(stack)) = entry
                                && stack.item == drop_id
                                && stack.count == 1
                            {
                                dropped_entity = Some(meta.entity_id);
                            }
                        }
                    }
                    if let Packet::PickupItem(pickup) = packet
                        && dropped_entity == Some(pickup.collected)
                    {
                        assert_eq!(pickup.count, 1);
                        picked_up = true;
                    }
                    let count: i32 = view
                        .slots
                        .iter()
                        .skip(9)
                        .take(36)
                        .filter(|s| s.count > 0 && s.item == drop_id)
                        .map(|s| s.count)
                        .sum();
                    (picked_up && count == before + 1).then_some(())
                },
            );
        }
    }

    fn place_on_ground(&mut self, target: BlockPos, item_name: &str, block_name: &str) {
        self.hold_item(item_name);
        let before = self.count_in_player(item_name);
        self.walk_to([f64::from(target.x) + 0.5, -60.0, f64::from(target.z) + 1.5]);
        let seq = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::UseItemOn {
                hand: play::Hand::MainHand,
                position: BlockPos {
                    y: target.y - 1,
                    ..target
                },
                face: BlockFace::Top,
                cursor_x: 0.5,
                cursor_y: 1.0,
                cursor_z: 0.5,
                inside_block: false,
                world_border_hit: false,
                sequence: seq,
            },
        );
        let item = item_id(item_name);
        let mut placed = false;
        self.pump(
            &format!("place {block_name} at {target:?}"),
            Duration::from_secs(15),
            |packet, view| {
                if block_became_name(packet, target, block_name) {
                    placed = true;
                }
                let count: i32 = view
                    .slots
                    .iter()
                    .skip(9)
                    .take(36)
                    .filter(|s| s.count > 0 && s.item == item)
                    .map(|s| s.count)
                    .sum();
                (placed && count == before - 1).then_some(())
            },
        );
    }

    fn open_block(&mut self, pos: BlockPos) -> i32 {
        self.walk_to([f64::from(pos.x) + 0.5, -60.0, f64::from(pos.z) + 1.5]);
        let seq = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::UseItemOn {
                hand: play::Hand::MainHand,
                position: pos,
                face: BlockFace::Top,
                cursor_x: 0.5,
                cursor_y: 1.0,
                cursor_z: 0.5,
                inside_block: false,
                world_border_hit: false,
                sequence: seq,
            },
        );
        let window_id = self.pump(
            "open screen",
            Duration::from_secs(15),
            |packet, _| match packet {
                Packet::OpenScreen(open) => Some(open.container_id),
                _ => None,
            },
        );
        self.open = Some(OpenMenu {
            window_id,
            state_id: 0,
            slots: Vec::new(),
        });
        self.pump(
            "open screen contents",
            Duration::from_secs(15),
            |packet, _| match packet {
                Packet::SetContainerContent(content) if content.window_id == window_id => Some(()),
                _ => None,
            },
        );
        window_id
    }

    fn close_menu(&mut self) {
        let open = self.open.take().expect("open menu to close");
        play_packet(
            &mut self.client,
            play::serverbound::CloseContainer {
                container_id: open.window_id,
            },
        );
        // Copy player slots back into our local window 0 mirror, then sync.
        let start = open.slots.len() - 36;
        if self.slots.len() >= 45 {
            self.slots[9..45].clone_from_slice(&open.slots[start..start + 36]);
        }
        self.sync();
    }

    /// Places one item per slot in `recipe` into the open 3x3 crafting table and shift-crafts the result.
    fn craft_table_recipe(&mut self, recipe: &[(&str, &[i16])]) {
        let window_id = self.open.as_ref().expect("open crafting table").window_id;
        for &(item_name, grid_slots) in recipe {
            let source = self.find_open_player_slot(item_name, 10);
            let before_count = self.open.as_ref().unwrap().slots[source as usize].count;
            self.click_window(window_id, source, 0, 0);
            for &grid_slot in grid_slots {
                self.click_window(window_id, grid_slot, 1, 0);
            }
            if before_count > grid_slots.len() as i32 {
                self.click_window(window_id, source, 0, 0);
            }
        }
        self.click_window(window_id, 0, 0, 1);
    }
}

struct PlayerStateView<'a> {
    slots: &'a [play::ItemStack],
    open: Option<&'a OpenMenu>,
}

/// Decodes a Play clientbound packet, falling back to a damage-component decoder for container packets
/// when worn tools carry an undelimited `minecraft:damage` VarInt component.
fn decode_packet(bytes: &[u8]) -> Result<Packet, codec::DecodeError> {
    match Packet::decode(bytes) {
        Err(codec::DecodeError::UndelimitedComponents) => decode_container_with_damage(bytes),
        other => other,
    }
}

fn decode_container_with_damage(bytes: &[u8]) -> Result<Packet, codec::DecodeError> {
    let mut input = bytes;
    let id = codec::read_varint(&mut input)?;
    let packet = match id {
        0x12 => {
            let window_id = codec::read_varint(&mut input)?;
            let state_id = codec::read_varint(&mut input)?;
            let count = usize::try_from(codec::read_varint(&mut input)?)
                .map_err(|_| codec::DecodeError::UnexpectedEnd)?;
            let mut slots = Vec::with_capacity(count);
            for _ in 0..count {
                slots.push(read_damaged_stack(&mut input)?);
            }
            let carried = read_damaged_stack(&mut input)?;
            Packet::SetContainerContent(play::clientbound::SetContainerContent {
                window_id,
                state_id,
                slots,
                carried,
            })
        }
        0x14 => {
            let window_id = codec::read_varint(&mut input)?;
            let state_id = codec::read_varint(&mut input)?;
            let bytes = input.get(..2).ok_or(codec::DecodeError::UnexpectedEnd)?;
            let slot = i16::from_be_bytes([bytes[0], bytes[1]]);
            input = &input[2..];
            let item = read_damaged_stack(&mut input)?;
            Packet::SetContainerSlot(play::clientbound::SetContainerSlot {
                window_id,
                state_id,
                slot,
                item,
            })
        }
        _ => return Err(codec::DecodeError::UndelimitedComponents),
    };
    if !input.is_empty() {
        return Err(codec::DecodeError::TrailingBytes(input.len()));
    }
    Ok(packet)
}

fn read_damaged_stack(input: &mut &[u8]) -> Result<play::ItemStack, codec::DecodeError> {
    let count = codec::read_varint(input)?;
    if count <= 0 {
        return Ok(play::ItemStack::default());
    }
    let item = codec::read_varint(input)?;
    let added = usize::try_from(codec::read_varint(input)?)
        .map_err(|_| codec::DecodeError::UnexpectedEnd)?;
    let removed = usize::try_from(codec::read_varint(input)?)
        .map_err(|_| codec::DecodeError::UnexpectedEnd)?;
    let mut patch = play::ComponentPatch::default();
    for _ in 0..added {
        let kind = codec::read_varint(input)?;
        // M4.1 Survival tools only add `minecraft:damage`, whose wire format is a single VarInt.
        let before = *input;
        let _value = codec::read_varint(input)?;
        let len = before.len() - input.len();
        patch.added.push((kind, before[..len].to_vec()));
    }
    for _ in 0..removed {
        patch.removed.push(codec::read_varint(input)?);
    }
    Ok(play::ItemStack {
        count,
        item,
        components: patch,
    })
}

fn block_became(packet: &Packet, pos: BlockPos, expected: u32) -> bool {
    match packet {
        Packet::BlockUpdate(update) => {
            update.position == pos && update.block_state as u32 == expected
        }
        Packet::UpdateSectionBlocks(update) => {
            let packed = ((expected as i32) << 12)
                | ((pos.x & 15) << 8)
                | ((pos.z & 15) << 4)
                | (pos.y & 15);
            (pos.x >> 4, pos.y >> 4, pos.z >> 4)
                == (update.section.x, update.section.y, update.section.z)
                && update.blocks.contains(&packed)
        }
        _ => false,
    }
}

fn block_became_name(packet: &Packet, pos: BlockPos, expected_name: &str) -> bool {
    let states = block_states();
    match packet {
        Packet::BlockUpdate(update) => {
            update.position == pos && states.name(update.block_state as u32) == Some(expected_name)
        }
        Packet::UpdateSectionBlocks(update) => {
            if (pos.x >> 4, pos.y >> 4, pos.z >> 4)
                != (update.section.x, update.section.y, update.section.z)
            {
                return false;
            }
            let local = ((pos.x & 15) << 8) | ((pos.z & 15) << 4) | (pos.y & 15);
            update.blocks.iter().any(|&packed| {
                (packed & 0xfff) == local
                    && states.name((packed >> 12) as u32) == Some(expected_name)
            })
        }
        _ => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ProgressionSnapshot {
    after_wood_tools: Vec<play::ItemStack>,
    after_stone_tools: Vec<play::ItemStack>,
    after_obsidian: Vec<play::ItemStack>,
    furnace_before_restart: Vec<play::ItemStack>,
}

fn run_progression(port: u16, label: &'static str) -> ProgressionSnapshot {
    let mut player = Player::join(port, label);
    assert!(
        player.slots.iter().all(|stack| stack.count == 0),
        "{label}: player must start with an empty inventory"
    );

    // 1. Gather 4 oak logs by hand, craft 16 planks, a crafting table and 12 sticks in 2x2.
    for pos in OAK_LOGS {
        player.mine_and_collect(pos, "minecraft:oak_log");
    }
    let logs = player.find_player_slot("minecraft:oak_log");
    player.click_window(0, logs, 0, 0);
    player.click_window(0, 1, 0, 0);
    player.click_window(0, 0, 0, 1);
    assert_eq!(player.count_in_player("minecraft:oak_planks"), 16);

    let planks = player.find_player_slot("minecraft:oak_planks");
    player.click_window(0, planks, 0, 0);
    for grid in 1..=4 {
        player.click_window(0, grid, 1, 0);
    }
    player.click_window(0, planks, 0, 0);
    player.click_window(0, 0, 0, 1);
    assert_eq!(player.count_in_player("minecraft:crafting_table"), 1);
    assert_eq!(player.count_in_player("minecraft:oak_planks"), 12);

    let planks = player.find_player_slot("minecraft:oak_planks");
    player.click_window(0, planks, 0, 0);
    for _ in 0..3 {
        player.click_window(0, 1, 1, 0);
        player.click_window(0, 3, 1, 0);
    }
    player.click_window(0, planks, 0, 0);
    player.click_window(0, 0, 0, 1);
    assert_eq!(player.count_in_player("minecraft:stick"), 12);
    assert_eq!(player.count_in_player("minecraft:oak_planks"), 6);

    // 2. Place crafting table and craft wooden pickaxe.
    player.place_on_ground(
        TABLE_POS,
        "minecraft:crafting_table",
        "minecraft:crafting_table",
    );
    player.open_block(TABLE_POS);
    player.craft_table_recipe(&[
        ("minecraft:oak_planks", &[1, 2, 3]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.close_menu();
    let after_wood_tools = player.slots.clone();

    // 3. Mine 3 stone with wooden pickaxe, craft stone pickaxe, then mine 12 more stone for tools and furnace.
    player.hold_item("minecraft:wooden_pickaxe");
    for pos in FIRST_STONE {
        player.mine_and_collect(pos, "minecraft:cobblestone");
    }
    player.open_block(TABLE_POS);
    player.craft_table_recipe(&[
        ("minecraft:cobblestone", &[1, 2, 3]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.close_menu();

    player.hold_item("minecraft:stone_pickaxe");
    for pos in MORE_STONE {
        player.mine_and_collect(pos, "minecraft:cobblestone");
    }
    player.open_block(TABLE_POS);
    player.craft_table_recipe(&[
        ("minecraft:cobblestone", &[1, 2, 4]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.craft_table_recipe(&[
        ("minecraft:cobblestone", &[2]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.craft_table_recipe(&[("minecraft:cobblestone", &[1, 2, 3, 4, 6, 7, 8, 9])]);
    player.close_menu();
    assert_eq!(player.count_in_player("minecraft:stone_axe"), 1);
    assert_eq!(player.count_in_player("minecraft:stone_shovel"), 1);
    assert_eq!(player.count_in_player("minecraft:furnace"), 1);
    assert_eq!(player.count_in_player("minecraft:cobblestone"), 0);
    let after_stone_tools = player.slots.clone();

    // 4. Place furnace, collect coal and raw iron, smelt 3 iron ingots (leaving a 4th raw iron smelting).
    player.place_on_ground(FURNACE_POS, "minecraft:furnace", "minecraft:furnace");
    player.hold_item("minecraft:stone_pickaxe");
    for pos in COAL_ORES {
        player.mine_and_collect(pos, "minecraft:coal");
    }
    for pos in IRON_ORES {
        player.mine_and_collect(pos, "minecraft:raw_iron");
    }

    let furnace_window = player.open_block(FURNACE_POS);
    let raw_iron = player.find_open_player_slot("minecraft:raw_iron", 3);
    player.click_window(furnace_window, raw_iron, 0, 0);
    player.click_window(furnace_window, 0, 0, 0);
    let coal = player.find_open_player_slot("minecraft:coal", 3);
    player.click_window(furnace_window, coal, 0, 0);
    player.click_window(furnace_window, 1, 0, 0);
    let iron_ingot = item_id("minecraft:iron_ingot");
    player.pump(
        "smelt three iron ingots",
        Duration::from_secs(60),
        |_, view| {
            let result = &view.open.expect("open furnace").slots[2];
            (result.item == iron_ingot && result.count >= 3).then_some(())
        },
    );
    player.click_window(furnace_window, 2, 0, 1);
    player.close_menu();
    assert_eq!(player.count_in_player("minecraft:iron_ingot"), 3);

    // 5. Craft iron pickaxe, mine diamonds, craft diamond pickaxe, select non-zero slot, mine obsidian.
    player.open_block(TABLE_POS);
    player.craft_table_recipe(&[
        ("minecraft:iron_ingot", &[1, 2, 3]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.close_menu();

    player.hold_item("minecraft:iron_pickaxe");
    for pos in DIAMOND_ORES {
        player.mine_and_collect(pos, "minecraft:diamond");
    }
    player.open_block(TABLE_POS);
    player.craft_table_recipe(&[
        ("minecraft:diamond", &[1, 2, 3]),
        ("minecraft:stick", &[5, 8]),
    ]);
    player.close_menu();

    player.hold_item_in_slot("minecraft:diamond_pickaxe", FINAL_HOTBAR_SLOT);
    player.mine_and_collect(OBSIDIAN_POS, "minecraft:obsidian");
    assert_eq!(player.count_in_player("minecraft:obsidian"), 1);

    // 6. Wait for the 4th raw iron in the furnace to finish smelting so furnace contents are deterministic.
    player.open_block(FURNACE_POS);
    let coal_id = item_id("minecraft:coal");
    player.pump(
        "fourth iron ingot finishes smelting",
        Duration::from_secs(30),
        |_, view| {
            let slots = &view.open.expect("open furnace").slots;
            (slots[0].count == 0
                && slots[1].item == coal_id
                && slots[1].count == 1
                && slots[2].item == iron_ingot
                && slots[2].count == 1)
                .then_some(())
        },
    );
    let furnace_before_restart = player.open.as_ref().unwrap().slots[..3].to_vec();
    player.close_menu();
    player.select_hotbar(FINAL_HOTBAR_SLOT);
    player.sync();

    let after_obsidian = player.slots.clone();
    ProgressionSnapshot {
        after_wood_tools,
        after_stone_tools,
        after_obsidian,
        furnace_before_restart,
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RejoinSnapshot {
    selected_hotbar: i16,
    inventory: Vec<play::ItemStack>,
    furnace_slots: Vec<play::ItemStack>,
}

fn verify_rejoin(port: u16, label: &'static str) -> RejoinSnapshot {
    let mut player = Player::join(port, label);
    let selected_hotbar = player.selected_hotbar;
    let inventory = player.slots.clone();
    player.open_block(FURNACE_POS);
    let furnace_slots = player.open.as_ref().unwrap().slots[..3].to_vec();
    player.close_menu();
    RejoinSnapshot {
        selected_hotbar,
        inventory,
        furnace_slots,
    }
}

fn saved_chunk(server: &Path) -> Chunk {
    let region = dimension_dir(&server.join("world"), "minecraft:overworld").join("region");
    let nbt = read_chunk(&region, 0, 0).unwrap().unwrap();
    Chunk::read(nbt, &["minecraft:plains"]).unwrap().0
}

fn saved_block(chunk: &Chunk, pos: BlockPos) -> String {
    let state = chunk
        .sections
        .iter()
        .find(|section| i32::from(section.y) == pos.y >> 4)
        .and_then(|section| section.section.as_ref())
        .map_or(0, |section| {
            section.block_state(
                (pos.x & 15) as usize,
                (pos.y & 15) as usize,
                (pos.z & 15) as usize,
            )
        });
    let (name, properties) = block_states().properties(state).unwrap();
    let properties: Vec<_> = properties
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    if properties.is_empty() {
        name.to_owned()
    } else {
        format!("{name}[{}]", properties.join(","))
    }
}

fn saved_furnace_entity(chunk: &Chunk) -> Compound {
    let Some(Nbt::List(List::Compound(entities))) = chunk.rest.get("block_entities") else {
        panic!("missing saved block_entities");
    };
    entities
        .iter()
        .find(|tag| {
            tag.get("x") == Some(&Nbt::Int(FURNACE_POS.x))
                && tag.get("y") == Some(&Nbt::Int(FURNACE_POS.y))
                && tag.get("z") == Some(&Nbt::Int(FURNACE_POS.z))
        })
        .expect("saved furnace block entity")
        .clone()
}

fn saved_player_state(server: &Path) -> (Nbt, Nbt) {
    let (saved, _) = harpas_anvil::read_player(&server.join("world"), offline_uuid(PLAYER_NAME))
        .unwrap()
        .unwrap();
    (
        saved.get("SelectedItemSlot").unwrap().clone(),
        saved.get("Inventory").unwrap().clone(),
    )
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn wood_to_diamond_progression_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("wood-to-diamond");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, other] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n\
         fill 2 -60 4 5 -60 4 oak_log\n\
         fill 2 -60 6 13 -60 6 stone\n\
         fill 2 -60 8 4 -60 8 stone\n\
         fill 2 -60 10 3 -60 10 coal_ore\n\
         fill 5 -60 10 8 -60 10 iron_ore\n\
         fill 2 -60 12 4 -60 12 diamond_ore\n\
         setblock 6 -60 12 obsidian\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let (expected, actual) = thread::scope(|scope| {
        let v = scope.spawn(|| run_progression(port, "vanilla"));
        let h = scope.spawn(|| run_progression(other, "harpas"));
        (v.join().unwrap(), h.join().unwrap())
    });
    assert_eq!(actual, expected);

    stop(&mut reference);
    stop(&mut server);

    // Restart both servers from disk and verify rejoined live state and persisted world/player data.
    let mut reference = Server::start(
        OsStr::new("java"),
        &[
            OsStr::new("-Xmx1G"),
            OsStr::new("-jar"),
            jar.as_os_str(),
            OsStr::new("nogui"),
        ],
        &vanilla,
    );
    reference.wait_for("Done (");
    let mut server = Server::start(OsStr::new(env!("CARGO_BIN_EXE_harpas")), &[], &harpas);
    server.wait_for("Done (");

    let (expected_rejoin, actual_rejoin) = thread::scope(|scope| {
        let v = scope.spawn(|| verify_rejoin(port, "vanilla-rejoin"));
        let h = scope.spawn(|| verify_rejoin(other, "harpas-rejoin"));
        (v.join().unwrap(), h.join().unwrap())
    });
    assert_eq!(actual_rejoin, expected_rejoin);
    assert_eq!(actual_rejoin.selected_hotbar, FINAL_HOTBAR_SLOT);
    assert_eq!(actual_rejoin.inventory, expected.after_obsidian);
    assert_eq!(actual_rejoin.furnace_slots, expected.furnace_before_restart);

    stop(&mut reference);
    stop(&mut server);

    let vanilla_chunk = saved_chunk(&vanilla);
    let harpas_chunk = saved_chunk(&harpas);
    let mined: Vec<BlockPos> = OAK_LOGS
        .into_iter()
        .chain(FIRST_STONE)
        .chain(MORE_STONE)
        .chain(COAL_ORES)
        .chain(IRON_ORES)
        .chain(DIAMOND_ORES)
        .chain([OBSIDIAN_POS])
        .collect();
    for pos in mined {
        assert_eq!(saved_block(&vanilla_chunk, pos), "minecraft:air", "{pos:?}");
        assert_eq!(saved_block(&harpas_chunk, pos), "minecraft:air", "{pos:?}");
    }
    assert_eq!(
        saved_block(&harpas_chunk, TABLE_POS),
        saved_block(&vanilla_chunk, TABLE_POS)
    );
    assert_eq!(
        saved_block(&harpas_chunk, FURNACE_POS),
        saved_block(&vanilla_chunk, FURNACE_POS)
    );

    let vanilla_furnace = saved_furnace_entity(&vanilla_chunk);
    let harpas_furnace = saved_furnace_entity(&harpas_chunk);
    assert_eq!(harpas_furnace.get("Items"), vanilla_furnace.get("Items"));
    assert_eq!(
        harpas_furnace.get("lit_total_time"),
        vanilla_furnace.get("lit_total_time")
    );
    assert_eq!(
        harpas_furnace.get("cooking_time_spent"),
        vanilla_furnace.get("cooking_time_spent")
    );
    assert_eq!(
        harpas_furnace.get("RecipesUsed"),
        vanilla_furnace.get("RecipesUsed")
    );
    for (label, tag) in [("vanilla", &vanilla_furnace), ("harpas", &harpas_furnace)] {
        let Some(Nbt::Short(lit)) = tag.get("lit_time_remaining") else {
            panic!("{label}: missing lit_time_remaining: {tag:?}");
        };
        assert!(*lit > 0, "{label}: expected coal still burning, got {lit}");
    }

    let (expected_slot, expected_inventory) = saved_player_state(&vanilla);
    let (actual_slot, actual_inventory) = saved_player_state(&harpas);
    assert_eq!(actual_slot, Nbt::Int(i32::from(FINAL_HOTBAR_SLOT)));
    assert_eq!(actual_slot, expected_slot);
    assert_eq!(actual_inventory, expected_inventory);

    let Nbt::List(List::Compound(stacks)) = actual_inventory else {
        panic!("unexpected saved inventory: {actual_inventory:?}");
    };
    let damage_of = |id: &str| {
        stacks
            .iter()
            .find(|stack| stack.get("id") == Some(&Nbt::from(id)))
            .and_then(|stack| match stack.get("components") {
                Some(Nbt::Compound(c)) => match c.get("minecraft:damage") {
                    Some(Nbt::Int(d)) => Some(*d),
                    _ => None,
                },
                _ => None,
            })
    };
    assert_eq!(damage_of("minecraft:wooden_pickaxe"), Some(3));
    assert_eq!(damage_of("minecraft:stone_pickaxe"), Some(18));
    assert_eq!(damage_of("minecraft:iron_pickaxe"), Some(3));
    assert_eq!(damage_of("minecraft:diamond_pickaxe"), Some(1));
}
