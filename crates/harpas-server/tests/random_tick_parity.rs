//! Compare sugar cane, crops, cactus and kelp growing on random ticks next to a Java client on both servers.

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
/// farmland under them, a cactus column three blocks tall from its sand up, a cactus that grows into glass
/// two blocks above it, kelp in water under glass, and kelp under falling water fed by a source.
const POSITIONS: [(i32, i32, i32); 25] = [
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
    (12, -61, 4),
    (12, -60, 4),
    (12, -59, 4),
    (12, -58, 4),
    (12, -57, 4),
    (12, -60, 8),
    (12, -59, 8),
    (12, -58, 8),
    (4, -60, 12),
    (4, -59, 12),
    (4, -58, 12),
    (9, -60, 12),
    (9, -59, 12),
    (9, -58, 12),
    (9, -57, 12),
];

/// Cacti at age 7 on sand under glass two blocks above, two blocks apart so that none touches another.
/// Each either grows a flower at age 8 and stops at age 9, or grows a second cactus that the glass stops.
const FLOWERING: [(i32, i32); 14] = [
    (0, 15),
    (2, 15),
    (4, 15),
    (6, 15),
    (8, 15),
    (10, 15),
    (12, 15),
    (14, 15),
    (0, 8),
    (2, 8),
    (4, 8),
    (6, 8),
    (8, 8),
    (10, 8),
];

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn plants_grow_on_random_ticks_like_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("random-tick");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let ports = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    // Without a player nearby nothing ticks randomly, even in a forced chunk, so the cane waits for the client
    // on both servers.
    let flowering: String = FLOWERING
        .iter()
        .map(|(x, z)| {
            format!(
                "setblock {x} -61 {z} sand\nsetblock {x} -60 {z} cactus[age=7]\nsetblock {x} -58 {z} glass\n"
            )
        })
        .collect();
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 0 0\n{flowering}\
         setblock 3 -61 3 water\n\
         setblock 3 -60 4 sugar_cane\n\
         setblock 7 -61 4 water\n\
         setblock 6 -61 4 farmland[moisture=7]\n\
         setblock 8 -61 4 farmland[moisture=7]\n\
         setblock 6 -60 4 wheat\n\
         setblock 8 -60 4 beetroots\n\
         setblock 12 -61 4 sand\n\
         setblock 12 -60 4 cactus\n\
         setblock 12 -59 4 cactus\n\
         setblock 12 -58 4 cactus[age=9]\n\
         setblock 12 -61 8 sand\n\
         setblock 12 -60 8 cactus[age=9]\n\
         setblock 12 -58 8 glass\n\
         fill 3 -60 11 5 -57 13 glass\n\
         setblock 4 -60 12 kelp\n\
         fill 4 -59 12 4 -58 12 water\n\
         fill 8 -60 11 10 -56 13 glass\n\
         setblock 9 -60 12 kelp\n\
         fill 9 -59 12 9 -58 12 air\n\
         setblock 9 -57 12 water\n\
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
    // growing one age in about seven ticks, ripen in about fifty, as cacti and kelp grow in about the same; six seconds leave them time and stay under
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
            "minecraft:sand",
            "minecraft:cactus[age=0]",
            "minecraft:cactus[age=0]",
            "minecraft:cactus[age=15]",
            "minecraft:air",
            "minecraft:cactus[age=0]",
            "minecraft:cactus[age=0]",
            "minecraft:glass",
            "minecraft:kelp_plant",
            "minecraft:kelp_plant",
            "minecraft:kelp[age=2]",
            "minecraft:kelp_plant",
            "minecraft:kelp_plant",
            "minecraft:kelp_plant",
            "minecraft:kelp[age=3]",
        ]
    );
    assert_eq!(saved_blocks(&harpas, &POSITIONS), blocks);
    // The flowers are random, so each server's columns are checked against the two outcomes.
    let columns: Vec<_> = FLOWERING
        .iter()
        .map(|&(x, z)| (x, -60, z))
        .chain(FLOWERING.iter().map(|&(x, z)| (x, -59, z)))
        .collect();
    for server in [&vanilla, &harpas] {
        let blocks = saved_blocks(server, &columns);
        let (bottom, top) = blocks.split_at(FLOWERING.len());
        for ((bottom, top), column) in bottom.iter().zip(top).zip(FLOWERING) {
            assert!(
                matches!(
                    (bottom.as_str(), top.as_str()),
                    ("minecraft:cactus[age=9]", "minecraft:cactus_flower")
                        | ("minecraft:cactus[age=0]", "minecraft:cactus[age=0]")
                ),
                "{}: {bottom} under {top} at {column:?}",
                server.display()
            );
        }
    }
}
