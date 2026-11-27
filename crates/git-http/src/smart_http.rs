//! Git Smart HTTP endpoints: ref advertisement, upload-pack and receive-pack (PACK unpacking).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

use gix_hash::{Kind as HashKind, ObjectId};
use gix_object::{Kind as ObjectKind, ObjectRef, bstr::ByteSlice};
use gix_packetline::{
    Channel, PacketLineRef,
    blocking_io::{StreamingPeekableIter, encode as pkt_encode},
};
use gix_zlib::Inflate;

use gas_git_storage::*;

use crate::wit::gas::lock_service::gas_lock_service;
use gas_git_auth::{Access, RefChange};


/// Handle `GET /<project_name>.git/info/refs?service=git-upload-pack` or `git-receive-pack`.
/// The advertisement itself is built by [`crate::upload_pack::advertise_refs`].
pub fn handle_info_refs(service: &str, project_name: &str) -> Result<Vec<u8>, String> {
    if service != "git-upload-pack" && service != "git-receive-pack" {
        return Err(format!(
            "Unsupported Git Smart HTTP service '{}': expected 'git-upload-pack' or 'git-receive-pack'",
            service
        ));
    }
    let mut store = GasGitStore::open(project_name)?;
    let refs = store.list_refs();
    let head_sym = store
        .head_symref()
        .unwrap_or_else(|| DEFAULT_BRANCH.to_string());
    let head_oid = store.resolve_ref("HEAD");
    crate::upload_pack::advertise_refs(&mut store, service, &head_sym, head_oid, &refs)
}

/// Handle `POST /<project_name>.git/git-upload-pack` (`git fetch`, `git clone`, `git pull`).
/// Negotiation, shallow handling, delta compression and `include-tag` live in [`crate::upload_pack`].
pub fn handle_upload_pack(req_body: &[u8], project_name: &str) -> Result<Vec<u8>, String> {
    let mut store = GasGitStore::open(project_name)?;
    let refs = store.list_refs();
    crate::upload_pack::handle_upload_pack_request(&mut store, &refs, req_body)
}

#[derive(Debug)]
pub(crate) struct RefUpdateCommand {
    old_oid: ObjectId,
    new_oid: ObjectId,
    ref_name: String,
}

/// Validate one `git-receive-pack` command.
/// Returns `Ok(true)` if the ref must be written, `Ok(false)` for an accepted no-op, or `Err(reason)`.
pub(crate) fn validate_ref_update(
    store: &mut GasGitStore,
    cmd: &RefUpdateCommand,
    unpack_ok: bool,
) -> Result<bool, String> {
    if !unpack_ok {
        return Err("unpacker failed".to_string());
    }
    if !cmd.ref_name.starts_with("refs/") {
        return Err("refusing to update refs outside refs/".to_string());
    }
    gix_validate::reference::name(cmd.ref_name.as_bytes().as_bstr())
        .map_err(|e| format!("invalid refname ({})", e))?;

    let null = ObjectId::null(HashKind::Sha1);
    let current_oid = store.resolve_ref(&cmd.ref_name).unwrap_or(null);
    if current_oid != cmd.old_oid {
        // `git-remote-gas` sends `old == new` no-op commands between multi-chunk uploads.
        if cmd.old_oid == cmd.new_oid && current_oid == cmd.new_oid {
            return Ok(false);
        }
        return Err(if current_oid.is_null() {
            format!("stale info (ref does not exist, expected {})", cmd.old_oid.to_hex())
        } else if cmd.old_oid.is_null() {
            format!("already exists (current {})", current_oid.to_hex())
        } else {
            format!(
                "stale info (current {} != expected {})",
                current_oid.to_hex(),
                cmd.old_oid.to_hex()
            )
        });
    }
    if cmd.new_oid == current_oid {
        return Ok(false);
    }
    if !cmd.new_oid.is_null() && !store.has_object(&cmd.new_oid) {
        return Err(format!("missing object {}", cmd.new_oid.to_hex()));
    }
    Ok(true)
}

/// Commits visited at most when deciding whether an update is a fast-forward (beyond that it counts as a force
/// push, which only matters on protected branches).
const MAX_ANCESTRY_WALK: usize = 50_000;

/// Parents of a commit object (`None` if `oid` is not a stored commit).
fn commit_parents(store: &mut GasGitStore, oid: &ObjectId) -> Option<Vec<ObjectId>> {
    let (kind, body) = store.read_raw_object(oid).ok()??;
    if kind != ObjectKind::Commit {
        return None;
    }
    let mut parents = Vec::new();
    for line in body.split(|b| *b == b'\n') {
        if line.is_empty() {
            break;
        }
        if let Some(hex) = line.strip_prefix(b"parent ") {
            parents.push(ObjectId::from_hex(hex).ok()?);
        }
    }
    Some(parents)
}

/// Whether `ancestor` is reachable from `descendant` through parent links.
pub(crate) fn is_ancestor(store: &mut GasGitStore, ancestor: &ObjectId, descendant: &ObjectId) -> bool {
    let mut seen: BTreeSet<ObjectId> = BTreeSet::new();
    let mut queue = vec![*descendant];
    while let Some(oid) = queue.pop() {
        if oid == *ancestor {
            return true;
        }
        if !seen.insert(oid) {
            continue;
        }
        if seen.len() > MAX_ANCESTRY_WALK {
            return false;
        }
        if let Some(parents) = commit_parents(store, &oid) {
            queue.extend(parents);
        }
    }
    false
}

/// Access check of one accepted ref update: fork namespaces, branch protection, and never deleting the branch
/// `HEAD` points to.
fn authorize_ref_update(store: &mut GasGitStore, access: &Access, repo: &str, cmd: &RefUpdateCommand) -> Result<(), String> {
    let change = if cmd.old_oid.is_null() {
        RefChange::Create
    } else if cmd.new_oid.is_null() {
        if store.head_symref().as_deref() == Some(cmd.ref_name.as_str()) {
            return Err("refusing to delete the current branch (HEAD)".to_string());
        }
        RefChange::Delete
    } else {
        // The ancestry walk is only needed when a force push would be refused.
        if access.check_ref_update(repo, &cmd.ref_name, RefChange::Force).is_ok() {
            return Ok(());
        }
        if is_ancestor(store, &cmd.old_oid, &cmd.new_oid) { RefChange::FastForward } else { RefChange::Force }
    };
    access.check_ref_update(repo, &cmd.ref_name, change)
}

/// Maximum time to wait for the script-wide push lock before rejecting a concurrent push.
pub(crate) const RECEIVE_PACK_LOCK_TIMEOUT_MS: i32 = 30_000;

/// RAII guard that releases the GAS script lock on every exit path (including early `?` returns).
pub(crate) struct ScriptLockGuard {
    lock: crate::wit::gas::lock_service::gas_lock::GasLock,
}

impl ScriptLockGuard {
    fn acquire(timeout_ms: i32) -> Result<Self, String> {
        let lock = gas_lock_service::get_script_lock();
        if lock.try_lock(timeout_ms) {
            Ok(Self { lock })
        } else {
            Err(format!(
                "Another push is in progress (could not acquire lock within {} ms); please retry",
                timeout_ms
            ))
        }
    }
}

impl Drop for ScriptLockGuard {
    fn drop(&mut self) {
        self.lock.release_lock();
    }
}

/// Handle `POST /<project_name>.git/git-receive-pack` (`git push`).
///
/// `access` has already passed [`Access::check_write`]; every ref update is additionally checked against fork
/// namespaces and branch protection, and refused ones are reported per ref (`ng <ref> <reason>`).
pub fn handle_receive_pack(req_body: &[u8], project_name: &str, access: &Access) -> Result<Vec<u8>, String> {
    // Serialize pushes: without the lock two concurrent pushes could both pass the
    // compare-and-swap check below and silently overwrite each other's ref updates.
    let _lock = ScriptLockGuard::acquire(RECEIVE_PACK_LOCK_TIMEOUT_MS)?;

    let mut store = GasGitStore::open(project_name)?;

    let mut commands: Vec<RefUpdateCommand> = Vec::new();
    let mut client_caps: BTreeSet<String> = BTreeSet::new();

    let mut cursor = Cursor::new(req_body);
    {
        let mut reader = StreamingPeekableIter::new(&mut cursor, &[PacketLineRef::Flush], false);
        while let Some(line_res) = reader.read_line() {
            let pkt = match line_res {
                Ok(Ok(p)) => p,
                Ok(Err(e)) => return Err(format!("receive-pack decode error: {}", e)),
                Err(e) => return Err(format!("receive-pack io error: {}", e)),
            };
            if let Some(slice) = pkt.as_slice() {
                let slice = slice.strip_suffix(b"\n").unwrap_or(slice);
                let (cmd_part, cap_part) = match slice.find_byte(0) {
                    Some(nul_idx) => (&slice[..nul_idx], Some(&slice[nul_idx + 1..])),
                    None => (slice, None),
                };
                if let Some(caps_bytes) = cap_part {
                    for cap in String::from_utf8_lossy(caps_bytes).split_whitespace() {
                        client_caps.insert(cap.to_string());
                    }
                }
                let cmd_str = String::from_utf8_lossy(cmd_part);
                let mut parts = cmd_str.split_whitespace();
                if let (Some(old_hex), Some(new_hex), Some(ref_name)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    let old_oid = ObjectId::from_hex(old_hex.as_bytes())
                        .map_err(|e| format!("Invalid old OID '{}': {}", old_hex, e))?;
                    let new_oid = ObjectId::from_hex(new_hex.as_bytes())
                        .map_err(|e| format!("Invalid new OID '{}': {}", new_hex, e))?;
                    commands.push(RefUpdateCommand {
                        old_oid,
                        new_oid,
                        ref_name: ref_name.to_string(),
                    });
                }
            }
        }
    }

    let pack_offset = cursor.position() as usize;
    let pack_slice = if pack_offset <= req_body.len() {
        &req_body[pack_offset..]
    } else {
        &[]
    };

    let unpack_status = if !pack_slice.is_empty() {
        match unpack_pack_v2(pack_slice, &mut store) {
            Ok(_count) => "unpack ok".to_string(),
            Err(err) => format!("unpack {}", err),
        }
    } else {
        "unpack ok".to_string()
    };

    let unpack_ok = unpack_status == "unpack ok";
    let atomic = client_caps.contains("atomic");

    // Phase 1: validate every command against the current refs (compare-and-swap semantics,
    // identical to `git receive-pack`: `old_oid` must equal the ref's current value, where the
    // null OID means "ref must not exist").
    let mut verdicts: Vec<Result<bool, String>> = Vec::with_capacity(commands.len());
    for cmd in &commands {
        let verdict = match validate_ref_update(&mut store, cmd, unpack_ok) {
            Ok(true) => authorize_ref_update(&mut store, access, project_name, cmd).map(|()| true),
            other => other,
        };
        verdicts.push(verdict);
    }
    if atomic && verdicts.iter().any(|v| v.is_err()) {
        for v in verdicts.iter_mut() {
            if v.is_ok() {
                *v = Err("atomic transaction failed".to_string());
            }
        }
    }

    // Phase 2: apply all accepted updates with a single `refs.json` write.
    let updates: Vec<(String, ObjectId)> = commands
        .iter()
        .zip(&verdicts)
        .filter(|(_, v)| matches!(v, Ok(true)))
        .map(|(cmd, _)| (cmd.ref_name.clone(), cmd.new_oid))
        .collect();
    let apply_err = if updates.is_empty() {
        None
    } else {
        store.apply_ref_updates(&updates).err()
    };

    let mut ref_statuses: Vec<String> = Vec::with_capacity(commands.len());
    for (cmd, verdict) in commands.iter().zip(&verdicts) {
        match (verdict, &apply_err) {
            (Ok(true), Some(e)) => ref_statuses.push(format!("ng {} {}", cmd.ref_name, e)),
            (Ok(_), _) => ref_statuses.push(format!("ok {}", cmd.ref_name)),
            (Err(reason), _) => ref_statuses.push(format!("ng {} {}", cmd.ref_name, reason)),
        }
    }
    drop(_lock);

    let mut status_pkt = Vec::with_capacity(256);
    pkt_encode::text_to_write(unpack_status.as_bytes(), &mut status_pkt)
        .map_err(|e| format!("pkt-line encode error: {}", e))?;
    for st in &ref_statuses {
        pkt_encode::text_to_write(st.as_bytes(), &mut status_pkt)
            .map_err(|e| format!("pkt-line encode error: {}", e))?;
    }
    pkt_encode::flush_to_write(&mut status_pkt)
        .map_err(|e| format!("pkt-line flush error: {}", e))?;

    let use_sideband =
        client_caps.contains("side-band-64k") || client_caps.contains("side-band");
    if use_sideband {
        let mut sideband_out = Vec::with_capacity(status_pkt.len() + 16);
        pkt_encode::band_to_write(Channel::Data, &status_pkt, &mut sideband_out)
            .map_err(|e| format!("sideband encode error: {}", e))?;
        pkt_encode::flush_to_write(&mut sideband_out)
            .map_err(|e| format!("sideband flush error: {}", e))?;
        Ok(sideband_out)
    } else {
        Ok(status_pkt)
    }
}

/// Unpack a Git `PACK` v2 stream using `gix_zlib::Inflate`, `gix_hash`, and `gix_object`.
/// Stores all unpacked objects in typed, size-split bundle files in Google Drive (`write_objects_batch`).
pub(crate) fn unpack_pack_v2(pack: &[u8], store: &mut GasGitStore) -> Result<usize, String> {
    if pack.len() < 32 {
        return Err(format!("pack too short ({} bytes)", pack.len()));
    }
    if &pack[0..4] != b"PACK" {
        return Err("invalid pack magic (expected 'PACK')".to_string());
    }
    let version = u32::from_be_bytes([pack[4], pack[5], pack[6], pack[7]]);
    if version != 2 && version != 3 {
        return Err(format!("unsupported pack version {}", version));
    }
    let num_objects = u32::from_be_bytes([pack[8], pack[9], pack[10], pack[11]]) as usize;

    let data_end = pack.len() - 20;
    // Every pack entry needs at least a 1-byte header plus a 2-byte zlib stream; reject absurd counts up front.
    if num_objects > data_end / 3 {
        return Err(format!(
            "pack declares {} objects but only {} bytes of data",
            num_objects, data_end
        ));
    }
    let expected_trailer = ObjectId::try_from(&pack[data_end..])
        .map_err(|e| format!("invalid pack trailer: {}", e))?;
    let mut hasher = gix_hash::hasher(HashKind::Sha1);
    hasher.update(&pack[..data_end]);
    let actual_trailer = hasher
        .try_finalize()
        .map_err(|e| format!("pack checksum calculation failed: {}", e))?;
    if actual_trailer != expected_trailer {
        return Err(format!(
            "pack SHA-1 checksum mismatch (expected {}, got {})",
            expected_trailer.to_hex(),
            actual_trailer.to_hex()
        ));
    }

    let mut pos = 12usize;
    let mut inflate = Inflate::default();
    // Map pack entry byte offset -> ObjectId (avoids duplicating every object's Vec<u8> in memory!)
    let mut by_offset: BTreeMap<usize, ObjectId> = BTreeMap::new();
    let mut by_oid: BTreeMap<ObjectId, (ObjectKind, Vec<u8>)> = BTreeMap::new();

    for idx in 0..num_objects {
        if pos >= data_end {
            return Err(format!(
                "unexpected EOF in pack at object {}/{}",
                idx, num_objects
            ));
        }
        let entry_start = pos;
        let first = pack[pos];
        pos += 1;
        let obj_type = (first >> 4) & 0x07;
        let mut uncompressed_size = (first & 0x0f) as usize;
        let mut shift = 4u32;
        let mut cont = first & 0x80 != 0;
        while cont {
            if pos >= data_end {
                return Err("truncated pack object size header".to_string());
            }
            let b = pack[pos];
            pos += 1;
            let part = ((b & 0x7f) as usize)
                .checked_shl(shift)
                .filter(|v| v >> shift == (b & 0x7f) as usize)
                .ok_or_else(|| "pack object size header overflow".to_string())?;
            uncompressed_size |= part;
            shift += 7;
            cont = b & 0x80 != 0;
        }
        if uncompressed_size > MAX_OBJECT_BYTES {
            return Err(format!(
                "pack object {} too large ({} bytes, limit {} bytes)",
                idx, uncompressed_size, MAX_OBJECT_BYTES
            ));
        }

        match obj_type {
            1..=4 => {
                let kind = match obj_type {
                    1 => ObjectKind::Commit,
                    2 => ObjectKind::Tree,
                    3 => ObjectKind::Blob,
                    _ => ObjectKind::Tag,
                };
                let (decompressed, consumed) =
                    inflate_pack_entry(&mut inflate, &pack[pos..data_end], uncompressed_size)?;
                pos += consumed;

                ObjectRef::from_bytes(kind, &decompressed)
                    .map_err(|e| format!("invalid {} object in pack: {}", kind, e))?;
                let oid = gix_object::compute_hash(HashKind::Sha1, kind, &decompressed)
                    .map_err(|e| format!("Failed to compute SHA-1 hash: {}", e))?;
                by_offset.insert(entry_start, oid);
                by_oid.insert(oid, (kind, decompressed));
            }
            6 => {
                if pos >= data_end {
                    return Err("truncated OFS_DELTA header".to_string());
                }
                let mut b = pack[pos];
                pos += 1;
                let mut neg_offset = (b & 0x7f) as usize;
                while b & 0x80 != 0 {
                    if pos >= data_end {
                        return Err("truncated OFS_DELTA varint".to_string());
                    }
                    b = pack[pos];
                    pos += 1;
                    neg_offset = neg_offset
                        .checked_add(1)
                        .and_then(|v| v.checked_mul(128))
                        .ok_or_else(|| "OFS_DELTA offset overflow".to_string())?
                        | ((b & 0x7f) as usize);
                }
                let base_offset = entry_start
                    .checked_sub(neg_offset)
                    .ok_or_else(|| "OFS_DELTA offset underflow".to_string())?;
                let base_oid = by_offset
                    .get(&base_offset)
                    .copied()
                    .ok_or_else(|| format!("OFS_DELTA base at offset {} not found", base_offset))?;

                let (delta_bytes, consumed) =
                    inflate_pack_entry(&mut inflate, &pack[pos..data_end], uncompressed_size)?;
                pos += consumed;

                let (base_kind, target_data) = {
                    let (bk, base_data) = by_oid.get(&base_oid).ok_or_else(|| {
                        format!("OFS_DELTA base object {} missing", base_oid.to_hex())
                    })?;
                    (*bk, apply_git_delta(base_data, &delta_bytes)?)
                };
                drop(delta_bytes);

                ObjectRef::from_bytes(base_kind, &target_data)
                    .map_err(|e| format!("invalid delta-reconstructed {} object: {}", base_kind, e))?;
                let oid = gix_object::compute_hash(HashKind::Sha1, base_kind, &target_data)
                    .map_err(|e| format!("Failed to compute SHA-1 hash: {}", e))?;
                by_offset.insert(entry_start, oid);
                by_oid.insert(oid, (base_kind, target_data));
            }
            7 => {
                if pos + 20 > data_end {
                    return Err("truncated REF_DELTA base OID".to_string());
                }
                let base_oid = ObjectId::try_from(&pack[pos..pos + 20])
                    .map_err(|e| format!("invalid REF_DELTA base OID: {}", e))?;
                pos += 20;

                let (delta_bytes, consumed) =
                    inflate_pack_entry(&mut inflate, &pack[pos..data_end], uncompressed_size)?;
                pos += consumed;

                let (base_kind, target_data) = if let Some((bk, base_data)) = by_oid.get(&base_oid) {
                    (*bk, apply_git_delta(base_data, &delta_bytes)?)
                } else if let Some((bk, base_data)) = store.read_raw_object(&base_oid)? {
                    (bk, apply_git_delta(&base_data, &delta_bytes)?)
                } else {
                    return Err(format!(
                        "REF_DELTA base object {} not found",
                        base_oid.to_hex()
                    ));
                };
                drop(delta_bytes);

                ObjectRef::from_bytes(base_kind, &target_data)
                    .map_err(|e| format!("invalid REF_DELTA {} object: {}", base_kind, e))?;
                let oid = gix_object::compute_hash(HashKind::Sha1, base_kind, &target_data)
                    .map_err(|e| format!("Failed to compute SHA-1 hash: {}", e))?;
                by_offset.insert(entry_start, oid);
                by_oid.insert(oid, (base_kind, target_data));
            }
            other => {
                return Err(format!("unsupported pack object type {}", other));
            }
        }
    }

    drop(by_offset);
    // Persist all unpacked objects into Google Drive using streaming sub-bundles (draining `by_oid` to free memory)
    store.write_objects_batch(&actual_trailer.to_hex().to_string(), by_oid)?;

    Ok(num_objects)
}


/// Read one byte from `data` at `*pos` with bounds checking.
#[inline]
pub(crate) fn read_delta_byte(data: &[u8], pos: &mut usize) -> Result<u8, String> {
    let b = *data
        .get(*pos)
        .ok_or_else(|| "unexpected EOF in delta copy instruction".to_string())?;
    *pos += 1;
    Ok(b)
}

pub(crate) fn apply_git_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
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

pub(crate) fn read_delta_varint(data: &[u8], pos: &mut usize) -> Result<usize, String> {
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

