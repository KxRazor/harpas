//! Compare sugar cane growing on random ticks next to a Java client on both servers.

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

/// The blocks of the column at x 3, z 4 from the grass up, as each server saved them.
fn saved_column(server: &Path) -> Vec<&'static str> {
    let region = dimension_dir(&server.join("world"), "minecraft:overworld").join("region");
    let nbt = read_chunk(&region, 0, 0).unwrap().unwrap();
    let (chunk, _) = Chunk::read(nbt, &["minecraft:plains"]).unwrap();
    (-61..=-56)
        .map(|y: i32| {
            let state = chunk
                .sections
                .iter()
                .find(|section| i32::from(section.y) == y >> 4)
                .and_then(|section| section.section.as_ref())
                .map_or(0, |section| section.block_state(3, (y & 15) as usize, 4));
            block_states().name(state).unwrap()
        })
        .collect()
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn sugar_cane_grows_on_random_ticks_like_vanilla() {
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
         gamerule minecraft:random_tick_speed 4096\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let clients: Vec<_> = ports
        .into_iter()
        .map(|port| {
            let mut client = Client::join(port, "CaneTester");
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
    // At 4,096 random ticks per section, the cane reaches age 15 twice in about 32 game ticks; six seconds
    // leave it time and stay under the keep-alive timeout. The cane may grow before its chunk is sent, so the
    // saved worlds are compared instead of block updates.
    thread::sleep(Duration::from_secs(6));
    drop(clients);
    stop(&mut server);
    stop(&mut reference);
    let column = saved_column(&vanilla);
    assert_eq!(
        column,
        [
            "minecraft:grass_block",
            "minecraft:sugar_cane",
            "minecraft:sugar_cane",
            "minecraft:sugar_cane",
            "minecraft:air",
            "minecraft:air",
        ]
    );
    assert_eq!(saved_column(&harpas), column);
}
