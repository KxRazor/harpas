//! Compare two Java Survival players building, using and removing a shared shelter on both servers, and lighting
//! it with torches and moving water and lava with buckets across a restart.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::collections::{HashMap, HashSet};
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

const BUILDER_A: &str = "BuilderA";
const BUILDER_B: &str = "BuilderB";
const HOME_A: [f64; 3] = [4.5, -60.0, 10.5];
const HOME_B: [f64; 3] = [7.5, -60.0, 10.5];

fn item_id(name: &str) -> i32 {
    items()
        .id(name)
        .unwrap_or_else(|| panic!("unknown item {name}")) as i32
}

fn block_state(name: &str, properties: &[(&str, &str)]) -> u32 {
    block_states()
        .state(name, properties.iter().copied())
        .unwrap_or_else(|| panic!("unknown block state {name} {properties:?}"))
        .0
}

fn write_survival_inventory(dir: &Path, name: &str, stacks: &[(i8, &str, i32)]) {
    let items: Vec<Compound> = stacks
        .iter()
        .map(|&(slot, id, count)| {
            Compound::from_iter([
                ("Slot", Nbt::Byte(slot)),
                ("id", id.into()),
                ("count", Nbt::Int(count)),
            ])
        })
        .collect();
    let data = Compound::from_iter([
        ("DataVersion", Nbt::Int(harpas_anvil::DATA_VERSION)),
        ("Inventory", Nbt::List(List::Compound(items))),
    ]);
    harpas_anvil::write_player(&dir.join("world"), offline_uuid(name), &data).unwrap();
}

struct Builder {
    label: String,
    client: Client,
    pos: [f64; 3],
    slots: Vec<play::ItemStack>,
    sequence: i32,
    /// The block light of each section the client was sent, by chunk and section index from one below the world.
    light: HashMap<(i32, i32, i32), Vec<u8>>,
    /// The chunks the client holds.
    chunks: HashSet<(i32, i32)>,
}

impl Builder {
    fn join(port: u16, server_label: &str, name: &str, home: [f64; 3]) -> Self {
        let client = Client::join(port, name);
        let mut builder = Self {
            label: format!("{server_label}/{name}"),
            client,
            pos: [0.5, -60.0, 0.5],
            slots: Vec::new(),
            sequence: 0,
            light: HashMap::new(),
            chunks: HashSet::new(),
        };
        let mut positioned = false;
        let mut chunk_zero = false;
        let mut inventory_ready = false;
        let mut held_ready = false;
        builder.pump("initial join", Duration::from_secs(30), |packet, _| {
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
            (positioned && chunk_zero && inventory_ready && held_ready).then_some(())
        });
        builder.walk_to(home);
        builder.face(180.0);
        builder
    }

    fn next_sequence(&mut self) -> i32 {
        self.sequence += 1;
        self.sequence
    }

    fn pump<T>(
        &mut self,
        what: &str,
        timeout: Duration,
        mut check: impl FnMut(&Packet, &[play::ItemStack]) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let bytes = self.client.next(&format!("{}: {what}", self.label));
            let Ok(packet) = decode_packet(&bytes) else {
                continue;
            };
            self.handle(&packet);
            if let Some(value) = check(&packet, &self.slots) {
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

    /// Walks around the build area (`x = 3..=9, z = 4..=6`) via open lanes (`z = 2.5`, `z = 7.5`, `x = 1.5`)
    /// so vanilla's server-side collision checks never reject movement.
    fn walk_to(&mut self, target: [f64; 3]) {
        let north = self.pos[2] < 4.0;
        let target_north = target[2] < 4.0;
        if north != target_north {
            let lane_z = if north { 2.5 } else { 7.5 };
            let target_lane_z = if target_north { 2.5 } else { 7.5 };
            self.walk_segment([self.pos[0], target[1], lane_z]);
            self.walk_segment([1.5, target[1], lane_z]);
            self.walk_segment([1.5, target[1], target_lane_z]);
            self.walk_segment([target[0], target[1], target_lane_z]);
        } else if (self.pos[0] - target[0]).abs() > 0.5 && (self.pos[2] - target[2]).abs() > 0.5 {
            let lane_z = if target_north { 2.5 } else { 7.5 };
            self.walk_segment([self.pos[0], target[1], lane_z]);
            self.walk_segment([target[0], target[1], lane_z]);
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
            move_player(
                &mut self.client,
                [
                    self.pos[0] + dx * t,
                    self.pos[1] + dy * t,
                    self.pos[2] + dz * t,
                ],
                true,
            );
            if step < steps {
                thread::sleep(Duration::from_millis(60));
            }
        }
        self.pos = target;
        thread::sleep(Duration::from_millis(60));
    }

    fn face(&mut self, yaw: f32) {
        play_packet(
            &mut self.client,
            play::serverbound::SetPlayerRotation {
                yaw,
                pitch: 0.0,
                flags: play::MovementFlags {
                    on_ground: true,
                    ..Default::default()
                },
            },
        );
    }

    fn sneak(&mut self, sneak: bool) {
        play_packet(
            &mut self.client,
            play::serverbound::PlayerInput {
                inputs: play::PlayerInputs {
                    sneak,
                    ..Default::default()
                },
            },
        );
    }

    fn select(&mut self, slot: i16) {
        play_packet(&mut self.client, play::serverbound::SetHeldItem { slot });
    }

    fn use_on(
        &mut self,
        position: BlockPos,
        face: BlockFace,
        [cursor_x, cursor_y, cursor_z]: [f32; 3],
    ) {
        let sequence = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::UseItemOn {
                hand: play::Hand::MainHand,
                position,
                face,
                cursor_x,
                cursor_y,
                cursor_z,
                inside_block: false,
                world_border_hit: false,
                sequence,
            },
        );
    }

    /// Uses the held item looking at `yaw` and `pitch`, as a client sends it after a click that hit no block.
    fn use_item(&mut self, yaw: f32, pitch: f32) {
        let sequence = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::UseItem {
                hand: play::Hand::MainHand,
                sequence,
                rotation: play::Vec2f { x: yaw, y: pitch },
            },
        );
    }

    fn count_item(&self, name: &str) -> i32 {
        let id = item_id(name);
        self.slots
            .iter()
            .skip(9)
            .take(36)
            .filter(|stack| stack.count > 0 && stack.item == id)
            .map(|stack| stack.count)
            .sum()
    }

    fn expect_blocks(&mut self, stage: &str, expected: &[(BlockPos, u32)]) {
        let mut remaining = expected.to_vec();
        let mut seen = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let bytes = self.client.next(&format!("{}: {stage}", self.label));
            let Ok(packet) = decode_packet(&bytes) else {
                continue;
            };
            self.handle(&packet);
            for (pos, state) in block_updates(&packet) {
                if expected.iter().any(|&(want_pos, _)| want_pos == pos) {
                    let desc = block_states()
                        .properties(state)
                        .map(|(n, p)| format!("{n}{p:?}"))
                        .unwrap_or_else(|| state.to_string());
                    seen.push((pos, desc));
                }
                remaining.retain(|&(want_pos, want_state)| (want_pos, want_state) != (pos, state));
            }
            if remaining.is_empty() {
                return;
            }
        }
        panic!(
            "{}: timed out waiting for {stage}; remaining={remaining:?}, seen={seen:?}",
            self.label
        );
    }

    fn expect_counts(&mut self, stage: &str, expected: &[(&str, i32)]) {
        if expected
            .iter()
            .all(|&(name, count)| self.count_item(name) == count)
        {
            return;
        }
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let bytes = self.client.next(&format!("{}: {stage}", self.label));
            let Ok(packet) = decode_packet(&bytes) else {
                continue;
            };
            self.handle(&packet);
            match &packet {
                Packet::SynchronizePlayerPosition(pos) => {
                    events.push(format!("tp({:.2},{:.2},{:.2})", pos.x, pos.y, pos.z));
                }
                Packet::PickupItem(p) => {
                    events.push(format!(
                        "pickup({} by {} x{})",
                        p.collected, p.collector, p.count
                    ));
                }
                Packet::SpawnEntity(s) => {
                    events.push(format!(
                        "spawn({} t={} @{:.2},{:.2},{:.2})",
                        s.entity_id, s.entity_type, s.x, s.y, s.z
                    ));
                }
                Packet::SetContainerSlot(update) if update.window_id == 0 => {
                    events.push(format!(
                        "slot({} id={} x{})",
                        update.slot, update.item.item, update.item.count
                    ));
                }
                _ => {}
            }
            if expected
                .iter()
                .all(|&(name, count)| self.count_item(name) == count)
            {
                return;
            }
        }
        let actual: Vec<_> = expected
            .iter()
            .map(|&(name, want)| (name, self.count_item(name), want))
            .collect();
        let inv: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.count > 0)
            .map(|(slot, s)| (slot, items().name(s.item as u32), s.count))
            .collect();
        panic!(
            "{}: timed out waiting for {stage}; counts={actual:?}, inv={inv:?}, pos={:?}, events={events:?}",
            self.label, self.pos
        );
    }

    /// What a client does with every packet: answers keep-alives, chunk batches and teleports, and tracks its
    /// inventory and block light.
    fn handle(&mut self, packet: &Packet) {
        match packet {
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
            Packet::SetContainerContent(content) if content.window_id == 0 => {
                self.slots = content.slots.clone();
            }
            Packet::SetContainerSlot(update) if update.window_id == 0 => {
                if let Ok(slot) = usize::try_from(update.slot)
                    && slot < self.slots.len()
                {
                    self.slots[slot] = update.item.clone();
                }
            }
            Packet::ChunkDataAndUpdateLight(chunk) => {
                self.chunks.insert((chunk.x, chunk.z));
            }
            Packet::UnloadChunk(chunk) => {
                self.chunks.remove(&(chunk.x, chunk.z));
            }
            _ => {}
        }
        self.record_light(packet);
    }

    fn record_light(&mut self, packet: &Packet) {
        let (x, z, light) = match packet {
            Packet::ChunkDataAndUpdateLight(chunk) => (chunk.x, chunk.z, &chunk.light),
            Packet::UpdateLight(update) => (update.chunk_x, update.chunk_z, &update.light),
            _ => return,
        };
        let set = |mask: &[i64], index: usize| {
            mask.get(index / 64)
                .is_some_and(|bits| bits >> (index % 64) & 1 != 0)
        };
        let mut layers = light.block_light.iter();
        for index in 0..light
            .block_light_mask
            .len()
            .max(light.empty_block_light_mask.len())
            * 64
        {
            if set(&light.block_light_mask, index) {
                let layer = layers.next().expect("a block light layer per mask bit");
                self.light.insert((x, z, index as i32), layer.clone());
            } else if set(&light.empty_block_light_mask, index) {
                self.light.insert((x, z, index as i32), vec![0; 2048]);
            }
        }
    }

    fn block_light(&self, pos: BlockPos) -> u8 {
        // Light sections start one below the world's lowest section, -4.
        let key = (pos.x >> 4, pos.z >> 4, (pos.y >> 4) + 5);
        self.light.get(&key).map_or(0, |layer| nibble(layer, pos))
    }

    /// Waits until the client holds exactly the chunks within `radius` of `center` that pass `keep`.
    fn expect_chunks(&mut self, center: (i32, i32), radius: i32, keep: impl Fn(i32, i32) -> bool) {
        let expected: HashSet<_> = (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .filter(|&(x, z)| keep(x, z))
            .map(|(x, z)| (center.0 + x, center.1 + z))
            .collect();
        let deadline = Instant::now() + Duration::from_secs(15);
        while self.chunks != expected {
            assert!(
                Instant::now() < deadline,
                "{}: holds {} chunks, extra {:?}, missing {:?}",
                self.label,
                self.chunks.len(),
                self.chunks.difference(&expected).collect::<Vec<_>>(),
                expected.difference(&self.chunks).collect::<Vec<_>>()
            );
            self.pump("chunks", Duration::from_secs(15), |_, _| Some(()));
        }
    }

    fn expect_light(&mut self, stage: &str, expected: &[(BlockPos, u8)]) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let actual: Vec<_> = expected
                .iter()
                .map(|&(pos, _)| (pos, self.block_light(pos)))
                .collect();
            if actual == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{}: light for {stage} is {actual:?}, expected {expected:?}",
                self.label
            );
            self.pump(
                &format!("light for {stage}, now {actual:?}"),
                Duration::from_secs(15),
                |_, _| Some(()),
            );
        }
    }

    fn start_and_finish_dig(&mut self, position: BlockPos) {
        let start = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::PlayerAction {
                status: play::PlayerActionStatus::StartedDigging,
                position,
                face: 1,
                sequence: start,
            },
        );
        let finish = self.next_sequence();
        play_packet(
            &mut self.client,
            play::serverbound::PlayerAction {
                status: play::PlayerActionStatus::FinishedDigging,
                position,
                face: 1,
                sequence: finish,
            },
        );
    }
}

fn expect_both(a: &mut Builder, b: &mut Builder, stage: &str, expected: &[(BlockPos, u32)]) {
    a.expect_blocks(stage, expected);
    b.expect_blocks(stage, expected);
}

/// The light level at `pos` in a section's 2048-byte layer of half-bytes, ordered by y, then z, then x.
fn nibble(layer: &[u8], pos: BlockPos) -> u8 {
    let index = ((pos.y & 15) << 8 | (pos.z & 15) << 4 | (pos.x & 15)) as usize;
    layer[index / 2] >> (index % 2 * 4) & 15
}

fn block_updates(packet: &Packet) -> Vec<(BlockPos, u32)> {
    match packet {
        Packet::BlockUpdate(update) => vec![(update.position, update.block_state as u32)],
        Packet::UpdateSectionBlocks(update) => update
            .blocks
            .iter()
            .map(|&packed| {
                let pos = BlockPos {
                    x: (update.section.x << 4) | ((packed >> 8) & 15),
                    y: (update.section.y << 4) | (packed & 15),
                    z: (update.section.z << 4) | ((packed >> 4) & 15),
                };
                (pos, (packed >> 12) as u32)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Decodes Play packets, supporting container updates that carry a VarInt `minecraft:damage` component.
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

fn run_shelter_scenario(port: u16, label: &str) {
    let mut a = Builder::join(port, label, BUILDER_A, HOME_A);
    let mut b = Builder::join(port, label, BUILDER_B, HOME_B);
    let at = |x, y, z| BlockPos { x, y, z };
    let air = block_state("minecraft:air", &[]);
    let door_pair = |x, kind, hinge, open, powered| {
        [
            (
                at(x, -60, 4),
                block_state(
                    kind,
                    &[
                        ("facing", "north"),
                        ("half", "lower"),
                        ("hinge", hinge),
                        ("open", open),
                        ("powered", powered),
                    ],
                ),
            ),
            (
                at(x, -59, 4),
                block_state(
                    kind,
                    &[
                        ("facing", "north"),
                        ("half", "upper"),
                        ("hinge", hinge),
                        ("open", open),
                        ("powered", powered),
                    ],
                ),
            ),
        ]
    };
    let trapdoor_state = |open, powered| {
        block_state(
            "minecraft:oak_trapdoor",
            &[
                ("facing", "west"),
                ("half", "top"),
                ("open", open),
                ("powered", powered),
                ("waterlogged", "false"),
            ],
        )
    };

    // 1. Both players build the shelter with planks, fence, stone, glass, slabs, stairs, doors and trapdoor.
    a.walk_to([3.5, -60.0, 5.5]);
    a.select(0); // oak_planks
    a.use_on(at(3, -61, 4), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place oak_planks",
        &[(at(3, -60, 4), block_state("minecraft:oak_planks", &[]))],
    );

    a.select(5); // oak_fence connects west to oak_planks
    a.use_on(at(4, -61, 4), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place connected oak_fence",
        &[(
            at(4, -60, 4),
            block_state(
                "minecraft:oak_fence",
                &[
                    ("east", "false"),
                    ("north", "false"),
                    ("south", "false"),
                    ("waterlogged", "false"),
                    ("west", "true"),
                ],
            ),
        )],
    );

    a.walk_to([4.5, -60.0, 7.5]);
    a.select(1); // stone
    a.use_on(at(3, -61, 6), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place stone",
        &[(at(3, -60, 6), block_state("minecraft:stone", &[]))],
    );

    a.select(4); // glass
    a.use_on(at(4, -61, 6), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place glass",
        &[(at(4, -60, 6), block_state("minecraft:glass", &[]))],
    );

    a.select(3); // oak_slab (bottom)
    a.use_on(at(5, -61, 6), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place bottom oak_slab",
        &[(
            at(5, -60, 6),
            block_state(
                "minecraft:oak_slab",
                &[("type", "bottom"), ("waterlogged", "false")],
            ),
        )],
    );

    b.walk_to([5.5, -60.0, 7.5]);
    b.select(2); // second oak_slab turns BuilderA's slab into a double slab
    b.use_on(at(5, -60, 6), BlockFace::Top, [0.5, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "merge double oak_slab",
        &[(
            at(5, -60, 6),
            block_state(
                "minecraft:oak_slab",
                &[("type", "double"), ("waterlogged", "false")],
            ),
        )],
    );

    a.face(180.0); // north
    a.select(2); // oak_stairs
    a.use_on(at(6, -61, 6), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place straight oak_stairs",
        &[(
            at(6, -60, 6),
            block_state(
                "minecraft:oak_stairs",
                &[
                    ("facing", "north"),
                    ("half", "bottom"),
                    ("shape", "straight"),
                    ("waterlogged", "false"),
                ],
            ),
        )],
    );

    b.walk_to([7.5, -60.0, 7.5]);
    b.face(-90.0); // east
    b.select(1); // perpendicular oak_stairs creates a corner shape on BuilderA's stairs
    b.use_on(at(6, -61, 5), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place corner oak_stairs",
        &[
            (
                at(6, -60, 5),
                block_state(
                    "minecraft:oak_stairs",
                    &[
                        ("facing", "east"),
                        ("half", "bottom"),
                        ("shape", "straight"),
                        ("waterlogged", "false"),
                    ],
                ),
            ),
            (
                at(6, -60, 6),
                block_state(
                    "minecraft:oak_stairs",
                    &[
                        ("facing", "north"),
                        ("half", "bottom"),
                        ("shape", "outer_right"),
                        ("waterlogged", "false"),
                    ],
                ),
            ),
        ],
    );

    // Double oak door + unpaired spruce door beside it.
    a.walk_to([6.5, -60.0, 3.0]);
    a.face(180.0);
    a.select(6); // oak_door
    a.use_on(at(6, -61, 4), BlockFace::Top, [0.25, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place first oak_door",
        &door_pair(6, "minecraft:oak_door", "left", "false", "false"),
    );

    b.walk_to([7.5, -60.0, 3.0]);
    b.face(180.0);
    b.select(3); // oak_door pairs with BuilderA's oak_door to its left -> right hinge
    b.use_on(at(7, -61, 4), BlockFace::Top, [0.25, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place paired second oak_door",
        &door_pair(7, "minecraft:oak_door", "right", "false", "false"),
    );

    b.select(5); // spruce_door beside oak_door also pairs its hinge (`instanceof DoorBlock`)
    b.use_on(at(8, -61, 4), BlockFace::Top, [0.25, 1.0, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place paired spruce_door beside oak_door",
        &door_pair(8, "minecraft:spruce_door", "right", "false", "false"),
    );

    // 2. Use wooden doors (upper half, lower half, redstone lever, manual override while powered, sneak-place).
    b.select(0);
    b.use_on(at(6, -59, 4), BlockFace::North, [0.5, 0.5, 0.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderB opens door via upper half",
        &door_pair(6, "minecraft:oak_door", "left", "true", "false"),
    );

    a.select(0);
    a.use_on(at(6, -60, 4), BlockFace::North, [0.5, 0.5, 0.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderA closes door via lower half",
        &door_pair(6, "minecraft:oak_door", "left", "false", "false"),
    );

    b.walk_to([5.5, -60.0, 3.0]);
    b.use_on(at(5, -60, 4), BlockFace::Top, [0.5, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "lever powers wooden door open",
        &door_pair(6, "minecraft:oak_door", "left", "true", "true"),
    );

    a.use_on(at(6, -60, 4), BlockFace::North, [0.5, 0.5, 0.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderA closes powered wooden door by hand",
        &door_pair(6, "minecraft:oak_door", "left", "false", "true"),
    );

    b.use_on(at(5, -60, 4), BlockFace::Top, [0.5, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "lever turns off wooden door power",
        &door_pair(6, "minecraft:oak_door", "left", "false", "false"),
    );

    // Sneak-clicking BuilderB's oak_door places oak_planks against it without opening the door.
    a.walk_to([7.5, -60.0, 7.5]);
    a.select(0); // oak_planks
    a.sneak(true);
    a.use_on(at(7, -60, 4), BlockFace::South, [0.5, 0.5, 1.0]);
    a.sneak(false);
    expect_both(
        &mut a,
        &mut b,
        "sneak-place oak_planks against oak_door",
        &[(at(7, -60, 5), block_state("minecraft:oak_planks", &[]))],
    );

    // 3. Place and use wooden trapdoor (hand toggle + redstone lever + manual toggle while powered).
    b.walk_to([8.5, -60.0, 7.5]);
    b.select(4); // oak_trapdoor
    b.use_on(at(9, -60, 6), BlockFace::West, [0.0, 0.75, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place side oak_trapdoor",
        &[(at(8, -60, 6), trapdoor_state("false", "false"))],
    );

    a.select(0);
    a.use_on(at(8, -60, 6), BlockFace::South, [0.5, 0.5, 1.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderA opens oak_trapdoor by hand",
        &[(at(8, -60, 6), trapdoor_state("true", "false"))],
    );

    b.select(0);
    b.use_on(at(8, -60, 6), BlockFace::South, [0.5, 0.5, 1.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderB closes oak_trapdoor by hand",
        &[(at(8, -60, 6), trapdoor_state("false", "false"))],
    );

    a.use_on(at(8, -60, 5), BlockFace::Top, [0.5, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "lever powers oak_trapdoor open",
        &[(at(8, -60, 6), trapdoor_state("true", "true"))],
    );

    b.use_on(at(8, -60, 6), BlockFace::South, [0.5, 0.5, 1.0]);
    expect_both(
        &mut a,
        &mut b,
        "BuilderB closes powered oak_trapdoor by hand",
        &[(at(8, -60, 6), trapdoor_state("false", "true"))],
    );

    a.use_on(at(8, -60, 5), BlockFace::Top, [0.5, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "lever turns off oak_trapdoor power",
        &[(at(8, -60, 6), trapdoor_state("false", "false"))],
    );

    // Move both builders back to home lanes before Survival removal so drops go to the breaker.
    a.walk_to(HOME_A);
    b.walk_to(HOME_B);

    // 4. Survival removal from both players' perspectives (verifying drops, neighbor shapes and support loss).
    // BuilderB breaks upper half of BuilderA's oak_door -> removes both halves, drops 1 oak_door.
    let b_doors_before = b.count_item("minecraft:oak_door");
    b.walk_to([6.5, -60.0, 3.0]);
    b.select(6); // iron_axe
    b.start_and_finish_dig(at(6, -59, 4));
    expect_both(
        &mut a,
        &mut b,
        "break upper half of oak_door",
        &[(at(6, -59, 4), air), (at(6, -60, 4), air)],
    );
    b.walk_segment([6.5, -60.0, 4.5]);
    b.expect_counts(
        "collect door from upper half break",
        &[("minecraft:oak_door", b_doors_before + 1)],
    );
    b.walk_segment([6.5, -60.0, 3.0]);
    b.walk_to(HOME_B);

    // BuilderA clears the sneak-placed oak_planks, then breaks the support block under BuilderB's oak_door.
    let a_planks_before = a.count_item("minecraft:oak_planks");
    a.walk_to([7.5, -60.0, 6.5]);
    a.select(7); // iron_axe
    a.start_and_finish_dig(at(7, -60, 5));
    expect_both(
        &mut a,
        &mut b,
        "break sneak-placed oak_planks",
        &[(at(7, -60, 5), air)],
    );
    a.walk_segment([7.5, -60.0, 5.5]);
    a.expect_counts(
        "collect oak_planks",
        &[("minecraft:oak_planks", a_planks_before + 1)],
    );

    let a_doors_before = a.count_item("minecraft:oak_door");
    let a_cobble_before = a.count_item("minecraft:cobblestone");
    a.select(8); // iron_pickaxe
    a.start_and_finish_dig(at(7, -61, 4));
    expect_both(
        &mut a,
        &mut b,
        "break support block under oak_door",
        &[
            (at(7, -61, 4), air),
            (at(7, -60, 4), air),
            (at(7, -59, 4), air),
        ],
    );
    a.walk_segment([7.5, -61.0, 4.5]);
    a.expect_counts(
        "collect cobblestone and oak_door from support removal",
        &[
            ("minecraft:cobblestone", a_cobble_before + 1),
            ("minecraft:oak_door", a_doors_before + 1),
        ],
    );
    a.walk_segment([7.5, -60.0, 5.5]);
    a.walk_segment([7.5, -60.0, 7.5]);
    a.walk_to(HOME_A);

    // BuilderA breaks BuilderB's oak_trapdoor -> drops 1 oak_trapdoor.
    let a_trapdoors_before = a.count_item("minecraft:oak_trapdoor");
    a.walk_to([8.5, -60.0, 7.5]);
    a.select(7); // iron_axe
    a.start_and_finish_dig(at(8, -60, 6));
    expect_both(
        &mut a,
        &mut b,
        "break oak_trapdoor",
        &[(at(8, -60, 6), air)],
    );
    a.walk_segment([8.5, -60.0, 6.5]);
    a.expect_counts(
        "collect oak_trapdoor",
        &[("minecraft:oak_trapdoor", a_trapdoors_before + 1)],
    );
    a.walk_segment([8.5, -60.0, 7.5]);
    a.walk_to(HOME_A);

    // BuilderB breaks the double oak_slab -> drops 2 oak_slabs.
    let b_slabs_before = b.count_item("minecraft:oak_slab");
    b.walk_to([5.5, -60.0, 7.5]);
    b.select(6); // iron_axe
    b.start_and_finish_dig(at(5, -60, 6));
    expect_both(
        &mut a,
        &mut b,
        "break double oak_slab",
        &[(at(5, -60, 6), air)],
    );
    b.walk_segment([5.5, -60.0, 6.5]);
    b.expect_counts(
        "collect two oak_slabs",
        &[("minecraft:oak_slab", b_slabs_before + 2)],
    );
    b.walk_segment([5.5, -60.0, 7.5]);
    b.walk_to(HOME_B);

    // BuilderA breaks glass (no Silk Touch -> 0 drops).
    let a_glass_before = a.count_item("minecraft:glass");
    a.walk_to([4.5, -60.0, 7.5]);
    a.select(7); // iron_axe
    a.start_and_finish_dig(at(4, -60, 6));
    expect_both(&mut a, &mut b, "break glass", &[(at(4, -60, 6), air)]);
    a.walk_segment([4.5, -60.0, 6.5]);
    a.walk_segment([4.5, -60.0, 7.5]);
    a.walk_to(HOME_A);
    assert_eq!(a.count_item("minecraft:glass"), a_glass_before);

    // BuilderB breaks stone with iron_pickaxe -> drops 1 cobblestone.
    let b_cobble_before = b.count_item("minecraft:cobblestone");
    b.walk_to([3.5, -60.0, 7.5]);
    b.select(7); // iron_pickaxe
    b.start_and_finish_dig(at(3, -60, 6));
    expect_both(&mut a, &mut b, "break stone", &[(at(3, -60, 6), air)]);
    b.walk_segment([3.5, -60.0, 6.5]);
    b.expect_counts(
        "collect cobblestone",
        &[("minecraft:cobblestone", b_cobble_before + 1)],
    );
    b.walk_segment([3.5, -60.0, 7.5]);
    b.walk_to(HOME_B);

    // BuilderA breaks oak_planks next to oak_fence -> fence disconnects on its west side.
    let a_planks_before = a.count_item("minecraft:oak_planks");
    a.walk_to([3.5, -60.0, 5.5]);
    a.select(7); // iron_axe
    a.start_and_finish_dig(at(3, -60, 4));
    expect_both(
        &mut a,
        &mut b,
        "break oak_planks and disconnect oak_fence",
        &[
            (at(3, -60, 4), air),
            (
                at(4, -60, 4),
                block_state(
                    "minecraft:oak_fence",
                    &[
                        ("east", "false"),
                        ("north", "false"),
                        ("south", "false"),
                        ("waterlogged", "false"),
                        ("west", "false"),
                    ],
                ),
            ),
        ],
    );
    a.walk_segment([3.5, -60.0, 4.5]);
    a.expect_counts(
        "collect oak_planks",
        &[("minecraft:oak_planks", a_planks_before + 1)],
    );

    // BuilderA breaks the oak_fence -> drops 1 oak_fence.
    let a_fence_before = a.count_item("minecraft:oak_fence");
    a.start_and_finish_dig(at(4, -60, 4));
    expect_both(&mut a, &mut b, "break oak_fence", &[(at(4, -60, 4), air)]);
    a.walk_segment([4.5, -60.0, 4.5]);
    a.expect_counts(
        "collect oak_fence",
        &[("minecraft:oak_fence", a_fence_before + 1)],
    );
    a.walk_segment([4.5, -60.0, 7.5]);
    a.walk_to(HOME_A);

    // BuilderB breaks the corner oak_stairs -> BuilderA's stairs straighten back to straight.
    let b_stairs_before = b.count_item("minecraft:oak_stairs");
    b.walk_to([7.5, -60.0, 5.5]);
    b.select(6); // iron_axe
    b.start_and_finish_dig(at(6, -60, 5));
    expect_both(
        &mut a,
        &mut b,
        "break oak_stairs and straighten neighbor",
        &[
            (at(6, -60, 5), air),
            (
                at(6, -60, 6),
                block_state(
                    "minecraft:oak_stairs",
                    &[
                        ("facing", "north"),
                        ("half", "bottom"),
                        ("shape", "straight"),
                        ("waterlogged", "false"),
                    ],
                ),
            ),
        ],
    );
    b.walk_segment([6.5, -60.0, 5.5]);
    b.expect_counts(
        "collect oak_stairs",
        &[("minecraft:oak_stairs", b_stairs_before + 1)],
    );
    b.walk_segment([7.5, -60.0, 5.5]);
    b.walk_segment([7.5, -60.0, 7.5]);
    b.walk_to(HOME_B);

    a.sync();
    b.sync();
}

/// BuilderA lights the base from the lane north of it; BuilderB watches from three chunks east, where the base's
/// chunk is at the edge of its view. Vanilla sends light only for the chunks at a player's view edge: the client
/// lights the others itself from the blocks it is sent.
const TORCH_A: [f64; 3] = [6.5, -60.0, 2.5];
const WATCHER_B: [f64; 3] = [52.5, -60.0, 10.5];

/// The light around the torches left burning when the servers stop. The first five positions are in the base's
/// chunk, which BuilderB is sent light for; the others are in its neighbors.
const LIT: [(BlockPos, u8); 9] = [
    (BlockPos { x: 4, y: -60, z: 5 }, 14),
    (BlockPos { x: 8, y: -60, z: 4 }, 14),
    (BlockPos { x: 6, y: -60, z: 4 }, 12),
    (BlockPos { x: 6, y: -60, z: 8 }, 9),
    (BlockPos { x: 8, y: -60, z: 0 }, 10),
    (
        BlockPos {
            x: -1,
            y: -60,
            z: 5,
        },
        9,
    ),
    (
        BlockPos {
            x: -1,
            y: -60,
            z: 4,
        },
        8,
    ),
    (
        BlockPos {
            x: 4,
            y: -60,
            z: -1,
        },
        8,
    ),
    (
        BlockPos {
            x: 8,
            y: -60,
            z: -1,
        },
        9,
    ),
];

fn final_torches() -> [(BlockPos, u32); 2] {
    [
        (LIT[0].0, block_state("minecraft:torch", &[])),
        (
            LIT[1].0,
            block_state("minecraft:wall_torch", &[("facing", "west")]),
        ),
    ]
}

fn run_torch_scenario(port: u16, label: &str) {
    let mut a = Builder::join(port, label, BUILDER_A, HOME_A);
    let mut b = Builder::join(port, label, BUILDER_B, HOME_B);
    let at = |x, y, z| BlockPos { x, y, z };
    let air = block_state("minecraft:air", &[]);
    let torch = block_state("minecraft:torch", &[]);
    a.walk_to(TORCH_A);
    b.walk_to(WATCHER_B);
    // A view distance of 2 holds the 7×7 chunks around the player.
    a.expect_chunks((0, 0), 3, |_, _| true);
    b.expect_chunks((3, 0), 3, |_, _| true);

    // BuilderA lights the floor with a torch; both players see it, and BuilderB is sent its light.
    a.select(0); // torch
    a.use_on(at(4, -61, 5), BlockFace::Top, [0.5, 1.0, 0.5]);
    expect_both(&mut a, &mut b, "place torch", &[(at(4, -60, 5), torch)]);
    b.expect_light(
        "torch",
        &[
            (at(4, -60, 5), 14),
            (at(5, -60, 5), 13),
            (at(4, -59, 5), 13),
            (at(4, -60, 8), 11),
        ],
    );

    // A soul torch on the side of a stone block gives off less light.
    a.select(1); // soul_torch
    a.use_on(at(9, -60, 1), BlockFace::West, [0.0, 0.5, 0.5]);
    expect_both(
        &mut a,
        &mut b,
        "place soul wall torch",
        &[(
            at(8, -60, 1),
            block_state("minecraft:soul_wall_torch", &[("facing", "west")]),
        )],
    );
    b.expect_light(
        "soul wall torch",
        &[(at(8, -60, 1), 10), (at(8, -60, 0), 9), (at(4, -60, 5), 14)],
    );

    // BuilderA takes the torch back: only the soul torch's light remains.
    a.start_and_finish_dig(at(4, -60, 5));
    expect_both(&mut a, &mut b, "break torch", &[(at(4, -60, 5), air)]);
    b.expect_light(
        "torch removed",
        &[(at(4, -60, 5), 2), (at(8, -60, 0), 9), (at(4, -60, 8), 0)],
    );
    a.walk_segment([4.5, -60.0, 5.5]);
    a.expect_counts("collect torch", &[("minecraft:torch", 8)]);
    a.walk_segment(TORCH_A);

    // BuilderA mines the wall: the soul torch drops with it and the base goes dark.
    a.select(2); // iron_pickaxe
    a.start_and_finish_dig(at(9, -60, 1));
    expect_both(
        &mut a,
        &mut b,
        "break the soul torch's wall",
        &[(at(9, -60, 1), air), (at(8, -60, 1), air)],
    );
    b.expect_light("dark", &[(at(8, -60, 1), 0), (at(4, -60, 5), 0)]);
    a.walk_segment([8.5, -60.0, 1.5]);
    a.expect_counts("collect soul torch", &[("minecraft:soul_torch", 4)]);
    a.walk_segment([9.5, -60.0, 1.5]);
    a.expect_counts("collect cobblestone", &[("minecraft:cobblestone", 1)]);
    a.walk_segment(TORCH_A);

    // BuilderA lights the base again for the restart: a torch on the floor and one on the other wall.
    a.select(0);
    a.use_on(at(4, -61, 5), BlockFace::Top, [0.5, 1.0, 0.5]);
    a.use_on(at(9, -60, 4), BlockFace::West, [0.0, 0.5, 0.5]);
    expect_both(&mut a, &mut b, "relight", &final_torches());
    b.expect_light("relit", &LIT[..5]);

    a.sync();
    b.sync();
}

/// From the lane north of the base, BuilderA looks 22° down to the south, at the floor four blocks ahead.
const POUR: [f32; 2] = [0.0, 22.0];

/// Where the buckets pour, and the block light of the burning lava around it when the servers stop: 15 in the
/// lava, less one a block outside the three-block diamond it flows into.
const LAVA_LIGHT: [(BlockPos, u8); 5] = [
    (BlockPos { x: 6, y: -60, z: 6 }, 15),
    (
        BlockPos {
            x: 6,
            y: -60,
            z: 10,
        },
        14,
    ),
    (
        BlockPos {
            x: 10,
            y: -60,
            z: 6,
        },
        14,
    ),
    (BlockPos { x: 6, y: -59, z: 9 }, 14),
    (BlockPos { x: 2, y: -60, z: 2 }, 10),
];

/// The settled lava: the source, then two levels lower each block, for three blocks along each axis.
fn final_lava() -> Vec<(BlockPos, u32)> {
    let lava = |level: i32| block_state("minecraft:lava", &[("level", &level.to_string())]);
    let mut blocks = vec![(LAVA_LIGHT[0].0, lava(0))];
    for distance in 1..=3 {
        for (dx, dz) in [(0, 1), (0, -1), (1, 0), (-1, 0)] {
            let pos = BlockPos {
                x: 6 + dx * distance,
                y: -60,
                z: 6 + dz * distance,
            };
            blocks.push((pos, lava(2 * distance)));
        }
    }
    blocks
}

fn run_bucket_scenario(port: u16, label: &str) {
    let mut a = Builder::join(port, label, BUILDER_A, HOME_A);
    let mut b = Builder::join(port, label, BUILDER_B, HOME_B);
    let at = |x, y, z| BlockPos { x, y, z };
    let air = block_state("minecraft:air", &[]);
    let water = |level: i32| block_state("minecraft:water", &[("level", &level.to_string())]);
    a.walk_to(TORCH_A);
    b.walk_to(WATCHER_B);
    a.expect_chunks((0, 0), 3, |_, _| true);
    b.expect_chunks((3, 0), 3, |_, _| true);

    // BuilderA pours water on the floor: it flows seven blocks out, one level lower each block, and both players
    // see it.
    a.select(0); // water_bucket
    a.use_item(POUR[0], POUR[1]);
    expect_both(
        &mut a,
        &mut b,
        "pour water",
        &[
            (at(6, -60, 6), water(0)),
            (at(6, -60, 7), water(1)),
            (at(9, -60, 6), water(3)),
            (at(6, -60, 13), water(7)),
            (at(13, -60, 6), water(7)),
        ],
    );
    a.expect_counts(
        "empty water bucket",
        &[("minecraft:bucket", 1), ("minecraft:water_bucket", 0)],
    );

    // An empty bucket sees the source past the flowing water and takes it back; the rest drains away.
    a.use_item(POUR[0], POUR[1]);
    expect_both(
        &mut a,
        &mut b,
        "take water back",
        &[
            (at(6, -60, 6), air),
            (at(6, -60, 7), air),
            (at(9, -60, 6), air),
            (at(6, -60, 13), air),
            (at(13, -60, 6), air),
            (at(9, -60, 10), air),
            (at(3, -60, 10), air),
            (at(9, -60, 2), air),
            (at(3, -60, 2), air),
        ],
    );
    a.expect_counts(
        "fill water bucket",
        &[("minecraft:bucket", 0), ("minecraft:water_bucket", 1)],
    );

    // BuilderA pours lava in the same place: it flows three blocks out and lights the base.
    a.select(2); // lava_bucket
    a.use_item(POUR[0], POUR[1]);
    expect_both(&mut a, &mut b, "pour lava", &final_lava());
    a.expect_counts(
        "empty lava bucket",
        &[("minecraft:bucket", 1), ("minecraft:lava_bucket", 0)],
    );
    b.expect_light("lava", &LAVA_LIGHT);

    a.sync();
    b.sync();
}

/// Each position's block light as saved.
fn saved_light(server: &Path, positions: &[BlockPos]) -> Vec<u8> {
    let region = dimension_dir(&server.join("world"), "minecraft:overworld").join("region");
    positions
        .iter()
        .map(|&pos| {
            let nbt = read_chunk(&region, pos.x >> 4, pos.z >> 4)
                .unwrap()
                .unwrap();
            let (chunk, _) = Chunk::read(nbt, &["minecraft:plains"]).unwrap();
            let layer = chunk
                .sections
                .iter()
                .find(|section| i32::from(section.y) == pos.y >> 4)
                .and_then(|section| match section.rest.get("BlockLight") {
                    Some(Nbt::ByteArray(bytes)) => {
                        Some(bytes.iter().map(|&b| b as u8).collect::<Vec<_>>())
                    }
                    _ => None,
                });
            layer.map_or(0, |layer| nibble(&layer, pos))
        })
        .collect()
}

fn saved_blocks(server: &Path, positions: &[BlockPos]) -> Vec<String> {
    let region = dimension_dir(&server.join("world"), "minecraft:overworld").join("region");
    let nbt = read_chunk(&region, 0, 0).unwrap().unwrap();
    let (chunk, _) = Chunk::read(nbt, &["minecraft:plains"]).unwrap();
    positions
        .iter()
        .map(|&pos| {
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
        })
        .collect()
}

fn saved_inventory(server: &Path, name: &str) -> Nbt {
    let (saved, _) = harpas_anvil::read_player(&server.join("world"), offline_uuid(name))
        .unwrap()
        .unwrap();
    saved.get("Inventory").unwrap().clone()
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn shared_shelter_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("shared-shelter");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, other] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n\
         setworldspawn 6 -60 8\n\
         fill 2 -61 2 10 -61 10 stone\n\
         setblock 5 -60 4 lever[face=floor,facing=south,powered=false]\n\
         setblock 9 -60 6 stone\n\
         setblock 8 -60 5 lever[face=floor,facing=south,powered=false]\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");

    let builder_a_items = [
        (0, "minecraft:oak_planks", 16),
        (1, "minecraft:stone", 8),
        (2, "minecraft:oak_stairs", 4),
        (3, "minecraft:oak_slab", 4),
        (4, "minecraft:glass", 4),
        (5, "minecraft:oak_fence", 4),
        (6, "minecraft:oak_door", 4),
        (7, "minecraft:iron_axe", 1),
        (8, "minecraft:iron_pickaxe", 1),
    ];
    let builder_b_items = [
        (0, "minecraft:oak_planks", 8),
        (1, "minecraft:oak_stairs", 4),
        (2, "minecraft:oak_slab", 4),
        (3, "minecraft:oak_door", 4),
        (4, "minecraft:oak_trapdoor", 4),
        (5, "minecraft:spruce_door", 2),
        (6, "minecraft:iron_axe", 1),
        (7, "minecraft:iron_pickaxe", 1),
    ];
    for dir in [&vanilla, &harpas] {
        write_survival_inventory(dir, BUILDER_A, &builder_a_items);
        write_survival_inventory(dir, BUILDER_B, &builder_b_items);
    }
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    thread::scope(|scope| {
        let v = scope.spawn(|| run_shelter_scenario(port, "vanilla"));
        let h = scope.spawn(|| run_shelter_scenario(other, "harpas"));
        v.join().unwrap();
        h.join().unwrap();
    });

    stop(&mut reference);
    stop(&mut server);

    let at = |x, y, z| BlockPos { x, y, z };
    let checked = [
        at(3, -60, 4),
        at(4, -60, 4),
        at(3, -60, 6),
        at(4, -60, 6),
        at(5, -60, 6),
        at(6, -60, 6),
        at(6, -60, 5),
        at(6, -60, 4),
        at(6, -59, 4),
        at(7, -61, 4),
        at(7, -60, 4),
        at(7, -59, 4),
        at(7, -60, 5),
        at(8, -60, 4),
        at(8, -59, 4),
        at(8, -60, 6),
    ];
    assert_eq!(
        saved_blocks(&harpas, &checked),
        saved_blocks(&vanilla, &checked)
    );
    assert_eq!(
        saved_inventory(&harpas, BUILDER_A),
        saved_inventory(&vanilla, BUILDER_A)
    );
    assert_eq!(
        saved_inventory(&harpas, BUILDER_B),
        saved_inventory(&vanilla, BUILDER_B)
    );
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn torch_light_matches_vanilla_across_a_restart() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("torch-light");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, other] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n\
         setworldspawn 6 -60 8\n\
         fill 2 -61 2 10 -61 10 stone\n\
         setblock 9 -60 1 stone\n\
         setblock 9 -60 4 stone\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    for dir in [&vanilla, &harpas] {
        write_survival_inventory(
            dir,
            BUILDER_A,
            &[
                (0, "minecraft:torch", 8),
                (1, "minecraft:soul_torch", 4),
                (2, "minecraft:iron_pickaxe", 1),
            ],
        );
        write_survival_inventory(dir, BUILDER_B, &[]);
    }
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);
    thread::scope(|scope| {
        let v = scope.spawn(|| run_torch_scenario(port, "vanilla"));
        let h = scope.spawn(|| run_torch_scenario(other, "harpas"));
        v.join().unwrap();
        h.join().unwrap();
    });
    stop(&mut reference);
    stop(&mut server);

    // The area is unloaded with the servers: the torches and their light are saved alike.
    let positions = final_torches().map(|(pos, _)| pos);
    assert_eq!(
        saved_blocks(&harpas, &positions),
        saved_blocks(&vanilla, &positions)
    );
    let lit = LIT.map(|(pos, _)| pos);
    assert_eq!(saved_light(&vanilla, &lit), LIT.map(|(_, level)| level));
    assert_eq!(saved_light(&harpas, &lit), LIT.map(|(_, level)| level));

    // Loaded again, the area is sent to a rejoining player with the same light.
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
    thread::scope(|scope| {
        for (port, label) in [(port, "vanilla-rejoin"), (other, "harpas-rejoin")] {
            scope.spawn(move || {
                let mut a = Builder::join(port, label, BUILDER_A, HOME_A);
                a.expect_light("rejoin", &LIT);
            });
        }
    });
    stop(&mut reference);
    stop(&mut server);
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn bucket_fluids_match_vanilla_across_a_restart() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("bucket-fluids");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, other] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n\
         setworldspawn 6 -60 8\n\
         fill 2 -61 2 10 -61 10 stone\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    for dir in [&vanilla, &harpas] {
        write_survival_inventory(
            dir,
            BUILDER_A,
            &[
                (0, "minecraft:water_bucket", 1),
                (2, "minecraft:lava_bucket", 1),
            ],
        );
        write_survival_inventory(dir, BUILDER_B, &[]);
    }
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);
    thread::scope(|scope| {
        let v = scope.spawn(|| run_bucket_scenario(port, "vanilla"));
        let h = scope.spawn(|| run_bucket_scenario(other, "harpas"));
        v.join().unwrap();
        h.join().unwrap();
    });
    stop(&mut reference);
    stop(&mut server);

    // The area is unloaded with the servers: the lava, its light and the buckets are saved alike.
    let lava: Vec<_> = final_lava().into_iter().map(|(pos, _)| pos).collect();
    assert_eq!(saved_blocks(&harpas, &lava), saved_blocks(&vanilla, &lava));
    let lit = LAVA_LIGHT.map(|(pos, _)| pos);
    assert_eq!(
        saved_light(&vanilla, &lit),
        LAVA_LIGHT.map(|(_, level)| level)
    );
    assert_eq!(
        saved_light(&harpas, &lit),
        LAVA_LIGHT.map(|(_, level)| level)
    );
    assert_eq!(
        saved_inventory(&harpas, BUILDER_A),
        saved_inventory(&vanilla, BUILDER_A)
    );

    // Loaded again, the settled lava stays put and is sent to a rejoining player with its light.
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
    thread::scope(|scope| {
        for (port, label) in [(port, "vanilla-rejoin"), (other, "harpas-rejoin")] {
            scope.spawn(move || {
                // BuilderA stays in the lane, clear of the lava.
                let mut a = Builder::join(port, label, BUILDER_A, TORCH_A);
                a.expect_light("rejoin", &LAVA_LIGHT);
                a.sync();
            });
        }
    });
    stop(&mut reference);
    stop(&mut server);
    assert_eq!(saved_blocks(&harpas, &lava), saved_blocks(&vanilla, &lava));
}
