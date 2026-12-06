//! A real Java client presses a button in frozen vanilla. Harpas resumes its saved pulse.

mod circuit;
#[allow(dead_code)]
mod gameplay;
mod reference;

use std::fmt::Write as _;
use std::path::Path;

use circuit::{command, freeze_ticks, load_circuit, step_tick};
use gameplay::{Client, flat_survival_servers, play_packet, start_flat_vanilla, stop};
use harpas_anvil::{dimension_dir, read_chunk, write_chunks};
use harpas_core::block::block_states;
use harpas_engine::block::BlockPos;
use harpas_protocol_java::v26_1::play::{self, clientbound::Packet};
use reference::{Folder, Reference, Server};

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

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn stone_button_pulse_matches_vanilla() {
    button_pulse_matches_vanilla("minecraft:stone_button", 20);
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn wooden_button_pulse_matches_vanilla() {
    button_pulse_matches_vanilla("minecraft:oak_button", 30);
}

fn button_pulse_matches_vanilla(kind: &str, duration: i32) {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("button");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, _] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut server = start_flat_vanilla(&jar, &vanilla, false);
    command(
        &mut server,
        &format!(
            "forceload add 7 7\n\
         setblock 7 -60 5 stone\n\
         setworldspawn 7 -59 5\n\
         setblock 7 -60 7 stone\n\
         setblock 8 -60 7 redstone_lamp\n\
         setblock 8 -59 7 redstone_lamp\n\
         setblock 6 -60 7 stone\n\
         setblock 7 -59 7 {kind}[face=floor,facing=south,powered=false]\n\
         setblock 6 -59 7 redstone_wire"
        ),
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
    freeze_ticks(&mut server);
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
    let chunk = BlockPos { x: 7, y: -59, z: 7 }.chunk();
    let mut world = load_circuit(&harpas, chunk);
    let lamp_off = duration + 4;
    for elapsed in 0..=lamp_off {
        if elapsed == 8 {
            press(&mut client, 2);
            // A repeated press leaves the chunk clean. Change a block away from the circuit
            // so vanilla writes the pending tick with its current relative delay.
            command(&mut server, "setblock 1 -59 1 stone");
            let vanilla = snapshot(&mut server);
            world.flush().unwrap();
            let saved = read_chunk(&region(&harpas), 0, 0).unwrap().unwrap();
            assert_eq!(saved.get("block_ticks"), vanilla.get("block_ticks"));
            drop(world);
            world = load_circuit(&harpas, chunk);
        }
        let powered = elapsed < duration;
        let lit = if elapsed < lamp_off { "true" } else { "false" };
        let power = if powered { "15" } else { "0" };
        let powered = if powered { "true" } else { "false" };
        let marker = format!("button-and-lamps-match-{elapsed}");
        let mut compare = String::from("execute");
        let expected: [(_, _, _, &[(&str, &str)]); 4] = [
            (
                7,
                -59,
                kind,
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
        if elapsed < lamp_off {
            step_tick(&mut server);
            world.tick_scheduled();
        }
    }
    drop(client);
    stop(&mut server);
}
