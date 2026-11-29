//! Region files: 32×32 chunks in 4 KiB sectors
//!
//! The first sector holds each chunk's location (an offset in sectors and a count), the second its last save
//! time in seconds. A chunk's data starts with its length and a compression byte; a chunk that would need more
//! than 255 sectors is stored in its own `c.x.z.mcc` file, and the region keeps only the compression byte with
//! 128 added. Harpas writes zlib, as vanilla does, and reads gzip, zlib and uncompressed chunks.
//!
//! Individual chunks can be read without loading their whole region, and written without rewriting it
//! ([`write_chunks`]): the new chunks go into free sectors and only the header changes. A [`Region`] is saved
//! whole. Either save, together with the `.mcc` files of its large chunks, is one transaction through a
//! journal (`docs/world.md#saving`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::ZlibEncoder;
use harpas_core::nbt::{Compound, Nbt};

use crate::file::{
    MAX_INFLATED, check_dir, create_synced_dir, encode_nbt, inflate, open_regular, read_nbt,
};
use crate::journal::{self, Journal};

const SECTOR: usize = 4096;
const CHUNKS: usize = 1024;
/// The most sectors a location's one-byte count can give a chunk.
const MAX_SECTORS: usize = 255;

const GZIP: u8 = 1;
const ZLIB: u8 = 2;
const UNCOMPRESSED: u8 = 3;
const LZ4: u8 = 4;
const CUSTOM: u8 = 127;
/// Added to the compression byte of a chunk stored in a `.mcc` file.
const EXTERNAL: u8 = 128;

/// The region that holds chunk `chunk_x`, `chunk_z`.
pub fn region_of(chunk_x: i32, chunk_z: i32) -> (i32, i32) {
    (chunk_x >> 5, chunk_z >> 5)
}

/// Reads one chunk from `dir` without reading the rest of its region. A missing region or entry is `None`. A region
/// whose last save was interrupted after its commit is an error until [`Region::open`] or
/// [`recover`](crate::recover) completes that save, so the chunk is never read half old and half new.
pub fn read_chunk(dir: &Path, chunk_x: i32, chunk_z: i32) -> io::Result<Option<Compound>> {
    read_entry(dir, chunk_x, chunk_z, false)
}

/// Reads one entity chunk from `dir`. Vanilla can leave a zero-byte entity region when there are no
/// entities to save in it. A nonempty region still needs a complete header.
pub fn read_entity_chunk(dir: &Path, chunk_x: i32, chunk_z: i32) -> io::Result<Option<Compound>> {
    read_entry(dir, chunk_x, chunk_z, true)
}

fn read_entry(
    dir: &Path,
    chunk_x: i32,
    chunk_z: i32,
    allow_empty_file: bool,
) -> io::Result<Option<Compound>> {
    check_dir(dir)?;
    let (region_x, region_z) = region_of(chunk_x, chunk_z);
    if journal::pending(dir, region_x, region_z)? {
        return Err(invalid(format!(
            "r.{region_x}.{region_z}.mca has an interrupted save to complete first"
        )));
    }
    let path = dir.join(format!("r.{region_x}.{region_z}.mca"));
    let mut file = match open_regular(&path, OpenOptions::new().read(true)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let file_len = file.metadata()?.len();
    if allow_empty_file && file_len == 0 {
        return Ok(None);
    }
    if file_len < (2 * SECTOR) as u64 {
        return Err(invalid("incomplete region header"));
    }
    let index = (chunk_x & 31) as u64 + (chunk_z & 31) as u64 * 32;
    file.seek(SeekFrom::Start(index * 4))?;
    let mut location = [0; 4];
    file.read_exact(&mut location)?;
    let location = u32::from_be_bytes(location);
    if location == 0 {
        return Ok(None);
    }
    let offset = u64::from(location >> 8);
    let sectors = u64::from(location & 0xff);
    let start = offset * SECTOR as u64;
    if offset < 2 || sectors == 0 || start + 5 > file_len {
        return Err(invalid(format!(
            "location {offset}+{sectors} is outside the region file"
        )));
    }
    file.seek(SeekFrom::Start(start))?;
    let mut header = [0; 5];
    file.read_exact(&mut header)?;
    let length = u64::from(u32::from_be_bytes(header[..4].try_into().unwrap()));
    let compression = header[4];
    let data = if compression & EXTERNAL != 0 {
        let path = dir.join(format!("c.{chunk_x}.{chunk_z}.mcc"));
        read_external(&path)?
    } else {
        if length == 0 || length > sectors * SECTOR as u64 - 4 || start + 4 + length > file_len {
            return Err(invalid(format!(
                "length {length} does not fit its {sectors} sectors"
            )));
        }
        let mut data = vec![0; (length - 1) as usize];
        file.read_exact(&mut data)?;
        data
    };
    decode_chunk(compression & !EXTERNAL, &data).map(Some)
}

/// Writes `chunks`, by chunk coordinates, into region `x`, `z` of the folder `dir` without reading or rewriting
/// the region's other chunks. Like [`Region::save`], it is one transaction: an interruption at any point
/// leaves either the previous chunks or, once the region is next opened or [`recover`](crate::recover) runs,
/// the new ones. No other thread may read or save the region meanwhile.
///
/// The new chunks go into sectors no chunk uses, so the chunks they replace stay readable until the header
/// that points to the new ones is committed; a later save reuses the sectors freed. Entries that cannot be
/// read are left as they are, except one that points past the end of the file, which the save refuses to
/// write beside.
///
/// # Panics
///
/// If a chunk is not in the region.
pub fn write_chunks(
    dir: &Path,
    x: i32,
    z: i32,
    chunks: &[((i32, i32), &Compound)],
) -> io::Result<()> {
    write_chunks_with(dir, x, z, chunks, &mut || Ok(()))
}

/// [`write_chunks`], running `step` before each change to the disk. An error from `step` stops the save where
/// it is, as a crash would.
fn write_chunks_with(
    dir: &Path,
    x: i32,
    z: i32,
    chunks: &[((i32, i32), &Compound)],
    step: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    journal::complete_entity_batch(dir)?;
    let mut journal = Journal::default();
    stage_chunks(dir, x, z, chunks, &mut journal, step)?;
    journal.commit(dir, x, z, step)
}

/// Writes entity chunks from any number of regions as one recoverable transaction.
/// No other thread may read or write the folder during the transaction.
pub fn write_entity_chunks(dir: &Path, chunks: &[((i32, i32), &Compound)]) -> io::Result<()> {
    write_entity_chunks_with(dir, chunks, &mut || Ok(()))
}

fn write_entity_chunks_with(
    dir: &Path,
    chunks: &[((i32, i32), &Compound)],
    step: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    if chunks.is_empty() {
        return Ok(());
    }
    journal::complete_entity_batch(dir)?;
    let mut regions = BTreeMap::<_, Vec<_>>::new();
    for &(pos, chunk) in chunks {
        regions
            .entry(region_of(pos.0, pos.1))
            .or_default()
            .push((pos, chunk));
    }
    let mut journal = Journal::default();
    for ((x, z), chunks) in regions {
        stage_chunks(dir, x, z, &chunks, &mut journal, step)?;
    }
    journal.commit_entities(dir, step)
}

fn stage_chunks(
    dir: &Path,
    x: i32,
    z: i32,
    chunks: &[((i32, i32), &Compound)],
    journal: &mut Journal,
    step: &mut dyn FnMut() -> io::Result<()>,
) -> io::Result<()> {
    // A chunk given twice is written once, as given last.
    let mut new = BTreeMap::new();
    for &((chunk_x, chunk_z), chunk) in chunks {
        assert_eq!(
            region_of(chunk_x, chunk_z),
            (x, z),
            "chunk {chunk_x} {chunk_z} is not in region {x} {z}"
        );
        new.insert(
            (chunk_x & 31) as usize + (chunk_z & 31) as usize * 32,
            (chunk_x, chunk_z, chunk),
        );
    }
    let name = format!("r.{x}.{z}.mca");
    let path = dir.join(&name);
    check_dir(dir)?;
    // A previous save of this region that failed after its commit is completed before staging anew.
    journal::complete(dir, x, z)?;
    step()?;
    create_synced_dir(dir)?;
    let current = match open_regular(&path, OpenOptions::new().read(true).write(true)) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let len = match &current {
        Some(file) => file.metadata()?.len(),
        None => 0,
    };
    let new_region = len == 0;
    let mut header = vec![0; 2 * SECTOR];
    let mut file = if new_region {
        drop(current);
        // An incomplete first write must never appear at the final path.
        journal.create_staged(dir, name.clone())?
    } else if len < (2 * SECTOR) as u64 {
        // Refuse to overwrite a truncated file as though it were a new, empty region.
        return Err(invalid(format!(
            "{}: incomplete region header",
            path.display()
        )));
    } else {
        let mut file = current.expect("a nonempty region is open");
        file.read_exact(&mut header)?;
        file
    };
    // The sectors that the header or a chunk uses, the replaced chunks included.
    let sectors = usize::try_from(len.div_ceil(SECTOR as u64))
        .map_err(invalid)?
        .max(2);
    let mut used = vec![false; sectors];
    used[..2].fill(true);
    for index in 0..CHUNKS {
        let location = be_u32(&header, index * 4);
        let offset = (location >> 8) as usize;
        let count = (location & 0xff) as usize;
        if location == 0 || offset < 2 {
            continue;
        }
        if offset + count > sectors && !new.contains_key(&index) {
            let chunk_x = x * 32 + (index % 32) as i32;
            let chunk_z = z * 32 + (index / 32) as i32;
            return Err(invalid(format!(
                "cannot save {}: chunk {chunk_x}, {chunk_z}: location {offset}+{count} is outside the region file",
                path.display()
            )));
        }
        let end = offset + count;
        if offset < end {
            // The old header remains live until commit, even for a damaged location past EOF.
            if end > used.len() {
                used.resize(end, false);
            }
            used[offset..end].fill(true);
        }
    }

    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs() as u32);
    for (&index, &(chunk_x, chunk_z, chunk)) in &new {
        let external_name = format!("c.{chunk_x}.{chunk_z}.mcc");
        let data = compress(chunk)?;
        let external = (data.len() + 5).div_ceil(SECTOR) > MAX_SECTORS;
        let had_external = has_external(&dir.join(&external_name))?;
        let mut record = Vec::new();
        if external {
            step()?;
            journal.stage(dir, external_name.clone(), &data)?;
            record.extend_from_slice(&1u32.to_be_bytes());
            record.push(ZLIB | EXTERNAL);
        } else {
            if had_external {
                journal.remove(external_name);
            }
            record.extend_from_slice(&(data.len() as u32 + 1).to_be_bytes());
            record.push(ZLIB);
            record.extend_from_slice(&data);
        }
        record.resize(record.len().next_multiple_of(SECTOR), 0);
        let count = record.len() / SECTOR;
        let offset = free_sectors(&used, count);
        if offset + count > 1 << 24 {
            return Err(invalid("region file larger than its locations can address"));
        }
        if used.len() < offset + count {
            used.resize(offset + count, false);
        }
        used[offset..offset + count].fill(true);
        step()?;
        file.seek(SeekFrom::Start((offset * SECTOR) as u64))?;
        file.write_all(&record)?;
        let location = (offset as u32) << 8 | count as u32;
        header[index * 4..index * 4 + 4].copy_from_slice(&location.to_be_bytes());
        header[SECTOR + index * 4..SECTOR + index * 4 + 4]
            .copy_from_slice(&timestamp.to_be_bytes());
    }
    // The chunks reach the disk before the header that points to them is committed.
    step()?;
    if new_region {
        file.rewind()?;
        file.write_all(&header)?;
    }
    file.sync_all()?;
    drop(file);
    if !new_region {
        step()?;
        journal.stage_header(dir, name, &header)?;
    }
    Ok(())
}

/// The first of `count` sectors in a row that nothing uses, which may be the end of the file.
fn free_sectors(used: &[bool], count: usize) -> usize {
    let mut start = 0;
    for (sector, &used) in used.iter().enumerate() {
        if used {
            start = sector + 1;
        } else if sector + 1 - start == count {
            return start;
        }
    }
    start
}

/// Includes unreadable external files and orphans from previous saves.
fn has_external(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            Err(invalid(format!("{} is a directory", path.display())))
        }
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// A chunk's NBT compressed with zlib, as vanilla stores it.
fn compress(chunk: &Compound) -> io::Result<Vec<u8>> {
    let nbt = encode_nbt(chunk)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&nbt)?;
    let data = encoder.finish()?;
    if data.len() > MAX_INFLATED {
        return Err(invalid(format!(
            "external chunk exceeds {MAX_INFLATED} bytes"
        )));
    }
    Ok(data)
}

/// What a region holds for one chunk.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
enum Slot {
    Empty,
    Stored {
        /// Seconds since the Unix epoch at the last save.
        timestamp: u32,
        compression: u8,
        /// The compressed chunk.
        data: Vec<u8>,
    },
    /// The region's entry for the chunk cannot be read.
    Corrupt(String),
}

/// A region file, `r.x.z.mca`, read whole into memory.
#[derive(Debug)]
#[cfg_attr(test, derive(Clone))]
pub struct Region {
    dir: PathBuf,
    x: i32,
    z: i32,
    slots: Vec<Slot>,
}

impl Region {
    /// Reads region `x`, `z` from the folder `dir`; a missing file is an empty region. Chunks whose entry cannot
    /// be read are reported when they are read, so one damaged chunk does not hide the others. A save of the
    /// region interrupted after its commit is completed first, so no other thread may read or save the region
    /// meanwhile.
    pub fn open(dir: &Path, x: i32, z: i32) -> io::Result<Self> {
        journal::complete_entity_batch(dir)?;
        journal::complete(dir, x, z)?;
        let mut region = Self {
            dir: dir.to_owned(),
            x,
            z,
            slots: (0..CHUNKS).map(|_| Slot::Empty).collect(),
        };
        let path = region.path();
        let mut source = match open_regular(&path, OpenOptions::new().read(true)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(region),
            Err(e) => return Err(e),
        };
        let mut file = Vec::new();
        source.read_to_end(&mut file)?;
        // Refuse to overwrite a truncated file as though it were a new, empty region.
        if file.len() < 2 * SECTOR {
            return Err(invalid(format!(
                "{}: incomplete region header",
                region.path().display()
            )));
        }
        for index in 0..CHUNKS {
            let location = be_u32(&file, index * 4);
            if location == 0 {
                continue;
            }
            let timestamp = be_u32(&file, SECTOR + index * 4);
            region.slots[index] = match region.read_slot(&file, index, location) {
                Ok((compression, data)) => Slot::Stored {
                    timestamp,
                    compression: compression & !EXTERNAL,
                    data,
                },
                Err(reason) => Slot::Corrupt(reason),
            };
        }
        Ok(region)
    }

    /// The compression byte and compressed data of the chunk at `index`, whose location is `location`.
    fn read_slot(&self, file: &[u8], index: usize, location: u32) -> Result<(u8, Vec<u8>), String> {
        let offset = (location >> 8) as usize;
        let sectors = (location & 0xff) as usize;
        let start = offset * SECTOR;
        if offset < 2 || sectors == 0 || start + 5 > file.len() {
            return Err(format!(
                "location {offset}+{sectors} is outside the region file"
            ));
        }
        let length = be_u32(file, start) as usize;
        let compression = file[start + 4];
        if compression & EXTERNAL != 0 {
            let path = self.external_path(index);
            let data = read_external(&path).map_err(|e| e.to_string())?;
            return Ok((compression, data));
        }
        if length == 0 || length > sectors * SECTOR - 4 || start + 4 + length > file.len() {
            return Err(format!(
                "length {length} does not fit its {sectors} sectors"
            ));
        }
        Ok((compression, file[start + 5..start + 4 + length].to_vec()))
    }

    /// `r.x.z.mca` in the region's folder.
    pub fn path(&self) -> PathBuf {
        self.dir.join(self.name())
    }

    fn name(&self) -> String {
        format!("r.{}.{}.mca", self.x, self.z)
    }

    /// `c.x.z.mcc` for the chunk at `index`, named by its chunk coordinates.
    fn external_name(&self, index: usize) -> String {
        let x = self.x * 32 + (index % 32) as i32;
        let z = self.z * 32 + (index / 32) as i32;
        format!("c.{x}.{z}.mcc")
    }

    fn external_path(&self, index: usize) -> PathBuf {
        self.dir.join(self.external_name(index))
    }

    fn index(&self, chunk_x: i32, chunk_z: i32) -> usize {
        assert_eq!(
            region_of(chunk_x, chunk_z),
            (self.x, self.z),
            "chunk {chunk_x} {chunk_z} is not in region {} {}",
            self.x,
            self.z
        );
        (chunk_x & 31) as usize + (chunk_z & 31) as usize * 32
    }

    /// The chunk's NBT, or `None` if the region has no such chunk.
    pub fn chunk(&self, chunk_x: i32, chunk_z: i32) -> io::Result<Option<Compound>> {
        let (compression, data) = match &self.slots[self.index(chunk_x, chunk_z)] {
            Slot::Empty => return Ok(None),
            Slot::Corrupt(reason) => return Err(invalid(reason)),
            Slot::Stored {
                compression, data, ..
            } => (*compression, data.as_slice()),
        };
        decode_chunk(compression, data).map(Some)
    }

    /// The time of the chunk's last save, in seconds since the Unix epoch.
    pub fn timestamp(&self, chunk_x: i32, chunk_z: i32) -> Option<u32> {
        match &self.slots[self.index(chunk_x, chunk_z)] {
            Slot::Stored { timestamp, .. } => Some(*timestamp),
            _ => None,
        }
    }

    /// Sets the chunk's NBT, compressed with zlib as vanilla does, and stamps it with the current time.
    pub fn set_chunk(&mut self, chunk_x: i32, chunk_z: i32, chunk: &Compound) -> io::Result<()> {
        let index = self.index(chunk_x, chunk_z);
        let data = compress(chunk)?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs() as u32);
        self.slots[index] = Slot::Stored {
            timestamp,
            compression: ZLIB,
            data,
        };
        Ok(())
    }

    /// Removes the chunk.
    pub fn remove_chunk(&mut self, chunk_x: i32, chunk_z: i32) {
        let index = self.index(chunk_x, chunk_z);
        self.slots[index] = Slot::Empty;
    }

    /// Writes the region file and the `.mcc` files of its large chunks, and removes `.mcc` files it no longer
    /// needs, as one transaction: an interruption at any point leaves either the previous files or, once the
    /// next open completes the save, the new ones. An unreadable entry must first be explicitly replaced or
    /// removed, so another chunk's save cannot silently discard it.
    pub fn save(&mut self) -> io::Result<()> {
        self.save_with(&mut || Ok(()))
    }

    /// [`Region::save`], running `step` before each change to the disk. An error from `step` stops the save
    /// where it is, as a crash would.
    fn save_with(&mut self, step: &mut dyn FnMut() -> io::Result<()>) -> io::Result<()> {
        if let Some((index, reason)) = self.slots.iter().enumerate().find_map(|(index, slot)| {
            if let Slot::Corrupt(reason) = slot {
                Some((index, reason))
            } else {
                None
            }
        }) {
            let x = self.x * 32 + (index % 32) as i32;
            let z = self.z * 32 + (index / 32) as i32;
            return Err(invalid(format!(
                "cannot save {}: chunk {x}, {z}: {reason}",
                self.path().display()
            )));
        }
        // A previous save of this region that failed after its commit is completed before staging anew.
        journal::complete_entity_batch(&self.dir)?;
        journal::complete(&self.dir, self.x, self.z)?;
        create_synced_dir(&self.dir)?;
        let mut journal = Journal::default();
        let mut file = vec![0; 2 * SECTOR];
        let mut external = [false; CHUNKS];
        for (index, slot) in self.slots.iter().enumerate() {
            let Slot::Stored {
                timestamp,
                compression,
                data,
            } = slot
            else {
                continue;
            };
            decode_chunk(*compression, data).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "cannot save {}: {}: {error}",
                        self.path().display(),
                        self.external_name(index)
                    ),
                )
            })?;
            let offset = file.len() / SECTOR;
            if (data.len() + 5).div_ceil(SECTOR) > MAX_SECTORS {
                has_external(&self.external_path(index))?;
                step()?;
                journal.stage(&self.dir, self.external_name(index), data)?;
                external[index] = true;
                file.extend_from_slice(&1u32.to_be_bytes());
                file.push(compression | EXTERNAL);
            } else {
                file.extend_from_slice(&(data.len() as u32 + 1).to_be_bytes());
                file.push(*compression);
                file.extend_from_slice(data);
            }
            file.resize(file.len().next_multiple_of(SECTOR), 0);
            let sectors = file.len() / SECTOR - offset;
            if offset >= 1 << 24 {
                return Err(invalid("region file larger than its locations can address"));
            }
            let location = (offset as u32) << 8 | sectors as u32;
            file[index * 4..index * 4 + 4].copy_from_slice(&location.to_be_bytes());
            file[SECTOR + index * 4..SECTOR + index * 4 + 4]
                .copy_from_slice(&timestamp.to_be_bytes());
        }
        step()?;
        journal.stage(&self.dir, self.name(), &file)?;
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some((x, z)) = name.to_str().and_then(journal::parse_external)
                && region_of(x, z) == (self.x, self.z)
                && !external[self.index(x, z)]
                && has_external(&entry.path())?
            {
                journal.remove(name.into_string().expect("a canonical chunk filename"));
            }
        }
        journal.commit(&self.dir, self.x, self.z, step)
    }
}

/// Reads the `.mcc` file of a large chunk, which may hold at most [`MAX_INFLATED`] bytes.
fn read_external(path: &Path) -> io::Result<Vec<u8>> {
    open_regular(path, OpenOptions::new().read(true))
        .and_then(|file| inflate(file, MAX_INFLATED))
        .map_err(|error| invalid(format!("{}: {error}", path.display())))
}

/// Inflates a chunk's data and reads its NBT. The chunk may inflate to at most [`MAX_INFLATED`] bytes.
fn decode_chunk(compression: u8, data: &[u8]) -> io::Result<Compound> {
    decode_chunk_within(compression, data, MAX_INFLATED)
}

fn decode_chunk_within(compression: u8, data: &[u8], limit: usize) -> io::Result<Compound> {
    let nbt = match compression {
        GZIP => inflate(GzDecoder::new(data), limit)?,
        ZLIB => inflate(ZlibDecoder::new(data), limit)?,
        UNCOMPRESSED => inflate(data, limit)?,
        LZ4 => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "LZ4 chunks are not supported yet; set region-file-compression=deflate and open the world once \
                 with vanilla",
            ));
        }
        CUSTOM => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "chunk compressed with a custom algorithm ({})",
                    custom_name(data)
                ),
            ));
        }
        other => return Err(invalid(format!("unknown chunk compression {other}"))),
    };
    match read_nbt(&nbt).map_err(invalid)? {
        Nbt::Compound(chunk) => Ok(chunk),
        _ => Err(invalid("the chunk's NBT root is not a compound")),
    }
}

fn custom_name(data: &[u8]) -> String {
    let length = data
        .get(..2)
        .map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize);
    data.get(2..2 + length)
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .unwrap_or_else(|| "unnamed".to_owned())
}

fn be_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use flate2::write::GzEncoder;

    use super::*;
    use crate::{Recovery, recover};

    /// A world folder that is removed when dropped.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "harpas-region-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn chunk(x: i32, z: i32) -> Compound {
        let mut chunk = Compound::new();
        chunk.insert("DataVersion", 4786);
        chunk.insert("xPos", x);
        chunk.insert("zPos", z);
        chunk.insert("Status", "minecraft:full");
        chunk
    }

    /// A chunk's NBT as a region file stores it, before compression.
    fn nbt(chunk: &Compound) -> Vec<u8> {
        let mut buf = Vec::new();
        Nbt::Compound(chunk.clone())
            .write_named("", &mut buf)
            .unwrap();
        buf
    }

    /// A region file with one chunk at `index`, stored at sector 2 as vanilla lays it out.
    fn region_file(index: usize, compression: u8, data: &[u8]) -> Vec<u8> {
        let mut file = vec![0; 2 * SECTOR];
        file.extend_from_slice(&(data.len() as u32 + 1).to_be_bytes());
        file.push(compression);
        file.extend_from_slice(data);
        file.resize(file.len().next_multiple_of(SECTOR), 0);
        let sectors = (file.len() / SECTOR - 2) as u32;
        file[index * 4..index * 4 + 4].copy_from_slice(&(2 << 8 | sectors).to_be_bytes());
        file[SECTOR + index * 4..SECTOR + index * 4 + 4]
            .copy_from_slice(&1_700_000_000u32.to_be_bytes());
        file
    }

    /// Bytes that do not compress, so a chunk holding them needs more sectors than a region can give.
    fn noise(len: usize) -> Vec<i8> {
        let mut state = 0x9e37_79b9_u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as i8
            })
            .collect()
    }

    #[test]
    fn regions_are_found_by_arithmetic_shift() {
        assert_eq!(region_of(30, -3), (0, -1));
        assert_eq!(region_of(1500, -600), (46, -19));
        assert_eq!(region_of(-32, -33), (-1, -2));
    }

    #[test]
    fn a_missing_file_is_an_empty_region() {
        let folder = Folder::new();
        let region = Region::open(&folder.0, 0, 0).unwrap();
        assert_eq!(region.chunk(3, 4).unwrap(), None);
        assert_eq!(region.timestamp(3, 4), None);
        assert_eq!(read_chunk(&folder.0, 3, 4).unwrap(), None);
    }

    #[test]
    fn a_truncated_header_is_not_treated_as_an_empty_region() {
        let folder = Folder::new();
        let path = folder.0.join("r.0.0.mca");
        let damaged = vec![1, 2, 3];
        fs::write(&path, &damaged).unwrap();
        assert_eq!(
            Region::open(&folder.0, 0, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            read_chunk(&folder.0, 0, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            read_entity_chunk(&folder.0, 0, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(path).unwrap(), damaged);
    }

    #[test]
    fn a_zero_byte_entity_region_can_be_read_and_initialized() {
        let folder = Folder::new();
        fs::write(folder.0.join("r.-1.0.mca"), []).unwrap();
        assert_eq!(read_entity_chunk(&folder.0, -1, 0).unwrap(), None);
        assert_eq!(
            read_chunk(&folder.0, -1, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        let entry = chunk(-1, 0);
        write_chunks(&folder.0, -1, 0, &[((-1, 0), &entry)]).unwrap();
        assert_eq!(read_entity_chunk(&folder.0, -1, 0).unwrap(), Some(entry));
    }

    #[test]
    fn saved_chunks_read_back_from_a_sector_aligned_file() {
        let folder = Folder::new();
        let mut region = Region::open(&folder.0, -1, 2).unwrap();
        region.set_chunk(-1, 64, &chunk(-1, 64)).unwrap();
        region.set_chunk(-32, 95, &chunk(-32, 95)).unwrap();
        region.save().unwrap();

        let file = fs::read(folder.0.join("r.-1.2.mca")).unwrap();
        assert_eq!(file.len() % SECTOR, 0);
        // Chunk -1, 64 is index 31: the first chunk saved, at sector 2.
        assert_eq!(be_u32(&file, 31 * 4), 2 << 8 | 1);
        assert_eq!(file[2 * SECTOR + 4], ZLIB);

        let region = Region::open(&folder.0, -1, 2).unwrap();
        assert_eq!(region.chunk(-1, 64).unwrap(), Some(chunk(-1, 64)));
        assert_eq!(region.chunk(-32, 95).unwrap(), Some(chunk(-32, 95)));
        assert_eq!(region.chunk(-2, 64).unwrap(), None);
        assert_eq!(read_chunk(&folder.0, -1, 64).unwrap(), Some(chunk(-1, 64)));
        assert_eq!(
            read_chunk(&folder.0, -32, 95).unwrap(),
            Some(chunk(-32, 95))
        );
        assert_eq!(read_chunk(&folder.0, -2, 64).unwrap(), None);
        assert!(region.timestamp(-1, 64).unwrap() > 1_700_000_000);
    }

    #[test]
    fn chunks_that_inflate_past_the_limit_are_refused() {
        let mut nbt = Vec::new();
        Nbt::Compound(chunk(0, 0))
            .write_named("", &mut nbt)
            .unwrap();
        // Zeros after the chunk compress to almost nothing, as a decompression bomb does.
        let mut bomb = nbt.clone();
        bomb.resize(1024 * 1024, 0);
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(&bomb).unwrap();
        let zlib = zlib.finish().unwrap();
        assert!(zlib.len() < 4096);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&bomb).unwrap();
        let gzip = gzip.finish().unwrap();
        for (compression, data) in [(ZLIB, &zlib), (GZIP, &gzip), (UNCOMPRESSED, &bomb)] {
            let error = decode_chunk_within(compression, data, bomb.len() - 1).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("inflates to more than"));
            assert_eq!(
                decode_chunk_within(compression, data, bomb.len()).unwrap(),
                chunk(0, 0)
            );
        }
    }

    #[test]
    fn reads_every_compression_vanilla_writes() {
        let nbt = nbt(&chunk(5, 0));
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&nbt).unwrap();
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(&nbt).unwrap();
        for (compression, data) in [
            (GZIP, gzip.finish().unwrap()),
            (ZLIB, zlib.finish().unwrap()),
            (UNCOMPRESSED, nbt.clone()),
        ] {
            let folder = Folder::new();
            fs::write(
                folder.0.join("r.0.0.mca"),
                region_file(5, compression, &data),
            )
            .unwrap();
            let region = Region::open(&folder.0, 0, 0).unwrap();
            assert_eq!(
                region.chunk(5, 0).unwrap(),
                Some(chunk(5, 0)),
                "compression {compression}"
            );
            assert_eq!(region.timestamp(5, 0), Some(1_700_000_000));
            assert_eq!(read_chunk(&folder.0, 5, 0).unwrap(), Some(chunk(5, 0)));
        }
    }

    #[test]
    fn lz4_and_custom_compression_are_reported() {
        let folder = Folder::new();
        fs::write(folder.0.join("r.0.0.mca"), region_file(0, LZ4, b"x")).unwrap();
        let error = Region::open(&folder.0, 0, 0)
            .unwrap()
            .chunk(0, 0)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        assert_eq!(
            read_chunk(&folder.0, 0, 0).unwrap_err().kind(),
            io::ErrorKind::Unsupported
        );

        let mut custom = vec![0, 11];
        custom.extend_from_slice(b"example:zst");
        fs::write(folder.0.join("r.0.0.mca"), region_file(0, CUSTOM, &custom)).unwrap();
        let error = Region::open(&folder.0, 0, 0)
            .unwrap()
            .chunk(0, 0)
            .unwrap_err();
        assert!(error.to_string().contains("example:zst"));
    }

    #[test]
    fn a_damaged_entry_does_not_hide_other_chunks() {
        let folder = Folder::new();
        let mut file = region_file(0, UNCOMPRESSED, &nbt(&chunk(0, 0)));
        // Chunk 1, 0 points past the end of the file; chunk 2, 0 claims more bytes than its sector holds.
        file[4..8].copy_from_slice(&(90 << 8 | 1u32).to_be_bytes());
        file[8..12].copy_from_slice(&(2 << 8 | 1u32).to_be_bytes());
        let mut wrong_length = file.clone();
        wrong_length[2 * SECTOR..2 * SECTOR + 4].copy_from_slice(&5000u32.to_be_bytes());
        fs::write(folder.0.join("r.0.0.mca"), &file).unwrap();
        let region = Region::open(&folder.0, 0, 0).unwrap();
        assert_eq!(region.chunk(0, 0).unwrap(), Some(chunk(0, 0)));
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), Some(chunk(0, 0)));
        assert_eq!(
            read_chunk(&folder.0, 1, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            region.chunk(1, 0).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );

        fs::write(folder.0.join("r.0.0.mca"), &wrong_length).unwrap();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        assert!(region.chunk(0, 0).is_err());
        assert!(region.chunk(2, 0).is_err());
        assert!(read_chunk(&folder.0, 2, 0).is_err());
        // A save cannot discard damaged entries without the caller explicitly removing them.
        assert_eq!(
            region.save().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(folder.0.join("r.0.0.mca")).unwrap(), wrong_length);
        region.remove_chunk(0, 0);
        region.remove_chunk(1, 0);
        region.remove_chunk(2, 0);
        region.save().unwrap();
        assert_eq!(
            fs::read(folder.0.join("r.0.0.mca")).unwrap().len(),
            2 * SECTOR
        );
    }

    #[test]
    fn large_chunks_go_to_mcc_files_and_back() {
        let folder = Folder::new();
        let dir = folder.0.join("region");
        let mut large = chunk(33, -1);
        // Over 1020 KiB once compressed.
        large.insert("Noise", Nbt::ByteArray(noise(1_100_000)));
        let mut region = Region::open(&dir, 1, -1).unwrap();
        region.set_chunk(33, -1, &large).unwrap();
        region.set_chunk(34, -1, &chunk(34, -1)).unwrap();
        region.save().unwrap();

        let mcc = dir.join("c.33.-1.mcc");
        assert!(mcc.is_file());
        let file = fs::read(dir.join("r.1.-1.mca")).unwrap();
        // Index 1 + 31 * 32: a one-sector stub with length 1 and the compression marked external.
        let location = be_u32(&file, (1 + 31 * 32) * 4);
        assert_eq!(location & 0xff, 1);
        let start = (location >> 8) as usize * SECTOR;
        assert_eq!(be_u32(&file, start), 1);
        assert_eq!(file[start + 4], ZLIB | EXTERNAL);

        let mut region = Region::open(&dir, 1, -1).unwrap();
        assert_eq!(region.chunk(33, -1).unwrap(), Some(large.clone()));
        assert_eq!(read_chunk(&dir, 33, -1).unwrap(), Some(large));
        assert_eq!(region.chunk(34, -1).unwrap(), Some(chunk(34, -1)));

        // Once the chunk is small again, its .mcc file goes.
        region.set_chunk(33, -1, &chunk(33, -1)).unwrap();
        region.save().unwrap();
        assert!(!mcc.exists());
        let region = Region::open(&dir, 1, -1).unwrap();
        assert_eq!(region.chunk(33, -1).unwrap(), Some(chunk(33, -1)));
        assert!(fs::read_dir(&dir).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp")
        }));
    }

    #[test]
    fn removed_chunks_are_not_saved() {
        let folder = Folder::new();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        region.set_chunk(7, 7, &chunk(7, 7)).unwrap();
        region.save().unwrap();
        region.remove_chunk(7, 7);
        region.save().unwrap();
        assert_eq!(
            Region::open(&folder.0, 0, 0).unwrap().chunk(7, 7).unwrap(),
            None
        );
    }

    #[test]
    #[should_panic(expected = "not in region")]
    fn chunks_outside_the_region_are_refused() {
        let folder = Folder::new();
        let _ = Region::open(&folder.0, 0, 0).unwrap().chunk(32, 0);
    }

    /// A chunk of `version`, made too large for its region when `large`.
    fn versioned(x: i32, z: i32, version: i32, large: bool) -> Compound {
        let mut chunk = chunk(x, z);
        chunk.insert("Version", version);
        if large {
            chunk.insert("Noise", Nbt::ByteArray(noise(1_100_000)));
        }
        chunk
    }

    /// Chunks 0..4, 0 before and after the save: one stays external with new contents, one becomes external,
    /// one stops being external and one stays in the region.
    fn generation(version: i32) -> Vec<((i32, i32), Compound)> {
        let new = version == 2;
        vec![
            ((0, 0), versioned(0, 0, version, true)),
            ((1, 0), versioned(1, 0, version, new)),
            ((2, 0), versioned(2, 0, version, !new)),
            ((3, 0), versioned(3, 0, version, false)),
        ]
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Which generation the chunks of region 0, 0 read as, checking that they all agree.
    fn read_generation(dir: &Path, generations: &[Vec<((i32, i32), Compound)>; 2]) -> usize {
        let region = Region::open(dir, 0, 0).unwrap();
        let matching: Vec<usize> = (0..2)
            .filter(|&index| {
                generations[index].iter().all(|((x, z), chunk)| {
                    region.chunk(*x, *z).unwrap().as_ref() == Some(chunk)
                        && read_chunk(dir, *x, *z).unwrap().as_ref() == Some(chunk)
                })
            })
            .collect();
        assert_eq!(matching.len(), 1, "the chunks mix generations");
        matching[0] + 1
    }

    #[test]
    fn a_save_interrupted_at_any_step_leaves_the_old_or_the_new_region() {
        let generations = [generation(1), generation(2)];
        // The old files and the region about to save the new chunks, compressed once for every stop.
        let template = Folder::new();
        let mut staged = Region::open(&template.0, 0, 0).unwrap();
        for ((x, z), chunk) in &generations[0] {
            staged.set_chunk(*x, *z, chunk).unwrap();
        }
        staged.save().unwrap();
        assert_eq!(
            file_names(&template.0),
            ["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
        );
        for ((x, z), chunk) in &generations[1] {
            staged.set_chunk(*x, *z, chunk).unwrap();
        }

        let mut new_from = None;
        for stop in 0.. {
            let folder = Folder::new();
            let dir = folder.0.join("region");
            fs::create_dir_all(&dir).unwrap();
            for name in file_names(&template.0) {
                fs::copy(template.0.join(&name), dir.join(&name)).unwrap();
            }
            let mut region = staged.clone();
            region.dir = dir.clone();

            let journal = dir.join("r.0.0.mca.journal");
            let mut steps = 0;
            // Whether the save reached its commit, which may be followed by the journal's removal.
            let mut committed = false;
            let result = region.save_with(&mut || {
                committed |= journal.exists();
                steps += 1;
                if steps > stop {
                    Err(io::Error::other("crash"))
                } else {
                    Ok(())
                }
            });
            let new = committed || result.is_ok();
            let pending = journal.exists();
            if pending {
                assert!(read_chunk(&dir, 0, 0).is_err(), "stop {stop}");
            }

            // Recovery happens either for the whole folder or when the region is next opened.
            if stop % 2 == 0 {
                let recovery = recover(&dir).unwrap();
                assert_eq!(recovery.completed.len(), usize::from(pending));
                assert_eq!(
                    file_names(&dir),
                    if new {
                        ["c.0.0.mcc", "c.1.0.mcc", "r.0.0.mca"]
                    } else {
                        ["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
                    },
                    "stop {stop}"
                );
            }
            let version = read_generation(&dir, &generations);
            assert_eq!(version == 2, new, "stop {stop}");
            match new_from {
                None if version == 2 => new_from = Some(stop),
                Some(_) => assert_eq!(version, 2, "stop {stop}: back to the old chunks"),
                None => {}
            }

            // Saving again leaves no trace of the interruption.
            let mut region = Region::open(&dir, 0, 0).unwrap();
            region.set_chunk(3, 0, &versioned(3, 0, 3, false)).unwrap();
            region.save().unwrap();
            recover(&dir).unwrap();
            let expected: &[&str] = if version == 2 {
                &["c.0.0.mcc", "c.1.0.mcc", "r.0.0.mca"]
            } else {
                &["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
            };
            assert_eq!(file_names(&dir), expected, "stop {stop}");

            if result.is_ok() {
                assert!(new_from.unwrap() > 0, "every stop completed the save");
                break;
            }
        }
    }

    /// `chunks` as [`write_chunks`] takes them.
    fn borrowed(chunks: &[((i32, i32), Compound)]) -> Vec<((i32, i32), &Compound)> {
        chunks.iter().map(|(pos, chunk)| (*pos, chunk)).collect()
    }

    /// The sectors each chunk of a region file uses, checking that the file is sector aligned and that no
    /// two chunks share a sector, as vanilla requires.
    fn layout(path: &Path) -> BTreeMap<usize, (usize, usize)> {
        let file = fs::read(path).unwrap();
        assert_eq!(file.len() % SECTOR, 0);
        let mut used = vec![false; file.len() / SECTOR];
        used[..2].fill(true);
        let mut layout = BTreeMap::new();
        for index in 0..CHUNKS {
            let location = be_u32(&file, index * 4);
            if location == 0 {
                continue;
            }
            let (offset, count) = ((location >> 8) as usize, (location & 0xff) as usize);
            for sector in &mut used[offset..offset + count] {
                assert!(!std::mem::replace(sector, true), "chunk {index} overlaps");
            }
            layout.insert(index, (offset, count));
        }
        layout
    }

    #[test]
    fn written_chunks_read_back_beside_the_chunks_already_there() {
        let folder = Folder::new();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        region.set_chunk(0, 0, &versioned(0, 0, 1, false)).unwrap();
        region.set_chunk(1, 0, &versioned(1, 0, 1, false)).unwrap();
        region.save().unwrap();
        let before = fs::read(folder.0.join("r.0.0.mca")).unwrap();

        // The same chunk twice is written as given last.
        let new = [
            ((1, 0), versioned(1, 0, 2, false)),
            ((5, 7), versioned(5, 7, 2, false)),
            ((5, 7), versioned(5, 7, 3, false)),
        ];
        write_chunks(&folder.0, 0, 0, &borrowed(&new)).unwrap();
        assert_eq!(file_names(&folder.0), ["r.0.0.mca"]);
        let after = fs::read(folder.0.join("r.0.0.mca")).unwrap();
        // The chunks already there were not moved or rewritten, the replaced one included.
        assert_eq!(after[2 * SECTOR..before.len()], before[2 * SECTOR..]);
        assert_eq!(after[..4], before[..4]);
        layout(&folder.0.join("r.0.0.mca"));
        let region = Region::open(&folder.0, 0, 0).unwrap();
        for (x, z, version) in [(0, 0, 1), (1, 0, 2), (5, 7, 3)] {
            let chunk = versioned(x, z, version, false);
            assert_eq!(region.chunk(x, z).unwrap().as_ref(), Some(&chunk));
            assert_eq!(read_chunk(&folder.0, x, z).unwrap(), Some(chunk));
        }
        assert!(region.timestamp(5, 7).unwrap() > 1_700_000_000);

        // A region that does not exist yet is created, in a folder that may not exist either.
        let dir = folder.0.join("new");
        write_chunks(&dir, -1, 2, &borrowed(&[((-1, 64), chunk(-1, 64))])).unwrap();
        assert_eq!(file_names(&dir), ["r.-1.2.mca"]);
        assert_eq!(
            layout(&dir.join("r.-1.2.mca")),
            BTreeMap::from([(31, (2, 1))])
        );
        assert_eq!(read_chunk(&dir, -1, 64).unwrap(), Some(chunk(-1, 64)));
    }

    #[test]
    fn the_sectors_of_replaced_chunks_are_used_again() {
        let folder = Folder::new();
        let path = folder.0.join("r.0.0.mca");
        let first = [((0, 0), chunk(0, 0)), ((1, 0), chunk(1, 0))];
        write_chunks(&folder.0, 0, 0, &borrowed(&first)).unwrap();
        assert_eq!(layout(&path), BTreeMap::from([(0, (2, 1)), (1, (3, 1))]));

        // The replaced chunk stays where it was until the save commits, so its replacement goes after it.
        write_chunks(&folder.0, 0, 0, &borrowed(&first[..1])).unwrap();
        assert_eq!(layout(&path), BTreeMap::from([(0, (4, 1)), (1, (3, 1))]));
        // The next saves alternate between the two sectors instead of growing the file.
        for offset in [2, 4, 2] {
            write_chunks(&folder.0, 0, 0, &borrowed(&first[..1])).unwrap();
            assert_eq!(layout(&path)[&0], (offset, 1));
            assert_eq!(fs::metadata(&path).unwrap().len(), 5 * SECTOR as u64);
        }

        // A chunk that needs more sectors than the free one at the end starts there and grows the file.
        let mut grown = chunk(0, 0);
        grown.insert("Noise", Nbt::ByteArray(noise(6_000)));
        write_chunks(&folder.0, 0, 0, &borrowed(&[((0, 0), grown.clone())])).unwrap();
        assert_eq!(layout(&path), BTreeMap::from([(0, (4, 2)), (1, (3, 1))]));
        // One that needs more than a gap between chunks has goes after them all.
        let mut larger = chunk(1, 0);
        larger.insert("Noise", Nbt::ByteArray(noise(6_000)));
        write_chunks(&folder.0, 0, 0, &borrowed(&[((2, 0), chunk(2, 0))])).unwrap();
        write_chunks(&folder.0, 0, 0, &borrowed(&[((1, 0), larger.clone())])).unwrap();
        assert_eq!(
            layout(&path),
            BTreeMap::from([(0, (4, 2)), (1, (6, 2)), (2, (2, 1))])
        );
        assert_eq!(read_chunk(&folder.0, 1, 0).unwrap(), Some(larger));
        assert_eq!(read_chunk(&folder.0, 2, 0).unwrap(), Some(chunk(2, 0)));
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), Some(grown));
    }

    #[test]
    fn unreadable_entries_are_left_alone_unless_they_point_past_the_file() {
        let folder = Folder::new();
        let path = folder.0.join("r.0.0.mca");
        let chunks = [((0, 0), chunk(0, 0)), ((1, 0), chunk(1, 0))];
        write_chunks(&folder.0, 0, 0, &borrowed(&chunks)).unwrap();
        let damage = |location: u32| {
            let mut file = fs::read(&path).unwrap();
            file[4..8].copy_from_slice(&location.to_be_bytes());
            fs::write(&path, &file).unwrap();
        };

        // A location inside the header, and a length that does not fit its sectors.
        damage(0x0000_0101);
        write_chunks(&folder.0, 0, 0, &borrowed(&chunks[..1])).unwrap();
        damage(0x0000_0301);
        let mut file = fs::read(&path).unwrap();
        file[3 * SECTOR..3 * SECTOR + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        fs::write(&path, &file).unwrap();
        write_chunks(&folder.0, 0, 0, &borrowed(&chunks[..1])).unwrap();
        assert_eq!(be_u32(&fs::read(&path).unwrap(), 4), 0x0000_0301);
        assert!(read_chunk(&folder.0, 1, 0).is_err());
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), Some(chunk(0, 0)));

        // A chunk written at the end of the file would be read as the entry that points there.
        damage(0x0000_4001);
        let before = fs::read(&path).unwrap();
        let error = write_chunks(&folder.0, 0, 0, &borrowed(&chunks[..1])).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("chunk 1, 0"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before);
        // Writing the chunk itself replaces the entry.
        write_chunks(&folder.0, 0, 0, &borrowed(&chunks[1..])).unwrap();
        assert_eq!(read_chunk(&folder.0, 1, 0).unwrap(), Some(chunk(1, 0)));
        layout(&path);

        fs::write(&path, [0; 100]).unwrap();
        let error = write_chunks(&folder.0, 0, 0, &borrowed(&chunks)).unwrap_err();
        assert!(error.to_string().contains("incomplete region header"));
        assert_eq!(fs::read(&path).unwrap(), [0; 100]);
    }

    #[test]
    fn an_interrupted_first_save_does_not_publish_a_partial_region() {
        let folder = Folder::new();
        let chunks = [((0, 0), chunk(0, 0))];
        let chunks = borrowed(&chunks);
        let live = folder.0.join("r.0.0.mca");
        let staged = folder.0.join("r.0.0.mca.tmp");
        let result = write_chunks_with(&folder.0, 0, 0, &chunks, &mut || {
            if fs::metadata(&staged).is_ok_and(|metadata| metadata.len() > 0) {
                Err(io::Error::other("interrupted first save"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert!(!live.exists());
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), None);

        write_chunks(&folder.0, 0, 0, &chunks).unwrap();
        assert_eq!(
            read_chunk(&folder.0, 0, 0).unwrap().as_ref(),
            Some(chunks[0].1)
        );
        assert_eq!(file_names(&folder.0), ["r.0.0.mca"]);
    }

    #[test]
    fn repairing_a_location_past_eof_preserves_the_old_state_until_commit() {
        let folder = Folder::new();
        let path = folder.0.join("r.0.0.mca");
        let mut header = vec![0; 2 * SECTOR];
        header[..4].copy_from_slice(&0x0000_0201_u32.to_be_bytes());
        fs::write(&path, header).unwrap();

        let chunks = [((0, 0), chunk(0, 0))];
        let chunks = borrowed(&chunks);
        let result = write_chunks_with(&folder.0, 0, 0, &chunks, &mut || {
            if fs::metadata(&path)?.len() > (2 * SECTOR) as u64 {
                Err(io::Error::other("interrupted repair"))
            } else {
                Ok(())
            }
        });
        assert!(result.is_err());
        assert!(read_chunk(&folder.0, 0, 0).is_err());

        write_chunks(&folder.0, 0, 0, &chunks).unwrap();
        assert_eq!(
            read_chunk(&folder.0, 0, 0).unwrap().as_ref(),
            Some(chunks[0].1)
        );
    }

    #[test]
    fn a_write_interrupted_at_any_step_leaves_the_old_or_the_new_chunks() {
        let generations = [generation(1), generation(2)];
        let template = Folder::new();
        write_chunks(&template.0, 0, 0, &borrowed(&generations[0])).unwrap();
        // A chunk the save does not write, which must read the same throughout.
        let bystander = versioned(9, 9, 1, false);
        write_chunks(&template.0, 0, 0, &borrowed(&[((9, 9), bystander.clone())])).unwrap();
        assert_eq!(
            file_names(&template.0),
            ["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
        );

        let mut new_from = None;
        for stop in 0.. {
            let folder = Folder::new();
            let dir = folder.0.join("region");
            fs::create_dir_all(&dir).unwrap();
            for name in file_names(&template.0) {
                fs::copy(template.0.join(&name), dir.join(&name)).unwrap();
            }

            let journal = dir.join("r.0.0.mca.journal");
            let mut steps = 0;
            // Whether the save reached its commit, which may be followed by the journal's removal.
            let mut committed = false;
            let result = write_chunks_with(&dir, 0, 0, &borrowed(&generations[1]), &mut || {
                committed |= journal.exists();
                steps += 1;
                if steps > stop {
                    Err(io::Error::other("crash"))
                } else {
                    Ok(())
                }
            });
            let new = committed || result.is_ok();
            let pending = journal.exists();
            if pending {
                assert!(read_chunk(&dir, 0, 0).is_err(), "stop {stop}");
            } else {
                // Before the commit and after the save, the region reads without any recovery.
                assert_eq!(
                    read_chunk(&dir, 3, 0).unwrap(),
                    Some(versioned(3, 0, 1 + i32::from(new), false)),
                    "stop {stop}"
                );
            }

            // Recovery happens either for the whole folder or when the region is next opened.
            if stop % 2 == 0 {
                let recovery = recover(&dir).unwrap();
                assert_eq!(recovery.completed.len(), usize::from(pending));
                assert_eq!(
                    file_names(&dir),
                    if new {
                        ["c.0.0.mcc", "c.1.0.mcc", "r.0.0.mca"]
                    } else {
                        ["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
                    },
                    "stop {stop}"
                );
            }
            let version = read_generation(&dir, &generations);
            assert_eq!(version == 2, new, "stop {stop}");
            match new_from {
                None if version == 2 => new_from = Some(stop),
                Some(_) => assert_eq!(version, 2, "stop {stop}: back to the old chunks"),
                None => {}
            }
            assert_eq!(read_chunk(&dir, 9, 9).unwrap().as_ref(), Some(&bystander));

            // Saving again leaves no trace of the interruption.
            let again = versioned(3, 0, 3, false);
            write_chunks(&dir, 0, 0, &borrowed(&[((3, 0), again.clone())])).unwrap();
            recover(&dir).unwrap();
            let expected: &[&str] = if version == 2 {
                &["c.0.0.mcc", "c.1.0.mcc", "r.0.0.mca"]
            } else {
                &["c.0.0.mcc", "c.2.0.mcc", "r.0.0.mca"]
            };
            assert_eq!(file_names(&dir), expected, "stop {stop}");
            assert_eq!(read_chunk(&dir, 3, 0).unwrap(), Some(again));
            assert_eq!(read_chunk(&dir, 9, 9).unwrap().as_ref(), Some(&bystander));
            layout(&dir.join("r.0.0.mca"));

            if result.is_ok() {
                assert!(new_from.unwrap() > 0, "every stop completed the save");
                break;
            }
        }
    }

    #[test]
    fn an_interrupted_entity_batch_leaves_both_regions_old_or_both_new() {
        let old = versioned(-1, 0, 1, false);
        let new = [
            ((-1, 0), versioned(-1, 0, 2, false)),
            ((0, 0), versioned(0, 0, 2, false)),
        ];
        for stop in 0.. {
            let folder = Folder::new();
            write_chunks(&folder.0, -1, 0, &[((-1, 0), &old)]).unwrap();
            let journal = folder.0.join(journal::ENTITY_BATCH);
            let mut remaining = stop;
            let mut committed = false;
            let result = write_entity_chunks_with(&folder.0, &borrowed(&new), &mut || {
                committed |= journal.exists();
                if remaining == 0 {
                    return Err(io::Error::other("crash"));
                }
                remaining -= 1;
                Ok(())
            });
            if journal.exists() {
                assert!(read_entity_chunk(&folder.0, -1, 0).is_err());
                assert!(read_entity_chunk(&folder.0, 0, 0).is_err());
            }
            recover(&folder.0).unwrap();
            assert_eq!(
                read_entity_chunk(&folder.0, -1, 0).unwrap().as_ref(),
                Some(if committed { &new[0].1 } else { &old }),
                "source after step {stop}",
            );
            assert_eq!(
                read_entity_chunk(&folder.0, 0, 0).unwrap().as_ref(),
                committed.then_some(&new[1].1),
                "destination after step {stop}",
            );
            assert_eq!(recover(&folder.0).unwrap(), Recovery::default());
            if result.is_ok() {
                assert!(committed);
                break;
            }
        }
    }

    #[test]
    fn recovery_discards_uncommitted_files_and_refuses_damaged_journals() {
        let folder = Folder::new();
        assert_eq!(
            recover(&folder.0.join("missing")).unwrap(),
            Recovery::default()
        );

        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        region.set_chunk(0, 0, &chunk(0, 0)).unwrap();
        region.save().unwrap();
        for name in [
            "r.0.0.mca.tmp",
            "c.5.5.mcc.tmp",
            "r.0.0.mca.journal.tmp",
            "r.0.0.mca.header.tmp",
        ] {
            fs::write(folder.0.join(name), b"staged").unwrap();
        }
        fs::write(folder.0.join("notes.tmp"), b"not ours").unwrap();
        let recovery = recover(&folder.0).unwrap();
        assert_eq!(recovery.completed, Vec::<PathBuf>::new());
        assert_eq!(recovery.discarded.len(), 4);
        assert_eq!(file_names(&folder.0), ["notes.tmp", "r.0.0.mca"]);

        // A journal Harpas cannot read stops the region from opening rather than being guessed at.
        fs::write(folder.0.join("r.0.0.mca.journal"), b"install r.0.0.mca\n").unwrap();
        for error in [
            Region::open(&folder.0, 0, 0).unwrap_err(),
            recover(&folder.0).unwrap_err(),
            read_chunk(&folder.0, 0, 0).unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn retry_in_the_same_region_removes_an_external_file_installed_during_recovery() {
        let folder = Folder::new();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        region.set_chunk(0, 0, &versioned(0, 0, 1, true)).unwrap();
        let committed = folder.0.join("r.0.0.mca.journal");
        let external = folder.0.join("c.0.0.mcc");
        assert!(
            region
                .save_with(&mut || {
                    if committed.exists() {
                        Err(io::Error::other("interrupted"))
                    } else {
                        Ok(())
                    }
                })
                .is_err()
        );
        assert!(committed.exists());
        assert!(!external.exists());
        let replacement = versioned(0, 0, 2, false);
        region.set_chunk(0, 0, &replacement).unwrap();
        region.save().unwrap();
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), Some(replacement));
        assert!(!external.exists());
        assert!(!committed.exists());
    }

    #[test]
    fn recovery_refuses_an_oversized_journal_or_an_incomplete_live_header() {
        let folder = Folder::new();
        let path = folder.0.join("r.0.0.mca.journal");
        fs::write(&path, vec![b'x'; 64 * 1024 + 1]).unwrap();
        assert!(
            recover(&folder.0)
                .unwrap_err()
                .to_string()
                .contains("oversized")
        );
        let live = folder.0.join("r.0.0.mca");
        fs::write(&live, [0; 100]).unwrap();
        for operation in ["header", "install"] {
            fs::write(
                &path,
                format!("harpas region journal 1\n{operation} r.0.0.mca\nend\n"),
            )
            .unwrap();
            assert!(
                recover(&folder.0)
                    .unwrap_err()
                    .to_string()
                    .contains("incomplete region header")
            );
            assert!(path.exists());
            assert_eq!(fs::read(&live).unwrap(), [0; 100]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacing_an_unreadable_external_chunk_unlinks_its_file() {
        let folder = Folder::new();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        region.set_chunk(0, 0, &versioned(0, 0, 1, true)).unwrap();
        region.save().unwrap();
        let external = folder.0.join("c.0.0.mcc");
        let target = folder.0.join("not-a-chunk");
        fs::rename(&external, &target).unwrap();
        std::os::unix::fs::symlink(&target, &external).unwrap();
        let mut region = Region::open(&folder.0, 0, 0).unwrap();
        assert!(region.chunk(0, 0).is_err());
        region.remove_chunk(0, 0);
        region.save().unwrap();
        assert_eq!(read_chunk(&folder.0, 0, 0).unwrap(), None);
        assert!(!external.exists());
        assert!(target.exists());
    }
}
