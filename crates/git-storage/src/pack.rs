//! Pack storage format (pure functions, no host calls; see docs/ARCHITECTURE.md "オブジェクトの保存形式").
//!
//! Each pushed chunk (one `git-receive-pack` request) is stored as up to three git packfiles split by object
//! type, plus one index:
//!
//! - `pack-<id>-commit.pack` … commits and tags
//! - `pack-<id>-tree.pack`   … trees
//! - `pack-<id>-blob.pack`   … blobs
//! - `pack-<id>.idx`         … object id → (pack, offset, type, size), see [`PackIndex`]
//!
//! `<id>` is the SHA-1 trailer of the received pack. The packs are real git packfiles (`PACK` v2 header,
//! SHA-1 trailer). The client's compressed entries and deltas are copied as they are; git only deltifies an
//! object against one of the same type, so splitting by type keeps every `OFS_DELTA` base in the same file
//! (only its offset is rewritten). `REF_DELTA` entries (thin packs) are stored resolved, as whole objects, so
//! every pack file is self-contained.
//!
//! Index files of several chunks are merged into one (`packs-<sha1>.idx`) so a lookup reads a bounded number
//! of index files. Object ids in an index are computed by the server from the object contents; nothing the
//! client declares is trusted.
//!
//! Drive stores the files as Latin-1 text ([`bytes_to_latin1`]): every byte is one character, so the file
//! size equals the byte size (Base64 would add 33%), and `Blob.getDataAsString("ISO-8859-1")` returns it
//! exactly.

use std::collections::BTreeMap;
use std::io::Write as IoWrite;

use gix_hash::{Kind as HashKind, ObjectId};
use gix_object::Kind as ObjectKind;
use gix_zlib::{Compression, Inflate, stream::deflate};

use crate::store::{MAX_OBJECT_BYTES, inflate_pack_entry};

/// Pack "parts" of a chunk, by object type.
pub const PART_COMMIT: u8 = 0;
pub const PART_TREE: u8 = 1;
pub const PART_BLOB: u8 = 2;
pub const PART_NAMES: [&str; 3] = ["commit", "tree", "blob"];

/// Charset passed to `Blob.setDataFromString` / `getDataAsString` for pack and index files.
pub const LATIN1_CHARSET: &str = "ISO-8859-1";

const INDEX_MAGIC: &[u8; 4] = b"GGPI";
const INDEX_VERSION: u8 = 1;
const INDEX_ENTRY_BYTES: usize = 20 + 4 + 1 + 1 + 4 + 4;

pub fn part_of(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Commit | ObjectKind::Tag => PART_COMMIT,
        ObjectKind::Tree => PART_TREE,
        ObjectKind::Blob => PART_BLOB,
    }
}

pub fn pack_file_name(chunk_id: &str, part: u8) -> String {
    format!("pack-{}-{}.pack", chunk_id, PART_NAMES[part as usize])
}

pub fn chunk_index_file_name(chunk_id: &str) -> String {
    format!("pack-{}.idx", chunk_id)
}

pub fn merged_index_file_name(index_bytes: &[u8]) -> String {
    let trailer = &index_bytes[index_bytes.len().saturating_sub(20)..];
    let hex: String = trailer.iter().map(|b| format!("{:02x}", b)).collect();
    format!("packs-{}.idx", hex)
}

pub fn is_index_file_name(name: &str) -> bool {
    (name.starts_with("pack-") || name.starts_with("packs-")) && name.ends_with(".idx")
}

pub fn is_pack_file_name(name: &str) -> bool {
    name.starts_with("pack-") && name.ends_with(".pack")
}

/// Bytes → Latin-1 string (byte `b` becomes `U+00bb`).
pub fn bytes_to_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// Latin-1 string → bytes. Fails on any character above `U+00FF` (the file was not written by us or was
/// read with the wrong charset).
pub fn latin1_to_bytes(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len());
    for c in text.chars() {
        let v = c as u32;
        if v > 0xff {
            return Err(format!("not a Latin-1 file (character U+{:04X})", v));
        }
        out.push(v as u8);
    }
    Ok(out)
}

fn sha1(data: &[u8]) -> Result<ObjectId, String> {
    let mut hasher = gix_hash::hasher(HashKind::Sha1);
    hasher.update(data);
    hasher
        .try_finalize()
        .map_err(|e| format!("SHA-1 calculation failed: {}", e))
}

fn type_number(kind: ObjectKind) -> u8 {
    match kind {
        ObjectKind::Commit => 1,
        ObjectKind::Tree => 2,
        ObjectKind::Blob => 3,
        ObjectKind::Tag => 4,
    }
}

fn kind_from_type_number(n: u8) -> Option<ObjectKind> {
    match n {
        1 => Some(ObjectKind::Commit),
        2 => Some(ObjectKind::Tree),
        3 => Some(ObjectKind::Blob),
        4 => Some(ObjectKind::Tag),
        _ => None,
    }
}

/// Pack entry header: 3-bit type and the (inflated) size as a little-endian base-128 varint.
fn encode_entry_header(type_num: u8, size: usize, out: &mut Vec<u8>) {
    let mut size = size;
    let mut byte = (type_num << 4) | (size & 0x0f) as u8;
    size >>= 4;
    while size > 0 {
        out.push(byte | 0x80);
        byte = (size & 0x7f) as u8;
        size >>= 7;
    }
    out.push(byte);
}

/// `OFS_DELTA` negative offset (git's big-endian varint with the "+1 per continuation" bias).
fn encode_ofs_offset(offset: usize, out: &mut Vec<u8>) {
    let mut buf = [0u8; 16];
    let mut pos = buf.len() - 1;
    let mut n = offset;
    buf[pos] = (n & 0x7f) as u8;
    n >>= 7;
    while n > 0 {
        n -= 1;
        pos -= 1;
        buf[pos] = 0x80 | (n & 0x7f) as u8;
        n >>= 7;
    }
    out.extend_from_slice(&buf[pos..]);
}

fn deflate_bytes(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut deflater = deflate::Write::new(Vec::new(), Compression::DEFAULT);
    deflater
        .write_all(data)
        .and_then(|()| deflater.flush())
        .map_err(|e| format!("zlib deflate error: {}", e))?;
    Ok(deflater.into_inner())
}

/// Where the base of a received entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryBase {
    /// A whole object (pack types 1-4): the entry is copied as it is.
    None,
    /// `OFS_DELTA` against the received entry with this index: copied, with its offset rewritten.
    Ofs(usize),
    /// `REF_DELTA`: stored resolved, as a whole object.
    Resolve,
}

/// One entry of a received pack, after the server unpacked and hashed it.
#[derive(Debug, Clone)]
pub struct ReceivedEntry {
    pub oid: ObjectId,
    /// Type of the resolved object.
    pub kind: ObjectKind,
    /// Size of the resolved object.
    pub size: usize,
    /// Entry start in the received pack.
    pub start: usize,
    /// End of the type/size header.
    pub header_end: usize,
    /// Start of the zlib data (after an `OFS_DELTA` offset or `REF_DELTA` base id).
    pub data_start: usize,
    /// End of the zlib data.
    pub data_end: usize,
    pub base: EntryBase,
}

/// One object of an index: where it is and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexEntry {
    pub oid: ObjectId,
    /// Position in [`PackIndex::chunks`].
    pub chunk: u32,
    pub part: u8,
    pub kind: ObjectKind,
    pub offset: u32,
    pub size: u32,
}

/// A stored pack file: its SHA-1 trailer and length (checked when it is read back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackInfo {
    pub trailer: ObjectId,
    pub len: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkInfo {
    pub id: String,
    pub packs: [Option<PackInfo>; 3],
}

/// Contents of an index file: the chunks it covers and their objects (sorted by object id).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackIndex {
    pub chunks: Vec<ChunkInfo>,
    pub entries: Vec<IndexEntry>,
}

/// The pack files and index of one received chunk.
pub struct SplitPack {
    pub packs: [Option<Vec<u8>>; 3],
    pub index: PackIndex,
}

/// Split a received pack by object type (see the module docs). `entries` are in pack order;
/// `resolved` must hold the body of every [`EntryBase::Resolve`] entry.
pub fn split_received_pack(
    chunk_id: &str,
    pack: &[u8],
    entries: &[ReceivedEntry],
    resolved: &BTreeMap<ObjectId, (ObjectKind, Vec<u8>)>,
) -> Result<SplitPack, String> {
    let mut bufs: [Vec<u8>; 3] = [vec![0u8; 12], vec![0u8; 12], vec![0u8; 12]];
    let mut counts = [0u32; 3];
    let mut placed: Vec<(u8, usize)> = Vec::with_capacity(entries.len());
    let mut index_entries: BTreeMap<ObjectId, IndexEntry> = BTreeMap::new();

    for (i, e) in entries.iter().enumerate() {
        let part = part_of(e.kind);
        let out = &mut bufs[part as usize];
        let offset = out.len();
        let slice = |a: usize, b: usize| {
            pack.get(a..b)
                .ok_or_else(|| format!("pack entry {} out of bounds", i))
        };
        match e.base {
            EntryBase::None => out.extend_from_slice(slice(e.start, e.data_end)?),
            EntryBase::Ofs(base) => {
                let &(base_part, base_offset) = placed
                    .get(base)
                    .filter(|_| base < i)
                    .ok_or_else(|| format!("pack entry {}: delta base {} not before it", i, base))?;
                if base_part != part {
                    return Err(format!("pack entry {}: delta base has another object type", i));
                }
                out.extend_from_slice(slice(e.start, e.header_end)?);
                encode_ofs_offset(offset - base_offset, out);
                out.extend_from_slice(slice(e.data_start, e.data_end)?);
            }
            EntryBase::Resolve => {
                let (kind, body) = resolved
                    .get(&e.oid)
                    .ok_or_else(|| format!("pack entry {}: resolved object missing", i))?;
                encode_entry_header(type_number(*kind), body.len(), out);
                out.extend_from_slice(&deflate_bytes(body)?);
            }
        }
        let offset32 = u32::try_from(offset).map_err(|_| "pack file larger than 4 GB".to_string())?;
        let size32 = u32::try_from(e.size).map_err(|_| "object larger than 4 GB".to_string())?;
        placed.push((part, offset));
        counts[part as usize] += 1;
        index_entries.entry(e.oid).or_insert(IndexEntry {
            oid: e.oid,
            chunk: 0,
            part,
            kind: e.kind,
            offset: offset32,
            size: size32,
        });
    }

    let mut packs: [Option<Vec<u8>>; 3] = [None, None, None];
    let mut infos: [Option<PackInfo>; 3] = [None, None, None];
    for part in 0..3 {
        if counts[part] == 0 {
            continue;
        }
        let mut buf = std::mem::take(&mut bufs[part]);
        buf[0..4].copy_from_slice(b"PACK");
        buf[4..8].copy_from_slice(&2u32.to_be_bytes());
        buf[8..12].copy_from_slice(&counts[part].to_be_bytes());
        let trailer = sha1(&buf)?;
        buf.extend_from_slice(trailer.as_bytes());
        let len = u32::try_from(buf.len()).map_err(|_| "pack file larger than 4 GB".to_string())?;
        infos[part] = Some(PackInfo { trailer, len });
        packs[part] = Some(buf);
    }

    Ok(SplitPack {
        packs,
        index: PackIndex {
            chunks: vec![ChunkInfo {
                id: chunk_id.to_string(),
                packs: infos,
            }],
            entries: index_entries.into_values().collect(),
        },
    })
}

/// Serialize an index (binary; ends with the SHA-1 of everything before it).
pub fn encode_index(index: &PackIndex) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(64 + index.chunks.len() * 80 + index.entries.len() * INDEX_ENTRY_BYTES);
    out.extend_from_slice(INDEX_MAGIC);
    out.push(INDEX_VERSION);
    out.extend_from_slice(&(index.chunks.len() as u32).to_be_bytes());
    for chunk in &index.chunks {
        let id = chunk.id.as_bytes();
        let id_len = u8::try_from(id.len()).map_err(|_| "chunk id too long".to_string())?;
        out.push(id_len);
        out.extend_from_slice(id);
        for info in &chunk.packs {
            match info {
                Some(p) => {
                    out.push(1);
                    out.extend_from_slice(p.trailer.as_bytes());
                    out.extend_from_slice(&p.len.to_be_bytes());
                }
                None => out.push(0),
            }
        }
    }
    out.extend_from_slice(&(index.entries.len() as u32).to_be_bytes());
    for e in &index.entries {
        out.extend_from_slice(e.oid.as_bytes());
        out.extend_from_slice(&e.chunk.to_be_bytes());
        out.push(e.part);
        out.push(type_number(e.kind));
        out.extend_from_slice(&e.offset.to_be_bytes());
        out.extend_from_slice(&e.size.to_be_bytes());
    }
    let trailer = sha1(&out)?;
    out.extend_from_slice(trailer.as_bytes());
    Ok(out)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.data.len());
        let end = end.ok_or_else(|| "truncated pack index".to_string())?;
        let s = &self.data[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn oid(&mut self) -> Result<ObjectId, String> {
        ObjectId::try_from(self.take(20)?).map_err(|e| format!("bad object id in pack index: {}", e))
    }
}

/// Parse and verify an index written by [`encode_index`].
pub fn decode_index(data: &[u8]) -> Result<PackIndex, String> {
    if data.len() < 4 + 1 + 4 + 4 + 20 || &data[..4] != INDEX_MAGIC {
        return Err("not a pack index file".to_string());
    }
    let body_len = data.len() - 20;
    let expected = ObjectId::try_from(&data[body_len..]).map_err(|e| e.to_string())?;
    if sha1(&data[..body_len])? != expected {
        return Err("pack index checksum mismatch (file is damaged)".to_string());
    }
    let mut r = Reader {
        data: &data[..body_len],
        pos: 4,
    };
    let version = r.u8()?;
    if version != INDEX_VERSION {
        return Err(format!("unsupported pack index version {}", version));
    }
    let chunk_count = r.u32()? as usize;
    if chunk_count > body_len {
        return Err("pack index chunk count out of range".to_string());
    }
    let mut chunks = Vec::with_capacity(chunk_count);
    for _ in 0..chunk_count {
        let id_len = r.u8()? as usize;
        let id = std::str::from_utf8(r.take(id_len)?)
            .ok()
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .ok_or_else(|| "bad chunk id in pack index".to_string())?
            .to_string();
        let mut packs: [Option<PackInfo>; 3] = [None, None, None];
        for slot in packs.iter_mut() {
            if r.u8()? == 1 {
                let trailer = r.oid()?;
                let len = r.u32()?;
                *slot = Some(PackInfo { trailer, len });
            }
        }
        chunks.push(ChunkInfo { id, packs });
    }
    let entry_count = r.u32()? as usize;
    if entry_count.checked_mul(INDEX_ENTRY_BYTES) != Some(body_len - r.pos) {
        return Err("pack index entry count does not match its size".to_string());
    }
    let mut entries = Vec::with_capacity(entry_count);
    for _ in 0..entry_count {
        let oid = r.oid()?;
        let chunk = r.u32()?;
        let part = r.u8()?;
        let kind = kind_from_type_number(r.u8()?).ok_or_else(|| "bad object type in pack index".to_string())?;
        let offset = r.u32()?;
        let size = r.u32()?;
        let present = chunks
            .get(chunk as usize)
            .and_then(|c| c.packs.get(part as usize))
            .is_some_and(|p| p.is_some());
        if !present || part_of(kind) != part {
            return Err("pack index entry refers to a missing pack".to_string());
        }
        entries.push(IndexEntry {
            oid,
            chunk,
            part,
            kind,
            offset,
            size,
        });
    }
    Ok(PackIndex { chunks, entries })
}

/// Merge indexes into one (chunks deduplicated by id; the first entry of an object wins).
pub fn merge_indexes(indexes: Vec<PackIndex>) -> PackIndex {
    let mut chunks: Vec<ChunkInfo> = Vec::new();
    let mut chunk_pos: BTreeMap<String, u32> = BTreeMap::new();
    let mut entries: BTreeMap<ObjectId, IndexEntry> = BTreeMap::new();
    for index in indexes {
        let remap: Vec<u32> = index
            .chunks
            .into_iter()
            .map(|c| {
                *chunk_pos.entry(c.id.clone()).or_insert_with(|| {
                    chunks.push(c);
                    (chunks.len() - 1) as u32
                })
            })
            .collect();
        for mut e in index.entries {
            e.chunk = remap[e.chunk as usize];
            entries.entry(e.oid).or_insert(e);
        }
    }
    PackIndex {
        chunks,
        entries: entries.into_values().collect(),
    }
}

/// Check a pack file read back from storage against its index record.
pub fn verify_pack(data: &[u8], info: &PackInfo) -> Result<(), String> {
    if data.len() != info.len as usize || data.len() < 32 || &data[..4] != b"PACK" {
        return Err(format!(
            "pack file has {} bytes, expected {} (file is damaged)",
            data.len(),
            info.len
        ));
    }
    let body_len = data.len() - 20;
    if &data[body_len..] != info.trailer.as_bytes() || sha1(&data[..body_len])? != info.trailer {
        return Err("pack file checksum mismatch (file is damaged)".to_string());
    }
    Ok(())
}

struct EntryHeader {
    type_num: u8,
    size: usize,
    data_start: usize,
    /// Absolute offset of the base (`OFS_DELTA`).
    base_offset: Option<usize>,
}

fn parse_entry_header(pack: &[u8], offset: usize) -> Result<EntryHeader, String> {
    let end = pack.len().saturating_sub(20);
    let mut pos = offset;
    let byte = |pos: &mut usize| -> Result<u8, String> {
        if *pos >= end {
            return Err(format!("truncated pack entry at offset {}", offset));
        }
        let b = pack[*pos];
        *pos += 1;
        Ok(b)
    };
    let first = byte(&mut pos)?;
    let type_num = (first >> 4) & 0x07;
    let mut size = (first & 0x0f) as usize;
    let mut shift = 4u32;
    let mut b = first;
    while b & 0x80 != 0 {
        b = byte(&mut pos)?;
        if shift > 56 {
            return Err("pack entry size overflow".to_string());
        }
        size |= ((b & 0x7f) as usize) << shift;
        shift += 7;
    }
    if size > MAX_OBJECT_BYTES {
        return Err(format!("pack entry too large ({} bytes)", size));
    }
    let base_offset = if type_num == 6 {
        let mut b = byte(&mut pos)?;
        let mut neg = (b & 0x7f) as usize;
        while b & 0x80 != 0 {
            b = byte(&mut pos)?;
            neg = neg
                .checked_add(1)
                .and_then(|v| v.checked_mul(128))
                .ok_or_else(|| "OFS_DELTA offset overflow".to_string())?
                | (b & 0x7f) as usize;
        }
        Some(
            offset
                .checked_sub(neg)
                .filter(|_| neg > 0)
                .ok_or_else(|| "OFS_DELTA offset out of range".to_string())?,
        )
    } else {
        None
    };
    Ok(EntryHeader {
        type_num,
        size,
        data_start: pos,
        base_offset,
    })
}

/// Recently resolved objects by `(pack key, offset)`, so a delta chain is resolved once per request even
/// when many objects share its bases. Bounded; cleared when full.
pub struct BaseCache {
    map: BTreeMap<(u64, usize), (ObjectKind, Vec<u8>)>,
    bytes: usize,
    cap: usize,
}

impl BaseCache {
    pub fn new(cap: usize) -> Self {
        Self {
            map: BTreeMap::new(),
            bytes: 0,
            cap,
        }
    }

    fn get(&self, key: (u64, usize)) -> Option<&(ObjectKind, Vec<u8>)> {
        self.map.get(&key)
    }

    fn put(&mut self, key: (u64, usize), kind: ObjectKind, data: &[u8]) {
        if data.len() > self.cap / 4 || self.map.contains_key(&key) {
            return;
        }
        if self.bytes + data.len() > self.cap {
            self.map.clear();
            self.bytes = 0;
        }
        self.bytes += data.len();
        self.map.insert(key, (kind, data.to_vec()));
    }
}

/// Read the object at `offset` of a stored pack (resolving `OFS_DELTA` chains). `pack_key` identifies the
/// pack in `cache`.
pub fn read_pack_object(
    pack: &[u8],
    pack_key: u64,
    offset: usize,
    cache: &mut BaseCache,
) -> Result<(ObjectKind, Vec<u8>), String> {
    // Walk back to a whole object (or a cached result); offsets strictly decrease, so this terminates.
    let mut chain: Vec<(usize, EntryHeader)> = Vec::new();
    let mut at = offset;
    let (kind, mut data) = loop {
        if let Some((kind, data)) = cache.get((pack_key, at)) {
            break (*kind, data.clone());
        }
        let header = parse_entry_header(pack, at)?;
        match (header.type_num, header.base_offset) {
            (6, Some(base)) => {
                chain.push((at, header));
                at = base;
            }
            (n, _) => {
                let kind = kind_from_type_number(n)
                    .ok_or_else(|| format!("unsupported entry type {} in stored pack", n))?;
                let mut inflate = Inflate::default();
                let end = pack.len() - 20;
                let (data, _) = inflate_pack_entry(&mut inflate, &pack[header.data_start..end], header.size)?;
                if !chain.is_empty() {
                    cache.put((pack_key, at), kind, &data);
                }
                break (kind, data);
            }
        }
    };
    let mut inflate = Inflate::default();
    let end = pack.len() - 20;
    while let Some((at, header)) = chain.pop() {
        let (delta, _) = inflate_pack_entry(&mut inflate, &pack[header.data_start..end], header.size)?;
        data = apply_git_delta(&data, &delta)?;
        if !chain.is_empty() {
            cache.put((pack_key, at), kind, &data);
        }
    }
    Ok((kind, data))
}

/// Read one byte from `data` at `*pos` with bounds checking.
#[inline]
pub fn read_delta_byte(data: &[u8], pos: &mut usize) -> Result<u8, String> {
    let b = *data
        .get(*pos)
        .ok_or_else(|| "unexpected EOF in delta copy instruction".to_string())?;
    *pos += 1;
    Ok(b)
}

/// Apply a git delta (`copy` / `insert` instructions) to `base`.
pub fn apply_git_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let src_size = read_delta_varint(delta, &mut pos)?;
    if src_size != base.len() {
        return Err(format!(
            "delta base size mismatch: expected {}, got {}",
            src_size,
            base.len()
        ));
    }
    let dst_size = read_delta_varint(delta, &mut pos)?;
    if dst_size > MAX_OBJECT_BYTES {
        return Err(format!(
            "delta result too large ({} bytes, limit {} bytes)",
            dst_size, MAX_OBJECT_BYTES
        ));
    }
    let mut out = Vec::with_capacity(dst_size);

    while pos < delta.len() {
        let cmd = delta[pos];
        pos += 1;
        if cmd & 0x80 != 0 {
            let mut cp_off = 0usize;
            let mut cp_size = 0usize;
            for (bit, shift) in [(0x01u8, 0u32), (0x02, 8), (0x04, 16), (0x08, 24)] {
                if cmd & bit != 0 {
                    cp_off |= (read_delta_byte(delta, &mut pos)? as usize) << shift;
                }
            }
            for (bit, shift) in [(0x10u8, 0u32), (0x20, 8), (0x40, 16)] {
                if cmd & bit != 0 {
                    cp_size |= (read_delta_byte(delta, &mut pos)? as usize) << shift;
                }
            }
            if cp_size == 0 {
                cp_size = 0x10000;
            }
            let cp_end = cp_off
                .checked_add(cp_size)
                .filter(|&end| end <= base.len())
                .ok_or_else(|| "delta copy out of bounds".to_string())?;
            if out.len() + cp_size > dst_size {
                return Err("delta result exceeds declared size".to_string());
            }
            out.extend_from_slice(&base[cp_off..cp_end]);
        } else if cmd != 0 {
            let len = cmd as usize;
            if pos + len > delta.len() {
                return Err("delta literal insert out of bounds".to_string());
            }
            if out.len() + len > dst_size {
                return Err("delta result exceeds declared size".to_string());
            }
            out.extend_from_slice(&delta[pos..pos + len]);
            pos += len;
        } else {
            return Err("invalid delta opcode 0".to_string());
        }
    }

    if out.len() != dst_size {
        return Err(format!(
            "delta result size mismatch: expected {}, got {}",
            dst_size,
            out.len()
        ));
    }
    Ok(out)
}

pub fn read_delta_varint(data: &[u8], pos: &mut usize) -> Result<usize, String> {
    let mut val = 0usize;
    let mut shift = 0u32;
    loop {
        if *pos >= data.len() {
            return Err("unexpected EOF reading delta varint".to_string());
        }
        if shift >= usize::BITS {
            return Err("delta varint overflow".to_string());
        }
        let b = data[*pos];
        *pos += 1;
        val |= ((b & 0x7f) as usize) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid_of(kind: ObjectKind, body: &[u8]) -> ObjectId {
        gix_object::compute_hash(HashKind::Sha1, kind, body).unwrap()
    }

    /// Delta that copies all of `base` and appends `tail` (tail <= 127 bytes).
    fn append_delta(base: &[u8], tail: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        for mut n in [base.len(), base.len() + tail.len()] {
            loop {
                let b = (n & 0x7f) as u8;
                n >>= 7;
                if n == 0 {
                    d.push(b);
                    break;
                }
                d.push(b | 0x80);
            }
        }
        // copy offset 0, size base.len() (<= 0xffff here)
        d.push(0x80 | 0x10 | 0x20);
        d.push((base.len() & 0xff) as u8);
        d.push((base.len() >> 8) as u8);
        d.push(tail.len() as u8);
        d.extend_from_slice(tail);
        d
    }

    struct Built {
        pack: Vec<u8>,
        entries: Vec<ReceivedEntry>,
        resolved: BTreeMap<ObjectId, (ObjectKind, Vec<u8>)>,
        objects: Vec<(ObjectId, ObjectKind, Vec<u8>)>,
    }

    /// A received pack mixing whole objects, OFS_DELTA chains (blob and tree) and a REF_DELTA.
    fn build_received() -> Built {
        let blob1 = b"line one\nline two\nline three\n".repeat(20);
        let mut blob2 = blob1.clone();
        blob2.extend_from_slice(b"four\n");
        let mut blob3 = blob2.clone();
        blob3.extend_from_slice(b"five\n");
        let tree1 = {
            let mut t = b"100644 a.txt\0".to_vec();
            t.extend_from_slice(oid_of(ObjectKind::Blob, &blob1).as_bytes());
            t
        };
        let mut tree2 = tree1.clone();
        tree2.extend_from_slice(b"100644 b.txt\0");
        tree2.extend_from_slice(oid_of(ObjectKind::Blob, &blob2).as_bytes());
        let commit = format!(
            "tree {}\nauthor a <a@x> 1 +0000\ncommitter a <a@x> 1 +0000\n\nmsg\n",
            oid_of(ObjectKind::Tree, &tree2).to_hex()
        )
        .into_bytes();
        let blob4 = b"resolved from outside\n".to_vec();

        let mut pack = Vec::new();
        pack.extend_from_slice(b"PACK");
        pack.extend_from_slice(&2u32.to_be_bytes());
        pack.extend_from_slice(&7u32.to_be_bytes());
        let mut entries = Vec::new();
        let mut objects = Vec::new();
        let mut resolved = BTreeMap::new();

        let mut whole = |pack: &mut Vec<u8>, entries: &mut Vec<ReceivedEntry>, kind: ObjectKind, body: &[u8]| {
            let start = pack.len();
            encode_entry_header(type_number(kind), body.len(), pack);
            let header_end = pack.len();
            pack.extend_from_slice(&deflate_bytes(body).unwrap());
            entries.push(ReceivedEntry {
                oid: oid_of(kind, body),
                kind,
                size: body.len(),
                start,
                header_end,
                data_start: header_end,
                data_end: pack.len(),
                base: EntryBase::None,
            });
            objects.push((oid_of(kind, body), kind, body.to_vec()));
        };
        whole(&mut pack, &mut entries, ObjectKind::Blob, &blob1); // 0
        whole(&mut pack, &mut entries, ObjectKind::Tree, &tree1); // 1
        whole(&mut pack, &mut entries, ObjectKind::Commit, &commit); // 2

        let ofs = |pack: &mut Vec<u8>, entries: &mut Vec<ReceivedEntry>, base_idx: usize, kind: ObjectKind, base: &[u8], target: &[u8]| {
            let delta = append_delta(base, &target[base.len()..]);
            let start = pack.len();
            encode_entry_header(6, delta.len(), pack);
            let header_end = pack.len();
            encode_ofs_offset(start - entries[base_idx].start, pack);
            let data_start = pack.len();
            pack.extend_from_slice(&deflate_bytes(&delta).unwrap());
            entries.push(ReceivedEntry {
                oid: oid_of(kind, target),
                kind,
                size: target.len(),
                start,
                header_end,
                data_start,
                data_end: pack.len(),
                base: EntryBase::Ofs(base_idx),
            });
        };
        ofs(&mut pack, &mut entries, 0, ObjectKind::Blob, &blob1, &blob2); // 3
        ofs(&mut pack, &mut entries, 3, ObjectKind::Blob, &blob2, &blob3); // 4 (chain of 2)
        ofs(&mut pack, &mut entries, 1, ObjectKind::Tree, &tree1, &tree2); // 5
        objects.push((oid_of(ObjectKind::Blob, &blob2), ObjectKind::Blob, blob2.clone()));
        objects.push((oid_of(ObjectKind::Blob, &blob3), ObjectKind::Blob, blob3.clone()));
        objects.push((oid_of(ObjectKind::Tree, &tree2), ObjectKind::Tree, tree2.clone()));

        // REF_DELTA against an object outside the pack: only positions matter for splitting.
        let start = pack.len();
        let fake_delta = b"xx".to_vec();
        encode_entry_header(7, fake_delta.len(), &mut pack);
        let header_end = pack.len();
        pack.extend_from_slice(oid_of(ObjectKind::Blob, b"elsewhere").as_bytes());
        let data_start = pack.len();
        pack.extend_from_slice(&deflate_bytes(&fake_delta).unwrap());
        let oid4 = oid_of(ObjectKind::Blob, &blob4);
        entries.push(ReceivedEntry {
            oid: oid4,
            kind: ObjectKind::Blob,
            size: blob4.len(),
            start,
            header_end,
            data_start,
            data_end: pack.len(),
            base: EntryBase::Resolve,
        });
        resolved.insert(oid4, (ObjectKind::Blob, blob4.clone()));
        objects.push((oid4, ObjectKind::Blob, blob4));

        let trailer = sha1(&pack).unwrap();
        pack.extend_from_slice(trailer.as_bytes());
        Built {
            pack,
            entries,
            resolved,
            objects,
        }
    }

    #[test]
    fn split_pack_round_trips_every_object() {
        let b = build_received();
        let split = split_received_pack("abc", &b.pack, &b.entries, &b.resolved).unwrap();
        let encoded = encode_index(&split.index).unwrap();
        let index = decode_index(&encoded).unwrap();
        assert_eq!(index, split.index);
        assert_eq!(index.entries.len(), b.objects.len());
        let mut cache = BaseCache::new(1 << 20);
        for (oid, kind, body) in &b.objects {
            let e = index.entries.iter().find(|e| e.oid == *oid).expect("indexed");
            assert_eq!(e.kind, *kind);
            assert_eq!(e.size as usize, body.len());
            let pack = split.packs[e.part as usize].as_ref().unwrap();
            verify_pack(pack, index.chunks[0].packs[e.part as usize].as_ref().unwrap()).unwrap();
            let (k, data) = read_pack_object(pack, e.part as u64, e.offset as usize, &mut cache).unwrap();
            assert_eq!((k, &data), (*kind, body), "{}", oid);
        }
        // Commits / trees / blobs land in their own packs.
        let counts: Vec<u32> = split
            .packs
            .iter()
            .map(|p| u32::from_be_bytes(p.as_ref().unwrap()[8..12].try_into().unwrap()))
            .collect();
        assert_eq!(counts, vec![1, 2, 4]);
    }

    #[test]
    fn damaged_files_are_rejected() {
        let b = build_received();
        let split = split_received_pack("abc", &b.pack, &b.entries, &b.resolved).unwrap();
        let mut encoded = encode_index(&split.index).unwrap();
        encoded[10] ^= 1;
        assert!(decode_index(&encoded).is_err());
        let mut pack = split.packs[2].clone().unwrap();
        let info = split.index.chunks[0].packs[2].unwrap();
        pack[20] ^= 1;
        assert!(verify_pack(&pack, &info).is_err());
        assert!(verify_pack(&pack[..pack.len() - 1], &info).is_err());
    }

    #[test]
    fn merge_renumbers_chunks_and_dedupes() {
        let b = build_received();
        let a = split_received_pack("aaa", &b.pack, &b.entries, &b.resolved).unwrap().index;
        let c = split_received_pack("ccc", &b.pack, &b.entries[..3], &b.resolved).unwrap().index;
        let merged = merge_indexes(vec![c.clone(), a.clone(), c]);
        assert_eq!(merged.chunks.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["ccc", "aaa"]);
        assert_eq!(merged.entries.len(), a.entries.len());
        let blob4 = b.entries[6].oid;
        assert_eq!(merged.entries.iter().find(|e| e.oid == blob4).unwrap().chunk, 1);
        assert_eq!(decode_index(&encode_index(&merged).unwrap()).unwrap(), merged);
    }

    #[test]
    fn latin1_round_trips_all_bytes() {
        let bytes: Vec<u8> = (0..=255u8).collect();
        let text = bytes_to_latin1(&bytes);
        assert_eq!(text.chars().count(), 256);
        assert_eq!(latin1_to_bytes(&text).unwrap(), bytes);
        assert!(latin1_to_bytes("\u{3042}").is_err());
    }

    #[test]
    fn ofs_offset_encoding_matches_git() {
        for n in [1usize, 127, 128, 16511, 16512, 1 << 30] {
            let mut out = Vec::new();
            encode_ofs_offset(n, &mut out);
            let mut pos = 0;
            let mut b = out[pos];
            pos += 1;
            let mut v = (b & 0x7f) as usize;
            while b & 0x80 != 0 {
                b = out[pos];
                pos += 1;
                v = ((v + 1) << 7) | (b & 0x7f) as usize;
            }
            assert_eq!((v, pos), (n, out.len()));
        }
    }
}
