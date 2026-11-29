//! Region saves as one transaction with their external `.mcc` files
//!
//! A region and the `.mcc` files of its large chunks are separate files, and no file system renames several
//! files at once. A save therefore goes through a redo journal, `r.x.z.mca.journal`:
//!
//! 1. Every new file is written whole and synced under a staged name, `<name>.tmp`.
//! 2. The journal, listing the files to install and the `.mcc` files to remove, is written and synced as
//!    `r.x.z.mca.journal.tmp`, then renamed into place. Once it exists, the save is committed.
//! 3. The staged files are renamed over the current ones, the stale `.mcc` files removed and the journal
//!    removed, the folder being synced on Unix between steps so they reach the disk in this order.
//!
//! When updating an existing region, [`write_chunks`](crate::write_chunks) writes the chunks into free
//! sectors and stages only the new header as `r.x.z.mca.header.tmp`. Applying the journal writes that header
//! over the region's, syncs the region and removes the staged header before the other files are installed.
//! The first save stages the entire new region so that a partial write cannot appear as the live header.
//!
//! An interruption before the commit leaves the previous files untouched, with staged files that are ignored
//! and overwritten by the next save or removed by [`recover`]. An interruption after it is completed the next
//! time the region is opened or [`recover`] runs: installing a file whose staged copy is gone is skipped, so
//! completing a journal twice is harmless. Design: `docs/world.md#saving`.
//! Entity saves stage all dirty chunks into one `entities.journal` so moves can span regions.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::file::{
    check_dir, check_regular_file, create_staged, open_regular, remove_if_present, sync_dir,
    write_synced,
};
use crate::region::region_of;

const HEADER: &str = "harpas region journal 1";
const END: &str = "end";
const STAGED: &str = ".tmp";
const JOURNAL: &str = ".journal";
pub(crate) const ENTITY_BATCH: &str = "entities.journal";
/// Added to a region's name for the staged copy of its header.
const HEADER_PATCH: &str = ".header";
/// The location and timestamp sectors of a region file.
const HEADER_LEN: usize = 8192;
// One region and at most 1024 external chunks, with room for their longest names.
const MAX_JOURNAL_LEN: usize = 64 * 1024;
const MAX_ENTITY_JOURNAL_LEN: usize = 64 * 1024 * 1024;

/// What an interrupted save left in a region folder, and what [`recover`] did with it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Regions or entity batches whose committed save was completed.
    pub completed: Vec<PathBuf>,
    /// Staged files of saves interrupted before their commit, removed.
    pub discarded: Vec<PathBuf>,
}

/// Completes the committed saves in region folder `dir` and removes what uncommitted saves staged. Run it before
/// reading a folder whose last save may have been interrupted, with no save running on it; a missing folder has
/// nothing to recover.
pub fn recover(dir: &Path) -> io::Result<Recovery> {
    check_dir(dir)?;
    let mut recovery = Recovery::default();
    let mut names = match fs::read_dir(dir) {
        Ok(entries) => entries
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<io::Result<Vec<_>>>()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(recovery),
        Err(e) => return Err(e),
    };
    names.sort();
    if complete_entity_batch(dir)? {
        recovery.completed.push(dir.join(ENTITY_BATCH));
    }
    for name in &names {
        let Some(region) = name.strip_suffix(JOURNAL) else {
            continue;
        };
        let Some((x, z)) = parse_region(region) else {
            continue;
        };
        if complete(dir, x, z)? {
            recovery.completed.push(dir.join(region));
        }
    }
    for name in &names {
        let Some(staged) = name.strip_suffix(STAGED) else {
            continue;
        };
        let ours = staged == ENTITY_BATCH
            || parse_region(staged).is_some()
            || parse_external(staged).is_some()
            || staged
                .strip_suffix(JOURNAL)
                .and_then(parse_region)
                .is_some()
            || staged
                .strip_suffix(HEADER_PATCH)
                .and_then(parse_region)
                .is_some();
        let path = dir.join(name);
        if ours && remove_if_present(&path)? {
            recovery.discarded.push(path);
        }
    }
    if !recovery.discarded.is_empty() {
        sync_dir(dir)?;
    }
    Ok(recovery)
}

/// The files one save installs and removes, by name in the region folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Journal {
    /// The regions whose header is replaced by its staged copy.
    header: Vec<String>,
    install: Vec<String>,
    remove: Vec<String>,
}

impl Journal {
    /// Starts a staged replacement of `name`. The caller must sync it before committing.
    pub(crate) fn create_staged(&mut self, dir: &Path, name: String) -> io::Result<File> {
        let file = create_staged(&dir.join(staged(&name)))?;
        self.install.push(name);
        Ok(file)
    }

    /// Writes `bytes` synced as the staged copy of `name`, to be installed when the journal is applied.
    pub(crate) fn stage(&mut self, dir: &Path, name: String, bytes: &[u8]) -> io::Result<()> {
        let mut file = self.create_staged(dir, name)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    /// Writes `header` synced as the staged header of the region file `name`, to replace the region's when
    /// the journal is applied.
    pub(crate) fn stage_header(
        &mut self,
        dir: &Path,
        name: String,
        header: &[u8],
    ) -> io::Result<()> {
        write_synced(&staged_header(dir, &name), header)?;
        self.header.push(name);
        Ok(())
    }

    /// Removes `name` when the journal is applied.
    pub(crate) fn remove(&mut self, name: String) {
        self.remove.push(name);
    }

    fn encode(&self) -> String {
        let mut text = format!("{HEADER}\n");
        for name in &self.header {
            text += &format!("header {name}\n");
        }
        for name in &self.install {
            text += &format!("install {name}\n");
        }
        for name in &self.remove {
            text += &format!("remove {name}\n");
        }
        text + END + "\n"
    }

    /// Reads the journal, accepting only canonical region and external chunk names.
    fn decode(text: &str, region: Option<(i32, i32)>) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return Err("unknown journal format".to_owned());
        }
        let mut journal = Self::default();
        for line in lines.by_ref() {
            if line == END {
                break;
            }
            let (action, name) = line
                .split_once(' ')
                .ok_or_else(|| format!("unreadable journal line {line:?}"))?;
            let ours = parse_region(name)
                .or_else(|| parse_external(name).map(|(cx, cz)| region_of(cx, cz)))
                .is_some_and(|file_region| region.is_none_or(|region| file_region == region));
            if !ours {
                return Err(format!("the journal names another region's file, {name}"));
            }
            match action {
                "header" if parse_region(name).is_some() => journal.header.push(name.to_owned()),
                "install" => journal.install.push(name.to_owned()),
                "remove" if parse_external(name).is_some() => journal.remove.push(name.to_owned()),
                _ => return Err(format!("unreadable journal line {line:?}")),
            }
        }
        if lines.next().is_some() || !text.ends_with(&format!("\n{END}\n")) {
            return Err("incomplete journal".to_owned());
        }
        Ok(journal)
    }

    /// Commits the save of region `x`, `z`, then installs its files. `step` runs before each change to the
    /// disk; an error from it or from the disk stops the save where it is, as a crash would.
    pub(crate) fn commit(
        &self,
        dir: &Path,
        x: i32,
        z: i32,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.commit_at(dir, &journal_path(dir, x, z), MAX_JOURNAL_LEN, step)
    }

    /// Commits every entity region together before installing any of them.
    pub(crate) fn commit_entities(
        &self,
        dir: &Path,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        self.commit_at(dir, &dir.join(ENTITY_BATCH), MAX_ENTITY_JOURNAL_LEN, step)
    }

    fn commit_at(
        &self,
        dir: &Path,
        journal: &Path,
        limit: usize,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let text = self.encode();
        if text.len() > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized region journal",
            ));
        }
        let staged_journal = staged_path(journal);
        step()?;
        write_synced(&staged_journal, text.as_bytes())?;
        // The staged files and the journal reach the disk before the journal can name them.
        step()?;
        sync_dir(dir)?;
        step()?;
        fs::rename(&staged_journal, journal)?;
        step()?;
        sync_dir(dir)?;
        self.apply(dir, journal, step)
    }

    fn apply(
        &self,
        dir: &Path,
        journal: &Path,
        step: &mut dyn FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        for name in &self.header {
            step()?;
            let staged = staged_header(dir, name);
            // A header that is gone was written and synced before it was removed.
            let path = dir.join(name);
            let file = match open_regular(&staged, OpenOptions::new().read(true)) {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    check_header(&path)?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut header = Vec::with_capacity(HEADER_LEN);
            file.take(HEADER_LEN as u64 + 1).read_to_end(&mut header)?;
            if header.len() != HEADER_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: not a region header", staged.display()),
                ));
            }
            let mut region = open_regular(&path, OpenOptions::new().write(true))?;
            region.write_all(&header)?;
            region.sync_all()?;
            step()?;
            fs::remove_file(&staged)?;
        }
        for name in &self.install {
            step()?;
            let path = dir.join(name);
            let source = staged_path(&path);
            match check_regular_file(&source) {
                Ok(()) => fs::rename(source, &path)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    check_regular_file(&path).map_err(|error| {
                        if error.kind() == io::ErrorKind::NotFound {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!(
                                    "{}: the journal installs {name}, which is missing",
                                    journal.display()
                                ),
                            )
                        } else {
                            error
                        }
                    })?;
                    if parse_region(name).is_some() {
                        check_header(&path)?;
                    }
                }
                Err(error) => return Err(error),
            }
        }
        for name in &self.remove {
            step()?;
            remove_if_present(&dir.join(name))?;
        }
        // The installed files reach the disk before the journal that would install them again goes, and the
        // journal is gone for good before the next save stages files under the same names.
        step()?;
        sync_dir(dir)?;
        step()?;
        fs::remove_file(journal)?;
        step()?;
        sync_dir(dir)
    }
}

fn check_header(path: &Path) -> io::Result<()> {
    let file = open_regular(path, OpenOptions::new().read(true))?;
    if file.metadata()?.len() < HEADER_LEN as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: incomplete region header", path.display()),
        ));
    }
    Ok(())
}

/// Whether a save of region `x`, `z` in `dir` was committed and not completed.
pub(crate) fn pending(dir: &Path, x: i32, z: i32) -> io::Result<bool> {
    Ok(exists(&dir.join(ENTITY_BATCH))? || exists(&journal_path(dir, x, z))?)
}

fn exists(path: &Path) -> io::Result<bool> {
    match check_regular_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Completes the committed save of region `x`, `z` in `dir`, if there is one, and says whether there was.
pub(crate) fn complete(dir: &Path, x: i32, z: i32) -> io::Result<bool> {
    complete_at(dir, journal_path(dir, x, z), Some((x, z)), MAX_JOURNAL_LEN)
}

pub(crate) fn complete_entity_batch(dir: &Path) -> io::Result<bool> {
    complete_at(dir, dir.join(ENTITY_BATCH), None, MAX_ENTITY_JOURNAL_LEN)
}

fn complete_at(
    dir: &Path,
    path: PathBuf,
    region: Option<(i32, i32)>,
    limit: usize,
) -> io::Result<bool> {
    check_dir(dir)?;
    let file = match open_regular(&path, OpenOptions::new().read(true)) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.take(limit as u64 + 1).read_to_string(&mut text)?;
    if text.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: oversized region journal", path.display()),
        ));
    }
    let journal = Journal::decode(&text, region).map_err(|reason| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {reason}", path.display()),
        )
    })?;
    // A previous commit can have renamed this journal but stopped before syncing the directory.
    sync_dir(dir)?;
    journal.apply(dir, &path, &mut || Ok(()))?;
    Ok(true)
}

/// `r.x.z.mca.journal` in `dir`.
fn journal_path(dir: &Path, x: i32, z: i32) -> PathBuf {
    dir.join(format!("r.{x}.{z}.mca{JOURNAL}"))
}

/// The staged header of the region file `name` in `dir`.
fn staged_header(dir: &Path, name: &str) -> PathBuf {
    dir.join(staged(&format!("{name}{HEADER_PATCH}")))
}

fn staged(name: &str) -> String {
    format!("{name}{STAGED}")
}

fn staged_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(STAGED);
    PathBuf::from(name)
}

/// The coordinates in a region file name, `r.x.z.mca`.
fn parse_region(name: &str) -> Option<(i32, i32)> {
    parse_coordinates(name.strip_prefix("r.")?.strip_suffix(".mca")?)
}

/// The chunk coordinates in an external chunk file name, `c.x.z.mcc`.
pub(crate) fn parse_external(name: &str) -> Option<(i32, i32)> {
    parse_coordinates(name.strip_prefix("c.")?.strip_suffix(".mcc")?)
}

fn parse_coordinates(text: &str) -> Option<(i32, i32)> {
    let (x, z) = text.split_once('.')?;
    let number = |text: &str| {
        let digits = text.strip_prefix('-').unwrap_or(text);
        // Only the canonical form, so no two names stand for the same file.
        let canonical = !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && (digits == "0" || !digits.starts_with('0'))
            && text != "-0";
        canonical.then(|| text.parse().ok()).flatten()
    };
    Some((number(x)?, number(z)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_canonical_names_are_ours() {
        assert_eq!(parse_region("r.-1.20.mca"), Some((-1, 20)));
        assert_eq!(parse_external("c.0.-33.mcc"), Some((0, -33)));
        for name in [
            "r.01.0.mca",
            "r.-0.0.mca",
            "r.+1.0.mca",
            "r.1.mca",
            "r.1.2.3.mca",
            "r.a.0.mca",
            "c.0.0.mca",
            "r.0.0.mca.tmp",
        ] {
            assert_eq!(parse_region(name), None, "{name}");
        }
        assert_eq!(parse_external("c.0.0.mca"), None);
    }

    #[test]
    fn journals_read_back_and_refuse_other_files() {
        let mut journal = Journal::default();
        journal.header.push("r.1.-1.mca".to_owned());
        journal.install.push("c.33.-1.mcc".to_owned());
        journal.install.push("r.1.-1.mca".to_owned());
        journal.remove("c.40.-2.mcc".to_owned());
        let text = journal.encode();
        assert_eq!(Journal::decode(&text, Some((1, -1))), Ok(journal));

        assert!(Journal::decode(&text, Some((0, 0))).is_err());
        assert!(Journal::decode(&text[..text.len() - 4], Some((1, -1))).is_err());
        let escape = format!("{HEADER}\ninstall ../level.dat\n{END}\n");
        assert!(Journal::decode(&escape, Some((1, -1))).is_err());
        assert!(Journal::decode(&escape, None).is_err());
        let other = format!("{HEADER}\nremove c.0.0.mcc\n{END}\n");
        assert!(Journal::decode(&other, Some((1, -1))).is_err());
        let chunk_header = format!("{HEADER}\nheader c.33.-1.mcc\n{END}\n");
        assert!(Journal::decode(&chunk_header, Some((1, -1))).is_err());
        let region_removal = format!("{HEADER}\nremove r.1.-1.mca\n{END}\n");
        assert!(Journal::decode(&region_removal, Some((1, -1))).is_err());
        assert!(Journal::decode("", Some((1, -1))).is_err());
    }
}
