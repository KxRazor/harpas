//! Compare an iron trapdoor operated by a Java client on both servers.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::io::Write as _;

use gameplay::{
    Client, flat_survival_servers, move_player, play_packet, start_flat_harpas, start_flat_vanilla,
    stop,
};
use harpas_core::{block::block_states, item::items};
use harpas_protocol_java::v26_1::play::{self, clientbound::Packet};
use reference::{Folder, Reference};

fn click(
    client: &mut Client,
    position: play::BlockPos,
    face: play::BlockFace,
    cursor: [f32; 3],
    sequence: i32,
) {
    let [cursor_x, cursor_y, cursor_z] = cursor;
    play_packet(
        client,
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

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn iron_trapdoor_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("iron-trapdoor");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let ports = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 15 15 18 18\n\
         setblock 16 -60 18 stone\n\
         setworldspawn 16 -59 18\n\
         setblock 17 -59 16 stone\n\
         setblock 15 -60 16 stone\n\
         setblock 15 -59 16 lever[face=floor,facing=south,powered=true]\n\
         setblock 16 -60 15 stone\n\
         setblock 16 -59 15 stone_pressure_plate\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let trapdoor = play::BlockPos {
        x: 16,
        y: -59,
        z: 16,
    };
    let support = play::BlockPos { x: 17, ..trapdoor };
    let lever = play::BlockPos { x: 15, ..trapdoor };
    let kind = "minecraft:iron_trapdoor";
    for (server, port) in [(&mut reference, ports[0]), (&mut server, ports[1])] {
        let mut client = Client::join(port, "TrapdoorTester");
        let teleport_id = client.matching("initial position", |packet| match packet {
            Packet::SynchronizePlayerPosition(pos) => Some(pos.teleport_id),
            _ => None,
        });
        play_packet(
            &mut client,
            play::serverbound::ConfirmTeleportation { teleport_id },
        );
        play_packet(&mut client, play::serverbound::PlayerLoaded);
        writeln!(
            server.child.stdin.as_mut().unwrap(),
            "gamemode creative TrapdoorTester"
        )
        .unwrap();
        client.matching("Creative mode", |packet| match packet {
            Packet::GameEvent(event) if event.event == play::GameEventKind::ChangeGameMode => {
                Some(())
            }
            _ => None,
        });
        let spawn = [16.5, -59.0, 18.5];
        move_player(&mut client, spawn, true);
        play_packet(
            &mut client,
            play::serverbound::SetCreativeModeSlot {
                slot: 36,
                item: play::UntrustedItemStack(play::ItemStack {
                    count: 1,
                    item: items().id(kind).unwrap() as i32,
                    ..Default::default()
                }),
            },
        );

        let expect = |client: &mut Client, stage: &str, powered| {
            let state = block_states()
                .state(
                    kind,
                    [
                        ("facing", "west"),
                        ("half", "top"),
                        ("open", powered),
                        ("powered", powered),
                    ],
                )
                .unwrap()
                .0;
            client.matching(stage, |packet| match packet {
                Packet::BlockUpdate(update)
                    if update.position == trapdoor && update.block_state as u32 == state =>
                {
                    Some(())
                }
                _ => None,
            });
        };
        click(
            &mut client,
            support,
            play::BlockFace::West,
            [0.0, 0.75, 0.5],
            1,
        );
        expect(
            &mut client,
            "side placement next to a powered lever",
            "true",
        );
        click(&mut client, lever, play::BlockFace::Top, [0.5, 0.5, 0.5], 2);
        expect(&mut client, "lever off", "false");
        play_packet(&mut client, play::serverbound::SetHeldItem { slot: 1 });
        click(
            &mut client,
            trapdoor,
            play::BlockFace::Top,
            [0.5, 1.0, 0.5],
            3,
        );
        expect(&mut client, "clicking the closed trapdoor", "false");
        move_player(&mut client, [16.5, -59.0, 15.5], true);
        expect(&mut client, "pressure plate pressed", "true");
        move_player(&mut client, spawn, true);
        expect(&mut client, "pressure plate released", "false");
    }
    stop(&mut server);
    stop(&mut reference);
}
