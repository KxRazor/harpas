//! A real Java client presses a stone button in frozen vanilla. Harpas resumes its saved pulse.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::path::Path;
use std::time::{Duration, Instant};
use std::{fmt::Write as _, io::Write as _};

use gameplay::{Client, flat_survival_servers, play_packet, start_flat_vanilla, stop};
use harpas_anvil::{dimension_dir, read_chunk, write_chunks};
use harpas_core::block::block_states;
use harpas_engine::block::BlockPos;
use harpas_engine::world::{ChunkState, World};
use harpas_protocol_java::v26_1::play::{self, clientbound::Packet};
use reference::{Folder, Reference, Server};

fn command(server: &mut Server, commands: &str) {
    writeln!(server.child.stdin.as_mut().unwrap(), "{commands}").unwrap();
}

fn step(server: &mut Server) {
    command(
        server,
        "scoreboard players add expected clock 1\ntick step 1",
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        command(
            server,
            "execute store result score actual clock run time query gametime\n\
             execute if score actual clock = expected clock run say clock-ready\n\
             say clock-checked",
        );
        let result = server.wait_for_any(&["clock-ready", "clock-checked"]);
        if result == 0 {
            server.wait_for("clock-checked");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "vanilla did not advance one tick"
        );
    }
}

fn press(client: &mut Client, sequence: i32) {
    play_packet(
        client,
        play::serverbound::UseItemOn {
            hand: play::Hand::MainHand,
            position: play::BlockPos { x: 7, y: -59, z: 7 },
            face: play::BlockFace::Top,
            cursor_x: 0.5,
            cursor_y: 0.125,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence,
        },
    );
    client.matching("button click acknowledgement", |packet| match packet {
        Packet::AcknowledgeBlockChange(ack) if ack.sequence == sequence => Some(()),
        _ => None,
    });
}

fn load_at_button(path: &Path) -> World {
    let mut world = World::open(path, &["minecraft:plains"]).unwrap();
    let chunk = BlockPos { x: 7, y: -59, z: 7 }.chunk();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(world.chunk(chunk), Some(ChunkState::Loaded(_))) {
        assert!(Instant::now() < deadline, "loading the button chunk");
        world.update([chunk]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    world
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn stone_button_pulse_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("stone-button");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, _] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut server = start_flat_vanilla(&jar, &vanilla, false);
    command(
        &mut server,
        "forceload add 7 7\n\
         setblock 7 -60 5 stone\n\
         setworldspawn 7 -59 5\n\
         setblock 7 -60 7 stone\n\
         setblock 8 -60 7 redstone_lamp\n\
         setblock 8 -59 7 redstone_lamp\n\
         setblock 6 -60 7 stone\n\
         setblock 7 -59 7 stone_button[face=floor,facing=south,powered=false]\n\
         setblock 6 -59 7 redstone_wire",
    );
    let mut client = Client::join(port, "ButtonTester");
    let teleport_id = client.matching("initial position", |packet| match packet {
        Packet::SynchronizePlayerPosition(pos) => Some(pos.teleport_id),
        _ => None,
    });
    play_packet(
        &mut client,
        play::serverbound::ConfirmTeleportation { teleport_id },
    );
    play_packet(&mut client, play::serverbound::PlayerLoaded);
    command(
        &mut server,
        "tick freeze\nscoreboard objectives add clock dummy\n\
         execute store result score expected clock run time query gametime\nsay clock-frozen",
    );
    server.wait_for("clock-frozen");
    press(&mut client, 1);

    let region = |dir: &Path| dimension_dir(dir, "minecraft:overworld").join("region");
    let snapshot = |server: &mut Server| {
        command(server, "save-all flush");
        server.wait_for("Saved the game");
        read_chunk(&region(&vanilla.join("world")), 0, 0)
            .unwrap()
            .unwrap()
    };
    let initial = snapshot(&mut server);
    write_chunks(&region(&harpas), 0, 0, &[((0, 0), &initial)]).unwrap();
    let mut world = load_at_button(&harpas);
    for elapsed in 0..=24 {
        if elapsed == 8 {
            press(&mut client, 2);
            let vanilla = snapshot(&mut server);
            world.flush().unwrap();
            let saved = read_chunk(&region(&harpas), 0, 0).unwrap().unwrap();
            assert_eq!(saved.get("block_ticks"), vanilla.get("block_ticks"));
            drop(world);
            world = load_at_button(&harpas);
        }
        let powered = elapsed < 20;
        let lit = if elapsed < 24 { "true" } else { "false" };
        let power = if powered { "15" } else { "0" };
        let powered = if powered { "true" } else { "false" };
        let marker = format!("button-and-lamps-match-{elapsed}");
        let mut compare = String::from("execute");
        let expected: [(_, _, _, &[(&str, &str)]); 4] = [
            (
                7,
                -59,
                "minecraft:stone_button",
                &[("face", "floor"), ("facing", "south"), ("powered", powered)],
            ),
            (8, -59, "minecraft:redstone_lamp", &[("lit", lit)]),
            (8, -60, "minecraft:redstone_lamp", &[("lit", lit)]),
            (
                6,
                -59,
                "minecraft:redstone_wire",
                &[("east", "side"), ("west", "side"), ("power", power)],
            ),
        ];
        for (x, y, name, props) in expected {
            let properties = props
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
                .join(",");
            write!(compare, " if block {x} {y} 7 {name}[{properties}]").unwrap();
            assert_eq!(
                world.block_state(BlockPos { x, y, z: 7 }),
                block_states()
                    .state(name, props.iter().copied())
                    .map(|state| state.0),
                "state of {name} at {elapsed} ticks",
            );
        }
        let checked = format!("checked-{elapsed}");
        write!(compare, " run say {marker}\nsay {checked}").unwrap();
        command(&mut server, &compare);
        assert_eq!(
            server.wait_for_any(&[&marker, &checked]),
            0,
            "vanilla at tick {elapsed}"
        );
        if elapsed < 24 {
            step(&mut server);
            world.tick_scheduled();
        }
    }
    drop(client);
    stop(&mut server);
}
