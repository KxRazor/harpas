//! Compare both halves of an iron door placed and operated by a Java client.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::io::Write as _;

use gameplay::{
    Client, flat_survival_servers, move_player, play_packet, start_flat_harpas, start_flat_vanilla,
    stop,
};
use harpas_core::{block::block_states, item::items};
use harpas_protocol_java::v26_1::play::{self, BlockFace, BlockPos, clientbound::Packet};
use reference::{Folder, Reference};

const IRON_DOOR: &str = "minecraft:iron_door";

fn click(client: &mut Client, position: BlockPos, cursor_x: f32, sequence: i32) {
    play_packet(
        client,
        play::serverbound::UseItemOn {
            hand: play::Hand::MainHand,
            position,
            face: BlockFace::Top,
            cursor_x,
            cursor_y: 1.0,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence,
        },
    );
}

fn dig(client: &mut Client, position: BlockPos, sequence: i32) {
    play_packet(
        client,
        play::serverbound::PlayerAction {
            status: play::PlayerActionStatus::StartedDigging,
            position,
            face: 1,
            sequence,
        },
    );
}

fn expect_blocks(client: &mut Client, stage: &str, expected: &[(BlockPos, u32)]) {
    let mut remaining = expected.to_vec();
    client.matching(stage, |packet| {
        match packet {
            Packet::BlockUpdate(update) => {
                remaining.retain(|&(pos, state)| {
                    (pos, state) != (update.position, update.block_state as u32)
                });
            }
            Packet::UpdateSectionBlocks(update) => {
                remaining.retain(|&(pos, state)| {
                    let packed = ((state as i32) << 12)
                        | ((pos.x & 15) << 8)
                        | ((pos.z & 15) << 4)
                        | (pos.y & 15);
                    (pos.x >> 4, pos.y >> 4, pos.z >> 4)
                        != (update.section.x, update.section.y, update.section.z)
                        || !update.blocks.contains(&packed)
                });
            }
            _ => {}
        }
        remaining.is_empty().then_some(())
    });
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn iron_door_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("iron-door");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let ports = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 14 16 19 18\n\
         setblock 16 -60 18 stone\n\
         setworldspawn 16 -59 18\n\
         fill 16 -60 16 19 -60 16 stone\n\
         setblock 14 -58 16 stone\n\
         setblock 15 -58 16 lever[face=wall,facing=east,powered=true]\n\
         setblock 17 -59 16 lever[face=floor,facing=south]\n\
         setblock 19 -58 16 glass\n\
         setblock 19 -60 17 glass_pane\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let pos = |x, y| BlockPos { x, y, z: 16 };
    let lower = pos(16, -59);
    let upper = pos(16, -58);
    let floor = pos(16, -60);
    let upper_lever = pos(15, -58);
    let lower_lever = pos(17, -59);
    let air = block_states().default_state("minecraft:air").unwrap();
    let removed = [(lower, air), (upper, air)];
    let door_at = |x, hinge, powered| {
        [(pos(x, -59), "lower"), (pos(x, -58), "upper")].map(|(pos, half)| {
            let state = block_states()
                .state(
                    IRON_DOOR,
                    [
                        ("facing", "south"),
                        ("half", half),
                        ("hinge", hinge),
                        ("open", powered),
                        ("powered", powered),
                    ],
                )
                .unwrap()
                .0;
            (pos, state)
        })
    };
    let door = |hinge, powered| door_at(16, hinge, powered);
    for (server, port) in [(&mut reference, ports[0]), (&mut server, ports[1])] {
        let mut client = Client::join(port, "DoorTester");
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
            "gamemode creative DoorTester"
        )
        .unwrap();
        client.matching("Creative mode", |packet| match packet {
            Packet::GameEvent(event) if event.event == play::GameEventKind::ChangeGameMode => {
                Some(())
            }
            _ => None,
        });
        move_player(&mut client, [16.5, -59.0, 18.5], true);
        play_packet(
            &mut client,
            play::serverbound::SetPlayerRotation {
                yaw: 0.0,
                pitch: 0.0,
                flags: play::MovementFlags {
                    on_ground: true,
                    ..Default::default()
                },
            },
        );
        play_packet(
            &mut client,
            play::serverbound::SetCreativeModeSlot {
                slot: 36,
                item: play::UntrustedItemStack(play::ItemStack {
                    count: 1,
                    item: items().id(IRON_DOOR).unwrap() as i32,
                    ..Default::default()
                }),
            },
        );

        click(&mut client, pos(19, -60), 0.5, 1);
        expect_blocks(
            &mut client,
            "blocked upper half prevents placement",
            &[(pos(19, -59), air)],
        );
        click(&mut client, floor, 0.75, 2);
        expect_blocks(
            &mut client,
            "placed with power across the chunk border",
            &door("left", "true"),
        );
        click(&mut client, upper_lever, 0.5, 3);
        expect_blocks(&mut client, "upper lever off", &door("left", "false"));
        play_packet(&mut client, play::serverbound::SetHeldItem { slot: 1 });
        click(&mut client, lower, 0.5, 4);
        expect_blocks(
            &mut client,
            "manual use leaves both halves closed",
            &door("left", "false"),
        );
        click(&mut client, lower_lever, 0.5, 5);
        expect_blocks(&mut client, "lower lever on", &door("left", "true"));
        click(&mut client, lower_lever, 0.5, 6);
        expect_blocks(&mut client, "lower lever off", &door("left", "false"));
        dig(&mut client, upper, 7);
        expect_blocks(
            &mut client,
            "breaking the upper half removes both halves",
            &removed,
        );

        play_packet(&mut client, play::serverbound::SetHeldItem { slot: 0 });
        click(&mut client, floor, 0.25, 8);
        expect_blocks(
            &mut client,
            "cursor on the opposite side swaps the hinge",
            &door("right", "false"),
        );
        dig(&mut client, floor, 9);
        expect_blocks(
            &mut client,
            "breaking the support removes both halves",
            &removed,
        );
        click(&mut client, pos(18, -60), 0.25, 10);
        expect_blocks(
            &mut client,
            "glass to the left takes precedence over the cursor on the right",
            &door_at(18, "left", "false"),
        );
        let pane = BlockPos {
            z: 17,
            ..pos(19, -60)
        };
        click(&mut client, pane, 0.5, 11);
        expect_blocks(
            &mut client,
            "a pane cannot support a door",
            &[(BlockPos { y: -59, ..pane }, air)],
        );
    }
    stop(&mut server);
    stop(&mut reference);
}
