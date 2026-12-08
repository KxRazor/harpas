//! Compare note blocks placed, tuned, powered and hit by a Java client on both servers.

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
use reference::{Folder, Reference, Server};

fn click(client: &mut Client, position: BlockPos, sequence: i32) {
    play_packet(
        client,
        play::serverbound::UseItemOn {
            hand: play::Hand::MainHand,
            position,
            face: BlockFace::Top,
            cursor_x: 0.5,
            cursor_y: 1.0,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence,
        },
    );
}

fn dig(client: &mut Client, status: play::PlayerActionStatus, position: BlockPos, sequence: i32) {
    play_packet(
        client,
        play::serverbound::PlayerAction {
            status,
            position,
            face: 1,
            sequence,
        },
    );
}

fn game_mode(server: &mut Server, client: &mut Client, mode: &str, kind: play::GameModeSelection) {
    writeln!(
        server.child.stdin.as_mut().unwrap(),
        "gamemode {mode} NoteTester"
    )
    .unwrap();
    client.matching("game mode change", |packet| match packet {
        Packet::GameEvent(event)
            if event.event == play::GameEventKind::ChangeGameMode
                && event.value == f32::from(kind as u8) =>
        {
            Some(())
        }
        _ => None,
    });
}

/// The next note: its sound, without the random seed, then its block event.
fn note(client: &mut Client, stage: &str) -> String {
    let sound = client.matching(stage, |packet| match packet {
        // Other sounds, such as the lever's click, are not compared here.
        Packet::SoundEffect(sound) if sound.source == play::SoundSource::Record => Some(format!(
            "{:?} {:?} {} {} {} {} {}",
            sound.sound, sound.source, sound.x, sound.y, sound.z, sound.volume, sound.pitch
        )),
        _ => None,
    });
    let event = client.matching(stage, |packet| match packet {
        Packet::BlockAction(action) => Some(format!("{action:?}")),
        _ => None,
    });
    format!("{sound} / {event}")
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn note_block_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("note-block");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let ports = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    writeln!(
        reference.child.stdin.as_mut().unwrap(),
        "forceload add 13 15 18 18\n\
         setblock 16 -60 18 stone\n\
         setworldspawn 16 -59 18\n\
         setblock 16 -60 16 glass\n\
         setblock 15 -60 16 stone\n\
         setblock 15 -59 16 lever[face=floor,facing=south]\n\
         setblock 14 -60 16 stone\n\
         setblock 14 -59 16 note_block[instrument=zombie]\n\
         setblock 14 -58 16 zombie_head\n\
         save-all flush"
    )
    .unwrap();
    reference.wait_for("Saved the game");
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);

    let note_block = BlockPos {
        x: 16,
        y: -59,
        z: 16,
    };
    let lever = BlockPos {
        x: 15,
        ..note_block
    };
    let placed = block_states()
        .state(
            "minecraft:note_block",
            [("instrument", "hat"), ("note", "0"), ("powered", "false")],
        )
        .unwrap()
        .0;
    let mut notes = Vec::new();
    for (server, port) in [(&mut reference, ports[0]), (&mut server, ports[1])] {
        let mut client = Client::join(port, "NoteTester");
        let teleport_id = client.matching("initial position", |packet| match packet {
            Packet::SynchronizePlayerPosition(pos) => Some(pos.teleport_id),
            _ => None,
        });
        play_packet(
            &mut client,
            play::serverbound::ConfirmTeleportation { teleport_id },
        );
        play_packet(&mut client, play::serverbound::PlayerLoaded);
        game_mode(
            server,
            &mut client,
            "creative",
            play::GameModeSelection::Creative,
        );
        move_player(&mut client, [16.5, -59.0, 18.5], true);
        play_packet(
            &mut client,
            play::serverbound::SetCreativeModeSlot {
                slot: 36,
                item: play::UntrustedItemStack(play::ItemStack {
                    count: 1,
                    item: items().id("minecraft:note_block").unwrap() as i32,
                    ..Default::default()
                }),
            },
        );

        // Placed on glass, the note block takes the hat.
        click(
            &mut client,
            BlockPos {
                y: -60,
                ..note_block
            },
            1,
        );
        client.matching("placed note block", |packet| match packet {
            Packet::BlockUpdate(update)
                if update.position == note_block && update.block_state as u32 == placed =>
            {
                Some(())
            }
            _ => None,
        });
        let mut played = Vec::new();
        play_packet(&mut client, play::serverbound::SetHeldItem { slot: 1 });
        click(&mut client, note_block, 2);
        played.push(note(&mut client, "tuned note"));
        // The lever powers the head's note block to the west first, then the tuned one.
        click(&mut client, lever, 3);
        played.push(note(&mut client, "powered head note"));
        played.push(note(&mut client, "powered tuned note"));
        click(&mut client, lever, 4);
        game_mode(
            server,
            &mut client,
            "survival",
            play::GameModeSelection::Survival,
        );
        dig(
            &mut client,
            play::PlayerActionStatus::StartedDigging,
            note_block,
            5,
        );
        played.push(note(&mut client, "hit note"));
        dig(
            &mut client,
            play::PlayerActionStatus::CancelledDigging,
            note_block,
            6,
        );
        notes.push(played);
    }
    stop(&mut server);
    stop(&mut reference);
    assert_eq!(notes[1], notes[0]);
    assert!(
        notes[0][0].contains("Reference(1164) Record"),
        "{:?}",
        notes[0]
    );
    assert!(
        notes[0][1].contains("Reference(1177) Record"),
        "{:?}",
        notes[0]
    );
}
