//! Compare pressure plates with vanilla and resume their saved rechecks in Harpas.

mod circuit;
#[allow(dead_code)]
mod gameplay;
mod reference;

use std::fmt::Write as _;

use circuit::{command, freeze_ticks, load_circuit, step_tick};
use gameplay::{flat_survival_servers, start_flat_vanilla, stop};
use harpas_anvil::{
    dimension_dir, read_chunk, read_entity_chunk, write_chunks, write_entity_chunks,
};
use harpas_core::block::block_states;
use harpas_core::nbt::{List, Nbt};
use harpas_engine::block::BlockPos;
use harpas_engine::world::World;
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

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn weighted_pressure_plates_match_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("weighted-pressure-plates");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    let mut server = start_flat_vanilla(&jar, &vanilla, false);
    command(&mut server, "forceload add 7 7");
    let plates = [
        (7, "light_weighted_pressure_plate"),
        (11, "heavy_weighted_pressure_plate"),
    ];
    for (x, plate) in plates {
        command(
            &mut server,
            &format!(
                "setblock {x} -60 7 stone\n\
                 setblock {x} -59 7 {plate}\n\
                 setblock {} -60 7 stone\n\
                 setblock {} -59 7 redstone_wire\n\
                 setblock {} -61 7 stone\n\
                 setblock {} -60 7 redstone_wire",
                x - 1,
                x - 1,
                x + 1,
                x + 1
            ),
        );
    }
    freeze_ticks(&mut server);
    let summon = |server: &mut Server, count| {
        for (x, _) in plates {
            command(
                server,
                &format!(
                    r#"summon item {x}.5 -58.9 7.5 {{Tags:[weighted_test_item],NoGravity:1b,Motion:[0.01d,0.0d,0.0d],Item:{{id:"minecraft:stone",count:{count}}},PickupDelay:32767s}}"#
                ),
            );
        }
    };
    let check = |server: &mut Server, world: Option<&World>, elapsed, power: [&str; 2]| {
        let mut conditions = String::new();
        for ((x, plate), power) in plates.into_iter().zip(power) {
            for (x, y, name) in [
                (x, -59, plate),
                (x - 1, -59, "redstone_wire"),
                (x + 1, -60, "redstone_wire"),
            ] {
                write!(conditions, " if block {x} {y} 7 {name}[power={power}]").unwrap();
                if let Some(world) = world {
                    let state = world.block_state(BlockPos { x, y, z: 7 }).unwrap();
                    let (actual_name, properties) = block_states().properties(state).unwrap();
                    assert_eq!(actual_name.strip_prefix("minecraft:"), Some(name));
                    assert!(
                        properties.contains(&("power", power)),
                        "tick {elapsed}, {name} at {x} {y} 7: expected power={power}, got {properties:?}"
                    );
                }
            }
        }
        assert!(
            matches_vanilla(server, &conditions),
            "tick {elapsed}: {conditions}"
        );
    };
    summon(&mut server, 64);
    step_tick(&mut server);
    check(&mut server, None, 0, ["1", "1"]);
    for elapsed in 1..=20 {
        step_tick(&mut server);
        check(&mut server, None, elapsed, ["1", "1"]);
    }
    for _ in 0..15 {
        summon(&mut server, 1);
    }
    command(
        &mut server,
        "setblock 1 -59 1 stone\nsave-all flush\nsay weighted-saved",
    );
    server.wait_for("weighted-saved");
    let vanilla = dimension_dir(&vanilla.join("world"), "minecraft:overworld");
    let dimension = dimension_dir(&harpas, "minecraft:overworld");
    let copy_entities = || {
        let entities = read_entity_chunk(&vanilla.join("entities"), 0, 0)
            .unwrap()
            .unwrap();
        write_entity_chunks(&dimension.join("entities"), &[((0, 0), &entities)]).unwrap();
    };
    let chunk = read_chunk(&vanilla.join("region"), 0, 0).unwrap().unwrap();
    let Some(Nbt::List(List::Compound(ticks))) = chunk.get("block_ticks") else {
        panic!("expected the saved weighted plate rechecks");
    };
    let [light, heavy] = ticks.as_slice() else {
        panic!("expected both plate rechecks, found {ticks:?}");
    };
    let Some(Nbt::Int(delay @ 1..=10)) = light.get("t") else {
        panic!("expected a pending recheck within 10 ticks, found {light:?}");
    };
    assert_eq!(light.get("t"), heavy.get("t"));
    write_chunks(&dimension.join("region"), 0, 0, &[((0, 0), &chunk)]).unwrap();
    copy_entities();
    let mut world = load_circuit(&harpas, PLATE.chunk());
    // Reopen Harpas partway through the wait for the first recheck.
    for elapsed in 0..=*delay {
        if elapsed == delay / 2 {
            world.flush().unwrap();
            drop(world);
            world = load_circuit(&harpas, PLATE.chunk());
        }
        let power = if elapsed == *delay {
            ["15", "2"]
        } else {
            ["1", "1"]
        };
        check(&mut server, Some(&world), elapsed, power);
        if elapsed < *delay {
            step_tick(&mut server);
            world.tick_scheduled();
        }
    }

    command(
        &mut server,
        "tp @e[tag=weighted_test_item] 7.5 -59 10.5\nsave-all flush\nsay weighted-moved",
    );
    server.wait_for("weighted-moved");
    world.flush().unwrap();
    drop(world);
    copy_entities();
    let mut world = load_circuit(&harpas, PLATE.chunk());
    for elapsed in 1..=10 {
        step_tick(&mut server);
        world.tick_scheduled();
        let power = if elapsed == 10 {
            ["0", "0"]
        } else {
            ["15", "2"]
        };
        check(&mut server, Some(&world), elapsed, power);
    }
    stop(&mut server);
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
