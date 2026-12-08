//! World data packs (`world/datapacks/`) and the selection saved in `level.dat`, as vanilla's
//! `MinecraftServer.configurePackRepository` makes it at startup: the saved `Enabled` packs that are still there, in
//! their order, then every new pack that `Disabled` does not name, loaded automatically.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use harpas_core::nbt::{Compound, List, Nbt};
use log::{info, warn};
use serde_json::Value;

/// The data packs a world starts with.
#[derive(Debug, PartialEq)]
pub(crate) struct Selection {
    enabled: Vec<String>,
    disabled: Vec<String>,
    /// The folders and archives of the enabled world packs, from the bottom of the stack to the top.
    pub(crate) packs: Vec<PathBuf>,
}

/// Selects the data packs of `world` from its `level.dat` (vanilla only when it has none yet) and the packs in its
/// `datapacks` folder.
pub(crate) fn select(world: &Path) -> io::Result<Selection> {
    let level = harpas_anvil::read_level(world)?;
    let saved = level
        .as_ref()
        .and_then(|(level, _)| match level.get("DataPacks") {
            Some(Nbt::Compound(packs)) => Some(packs),
            _ => None,
        });
    let names = |key| match saved.and_then(|packs| packs.get(key)) {
        Some(Nbt::List(List::String(names))) => names.clone(),
        _ => Vec::new(),
    };
    let (saved_enabled, saved_disabled) = match saved {
        Some(_) => (names("Enabled"), names("Disabled")),
        None => (vec!["vanilla".to_owned()], Vec::new()),
    };
    let available = discover(&world.join("datapacks"))?;
    // Vanilla is required and always at the bottom of the stack.
    let mut enabled = vec!["vanilla".to_owned()];
    for id in saved_enabled {
        if id.starts_with("file/") && !available.contains_key(&id) {
            warn!("Missing data pack {id}");
        } else if !enabled.contains(&id) {
            enabled.push(id);
        }
    }
    for id in available.keys() {
        if !enabled.contains(id) && !saved_disabled.contains(id) {
            info!("Found new data pack {id}, loading it automatically");
            enabled.push(id.clone());
        }
    }
    // Built-in packs Harpas does not have yet stay where they were saved.
    let mut disabled: Vec<String> = saved_disabled
        .into_iter()
        .filter(|id| !id.starts_with("file/") && !enabled.contains(id))
        .chain(available.keys().filter(|id| !enabled.contains(id)).cloned())
        .collect();
    disabled.sort();
    disabled.dedup();
    let packs = enabled
        .iter()
        .filter_map(|id| available.get(id).cloned())
        .collect();
    Ok(Selection {
        enabled,
        disabled,
        packs,
    })
}

impl Selection {
    /// Whether a pack other than vanilla is enabled that may change world generation: a built-in pack Harpas does
    /// not have, or a world pack with `worldgen` or `dimension` files.
    pub(crate) fn changes_worldgen(&self) -> io::Result<bool> {
        if self
            .enabled
            .iter()
            .any(|id| id != "vanilla" && !id.starts_with("file/"))
        {
            return Ok(true);
        }
        for pack in &self.packs {
            if pack_entries(pack)?.iter().any(|name| {
                let mut parts = name.split('/');
                parts.next() == Some("data")
                    && parts.nth(1).is_some_and(|kind| {
                        kind == "worldgen" || kind == "dimension" || kind == "dimension_type"
                    })
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Saves the selection in `level.dat` when the world has one and its saved selection differs.
    pub(crate) fn store(&self, world: &Path) -> io::Result<()> {
        let Some((mut level, _)) = harpas_anvil::read_level(world)? else {
            return Ok(());
        };
        let list = |names: &[String]| {
            Nbt::List(if names.is_empty() {
                List::Empty
            } else {
                List::String(names.to_vec())
            })
        };
        let mut packs = match level.get("DataPacks") {
            Some(Nbt::Compound(packs)) => packs.clone(),
            _ => Compound::new(),
        };
        packs.insert("Enabled", list(&self.enabled));
        packs.insert("Disabled", list(&self.disabled));
        if level.get("DataPacks") == Some(&Nbt::Compound(packs.clone())) {
            return Ok(());
        }
        level.insert("DataPacks", packs);
        harpas_anvil::write_level(world, &level)
    }
}

/// The packs in a `datapacks` folder by ID (`file/<name>`): folders and `.zip` archives with a `pack.mcmeta` that
/// has a `pack` section.
fn discover(folder: &Path) -> io::Result<BTreeMap<String, PathBuf>> {
    let mut packs = BTreeMap::new();
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(packs),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let meta = if entry.file_type()?.is_dir() {
            fs::read_to_string(path.join("pack.mcmeta")).ok()
        } else if name.ends_with(".zip") {
            zip_meta(&path)
        } else {
            warn!("Found non-pack entry '{}', ignoring", path.display());
            continue;
        };
        let valid = meta
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .is_some_and(|meta| meta.get("pack").is_some_and(Value::is_object));
        if valid {
            packs.insert(format!("file/{name}"), path);
        } else {
            warn!("Couldn't find pack meta for pack {}", path.display());
        }
    }
    Ok(packs)
}

fn zip_meta(path: &Path) -> Option<String> {
    let mut archive = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let mut text = String::new();
    io::Read::read_to_string(&mut archive.by_name("pack.mcmeta").ok()?, &mut text).ok()?;
    Some(text)
}

/// The file names of a pack folder or archive, with `/` separators.
fn pack_entries(pack: &Path) -> io::Result<Vec<String>> {
    if !pack.is_dir() {
        let archive = zip::ZipArchive::new(File::open(pack)?).map_err(io::Error::other)?;
        return archive
            .file_names()
            .map(|name| name.map(|name| name.into_owned()).map_err(io::Error::other))
            .collect();
    }
    let mut names = Vec::new();
    let mut pending = vec![(pack.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Some(name) = entry
                .file_name()
                .to_str()
                .map(|name| format!("{prefix}{name}"))
            else {
                continue;
            };
            if entry.file_type()?.is_dir() {
                pending.push((entry.path(), format!("{name}/")));
            }
            names.push(name);
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_packs_load_automatically_unless_disabled() {
        let world = std::env::temp_dir().join(format!("harpas-datapacks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&world);
        let meta = r#"{"pack":{"description":"","min_format":101,"max_format":101}}"#;
        for name in ["a", "b", "worldgen"] {
            fs::create_dir_all(world.join("datapacks").join(name)).unwrap();
            fs::write(world.join("datapacks").join(name).join("pack.mcmeta"), meta).unwrap();
        }
        fs::create_dir_all(world.join("datapacks/worldgen/data/x/worldgen/biome")).unwrap();
        fs::create_dir_all(world.join("datapacks/not_a_pack")).unwrap();

        // A new world: vanilla, then every pack.
        let selection = select(&world).unwrap();
        assert_eq!(
            selection.enabled,
            ["vanilla", "file/a", "file/b", "file/worldgen"]
        );
        assert!(selection.changes_worldgen().unwrap());

        // A saved order is kept, a missing pack is dropped and disabled packs stay off.
        let mut packs = Compound::new();
        packs.insert(
            "Enabled",
            Nbt::List(List::String(vec![
                "vanilla".into(),
                "file/b".into(),
                "file/gone".into(),
                "file/a".into(),
            ])),
        );
        packs.insert(
            "Disabled",
            Nbt::List(List::String(vec![
                "file/worldgen".into(),
                "trade_rebalance".into(),
            ])),
        );
        let mut level = Compound::new();
        level.insert("DataPacks", packs);
        harpas_anvil::write_level(&world, &level).unwrap();
        let selection = select(&world).unwrap();
        assert_eq!(selection.enabled, ["vanilla", "file/b", "file/a"]);
        assert_eq!(selection.disabled, ["file/worldgen", "trade_rebalance"]);
        assert_eq!(
            selection.packs,
            [world.join("datapacks/b"), world.join("datapacks/a")]
        );
        assert!(!selection.changes_worldgen().unwrap());
        selection.store(&world).unwrap();
        assert_eq!(select(&world).unwrap(), selection);
        fs::remove_dir_all(&world).unwrap();
    }
}
