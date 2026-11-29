//! Compare lever power, wire and lamps in a frozen vanilla world, one game tick at a time.

#[allow(dead_code)]
#[path = "../../harpas-worldgen/tests/reference/mod.rs"]
mod reference;

use std::path::Path;
use std::time::{Duration, Instant};
use std::{fmt::Write as _, fs};

use harpas_anvil::{dimension_dir, read_chunk, write_chunks};
use harpas_core::block::block_states;
use harpas_engine::block::BlockPos;
use harpas_engine::neighbor::{UPDATE_ALL, UPDATE_LIMIT};
use harpas_engine::world::{ChunkPos, ChunkState, World};
use reference::{Reference, Server};

const LEVER: BlockPos = BlockPos { x: 7, y: 65, z: 7 };
const LAMP: BlockPos = BlockPos { x: 8, ..LEVER };
const SUPPORT: BlockPos = BlockPos { x: 11, y: 64, z: 7 };
const SUPPORTED_LEVER: BlockPos = BlockPos { y: 65, ..SUPPORT };
const INDIRECT_LAMP: BlockPos = BlockPos { x: 12, ..SUPPORT };

fn start_flat(reference: &Reference, dir: &Path) -> Server {
    fs::create_dir(dir).unwrap();
    fs::write(dir.join("eula.txt"), "eula=true\n").unwrap();
    fs::write(dir.join("server.properties"), "online-mode=false\nserver-ip=127.0.0.1\nserver-port=0\nlevel-type=minecraft:flat\ngenerate-structures=false\nlevel-seed=42\n").unwrap();
    Server::start(reference, dir)
}

fn load(dir: &Path, chunks: &[ChunkPos]) -> World {
    let mut world = World::open(dir, &["minecraft:plains"]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !chunks
        .iter()
        .all(|&pos| matches!(world.chunk(pos), Some(ChunkState::Loaded(_))))
    {
        assert!(Instant::now() < deadline, "loading the circuit chunks");
        world.update(chunks.iter().copied()).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    world
}

fn compare(server: &mut Server, world: &World, lamp: BlockPos, lit: bool) {
    let BlockPos { x, y, z } = lamp;
    let expected = if lit { "true" } else { "false" };
    server.command(&format!(
        "execute if block {x} {y} {z} redstone_lamp[lit={expected}] run say lamp-matches"
    ));
    server.wait_for("lamp-matches");
    assert_eq!(
        world.block_state(lamp),
        Some(
            block_states()
                .state("minecraft:redstone_lamp", [("lit", expected)])
                .unwrap()
                .0
        )
    );
}

fn step(server: &mut Server, elapsed: u32) {
    server.command("scoreboard players add expected clock 1");
    server.command("tick step 1");
    let marker = format!("lamp-tick-{elapsed}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        server.command("execute store result score actual clock run time query gametime");
        server.command(&format!(
            "execute if score actual clock = expected clock run say {marker}"
        ));
        if server.poll(&marker, Duration::from_millis(100)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "waiting for tick {elapsed}: {}",
            server.tail(12)
        );
    }
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn lever_lamp_delay_survives_reload() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 7 7");
    server.command("setblock 7 64 7 stone");
    server.command("setblock 8 65 7 redstone_lamp");
    server.command("setblock 7 65 7 lever[face=floor,facing=north,powered=false]");
    server.command("setblock 11 64 7 glass");
    server.command("setblock 12 64 7 redstone_lamp");
    server.command("setblock 11 65 7 lever[face=floor,facing=north,powered=true]");
    server.command("tick freeze");
    server.command("scoreboard objectives add clock dummy");
    server.command("execute store result score expected clock run time query gametime");
    server.command("save-all flush");
    server.wait_for("Saved the game");
    let region = |dir: &Path| dimension_dir(dir, "minecraft:overworld").join("region");
    let chunk = read_chunk(&region(&dir.join("world")), 0, 0)
        .unwrap()
        .unwrap();
    let harpas = reference.temp.0.join("harpas");
    write_chunks(&region(&harpas), 0, 0, &[((0, 0), &chunk)]).unwrap();
    let mut world = load(&harpas, &[LEVER.chunk()]);
    compare(&mut server, &world, LAMP, false);

    let states = block_states();
    let stone = states.default_state("minecraft:stone").unwrap();
    // Neither the glass support nor the stone beside the lever should relay its power.
    server.command("setblock 12 65 7 stone");
    let neighbor = BlockPos {
        y: 65,
        ..INDIRECT_LAMP
    };
    assert!(world.set_block(neighbor, stone, UPDATE_ALL, UPDATE_LIMIT));
    compare(&mut server, &world, INDIRECT_LAMP, false);

    server.command("setblock 11 64 7 stone");
    assert!(world.set_block(SUPPORT, stone, UPDATE_ALL, UPDATE_LIMIT));
    compare(&mut server, &world, INDIRECT_LAMP, true);
    for powered in ["true", "false"] {
        server.command(&format!(
            "setblock 7 65 7 lever[face=floor,facing=north,powered={powered}]"
        ));
        let state = states
            .state(
                "minecraft:lever",
                [("face", "floor"), ("facing", "north"), ("powered", powered)],
            )
            .unwrap()
            .0;
        assert!(world.set_block(LEVER, state, UPDATE_ALL, UPDATE_LIMIT));
        compare(&mut server, &world, LAMP, true);
    }
    server.command("setblock 11 65 7 air");
    let air = states.default_state("minecraft:air").unwrap();
    assert!(world.set_block(SUPPORTED_LEVER, air, UPDATE_ALL, UPDATE_LIMIT));
    compare(&mut server, &world, INDIRECT_LAMP, true);

    for elapsed in 1..=4 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        compare(&mut server, &world, LAMP, elapsed < 4);
        compare(&mut server, &world, INDIRECT_LAMP, elapsed < 4);
        if elapsed == 1 {
            server.command("save-all flush");
            server.wait_for("Saved the game");
            world.flush().unwrap();
            let ticks = |world: &Path| {
                read_chunk(&region(world), 0, 0)
                    .unwrap()
                    .unwrap()
                    .get("block_ticks")
                    .cloned()
            };
            assert_eq!(ticks(&harpas), ticks(&dir.join("world")));
            drop(world);
            world = load(&harpas, &[LEVER.chunk()]);
        }
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn flat_wire_powers_a_lamp_across_a_chunk_border() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 7 10 24 10");
    server.command("fill 7 64 10 24 64 10 stone");
    server.command("tick freeze");
    server.command("scoreboard objectives add clock dummy");
    server.command("execute store result score expected clock run time query gametime");
    server.command("save-all flush");
    server.wait_for("Saved the game");
    let harpas = reference.temp.0.join("harpas");
    let region = |world: &Path| dimension_dir(world, "minecraft:overworld").join("region");
    let chunks: Vec<_> = (0..=1)
        .map(|x| {
            let pos = (x, 0);
            (
                pos,
                read_chunk(&region(&dir.join("world")), x, 0)
                    .unwrap()
                    .unwrap(),
            )
        })
        .collect();
    let refs: Vec<_> = chunks.iter().map(|(pos, chunk)| (*pos, chunk)).collect();
    write_chunks(&region(&harpas), 0, 0, &refs).unwrap();
    let circuit_chunks = [ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }];
    let mut world = load(&harpas, &circuit_chunks);
    let at = |x| BlockPos { x, y: 65, z: 10 };
    let lamp = BlockPos { y: 64, ..at(22) };
    let too_far = at(24);
    let beside_wire = BlockPos { z: 11, ..at(17) };
    let set = |server: &mut Server,
               world: &mut World,
               pos: BlockPos,
               name,
               properties: &[(&str, &str)]| {
        let args = properties
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(",");
        let BlockPos { x, y, z } = pos;
        server.command(&format!("setblock {x} {y} {z} {name}[{args}]"));
        let state = block_states()
            .state(name, properties.iter().copied())
            .unwrap()
            .0;
        assert!(
            world.set_block(pos, state, UPDATE_ALL, UPDATE_LIMIT),
            "setting {pos:?} to {name}"
        );
    };
    let wire = [("east", "side"), ("west", "side")];
    let lever = |powered| [("face", "floor"), ("facing", "north"), ("powered", powered)];
    let compare_line = |server: &mut Server, world: &World, powered: bool, gap: bool| {
        let mut command = String::from("execute");
        for x in 8..=23 {
            if gap && x == 16 {
                write!(command, " if block {x} 65 10 air").unwrap();
                assert_eq!(
                    world.block_state(at(x)),
                    block_states().default_state("minecraft:air")
                );
                continue;
            }
            let power = if powered && (!gap || x < 16) {
                23 - x
            } else {
                0
            }
            .to_string();
            write!(command, " if block {x} 65 10 redstone_wire[east=side,west=side,north=none,south=none,power={power}]").unwrap();
            let state = block_states()
                .state(
                    "minecraft:redstone_wire",
                    [wire[0], wire[1], ("power", &power)],
                )
                .unwrap()
                .0;
            assert_eq!(
                world.block_state(at(x)),
                Some(state),
                "wire at x={x}, powered={powered}, gap={gap}"
            );
        }
        command.push_str(" run say wire-line-matches");
        server.command(&command);
        server.wait_for("wire-line-matches");
    };
    set(
        &mut server,
        &mut world,
        at(7),
        "minecraft:lever",
        &lever("false"),
    );
    for pos in [lamp, too_far, beside_wire] {
        set(&mut server, &mut world, pos, "minecraft:redstone_lamp", &[]);
    }
    for x in 8..=23 {
        set(
            &mut server,
            &mut world,
            at(x),
            "minecraft:redstone_wire",
            &wire,
        );
    }
    compare_line(&mut server, &world, false, false);
    set(
        &mut server,
        &mut world,
        at(7),
        "minecraft:lever",
        &lever("true"),
    );
    compare_line(&mut server, &world, true, false);
    compare(&mut server, &world, lamp, true);
    compare(&mut server, &world, too_far, false);
    compare(&mut server, &world, beside_wire, false);

    // Breaking a wire at the border cuts power immediately but leaves the scheduled lamp delay.
    set(&mut server, &mut world, at(16), "minecraft:air", &[]);
    compare_line(&mut server, &world, true, true);
    compare(&mut server, &world, lamp, true);
    for elapsed in 1..=4 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        compare(&mut server, &world, lamp, elapsed < 4);
    }
    set(
        &mut server,
        &mut world,
        at(16),
        "minecraft:redstone_wire",
        &wire,
    );
    compare_line(&mut server, &world, true, false);
    compare(&mut server, &world, lamp, true);

    // The powered line survives a reopen and breaks when a floor block disappears.
    world.flush().unwrap();
    drop(world);
    world = load(&harpas, &circuit_chunks);
    compare_line(&mut server, &world, true, false);
    set(
        &mut server,
        &mut world,
        BlockPos { y: 64, ..at(16) },
        "minecraft:air",
        &[],
    );
    compare_line(&mut server, &world, true, true);
    for elapsed in 5..=8 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        compare(&mut server, &world, lamp, elapsed < 8);
    }

    // The upper lamp also conducts the signal to the lower one.
    let lever_pos = BlockPos { x: 8, y: 65, z: 8 };
    let top_lamp = BlockPos { x: 9, y: 64, z: 8 };
    let bottom_lamp = BlockPos { y: 63, ..top_lamp };
    set(
        &mut server,
        &mut world,
        BlockPos { y: 64, ..lever_pos },
        "minecraft:stone",
        &[],
    );
    for pos in [bottom_lamp, top_lamp] {
        set(&mut server, &mut world, pos, "minecraft:redstone_lamp", &[]);
    }
    set(
        &mut server,
        &mut world,
        BlockPos { y: 65, ..top_lamp },
        "minecraft:redstone_wire",
        &wire,
    );
    for powered in ["false", "true"] {
        set(
            &mut server,
            &mut world,
            lever_pos,
            "minecraft:lever",
            &lever(powered),
        );
        for pos in [bottom_lamp, top_lamp] {
            compare(&mut server, &world, pos, powered == "true");
        }
    }
    server.stop();
}
