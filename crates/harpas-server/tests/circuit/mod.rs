//! Frozen ticks and saved worlds for redstone comparisons.

use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use harpas_engine::world::{ChunkPos, ChunkState, World};

use crate::reference::Server;

pub(super) fn load_circuit(path: &Path, chunk: ChunkPos) -> World {
    let mut world = World::open(path, &["minecraft:plains"]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(world.chunk(chunk), Some(ChunkState::Loaded(_))) {
        assert!(Instant::now() < deadline, "loading the circuit chunk");
        world.update([chunk]).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    world
}

pub(super) fn command(server: &mut Server, commands: &str) {
    writeln!(server.child.stdin.as_mut().unwrap(), "{commands}").unwrap();
}

pub(super) fn step_tick(server: &mut Server) {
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

pub(super) fn freeze_ticks(server: &mut Server) {
    command(
        server,
        "tick freeze\nscoreboard objectives add clock dummy\n\
         execute store result score expected clock run time query gametime\nsay clock-frozen",
    );
    server.wait_for("clock-frozen");
}
