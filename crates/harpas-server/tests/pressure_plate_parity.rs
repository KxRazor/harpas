//! Compare pressure plates with vanilla and resume their saved rechecks in Harpas.

mod circuit;
#[allow(dead_code)]
mod gameplay;
mod reference;

use std::fmt::Write as _;

use circuit::{command, freeze_ticks, load_circuit, step_tick};
use gameplay::{flat_survival_servers, start_flat_vanilla, stop};
use harpas_anvil::{dimension_dir, read_chunk, write_chunks};
use harpas_core::block::block_states;
use harpas_core::nbt::{List, Nbt};
use harpas_engine::block::BlockPos;
use reference::{Folder, Reference, Server};

const PLATE: BlockPos = BlockPos { x: 7, y: -59, z: 7 };

fn matches_vanilla(server: &mut Server, conditions: &str) -> bool {
    command(
        server,
        &format!("execute {conditions} run say plate-matches\nsay plate-checked"),
    );
    if server.wait_for_any(&["plate-matches", "plate-checked"]) == 0 {
        server.wait_for("plate-checked");
        true
    } else {
        false
    }
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn stone_pressure_plate_matches_vanilla() {
    pressure_plate_matches_vanilla("stone_pressure_plate");
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn wooden_pressure_plate_matches_vanilla() {
    pressure_plate_matches_vanilla("oak_pressure_plate");
}

fn pressure_plate_matches_vanilla(plate: &str) {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new(plate);
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut server = start_flat_vanilla(&jar, &vanilla, false);
    command(
        &mut server,
        &format!(
            "forceload add 7 7\n\
             setblock 7 -60 7 stone\n\
             setblock 7 -59 7 {plate}\n\
             setblock 6 -60 7 stone\n\
             setblock 6 -59 7 redstone_wire\n\
             setblock 8 -59 7 redstone_lamp\n\
             setblock 8 -60 7 redstone_lamp"
        ),
    );
    freeze_ticks(&mut server);
    let stone = plate == "stone_pressure_plate";
    let item = r#"summon item 7.5 -59 7.5 {Tags:[plate_test_item],Item:{id:"minecraft:stone",count:1},PickupDelay:32767s}"#;
    command(&mut server, item);
    if stone {
        for _ in 0..3 {
            step_tick(&mut server);
            assert!(matches_vanilla(
                &mut server,
                "if block 7 -59 7 stone_pressure_plate[powered=false]"
            ));
        }
        command(
            &mut server,
            "summon pig 7.5 -58 7.5 {Tags:[plate_test_pig]}",
        );
    }
    let powered = format!("if block 7 -59 7 {plate}[powered=true]");
    assert!(
        (0..12).any(|_| {
            step_tick(&mut server);
            matches_vanilla(&mut server, &powered)
        }),
        "the entity should press {plate}"
    );

    let occupant = if stone {
        command(
            &mut server,
            "data merge entity @e[tag=plate_test_pig,limit=1] {NoAI:1b}",
        );
        "plate_test_pig"
    } else {
        "plate_test_item"
    };
    // Stay beyond the first recheck, then leave with the second recheck pending.
    for _ in 0..25 {
        step_tick(&mut server);
        assert!(matches_vanilla(&mut server, &powered));
    }
    command(
        &mut server,
        &format!("tp @e[tag={occupant},limit=1] 7.5 -59 10.5\nsave-all flush"),
    );
    server.wait_for("Saved the game");
    let chunk = read_chunk(
        &dimension_dir(&vanilla.join("world"), "minecraft:overworld").join("region"),
        0,
        0,
    )
    .unwrap()
    .unwrap();
    let Some(Nbt::List(List::Compound(ticks))) = chunk.get("block_ticks") else {
        panic!("expected the saved plate recheck");
    };
    let [tick] = ticks.as_slice() else {
        panic!("expected one scheduled tick, found {ticks:?}");
    };
    assert_eq!(
        tick.get("i"),
        Some(&Nbt::String(format!("minecraft:{plate}")))
    );
    assert_eq!(tick.get("t"), Some(&Nbt::Int(15)));
    let region = dimension_dir(&harpas, "minecraft:overworld").join("region");
    write_chunks(&region, 0, 0, &[((0, 0), &chunk)]).unwrap();
    let mut world = load_circuit(&harpas, PLATE.chunk());
    for elapsed in 0..=19 {
        if elapsed == 5 {
            world.flush().unwrap();
            let saved = read_chunk(&region, 0, 0).unwrap().unwrap();
            let Some(Nbt::List(List::Compound(ticks))) = saved.get("block_ticks") else {
                panic!("expected Harpas to save the plate tick");
            };
            assert_eq!(ticks[0].get("t"), Some(&Nbt::Int(10)));
            drop(world);
            world = load_circuit(&harpas, PLATE.chunk());
        }
        let powered = if elapsed < 15 { "true" } else { "false" };
        let lit = if elapsed < 19 { "true" } else { "false" };
        let power = if elapsed < 15 { "15" } else { "0" };
        let mut conditions = String::new();
        for (x, y, name, property, value) in [
            (7, -59, plate, "powered", powered),
            (6, -59, "redstone_wire", "power", power),
            (8, -59, "redstone_lamp", "lit", lit),
            (8, -60, "redstone_lamp", "lit", lit),
        ] {
            write!(conditions, " if block {x} {y} 7 {name}[{property}={value}]").unwrap();
            let state = world.block_state(BlockPos { x, y, z: 7 }).unwrap();
            let (actual_name, actual_props) = block_states().properties(state).unwrap();
            assert_eq!(actual_name.strip_prefix("minecraft:"), Some(name));
            assert!(
                actual_props.contains(&(property, value)),
                "{name} at tick {elapsed}"
            );
        }
        assert!(
            matches_vanilla(&mut server, &conditions),
            "vanilla at tick {elapsed}"
        );
        if elapsed < 19 {
            step_tick(&mut server);
            world.tick_scheduled();
        }
    }
    stop(&mut server);
}
