//! Compare sugar cane and crops growing on random ticks next to a Java client on both servers.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::io::Write as _;
use std::path::Path;
use std::thread;
use std::time::Duration;

use gameplay::{
    Client, flat_survival_servers, play_packet, start_flat_harpas, start_flat_vanilla, stop,
};
use harpas_anvil::{Chunk, dimension_dir, read_chunk};
use harpas_core::block::block_states;
use harpas_protocol_java::v26_1::play::{self, clientbound::Packet};
use reference::{Folder, Reference};

/// The blocks at `positions` as each server saved them, with their properties.
fn saved_blocks(server: &Path, positions: &[(i32, i32, i32)]) -> Vec<String> {
    let region = dimension_dir(&server.join("world"), "minecraft:overworld").join("region");
    let nbt = read_chunk(&region, 0, 0).unwrap().unwrap();
    let (chunk, _) = Chunk::read(nbt, &["minecraft:plains"]).unwrap();
    positions
        .iter()
        .map(|&(x, y, z)| {
            let state = chunk
                .sections
                .iter()
                .find(|section| i32::from(section.y) == y >> 4)
                .and_then(|section| section.section.as_ref())
                .map_or(0, |section| {
                    section.block_state(x as usize, (y & 15) as usize, z as usize)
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

/// The sugar cane column at x 3, z 4 from the grass up, then wheat and beetroots on moist farmland and the
/// farmland under them.
const POSITIONS: [(i32, i32, i32); 10] = [
    (3, -61, 4),
    (3, -60, 4),
    (3, -59, 4),
    (3, -58, 4),
    (3, -57, 4),
    (3, -56, 4),
    (6, -60, 4),
    (6, -61, 4),
    (8, -60, 4),
    (8, -61, 4),
];

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn sugar_cane_and_crops_grow_on_random_ticks_like_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("random-tick");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let ports = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    // Without a player nearby nothing ticks randomly, even in a forced chunk, so the cane waits for the client
    // on both servers.
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n\
         setblock 3 -61 3 water\n\
         setblock 3 -60 4 sugar_cane\n\
         setblock 7 -61 4 water\n\
         setblock 6 -61 4 farmland[moisture=7]\n\
         setblock 8 -61 4 farmland[moisture=7]\n\
         setblock 6 -60 4 wheat\n\
         setblock 8 -60 4 beetroots\n\
         gamerule minecraft:random_tick_speed 4096\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let clients: Vec<_> = ports
        .into_iter()
        .map(|port| {
            let mut client = Client::join(port, "CropTester");
            let teleport_id = client.matching("initial position", |packet| match packet {
                Packet::SynchronizePlayerPosition(pos) => Some(pos.teleport_id),
                _ => None,
            });
            play_packet(
                &mut client,
                play::serverbound::ConfirmTeleportation { teleport_id },
            );
            play_packet(&mut client, play::serverbound::PlayerLoaded);
            client
        })
        .collect();
    // At 4,096 random ticks per section, the cane reaches age 15 twice in about 32 game ticks and the crops,
    // growing one age in about seven ticks, ripen in about fifty; six seconds leave them time and stay under
    // the keep-alive timeout. The cane may grow before its chunk is sent, so the
    // saved worlds are compared instead of block updates.
    thread::sleep(Duration::from_secs(6));
    drop(clients);
    stop(&mut server);
    stop(&mut reference);
    let blocks = saved_blocks(&vanilla, &POSITIONS);
    assert_eq!(
        blocks,
        [
            "minecraft:grass_block[snowy=false]",
            "minecraft:sugar_cane[age=0]",
            "minecraft:sugar_cane[age=0]",
            "minecraft:sugar_cane[age=0]",
            "minecraft:air",
            "minecraft:air",
            "minecraft:wheat[age=7]",
            "minecraft:farmland[moisture=7]",
            "minecraft:beetroots[age=3]",
            "minecraft:farmland[moisture=7]",
        ]
    );
    assert_eq!(saved_blocks(&harpas, &POSITIONS), blocks);
}
