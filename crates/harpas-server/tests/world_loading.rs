//! A real server loads chunks and handles incompatible worlds over a loopback connection.

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use harpas_anvil::{DATA_VERSION, Region, dimension_dir, write_level};
use harpas_core::block::block_states;
use harpas_core::chunk::{PalettedContainer, Section, Strategy};
use harpas_core::item::items;
use harpas_core::nbt::{Compound, List, Nbt};
use harpas_java::{FrameReader, write_frame};
use harpas_protocol_java::codec;
use harpas_protocol_java::v26_1::{configuration, handshaking, login, play};

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "harpas-server-world-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn frame(encode: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut bytes = Vec::new();
    write_frame(&mut bytes, encode);
    bytes
}

fn loopback_available() -> bool {
    match TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => {
            drop(listener);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            eprintln!("Skipping loopback test: local sockets are not permitted");
            false
        }
        Err(error) => panic!("Cannot open a loopback listener: {error}"),
    }
}

fn prepare(folder: &Folder, chunk: &Compound) {
    fs::write(folder.0.join("harpas.toml"), "eula = true\n").unwrap();
    fs::write(
        folder.0.join("server.properties"),
        "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nnetwork-compression-threshold=-1\nview-distance=2\n",
    )
    .unwrap();
    let pack = folder.0.join(".harpas/vanilla-data/26.1.zip");
    fs::create_dir_all(pack.parent().unwrap()).unwrap();
    // Provisioning checks for the pack's presence, and the tags are read from it; generation does not use it in
    // this test. An empty zip is its end of central directory record alone.
    let mut empty_zip = b"PK\x05\x06".to_vec();
    empty_zip.resize(22, 0);
    fs::write(pack, empty_zip).unwrap();

    let world = folder.0.join("world");
    let mut level = Compound::new();
    level.insert("DataVersion", DATA_VERSION);
    write_level(&world, &level).unwrap();
    let region_dir = dimension_dir(&world, "minecraft:overworld").join("region");
    fs::create_dir_all(&region_dir).unwrap();
    let mut region = Region::open(&region_dir, 0, 0).unwrap();
    region.set_chunk(0, 0, chunk).unwrap();
    region.save().unwrap();
}

fn start(folder: &Folder) -> (Server, SocketAddr) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_harpas"));
    command
        .current_dir(&folder.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("HARPAS_") {
            command.env_remove(name);
        }
    }
    let mut server = Server(command.spawn().unwrap());
    let deadline = Instant::now() + Duration::from_secs(15);
    let log = folder.0.join("logs/latest.log");
    let address = loop {
        let lines = fs::read_to_string(&log).unwrap_or_default();
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited before listening: {lines}"
        );
        if let Some(address) = lines.lines().find_map(|line| {
            line.split_once("Listening for Java Edition on ")
                .and_then(|(_, address)| address.parse().ok())
        }) {
            break address;
        }
        assert!(Instant::now() < deadline, "server did not listen: {lines}");
        thread::sleep(Duration::from_millis(10));
    };
    (server, address)
}

fn stop(server: &mut Server) {
    server
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"stop\n")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            assert!(status.success(), "server failed during shutdown: {status}");
            return;
        }
        assert!(Instant::now() < deadline, "server did not stop and save");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_log(server: &mut Server, log: &std::path::Path, text: &str) {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let contents = fs::read_to_string(log).unwrap_or_default();
        if contents.contains(text) {
            return;
        }
        assert!(
            server.0.try_wait().unwrap().is_none(),
            "server exited before {text}: {contents}"
        );
        assert!(
            Instant::now() < deadline,
            "server did not reach {text}: {contents}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

fn login(address: SocketAddr) -> TcpStream {
    let handshake: handshaking::serverbound::Packet = handshaking::serverbound::Handshake {
        protocol_version: 775,
        server_address: "localhost".into(),
        server_port: address.port(),
        intent: handshaking::Intent::Login,
    }
    .into();
    let start: login::serverbound::Packet = login::serverbound::LoginStart {
        name: "Steve".into(),
        player_uuid: 0,
    }
    .into();
    let acknowledged: login::serverbound::Packet = login::serverbound::LoginAcknowledged.into();
    let packs: configuration::serverbound::Packet = configuration::serverbound::SelectKnownPacks {
        packs: vec![configuration::KnownPack {
            namespace: "minecraft".into(),
            id: "core".into(),
            version: "26.1".into(),
        }],
    }
    .into();
    let finish: configuration::serverbound::Packet =
        configuration::serverbound::AcknowledgeFinishConfiguration.into();
    let mut client = TcpStream::connect(address).unwrap();
    for bytes in [
        frame(|buf| handshake.encode(buf)),
        frame(|buf| start.encode(buf)),
        frame(|buf| acknowledged.encode(buf)),
        frame(|buf| packs.encode(buf)),
        frame(|buf| finish.encode(buf)),
    ] {
        client.write_all(&bytes).unwrap();
    }
    client
}

fn next_frame(client: &mut TcpStream, frames: &mut FrameReader) -> Vec<u8> {
    loop {
        if let Some(frame) = frames.next_frame().unwrap() {
            return frame;
        }
        let mut buffer = [0; 16 * 1024];
        let count = client.read(&mut buffer).expect("server output timed out");
        assert_ne!(count, 0, "server closed before sending a chunk");
        frames.push(&buffer[..count]);
    }
}

fn login_to_play(address: SocketAddr) -> (TcpStream, FrameReader) {
    let mut client = login(address);
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut frames = FrameReader::default();
    assert!(matches!(
        login::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)),
        Ok(login::clientbound::Packet::LoginSuccess(_))
    ));
    loop {
        let packet =
            configuration::clientbound::Packet::decode(&next_frame(&mut client, &mut frames))
                .unwrap();
        if matches!(
            packet,
            configuration::clientbound::Packet::FinishConfiguration(_)
        ) {
            break;
        }
    }
    assert!(matches!(
        play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)),
        Ok(play::clientbound::Packet::Login(_))
    ));
    (client, frames)
}

#[test]
fn incompatible_chunk_stops_the_idle_server_during_player_login() {
    if !loopback_available() {
        return;
    }
    let folder = Folder::new();
    let mut old_chunk = Compound::new();
    old_chunk.insert("DataVersion", DATA_VERSION - 1);
    prepare(&folder, &old_chunk);
    let (mut server, address) = start(&folder);
    let _client = login(address);
    let log = folder.0.join("logs/latest.log");
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = server.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "server did not stop: {}",
            fs::read_to_string(&log).unwrap_or_default()
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(1));
    let lines = fs::read_to_string(log).unwrap();
    // The spawn chunk can fail to load before the connection finishes joining.
    assert!(lines.contains("UUID of player Steve is"), "{lines}");
    assert!(lines.contains("Cannot load chunk 0, 0"), "{lines}");
    assert!(lines.contains("--forceUpgrade"), "{lines}");
}

#[test]
fn server_sends_saved_block_states_over_a_real_connection() {
    if !loopback_available() {
        return;
    }
    let folder = Folder::new();
    let mut stone = Compound::new();
    stone.insert("Name", "minecraft:stone");
    let mut blocks = Compound::new();
    blocks.insert("palette", Nbt::List(List::Compound(vec![stone])));
    let mut biomes = Compound::new();
    biomes.insert(
        "palette",
        Nbt::List(List::String(vec!["minecraft:plains".into()])),
    );
    let mut section = Compound::new();
    section.insert("Y", -4_i8);
    section.insert("block_states", blocks);
    section.insert("biomes", biomes);
    let mut chunk = Compound::new();
    chunk.insert("DataVersion", DATA_VERSION);
    chunk.insert("xPos", 0);
    chunk.insert("zPos", 0);
    chunk.insert("Status", "minecraft:full");
    chunk.insert("sections", Nbt::List(List::Compound(vec![section])));
    prepare(&folder, &chunk);
    let (_server, address) = start(&folder);
    let (mut client, mut frames) = login_to_play(address);
    loop {
        match play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap() {
            play::clientbound::Packet::ChunkDataAndUpdateLight(chunk)
                if (chunk.x, chunk.z) == (0, 0) =>
            {
                let mut data = chunk.data.as_slice();
                assert_eq!(codec::read_i16(&mut data).unwrap(), 4096);
                assert_eq!(codec::read_i16(&mut data).unwrap(), 0);
                assert_eq!(codec::read_u8(&mut data).unwrap(), 0);
                assert_eq!(codec::read_varint(&mut data).unwrap(), 1); // minecraft:stone
                break;
            }
            play::clientbound::Packet::ChunkBatchFinished(_) => {
                let ack: play::serverbound::Packet = play::serverbound::ChunkBatchReceived {
                    chunks_per_tick: 8.0,
                }
                .into();
                client.write_all(&frame(|buf| ack.encode(buf))).unwrap();
            }
            _ => {}
        }
    }
}

#[test]
fn a_java_client_opens_a_chest_and_picks_up_its_item() {
    if !loopback_available() {
        return;
    }
    let folder = Folder::new();
    let states = block_states();
    let mut section = Section::new(
        PalettedContainer::filled(Strategy::block_states(states.global_bits()), 0),
        PalettedContainer::filled(Strategy::biomes(1), 0),
    );
    section.set_block_state(1, 1, 0, states.default_state("minecraft:chest").unwrap());
    let stone = Compound::from_iter([
        ("Slot", Nbt::Byte(0)),
        ("id", Nbt::from("minecraft:stone")),
        ("count", Nbt::Int(1)),
    ]);
    let chest = Compound::from_iter([
        ("id", Nbt::from("minecraft:chest")),
        ("x", Nbt::Int(1)),
        ("y", Nbt::Int(65)),
        ("z", Nbt::Int(0)),
        ("Items", Nbt::List(List::Compound(vec![stone]))),
    ]);
    let chunk = harpas_anvil::Chunk {
        sections: vec![harpas_anvil::ChunkSection {
            y: 4,
            section: Some(section),
            rest: Compound::new(),
        }],
        rest: Compound::from_iter([
            ("DataVersion", Nbt::Int(DATA_VERSION)),
            ("xPos", Nbt::Int(0)),
            ("zPos", Nbt::Int(0)),
            ("Status", Nbt::from("minecraft:full")),
            ("block_entities", Nbt::List(List::Compound(vec![chest]))),
        ]),
    };
    prepare(&folder, &chunk.try_to_nbt(&["minecraft:plains"]).unwrap());
    let (mut server, address) = start(&folder);
    let world = folder.0.join("world");
    assert!(harpas_anvil::lock_world(&world).is_err());
    let (mut client, mut frames) = login_to_play(address);
    fn send(client: &mut TcpStream, packet: impl Into<play::serverbound::Packet>) {
        let packet = packet.into();
        client.write_all(&frame(|buf| packet.encode(buf))).unwrap();
    }
    loop {
        match play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap() {
            play::clientbound::Packet::SynchronizePlayerPosition(position) => {
                send(
                    &mut client,
                    play::serverbound::ConfirmTeleportation {
                        teleport_id: position.teleport_id,
                    },
                );
            }
            play::clientbound::Packet::ChunkDataAndUpdateLight(chunk)
                if (chunk.x, chunk.z) == (0, 0) =>
            {
                break;
            }
            play::clientbound::Packet::ChunkBatchFinished(_) => {
                send(
                    &mut client,
                    play::serverbound::ChunkBatchReceived {
                        chunks_per_tick: 8.0,
                    },
                );
            }
            _ => {}
        }
    }
    send(
        &mut client,
        play::serverbound::UseItemOn {
            hand: play::Hand::MainHand,
            position: play::BlockPos { x: 1, y: 65, z: 0 },
            face: play::BlockFace::Top,
            cursor_x: 0.5,
            cursor_y: 1.0,
            cursor_z: 0.5,
            inside_block: false,
            world_border_hit: false,
            sequence: 1,
        },
    );
    let contents = loop {
        let packet =
            play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap();
        if let play::clientbound::Packet::SetContainerContent(contents) = packet
            && contents.window_id != 0
        {
            break contents;
        }
    };
    let stone = items().id("minecraft:stone").unwrap() as i32;
    assert_eq!(
        (contents.slots[0].item, contents.slots[0].count),
        (stone, 1)
    );
    send(
        &mut client,
        play::serverbound::ClickContainer {
            container_id: contents.window_id,
            state_id: contents.state_id,
            slot: 0,
            button: 0,
            mode: 0,
            changed_slots: vec![],
            carried: None,
        },
    );
    loop {
        let packet =
            play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap();
        if let play::clientbound::Packet::SetCursorItem(cursor) = packet {
            assert_eq!((cursor.item.item, cursor.item.count), (stone, 1));
            break;
        }
    }
    drop(client);
    stop(&mut server);
    assert!(harpas_anvil::lock_world(&world).is_ok());
}

/// Gives the server in `folder` vanilla's data: a local test server's pack if there is one, which CI does not have,
/// or else the data of the reference server. Returns false if there is neither.
fn install_vanilla_data(folder: &Folder, reference: Option<&PathBuf>) -> bool {
    let pack = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../test-environment/.harpas/vanilla-data/26.1.zip");
    let installed = folder.0.join(".harpas/vanilla-data/26.1.zip");
    fs::create_dir_all(installed.parent().unwrap()).unwrap();
    if pack.is_file() {
        fs::copy(pack, installed).unwrap();
        return true;
    }
    let Some(reference) = reference else {
        return false;
    };
    let eula = fs::read_to_string(reference.join("eula.txt")).expect("reference EULA");
    assert!(eula.lines().any(|line| line.trim() == "eula=true"));
    let output = Command::new(env!("CARGO_BIN_EXE_harpas"))
        .args(["vanilla-data", "install", "--from"])
        .arg(reference.join("server.jar"))
        .current_dir(&folder.0)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "could not install test data: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn a_text_seed_starts_a_normal_world_that_keeps_it_when_reopened() {
    if !loopback_available() {
        return;
    }
    let reference = std::env::var_os("HARPAS_VANILLA_SERVER_DIR").map(PathBuf::from);
    let folder = Folder::new();
    fs::write(folder.0.join("harpas.toml"), "eula = true\n").unwrap();
    assert!(
        install_vanilla_data(&folder, reference.as_ref()),
        "neither a local test server's data nor HARPAS_VANILLA_SERVER_DIR (docs/parity.md#locally)"
    );
    let properties = "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nlevel-seed=hello\n";
    fs::write(folder.0.join("server.properties"), properties).unwrap();
    let log = folder.0.join("logs/latest.log");
    let prepared = "Prepared Overworld terrain generation for seed 99162322";
    let world = folder.0.join("world");

    let (mut server, _) = start(&folder);
    let lines = fs::read_to_string(&log).unwrap();
    assert!(lines.contains(prepared), "{lines}");
    assert_eq!(
        harpas_anvil::read_world_seed(&world).unwrap().unwrap().0,
        99_162_322
    );
    assert!(harpas_anvil::read_level(&world).unwrap().is_some());
    stop(&mut server);

    fs::write(
        folder.0.join("server.properties"),
        properties.replace("level-seed=hello", "level-seed=999"),
    )
    .unwrap();
    let (mut restarted, _) = start(&folder);
    let lines = fs::read_to_string(&log).unwrap();
    assert!(lines.contains(prepared), "{lines}");
    assert_eq!(
        harpas_anvil::read_world_seed(&world).unwrap().unwrap().0,
        99_162_322
    );
    stop(&mut restarted);
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn a_new_world_generates_saves_and_reuses_its_seed_when_data_is_available() {
    if !loopback_available() {
        return;
    }
    let reference = std::env::var_os("HARPAS_VANILLA_SERVER_DIR").map(PathBuf::from);
    let folder = Folder::new();
    fs::write(folder.0.join("harpas.toml"), "eula = true\n").unwrap();
    assert!(
        install_vanilla_data(&folder, reference.as_ref()),
        "neither a local test server's data nor HARPAS_VANILLA_SERVER_DIR (docs/parity.md#locally)"
    );
    let properties = "server-ip=127.0.0.1\nserver-port=0\nonline-mode=false\nnetwork-compression-threshold=-1\nview-distance=2\nlevel-seed=42\n";
    fs::write(folder.0.join("server.properties"), properties).unwrap();
    let (mut server, address) = start(&folder);
    let world = folder.0.join("world");
    assert_eq!(
        harpas_anvil::read_world_seed(&world).unwrap().unwrap().0,
        42
    );
    let spawn =
        harpas_anvil::overworld_spawn(&harpas_anvil::read_level(&world).unwrap().unwrap().0)
            .unwrap();
    let mut client = login(address);
    client
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let mut frames = FrameReader::default();
    login::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap();
    for _ in 0..33 {
        configuration::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap();
    }
    let play::clientbound::Packet::Login(login) =
        play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap()
    else {
        panic!("expected play login")
    };
    assert!(!login.spawn.is_flat);
    assert_eq!(
        login.spawn.hashed_seed,
        harpas_worldgen::BiomeManager::obfuscate_seed(42)
    );
    loop {
        match play::clientbound::Packet::decode(&next_frame(&mut client, &mut frames)).unwrap() {
            play::clientbound::Packet::ChunkDataAndUpdateLight(chunk)
                if (chunk.x, chunk.z) == (0, 0) =>
            {
                let mut data = chunk.data.as_slice();
                assert!(
                    codec::read_i16(&mut data).unwrap() > 0,
                    "the lowest section should contain terrain"
                );
                assert!(
                    !chunk.light.sky_light_mask.is_empty() && !chunk.light.sky_light.is_empty(),
                    "a generated chunk should carry computed sky light"
                );
                break;
            }
            play::clientbound::Packet::ChunkBatchFinished(_) => {
                let ack: play::serverbound::Packet = play::serverbound::ChunkBatchReceived {
                    chunks_per_tick: 8.0,
                }
                .into();
                client.write_all(&frame(|buf| ack.encode(buf))).unwrap();
            }
            _ => {}
        }
    }
    drop(client);
    stop(&mut server);
    let region = dimension_dir(&world, "minecraft:overworld").join("region");
    let chunk = harpas_anvil::read_chunk(&region, 0, 0).unwrap().unwrap();
    // New chunks run FEATURES, and a chunk whose neighbors were loaded is saved with its light.
    let status = chunk.get("Status");
    assert!(
        [
            Some(&Nbt::from("minecraft:features")),
            Some(&Nbt::from("minecraft:light"))
        ]
        .contains(&status),
        "{status:?}"
    );
    fs::write(
        folder.0.join("server.properties"),
        properties.replace("level-seed=42", "level-seed=99"),
    )
    .unwrap();
    let (mut restarted, _) = start(&folder);
    assert_eq!(
        harpas_anvil::read_world_seed(&world).unwrap().unwrap().0,
        42
    );
    assert_eq!(
        harpas_anvil::overworld_spawn(&harpas_anvil::read_level(&world).unwrap().unwrap().0),
        Some(spawn)
    );
    stop(&mut restarted);

    if let Some(reference) = reference {
        let eula = fs::read_to_string(reference.join("eula.txt")).expect("reference EULA");
        assert!(eula.lines().any(|line| line.trim() == "eula=true"));
        fs::write(folder.0.join("eula.txt"), "eula=true\n").unwrap();
        let log = folder.0.join("vanilla-output.log");
        let output = fs::File::create(&log).unwrap();
        let mut vanilla = Server(
            Command::new("java")
                .args(["-Xms256M", "-Xmx1G", "-jar"])
                .arg(reference.join("server.jar"))
                .arg("nogui")
                .current_dir(&folder.0)
                .stdin(Stdio::piped())
                .stdout(Stdio::from(output.try_clone().unwrap()))
                .stderr(Stdio::from(output))
                .spawn()
                .unwrap(),
        );
        wait_for_log(&mut vanilla, &log, "Done (");
        vanilla
            .0
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"forceload add 0 0\n")
            .unwrap();
        wait_for_log(&mut vanilla, &log, "Marked chunk [0, 0]");
        vanilla
            .0
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"save-all flush\n")
            .unwrap();
        wait_for_log(&mut vanilla, &log, "Saved the game");
        stop(&mut vanilla);
        let log_contents = fs::read_to_string(&log).unwrap();
        assert!(
            !log_contents.contains("Failed to load chunk"),
            "{log_contents}"
        );
        let chunk = harpas_anvil::read_chunk(&region, 0, 0).unwrap().unwrap();
        assert_eq!(chunk.get("Status"), Some(&Nbt::from("minecraft:full")));
        assert_eq!(
            harpas_anvil::read_world_seed(&world).unwrap().unwrap().0,
            42
        );
    }
}
