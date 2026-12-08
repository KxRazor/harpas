//! Compare crafting with a world data pack that overrides a vanilla recipe, then with the pack disabled.

#[allow(dead_code)]
mod gameplay;
mod reference;

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use gameplay::{
    Client, flat_survival_servers, play_packet, start_flat_harpas, start_flat_vanilla, stop,
};
use harpas_core::item::items;
use harpas_core::nbt::{Compound, List, Nbt};
use harpas_java::offline_uuid;
use harpas_protocol_java::codec;
use harpas_protocol_java::v26_1::play::{self, clientbound::Packet};
use reference::{Folder, Reference, Server};

const PACK: &str = "file/override";

fn write_pack(world: &Path) {
    let pack = world.join("datapacks/override");
    fs::create_dir_all(pack.join("data/minecraft/recipe")).unwrap();
    fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"Harpas recipe override","min_format":101,"max_format":101}}"#,
    )
    .unwrap();
    fs::write(
        pack.join("data/minecraft/recipe/oak_planks.json"),
        r##"{"type":"minecraft:crafting_shapeless","category":"building","group":"planks","ingredients":["#minecraft:oak_logs"],"result":{"id":"minecraft:diamond","count":2}}"##,
    )
    .unwrap();
}

fn give_log(dir: &Path) {
    let log = Compound::from_iter([
        ("Slot", Nbt::Byte(0)),
        ("id", "minecraft:oak_log".into()),
        ("count", Nbt::Int(1)),
    ]);
    let data = Compound::from_iter([
        ("DataVersion", Nbt::Int(harpas_anvil::DATA_VERSION)),
        ("Inventory", Nbt::List(List::Compound(vec![log]))),
    ]);
    harpas_anvil::write_player(&dir.join("world"), offline_uuid("Crafter"), &data).unwrap();
}

/// Waits for the reply to `list`, which the server sends after handling every earlier packet.
fn sync(client: &mut Client) {
    client.send_command("list");
    client.matching("list reply", |packet| match packet {
        Packet::SystemChatMessage(reply)
            if matches!(&reply.content, codec::Nbt::Compound(text)
                if text.get("translate") == Some(&codec::Nbt::from("commands.list.players"))) =>
        {
            Some(())
        }
        _ => None,
    });
}

/// Moves the log from the hotbar into the inventory's crafting grid and shift-clicks the result, once the server has
/// sent the player's inventory, and waits until the server sends `crafted` in the inventory.
fn craft(port: u16, crafted: &str) {
    let mut client = Client::join(port, "Crafter");
    let teleport_id = client.matching("initial position", |packet| match packet {
        Packet::SynchronizePlayerPosition(pos) => Some(pos.teleport_id),
        _ => None,
    });
    play_packet(
        &mut client,
        play::serverbound::ConfirmTeleportation { teleport_id },
    );
    play_packet(&mut client, play::serverbound::PlayerLoaded);
    sync(&mut client);
    let log = play::HashedStack {
        item: items().id("minecraft:oak_log").unwrap() as i32,
        count: 1,
        ..Default::default()
    };
    for (slot, mode, changed_slots, carried) in [
        (36, 0, vec![(36, None)], Some(log.clone())),
        (1, 0, vec![(1, Some(log))], None),
        (0, 1, vec![], None),
    ] {
        play_packet(
            &mut client,
            play::serverbound::ClickContainer {
                container_id: 0,
                state_id: 0,
                slot,
                button: 0,
                mode,
                changed_slots: changed_slots
                    .into_iter()
                    .map(|(slot, item)| play::ChangedSlot { slot, item })
                    .collect(),
                carried,
            },
        );
    }
    // Vanilla can answer a command before it handles earlier clicks, so wait for the click's own result.
    let crafted = items().id(crafted).unwrap() as i32;
    let has = |item: &play::ItemStack| item.count > 0 && item.item == crafted;
    client.matching("the crafted item", |packet| match packet {
        Packet::SetContainerSlot(update)
            if update.window_id == 0 && (9..45).contains(&update.slot) && has(&update.item) =>
        {
            Some(())
        }
        Packet::SetContainerContent(content)
            if content.window_id == 0 && content.slots.iter().skip(9).any(has) =>
        {
            Some(())
        }
        _ => None,
    });
}

fn saved_inventory(dir: &Path) -> Nbt {
    let (saved, _) = harpas_anvil::read_player(&dir.join("world"), offline_uuid("Crafter"))
        .unwrap()
        .unwrap();
    saved.get("Inventory").unwrap().clone()
}

fn packs(dir: &Path) -> (Nbt, Nbt) {
    let (level, _) = harpas_anvil::read_level(&dir.join("world"))
        .unwrap()
        .unwrap();
    let Some(Nbt::Compound(packs)) = level.get("DataPacks") else {
        panic!("level.dat has no data packs");
    };
    (
        packs.get("Enabled").unwrap().clone(),
        packs.get("Disabled").unwrap().clone(),
    )
}

/// Disables the pack in `level.dat`, as `datapack disable` saves it.
fn disable(dir: &Path) {
    let world = dir.join("world");
    let (mut level, _) = harpas_anvil::read_level(&world).unwrap().unwrap();
    let Some(Nbt::Compound(mut packs)) = level.get("DataPacks").cloned() else {
        panic!("level.dat has no data packs");
    };
    let mut names = |key, keep: bool| {
        let mut names = match packs.get(key) {
            Some(Nbt::List(List::String(names))) => names.clone(),
            _ => Vec::new(),
        };
        names.retain(|name| name != PACK);
        if !keep {
            names.push(PACK.into());
            names.sort();
        }
        packs.insert(key, Nbt::List(List::String(names)));
    };
    names("Enabled", true);
    names("Disabled", false);
    level.insert("DataPacks", packs);
    harpas_anvil::write_level(&world, &level).unwrap();
}

fn assert_crafted(inventory: &Nbt, id: &str, count: i32) {
    let Nbt::List(List::Compound(items)) = inventory else {
        panic!("unexpected inventory {inventory:?}");
    };
    let found = items
        .iter()
        .map(|item| (item.get("id").cloned(), item.get("count").cloned()))
        .collect::<Vec<_>>();
    assert_eq!(
        found,
        [(Some(Nbt::from(id)), Some(Nbt::Int(count)))],
        "{inventory:?}"
    );
}

#[test]
#[ignore = "needs Mojang's server: docs/parity.md#locally"]
fn datapack_recipe_override_matches_vanilla() {
    let Reference { jar, eula } = Reference::required();
    let folder = Folder::new("datapack");
    let vanilla = folder.0.join("vanilla");
    let harpas = folder.0.join("harpas");
    let [port, other] = flat_survival_servers(&vanilla, &harpas, &eula, "normal");
    write_pack(&vanilla.join("world"));
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    write_pack(&harpas.join("world"));
    for dir in [&vanilla, &harpas] {
        give_log(dir);
    }

    // Vanilla loads the new world pack automatically, and its recipe replaces vanilla's oak planks.
    craft(port, "minecraft:diamond");
    stop(&mut reference);
    let enabled = packs(&vanilla).0;
    assert_eq!(
        enabled,
        Nbt::List(List::String(vec!["vanilla".into(), PACK.into()]))
    );
    let expected = saved_inventory(&vanilla);
    assert_crafted(&expected, "minecraft:diamond", 2);
    let mut server = start_flat_harpas(&jar, &vanilla, &harpas);
    craft(other, "minecraft:diamond");
    stop(&mut server);
    assert_eq!(saved_inventory(&harpas), expected);

    // With the pack disabled, the original recipe is back after the data is loaded again.
    for dir in [&vanilla, &harpas] {
        disable(dir);
        give_log(dir);
    }
    let mut reference = start_flat_vanilla(&jar, &vanilla, false);
    craft(port, "minecraft:oak_planks");
    stop(&mut reference);
    let expected = saved_inventory(&vanilla);
    assert_crafted(&expected, "minecraft:oak_planks", 4);
    let mut server = Server::start(OsStr::new(env!("CARGO_BIN_EXE_harpas")), &[], &harpas);
    server.wait_for("Done (");
    craft(other, "minecraft:oak_planks");
    stop(&mut server);
    assert_eq!(saved_inventory(&harpas), expected);
    assert_eq!(packs(&harpas), packs(&vanilla));
}
