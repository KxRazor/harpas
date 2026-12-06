//! Compare levers, torches, diodes, observers, wire and lamps in a frozen vanilla world, one game tick at a time.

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

fn copy_circuit(server: &mut Server, reference: &Reference, dir: &Path) -> World {
    server.command("tick freeze");
    server.command("scoreboard objectives add clock dummy");
    server.command("execute store result score expected clock run time query gametime");
    server.command("save-all flush");
    server.wait_for("Saved the game");
    let harpas = reference.temp.0.join("harpas");
    let region = |world: &Path| dimension_dir(world, "minecraft:overworld").join("region");
    let chunks = [0, 1].map(|x| {
        read_chunk(&region(&dir.join("world")), x, 0)
            .unwrap()
            .unwrap()
    });
    write_chunks(
        &region(&harpas),
        0,
        0,
        &[((0, 0), &chunks[0]), ((1, 0), &chunks[1])],
    )
    .unwrap();
    load(&harpas, &[ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }])
}

fn block_spec(name: &str, properties: &[(&str, &str)]) -> String {
    let args = properties
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{name}[{args}]")
}

fn set(
    server: &mut Server,
    world: &mut World,
    pos: BlockPos,
    name: &str,
    properties: &[(&str, &str)],
) {
    let BlockPos { x, y, z } = pos;
    server.command(&format!(
        "setblock {x} {y} {z} {}",
        block_spec(name, properties)
    ));
    let state = block_states()
        .state(name, properties.iter().copied())
        .unwrap()
        .0;
    assert!(
        world.set_block(pos, state, UPDATE_ALL, UPDATE_LIMIT),
        "setting {pos:?} to {name}"
    );
}

fn compare(server: &mut Server, world: &World, lamp: BlockPos, lit: bool) {
    let lit = if lit { "true" } else { "false" };
    compare_block(
        server,
        world,
        lamp,
        "minecraft:redstone_lamp",
        &[("lit", lit)],
    );
}

fn compare_block(
    server: &mut Server,
    world: &World,
    pos: BlockPos,
    name: &str,
    props: &[(&str, &str)],
) {
    let BlockPos { x, y, z } = pos;
    let spec = block_spec(name, props);
    let marker = format!("block-matches {x} {y} {z} {spec}");
    server.command(&format!(
        "execute if block {x} {y} {z} {spec} run say {marker}"
    ));
    server.wait_for(&marker);
    assert_eq!(
        world.block_state(pos),
        block_states()
            .state(name, props.iter().copied())
            .map(|state| state.0),
        "block at {pos:?}, expected {spec}"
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
fn redstone_torches_invert_with_a_two_tick_delay() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 7 7 18 13");
    let floor = BlockPos { x: 7, y: 65, z: 7 };
    let wall = BlockPos {
        x: 16,
        y: 65,
        z: 12,
    };
    let supports = [BlockPos { y: 64, ..floor }, BlockPos { x: 15, ..wall }];
    for (torch, support, spec) in [
        (floor, supports[0], "redstone_torch"),
        (wall, supports[1], "redstone_wall_torch[facing=east]"),
    ] {
        let BlockPos { x, y, z } = torch;
        server.command(&format!("setblock {} {} {z} glass", support.x, support.y));
        server.command(&format!(
            "setblock {} {} {} lever[face=wall,facing=north,powered=true]",
            support.x,
            support.y,
            z - 1
        ));
        server.command(&format!("setblock {x} {} {z} stone", y + 1));
        server.command(&format!("setblock {} {} {z} stone", x + 1, y - 1));
        server.command(&format!("setblock {} {y} {z} redstone_lamp", x + 2));
        server.command(&format!("setblock {x} {} {} redstone_lamp", y + 1, z + 1));
        server.command(&format!("setblock {} {y} {z} redstone_wire", x + 1));
        server.command(&format!("setblock {x} {y} {z} {spec}"));
    }
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let check = |server: &mut Server, world: &World, torch_lit: bool, lamp_lit: bool| {
        let lit = ("lit", if torch_lit { "true" } else { "false" });
        compare_block(server, world, floor, "minecraft:redstone_torch", &[lit]);
        compare_block(
            server,
            world,
            wall,
            "minecraft:redstone_wall_torch",
            &[("facing", "east"), lit],
        );
        for torch in [floor, wall] {
            compare_block(
                server,
                world,
                BlockPos {
                    x: torch.x + 1,
                    ..torch
                },
                "minecraft:redstone_wire",
                &[
                    ("east", "side"),
                    ("west", "side"),
                    ("power", if torch_lit { "15" } else { "0" }),
                ],
            );
            compare(
                server,
                world,
                BlockPos {
                    x: torch.x + 2,
                    ..torch
                },
                lamp_lit,
            );
            // A torch strongly powers the block above it.
            compare(
                server,
                world,
                BlockPos {
                    y: torch.y + 1,
                    z: torch.z + 1,
                    ..torch
                },
                lamp_lit,
            );
        }
    };
    check(&mut server, &world, true, true);
    // The lever stays on. Swapping its support changes whether its output reaches the attached torch.
    for support in supports {
        set(&mut server, &mut world, support, "minecraft:stone", &[]);
    }
    check(&mut server, &world, true, true);
    for elapsed in 1..=6 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        check(&mut server, &world, elapsed < 2, elapsed < 6);
        if elapsed == 1 {
            world.flush().unwrap();
            drop(world);
            world = load(
                &reference.temp.0.join("harpas"),
                &[floor.chunk(), wall.chunk()],
            );
        }
    }
    for support in supports {
        set(&mut server, &mut world, support, "minecraft:glass", &[]);
    }
    check(&mut server, &world, false, false);
    for elapsed in 7..=8 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        check(&mut server, &world, elapsed == 8, elapsed == 8);
    }
    for (torch, support) in [floor, wall].into_iter().zip(supports) {
        set(&mut server, &mut world, support, "minecraft:air", &[]);
        compare_block(&mut server, &world, torch, "minecraft:air", &[]);
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn observer_pulse_across_a_chunk_border_survives_reload() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 0 0 31 15");
    // Start with an idle observer without running command placement's shape updates.
    server.command("setblock 16 65 7 observer[facing=west] strict");
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let harpas = reference.temp.0.join("harpas");
    let chunks = [ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }];
    let observer = BlockPos { x: 16, y: 65, z: 7 };
    let input = BlockPos { x: 15, ..observer };
    let output = BlockPos { x: 17, ..observer };
    let wire = BlockPos { x: 18, ..observer };
    let lamp = BlockPos { z: 8, ..output };
    let side = BlockPos { z: 8, ..observer };
    let wire_state = |power| {
        [
            ("east", "side"),
            ("west", "side"),
            ("north", "side"),
            ("south", "side"),
            ("power", power),
        ]
    };
    for (pos, name, properties) in [
        (output, "minecraft:stone", &[][..]),
        (BlockPos { y: 64, ..wire }, "minecraft:stone", &[]),
        (wire, "minecraft:redstone_wire", &wire_state("0")),
        (lamp, "minecraft:redstone_lamp", &[]),
        (side, "minecraft:redstone_lamp", &[]),
    ] {
        set(&mut server, &mut world, pos, name, properties);
    }
    for tick in 1..=2 {
        step(&mut server, tick);
        world.tick_scheduled();
    }
    compare_block(
        &mut server,
        &world,
        observer,
        "minecraft:observer",
        &[("facing", "west"), ("powered", "false")],
    );
    set(&mut server, &mut world, input, "minecraft:stone", &[]);
    for tick in 1..=8 {
        step(&mut server, tick + 2);
        world.tick_scheduled();
        let pulsing = (2..4).contains(&tick);
        compare_block(
            &mut server,
            &world,
            observer,
            "minecraft:observer",
            &[
                ("facing", "west"),
                ("powered", if pulsing { "true" } else { "false" }),
            ],
        );
        compare_block(
            &mut server,
            &world,
            wire,
            "minecraft:redstone_wire",
            &wire_state(if pulsing { "15" } else { "0" }),
        );
        compare(&mut server, &world, lamp, (2..8).contains(&tick));
        compare(&mut server, &world, side, false);

        if tick == 1 || tick == 3 {
            world.flush().unwrap();
            drop(world);
            world = load(&harpas, &chunks);
        }
        if tick == 1 || tick == 2 {
            // A second change while the tick is pending or while it is powered adds no extra pulse.
            let name = if tick == 1 {
                "minecraft:air"
            } else {
                "minecraft:stone"
            };
            set(&mut server, &mut world, input, name, &[]);
        }
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn repeaters_delay_signals_across_a_chunk_border_and_survive_reload() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 0 0 31 15");
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let harpas = reference.temp.0.join("harpas");
    let chunks = [ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }];
    let circuits = [(3, "1"), (6, "2"), (9, "3"), (12, "4")];
    let at = |x, z| BlockPos { x, y: 65, z };
    let lever = |powered| [("face", "floor"), ("facing", "north"), ("powered", powered)];
    for (z, delay) in circuits {
        for x in 13..=16 {
            set(
                &mut server,
                &mut world,
                BlockPos { y: 64, ..at(x, z) },
                "minecraft:stone",
                &[],
            );
        }
        set(
            &mut server,
            &mut world,
            at(13, z),
            "minecraft:lever",
            &lever("false"),
        );
        set(
            &mut server,
            &mut world,
            at(15, z),
            "minecraft:repeater",
            &[("facing", "west"), ("delay", delay)],
        );
        for (x, z) in [(17, z), (15, z + 1)] {
            set(
                &mut server,
                &mut world,
                at(x, z),
                "minecraft:redstone_lamp",
                &[],
            );
        }
        let wire: (&str, &[(&str, &str)]) = (
            "minecraft:redstone_wire",
            &[("east", "side"), ("west", "side")],
        );
        let output: (&str, &[(&str, &str)]) = if delay == "4" {
            wire
        } else {
            ("minecraft:stone", &[])
        };
        for (x, (name, properties)) in [(14, wire), (16, output)] {
            set(&mut server, &mut world, at(x, z), name, properties);
        }
    }

    let mut elapsed = 0;
    // A zero-tick input still produces a pulse, stretched to the configured delay.
    for (inputs, duration) in [
        (&["true"][..], 8),
        (&["false"][..], 12),
        (&["true", "false"][..], 20),
    ] {
        for &powered in inputs {
            for (z, _) in circuits {
                set(
                    &mut server,
                    &mut world,
                    at(13, z),
                    "minecraft:lever",
                    &lever(powered),
                );
            }
        }
        for tick in 1..=duration {
            elapsed += 1;
            step(&mut server, elapsed);
            world.tick_scheduled();
            for (index, (z, delay)) in circuits.into_iter().enumerate() {
                let delay_ticks = (index + 1) * 2;
                let (powered, lit) = match duration {
                    8 => (tick >= delay_ticks, tick >= delay_ticks),
                    12 => (tick < delay_ticks, tick < delay_ticks + 4),
                    _ => (
                        (delay_ticks..delay_ticks * 2).contains(&tick),
                        (delay_ticks..delay_ticks * 2 + 4).contains(&tick),
                    ),
                };
                compare_block(
                    &mut server,
                    &world,
                    at(15, z),
                    "minecraft:repeater",
                    &[
                        ("facing", "west"),
                        ("delay", delay),
                        ("locked", "false"),
                        ("powered", if powered { "true" } else { "false" }),
                    ],
                );
                compare(&mut server, &world, at(17, z), lit);
                compare(&mut server, &world, at(15, z + 1), false);
            }
            if elapsed == 1 {
                server.command("save-all flush");
                server.wait_for("Saved the game");
                world.flush().unwrap();
                let ticks = |dir: &Path| {
                    let region = dimension_dir(dir, "minecraft:overworld").join("region");
                    read_chunk(&region, 0, 0)
                        .unwrap()
                        .unwrap()
                        .get("block_ticks")
                        .cloned()
                };
                assert_eq!(ticks(&harpas), ticks(&dir.join("world")));
                drop(world);
                world = load(&harpas, &chunks);
            }
        }
    }

    let side = at(15, 2);
    let support = BlockPos { y: 64, ..side };
    for pos in [support, BlockPos { z: 1, ..support }] {
        set(&mut server, &mut world, pos, "minecraft:stone", &[]);
    }
    set(
        &mut server,
        &mut world,
        at(15, 1),
        "minecraft:lever",
        &lever("true"),
    );
    set(
        &mut server,
        &mut world,
        side,
        "minecraft:repeater",
        &[("facing", "north"), ("powered", "true")],
    );
    let repeater = at(15, 3);
    let check_lock = |server: &mut Server, world: &World, locked, powered| {
        compare_block(
            server,
            world,
            repeater,
            "minecraft:repeater",
            &[
                ("facing", "west"),
                ("delay", "1"),
                ("locked", locked),
                ("powered", powered),
            ],
        );
    };
    check_lock(&mut server, &world, "true", "false");
    set(
        &mut server,
        &mut world,
        at(13, 3),
        "minecraft:lever",
        &lever("true"),
    );
    for _ in 0..2 {
        elapsed += 1;
        step(&mut server, elapsed);
        world.tick_scheduled();
        check_lock(&mut server, &world, "true", "false");
    }
    set(&mut server, &mut world, support, "minecraft:air", &[]);
    compare_block(&mut server, &world, side, "minecraft:air", &[]);
    check_lock(&mut server, &world, "false", "false");
    for powered in ["false", "true"] {
        elapsed += 1;
        step(&mut server, elapsed);
        world.tick_scheduled();
        check_lock(&mut server, &world, "false", powered);
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn comparators_read_chests_and_side_signals_across_chunk_borders() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 0 0 31 15");
    server.command("setblock 13 65 4 chest");
    // Half a chest of full stacks gives power 8, including the nonempty-container point.
    for slot in 0..13 {
        server.command(&format!(
            "item replace block 13 65 4 container.{slot} with stone 64"
        ));
    }
    server.command("item replace block 13 65 4 container.13 with ender_pearl 16");
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let harpas = reference.temp.0.join("harpas");
    let chunks = [ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }];
    let at = |x, z| BlockPos { x, y: 65, z };
    for z in [4, 10, 11, 12] {
        for x in 14..=17 {
            set(
                &mut server,
                &mut world,
                BlockPos { y: 64, ..at(x, z) },
                "minecraft:stone",
                &[],
            );
        }
    }
    set(&mut server, &mut world, at(14, 4), "minecraft:stone", &[]);
    set(
        &mut server,
        &mut world,
        at(15, 3),
        "minecraft:redstone_block",
        &[],
    );
    set(
        &mut server,
        &mut world,
        at(15, 13),
        "minecraft:redstone_block",
        &[],
    );
    for (z, mode) in [(4, "compare"), (10, "subtract")] {
        set(
            &mut server,
            &mut world,
            at(15, z),
            "minecraft:comparator",
            &[("facing", "west"), ("mode", mode)],
        );
        for x in (16..=17).rev() {
            set(
                &mut server,
                &mut world,
                at(x, z),
                "minecraft:redstone_wire",
                &[("east", "side"), ("west", "side")],
            );
        }
    }
    for z in (11..=12).rev() {
        set(
            &mut server,
            &mut world,
            at(15, z),
            "minecraft:redstone_wire",
            &[("north", "side"), ("south", "side")],
        );
    }
    let check = |server: &mut Server, world: &World, powers: [u8; 2]| {
        for ((z, mode), power) in [(4, "compare"), (10, "subtract")].into_iter().zip(powers) {
            let powered = if power == 0 { "false" } else { "true" };
            compare_block(
                server,
                world,
                at(15, z),
                "minecraft:comparator",
                &[("facing", "west"), ("mode", mode), ("powered", powered)],
            );
            compare_block(
                server,
                world,
                at(16, z),
                "minecraft:redstone_wire",
                &[
                    ("east", "side"),
                    ("west", "side"),
                    ("power", &power.to_string()),
                ],
            );
            compare_block(
                server,
                world,
                at(17, z),
                "minecraft:redstone_wire",
                &[
                    ("east", "side"),
                    ("west", "side"),
                    ("power", &power.saturating_sub(1).to_string()),
                ],
            );
        }
    };
    set(&mut server, &mut world, at(15, 3), "minecraft:air", &[]);
    set(
        &mut server,
        &mut world,
        at(14, 10),
        "minecraft:redstone_block",
        &[],
    );
    check(&mut server, &world, [0, 0]);
    let saved = |root: &Path| {
        read_chunk(
            &dimension_dir(root, "minecraft:overworld").join("region"),
            0,
            0,
        )
        .unwrap()
        .unwrap()
    };
    let mut elapsed = 0;
    for (before, after) in [([0, 0], [8, 1]), ([8, 1], [0, 0])] {
        elapsed += 1;
        step(&mut server, elapsed);
        world.tick_scheduled();
        check(&mut server, &world, before);
        server.command("save-all flush");
        server.wait_for("Saved the game");
        world.flush().unwrap();
        let actual = saved(&harpas);
        let expected = saved(&dir.join("world"));
        assert_eq!(actual.get("block_ticks"), expected.get("block_ticks"));
        for (z, power) in [4, 10].into_iter().zip(before) {
            for chunk in [&actual, &expected] {
                let Some(harpas_core::nbt::Nbt::List(harpas_core::nbt::List::Compound(tags))) =
                    chunk.get("block_entities")
                else {
                    panic!("missing circuit block entities");
                };
                let tag = tags
                    .iter()
                    .find(|tag| {
                        tag.get("id") == Some(&harpas_core::nbt::Nbt::from("minecraft:comparator"))
                            && tag.get("z") == Some(&harpas_core::nbt::Nbt::Int(z))
                    })
                    .expect("saved comparator");
                assert_eq!(
                    tag.get("OutputSignal"),
                    Some(&harpas_core::nbt::Nbt::Int(i32::from(power)))
                );
            }
        }
        drop(world);
        world = load(&harpas, &chunks);
        check(&mut server, &world, before);
        elapsed += 1;
        step(&mut server, elapsed);
        world.tick_scheduled();
        check(&mut server, &world, after);
        if elapsed == 2 {
            set(&mut server, &mut world, at(13, 4), "minecraft:air", &[]);
            set(
                &mut server,
                &mut world,
                at(15, 11),
                "minecraft:redstone_block",
                &[],
            );
            check(&mut server, &world, after);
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
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let harpas = reference.temp.0.join("harpas");
    let circuit_chunks = [ChunkPos { x: 0, z: 0 }, ChunkPos { x: 1, z: 0 }];
    let at = |x| BlockPos { x, y: 65, z: 10 };
    let lamp = BlockPos { y: 64, ..at(22) };
    let too_far = at(24);
    let beside_wire = BlockPos { z: 11, ..at(17) };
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

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn wire_powers_a_lamp_up_and_down_a_step() {
    const WIRE: &str = "minecraft:redstone_wire";
    const STRAIGHT: [&str; 4] = ["side", "none", "side", "none"];
    const LOWER: [&str; 4] = ["side", "up", "none", "none"];
    const UPPER: [&str; 4] = ["none", "none", "side", "side"];

    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 15 3 16 13");
    server.command("fill 15 64 3 16 64 13 stone");
    server.command("fill 16 65 3 16 65 13 stone");
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let arms = ["north", "east", "south", "west"];
    let compare_line = |server: &mut Server,
                        world: &World,
                        positions: [BlockPos; 4],
                        shapes: [[&str; 4]; 4],
                        powers: [u8; 4]| {
        for ((pos, shape), power) in positions.into_iter().zip(shapes).zip(powers) {
            let power = power.to_string();
            let [north, east, south, west] = std::array::from_fn(|i| (arms[i], shape[i]));
            compare_block(
                server,
                world,
                pos,
                WIRE,
                &[north, east, south, west, ("power", &power)],
            );
        }
    };
    let mut elapsed = 0;
    let check_turn_off = |server: &mut Server, world: &mut World, lamp, elapsed: &mut u32| {
        compare(server, world, lamp, true);
        for tick in 1..=4 {
            *elapsed += 1;
            step(server, *elapsed);
            world.tick_scheduled();
            compare(server, world, lamp, tick < 4);
        }
    };
    for (z, climbs) in [(5, true), (11, false)] {
        let low = BlockPos { x: 15, y: 65, z };
        let high = BlockPos { x: 16, y: 66, z };
        let low_end = BlockPos { z: z - 2, ..low };
        let high_end = BlockPos { z: z + 2, ..high };
        let cover = BlockPos { y: 66, ..low };
        let dust = [
            BlockPos { z: z - 1, ..low },
            low,
            high,
            BlockPos { z: z + 1, ..high },
        ];
        let joined = [STRAIGHT, LOWER, UPPER, STRAIGHT];
        let (lever, lamp, powered, blocked) = if climbs {
            (low_end, high_end, [15, 14, 13, 12], [15, 14, 0, 0])
        } else {
            (high_end, low_end, [12, 13, 14, 15], [0, 0, 14, 15])
        };
        let switch = |powered| [("face", "floor"), ("facing", "north"), ("powered", powered)];
        set(
            &mut server,
            &mut world,
            lever,
            "minecraft:lever",
            &switch("false"),
        );
        set(
            &mut server,
            &mut world,
            lamp,
            "minecraft:redstone_lamp",
            &[],
        );
        // Lay the two halves first, then connect them. The wire placed first must gain its diagonal arm.
        let inner = if climbs { [1, 2] } else { [2, 1] };
        for (i, shape) in [
            (0, STRAIGHT),
            (3, STRAIGHT),
            (inner[0], STRAIGHT),
            (inner[1], joined[inner[1]]),
        ] {
            let props = std::array::from_fn::<_, 4, _>(|i| (arms[i], shape[i]));
            set(&mut server, &mut world, dust[i], WIRE, &props);
        }
        compare_line(&mut server, &world, dust, joined, [0; 4]);
        set(
            &mut server,
            &mut world,
            lever,
            "minecraft:lever",
            &switch("true"),
        );
        compare_line(&mut server, &world, dust, joined, powered);
        compare(&mut server, &world, lamp, true);

        set(&mut server, &mut world, cover, "minecraft:stone", &[]);
        compare_line(&mut server, &world, dust, [STRAIGHT; 4], blocked);
        check_turn_off(&mut server, &mut world, lamp, &mut elapsed);
        set(&mut server, &mut world, cover, "minecraft:air", &[]);
        compare_line(&mut server, &world, dust, joined, powered);
        compare(&mut server, &world, lamp, true);

        set(
            &mut server,
            &mut world,
            lever,
            "minecraft:lever",
            &switch("false"),
        );
        compare_line(&mut server, &world, dust, joined, [0; 4]);
        check_turn_off(&mut server, &mut world, lamp, &mut elapsed);

        // A glass step keeps the same visible connection but only passes power uphill.
        set(
            &mut server,
            &mut world,
            BlockPos { y: 65, ..high },
            "minecraft:glass",
            &[],
        );
        set(
            &mut server,
            &mut world,
            lever,
            "minecraft:lever",
            &switch("true"),
        );
        compare_line(
            &mut server,
            &world,
            dust,
            joined,
            if climbs { powered } else { blocked },
        );
        compare(&mut server, &world, lamp, climbs);

        set(
            &mut server,
            &mut world,
            dust[inner[1]],
            "minecraft:air",
            &[],
        );
        let [north, east, south, west] = std::array::from_fn(|i| (arms[i], STRAIGHT[i]));
        compare_block(
            &mut server,
            &world,
            dust[inner[0]],
            WIRE,
            &[north, east, south, west, ("power", "14")],
        );
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn redstone_torch_burns_out_and_recovers() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 7 7 17 7");
    server.command("setblock 7 64 7 glass");
    server.command("setblock 7 64 6 lever[face=wall,facing=north,powered=true]");
    server.command("setblock 7 65 7 redstone_torch");
    let mut world = copy_circuit(&mut server, &reference, &dir);
    let support = BlockPos { x: 7, y: 64, z: 7 };
    let torch = BlockPos { y: 65, ..support };
    let check = |server: &mut Server, world: &World, lit| {
        compare_block(
            server,
            world,
            torch,
            "minecraft:redstone_torch",
            &[("lit", lit)],
        );
    };
    let mut elapsed = 0;
    for cycle in 1..=8 {
        for (material, lit) in [
            ("minecraft:stone", "false"),
            ("minecraft:glass", if cycle < 8 { "true" } else { "false" }),
        ] {
            set(&mut server, &mut world, support, material, &[]);
            for _ in 0..2 {
                elapsed += 1;
                step(&mut server, elapsed);
                world.tick_scheduled();
            }
            check(&mut server, &world, lit);
        }
    }
    // The eighth turn-off was at tick 30, so the retry is due at tick 190.
    for elapsed in 33..=190 {
        step(&mut server, elapsed);
        world.tick_scheduled();
        if elapsed >= 189 {
            check(
                &mut server,
                &world,
                if elapsed == 190 { "true" } else { "false" },
            );
        }
    }
    server.stop();
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn redstone_torch_burnout_window_includes_tick_sixty() {
    let reference = Reference::required();
    let dir = reference.temp.0.join("vanilla");
    let mut server = start_flat(&reference, &dir);
    server.command("forceload add 7 7 17 11");
    let circuits = [
        (BlockPos { x: 7, y: 64, z: 7 }, 62, "false"),
        (BlockPos { x: 7, y: 64, z: 11 }, 63, "true"),
    ];
    for (support, _, _) in circuits {
        let z = support.z;
        server.command(&format!("setblock 7 64 {z} glass"));
        server.command(&format!(
            "setblock 7 64 {} lever[face=wall,facing=north,powered=true]",
            z - 1
        ));
        server.command(&format!("setblock 7 65 {z} redstone_torch"));
    }
    let mut world = copy_circuit(&mut server, &reference, &dir);
    for elapsed in 1..=65 {
        for (support, last, _) in circuits {
            // The first turn-off is at tick 2. Keep seven common turn-offs, then put
            // the eighth exactly 60 or 61 ticks after the first.
            let offs = [2, 10, 18, 26, 34, 42, 50, last];
            if offs.contains(&(elapsed + 1)) {
                set(&mut server, &mut world, support, "minecraft:stone", &[]);
            } else if offs.contains(&(elapsed - 1)) {
                set(&mut server, &mut world, support, "minecraft:glass", &[]);
            }
        }
        step(&mut server, elapsed);
        world.tick_scheduled();
        for (support, last, lit) in circuits {
            if elapsed == last + 2 {
                let torch = BlockPos { y: 65, ..support };
                compare_block(
                    &mut server,
                    &world,
                    torch,
                    "minecraft:redstone_torch",
                    &[("lit", lit)],
                );
            }
        }
    }
    server.stop();
}
