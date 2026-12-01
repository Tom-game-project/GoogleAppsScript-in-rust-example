//! Git object store on Google Drive (`GasGitStore`): bundles, refs, caches and repository metadata.
//! Uses only the host services of the `git-storage` world.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::io::Write as IoWrite;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use gix_hash::{Kind as HashKind, ObjectId};
use gix_object::{Kind as ObjectKind, ObjectRef, WriteTo, bstr::ByteSlice};
use gix_zlib::{Compression, Inflate, Status as ZlibStatus, stream::deflate};
use serde::{Deserialize, Serialize};

use crate::pack::{self, BaseCache, ChunkInfo, IndexEntry, PackIndex, ReceivedEntry};
use crate::wit::gas::cache_service::gas_cache_service;
use crate::wit::gas::drive_app::{
    gas_blob::GasBlob,
    gas_drive_app,
    gas_file::{CreateFileInput, GasFile, GasFolder, TextFileSpec},
};
use crate::wit::gas::logger::logger;
use crate::wit::gas::property::properties_service;

pub const ENV_GIT_DRIVE_FOLDER_ID: &str = "GIT_DRIVE_FOLDER_ID";
const CACHE_TTL_IMMUTABLE_SECS: i32 = 21_600; // 6 hours (maximum GAS CacheService TTL)
const CACHE_TTL_META_SECS: i32 = 1_800; // 30 minutes for mutable metadata (invalidated on write)
const MAX_CACHE_VALUE_BYTES: usize = 95_000; // GAS CacheService limit is 100KB per key
const MAX_OBJECT_CACHE_BYTES: usize = 12 * 1024 * 1024; // 12 MB cap on in-memory object_cache per request
const BLOB_SIZE_PREFIX: &str = "__sz__:";
/// Pack storage: merge the index files once there are more than this many (a lookup reads at most this many
/// small index files plus the merged ones).
const MAX_UNMERGED_INDEX_FILES: usize = 16;
/// Pack files kept in memory per request, and resolved delta bases (see `pack::BaseCache`).
const MAX_PACK_DATA_BYTES: usize = 24 * 1024 * 1024;
const BASE_CACHE_BYTES: usize = 16 * 1024 * 1024;
/// Upper bound for a single inflated Git object / delta result. Pack headers and stored `z:<len>:` prefixes are
/// attacker- or storage-controlled, so every allocation sized from them is capped to avoid OOM traps
/// (GAS V8 isolates have far less memory than this; legitimate pushes are chunked by `git-remote-gas`).
pub const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
/// Upper bound for the commit-list `per_page` query parameter (prevents huge pagination pages).
pub const MAX_PER_PAGE: usize = 500;

/// Encode loose object bytes (`<kind> <size>\0<body>`) for compact storage in Drive bundles and `CacheService`.
/// Objects >= 128 bytes are zlib-compressed (`z:<uncompressed_len>:<base64>`) when compression reduces size,
/// shrinking text/source bundles by 5x-10x while remaining 100% compatible with plain Base64 entries.
fn encode_stored_loose_object(loose_bytes: &[u8]) -> String {
    if loose_bytes.len() >= 128 {
        let mut deflater = deflate::Write::new(Vec::new(), Compression::DEFAULT);
        if deflater.write_all(loose_bytes).is_ok() && deflater.flush().is_ok() {
            let compressed = deflater.into_inner();
            if compressed.len() + 16 < loose_bytes.len() {
                return format!(
                    "z:{}:{}",
                    loose_bytes.len(),
                    BASE64_STANDARD.encode(&compressed)
                );
            }
        }
    }
    BASE64_STANDARD.encode(loose_bytes)
}

/// Decode a stored loose object string (either `z:<uncompressed_len>:<base64>` or raw `<base64>`).
fn decode_stored_loose_object(encoded: &str) -> Option<Vec<u8>> {
    let trimmed = encoded.trim();
    if let Some(rest) = trimmed.strip_prefix("z:") {
        let (len_str, b64_part) = rest.split_once(':')?;
        let expected_size = len_str.parse::<usize>().ok()?;
        let compressed = BASE64_STANDARD.decode(b64_part.trim().as_bytes()).ok()?;
        let mut inflate = Inflate::default();
        let (decompressed, _) = inflate_pack_entry(&mut inflate, &compressed, expected_size).ok()?;
        Some(decompressed)
    } else {
        BASE64_STANDARD.decode(trimmed.as_bytes()).ok()
    }
}

/// Fast 16-byte stack header probe: checks if a stored object (`z:<len>:<base64>` or `<base64>`)
/// starts with `b"commit "` by decoding only the first 64 Base64 chars (48 bytes) and inflating
/// at most 16 bytes on the stack. Skips `tree` and `blob` objects in ~1 microsecond with zero heap allocation!
fn decode_if_commit_loose_object(encoded: &str) -> Option<Vec<u8>> {
    let trimmed = encoded.trim();
    if let Some(rest) = trimmed.strip_prefix("z:") {
        let (len_str, b64_part) = rest.split_once(':')?;
        let expected_size = len_str.parse::<usize>().ok()?;
        if expected_size < 16 {
            return None;
        }
        let b64_trimmed = b64_part.trim().as_bytes();
        let probe_len = (b64_trimmed.len() & !3).min(64);
        if probe_len >= 4 {
            if let Ok(probe_comp) = BASE64_STANDARD.decode(&b64_trimmed[..probe_len]) {
                let mut inflate = Inflate::default();
                let mut probe_out = [0u8; 16];
                if let Ok((_status, _consumed, produced)) =
                    inflate.once(&probe_comp, &mut probe_out)
                {
                    if produced >= 7 && &probe_out[..7] != b"commit " {
                        return None;
                    }
                }
            }
        }
        let compressed = BASE64_STANDARD.decode(b64_trimmed).ok()?;
        let mut inflate = Inflate::default();
        let (decompressed, _) = inflate_pack_entry(&mut inflate, &compressed, expected_size).ok()?;
        if decompressed.starts_with(b"commit ") {
            Some(decompressed)
        } else {
            None
        }
    } else {
        let bytes = BASE64_STANDARD.decode(trimmed.as_bytes()).ok()?;
        if bytes.starts_with(b"commit ") {
            Some(bytes)
        } else {
            None
        }
    }
}

fn parse_commit_item_from_loose(oid: ObjectId, loose: &[u8]) -> Option<CommitItem> {
    let Ok(ObjectRef::Commit(c)) = ObjectRef::from_loose(loose) else {
        return None;
    };
    let parents: Vec<String> = c.parents().map(|p| p.to_hex().to_string()).collect();
    let (author_name, author_email) = match c.author().or_else(|_| c.committer()) {
        Ok(sig) => (
            sig.name.to_str_lossy().into_owned(),
            sig.email.to_str_lossy().into_owned(),
        ),
        Err(_) => ("Unknown".to_string(), String::new()),
    };
    let timestamp = match c.time() {
        Ok(t) => t.seconds,
        Err(_) => 0,
    };
    let full_msg = c.message.to_str_lossy();
    let summary = full_msg.lines().next().unwrap_or("").to_string();
    let body = full_msg.to_string();
    let hex = oid.to_hex().to_string();
    let short_oid = hex[..7.min(hex.len())].to_string();
    Some(CommitItem {
        oid: hex,
        short_oid,
        parents,
        author_name,
        author_email,
        timestamp,
        summary,
        body,
        refs: Vec::new(),
    })
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct CachedRepoMeta {
    head: String,
    refs: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
struct StoredCommitsCache {
    head_oid: Option<String>,
    refs: BTreeMap<String, String>,
    complete: bool,
    #[serde(default)]
    indexed_bundles: BTreeSet<String>,
    #[serde(default)]
    frontier: Vec<String>,
    commits_compressed: String,
}

fn current_unix_secs() -> u64 {
    crate::wit::wasi::clocks::system_clock::now()
        .seconds
        .max(0) as u64
}

/// Cache of "repository `repo` exists": the value is its Drive folder id, which also namespaces its object
/// cache (a repository deleted and re-created under the same name gets a new folder id, so it can never see
/// the old repository's cached objects).
fn repo_exists_cache_key(repo: &str) -> String {
    format!("grepo_exists_v2:{}", repo)
}

fn repo_meta_cache_key(repo: &str) -> String {
    format!("gmeta_v1:{}", repo)
}

fn repo_commits_cache_key(repo: &str) -> String {
    format!("gcommits_v3:{}", repo)
}

fn repo_commits_chunk_key(repo: &str, idx: usize) -> String {
    format!("gcommits_v3:{}:{}", repo, idx)
}

/// Sort commits in topological order (`git log --topo-order`):
/// - Guarantees every child commit appears BEFORE all of its parent commits whenever the graph is acyclic,
///   even when multiple commits in a rebased series share the exact same timestamp or have non-monotonic timestamps.
/// - Prefers continuing along the current branch (`first-parent`) when its in-degree reaches 0, keeping linear
///   rebased histories in a single straight lane (`lane 0`) instead of interleaving branches.
/// - Tie-breaks ready commits by `(is_head, timestamp, oid)` descending.
fn topological_sort_commits(
    commits: Vec<CommitItem>,
    head_oid: Option<&str>,
) -> Vec<CommitItem> {
    if commits.len() <= 1 {
        return commits;
    }

    let mut by_oid: BTreeMap<String, CommitItem> = BTreeMap::new();
    for c in commits {
        by_oid.insert(c.oid.clone(), c);
    }

    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    for oid in by_oid.keys() {
        in_degree.insert(oid.clone(), 0);
    }
    for c in by_oid.values() {
        let mut seen_parents: BTreeSet<&str> = BTreeSet::new();
        for p in &c.parents {
            if seen_parents.insert(p.as_str()) {
                if let Some(deg) = in_degree.get_mut(p) {
                    *deg += 1;
                }
            }
        }
    }

    let mut ready: BinaryHeap<(u8, i64, String)> = BinaryHeap::new();
    for (oid, &deg) in &in_degree {
        if deg == 0 {
            if let Some(c) = by_oid.get(oid) {
                let is_head = if head_oid == Some(oid.as_str()) { 1u8 } else { 0u8 };
                ready.push((is_head, c.timestamp, oid.clone()));
            }
        }
    }

    let mut result: Vec<CommitItem> = Vec::with_capacity(by_oid.len());
    let mut emitted: BTreeSet<String> = BTreeSet::new();
    let mut preferred_next: Option<String> = None;

    while result.len() < by_oid.len() {
        let mut next_oid: Option<String> = None;
        if let Some(pref) = preferred_next.take() {
            if !emitted.contains(&pref) && in_degree.get(&pref).copied() == Some(0) {
                next_oid = Some(pref);
            }
        }

        if next_oid.is_none() {
            while let Some((_, _, candidate)) = ready.pop() {
                if !emitted.contains(&candidate) {
                    next_oid = Some(candidate);
                    break;
                }
            }
        }

        if next_oid.is_none() {
            let fallback = by_oid
                .values()
                .filter(|c| !emitted.contains(&c.oid))
                .max_by(|a, b| {
                    a.timestamp
                        .cmp(&b.timestamp)
                        .then_with(|| a.oid.cmp(&b.oid))
                })
                .map(|c| c.oid.clone());
            next_oid = fallback;
        }

        let Some(oid) = next_oid else {
            break;
        };
        if !emitted.insert(oid.clone()) {
            continue;
        }

        let Some(commit) = by_oid.get(&oid).cloned() else {
            continue;
        };

        let mut newly_ready: Vec<String> = Vec::new();
        let mut seen_parents: BTreeSet<&str> = BTreeSet::new();
        for p in &commit.parents {
            if seen_parents.insert(p.as_str()) {
                if let Some(deg) = in_degree.get_mut(p) {
                    if *deg > 0 {
                        *deg -= 1;
                        if *deg == 0 {
                            newly_ready.push(p.clone());
                        }
                    }
                }
            }
        }

        if let Some(first_parent) = commit.parents.first() {
            if newly_ready.iter().any(|r| r == first_parent) {
                preferred_next = Some(first_parent.clone());
            }
        }

        for r_oid in newly_ready {
            if let Some(rc) = by_oid.get(&r_oid) {
                let is_head = if head_oid == Some(r_oid.as_str()) { 1u8 } else { 0u8 };
                ready.push((is_head, rc.timestamp, r_oid));
            }
        }

        result.push(commit);
    }

    result
}

fn repos_list_cache_key(root_folder_id: &str) -> String {
    format!("grepos_v1:{}", root_folder_id)
}

/// Object cache key, namespaced by the repository's Drive folder id: objects cached for one repository are
/// never visible to another (or to a re-created repository with the same name).
fn git_obj_cache_key(folder_id: &str, oid_hex: &str) -> String {
    format!("gobj2:{}:{}", folder_id, oid_hex)
}

fn cache_get(key: &str) -> Option<String> {
    let cache = gas_cache_service::get_script_cache();
    cache.get(key)
}

fn cache_get_all(keys: &[String]) -> Vec<(String, String)> {
    if keys.is_empty() {
        return Vec::new();
    }
    let cache = gas_cache_service::get_script_cache();
    let mut out = Vec::new();
    for chunk in keys.chunks(100) {
        let chunk_vec: Vec<String> = chunk.to_vec();
        let pairs = cache.get_all(&chunk_vec);
        out.extend(pairs);
    }
    out
}

fn cache_put(key: &str, value: &str, ttl_secs: i32) {
    if value.len() > MAX_CACHE_VALUE_BYTES {
        return;
    }
    let cache = gas_cache_service::get_script_cache();
    cache.put(key, value, Some(ttl_secs));
}

fn cache_put_all(entries: &[(String, String)], ttl_secs: i32) {
    let filtered: Vec<(String, String)> = entries
        .iter()
        .filter(|(k, v)| !k.is_empty() && v.len() <= MAX_CACHE_VALUE_BYTES)
        .cloned()
        .collect();
    if filtered.is_empty() {
        return;
    }
    let cache = gas_cache_service::get_script_cache();
    for chunk in filtered.chunks(50) {
        let chunk_vec: Vec<(String, String)> = chunk.to_vec();
        cache.put_all(&chunk_vec, Some(ttl_secs));
    }
}

fn cache_remove_all(keys: &[String]) {
    if keys.is_empty() {
        return;
    }
    let cache = gas_cache_service::get_script_cache();
    let keys_vec: Vec<String> = keys.to_vec();
    cache.remove_all(&keys_vec);
}

const COMMITS_SHARD_CHUNK_BYTES: usize = 80_000;
const MAX_COMMITS_SHARDS: usize = 16;

fn cache_get_sharded_commits(repo: &str) -> Option<Vec<CommitItem>> {
    let meta_key = repo_commits_cache_key(repo);
    let count_str = cache_get(&meta_key)?;
    if let Ok(direct) = serde_json::from_str::<Vec<CommitItem>>(&count_str) {
        return Some(direct);
    }
    let shard_count = count_str.trim().parse::<usize>().ok()?;
    if shard_count == 0 || shard_count > MAX_COMMITS_SHARDS {
        return None;
    }
    let keys: Vec<String> = (0..shard_count)
        .map(|idx| repo_commits_chunk_key(repo, idx))
        .collect();
    let pairs = cache_get_all(&keys);
    if pairs.len() != shard_count {
        return None;
    }
    let map: BTreeMap<String, String> = pairs.into_iter().collect();
    let mut combined = String::with_capacity(shard_count * COMMITS_SHARD_CHUNK_BYTES);
    for k in &keys {
        let part = map.get(k)?;
        combined.push_str(part);
    }
    let decompressed = decode_stored_loose_object(&combined)?;
    serde_json::from_slice::<Vec<CommitItem>>(&decompressed).ok()
}

fn cache_put_sharded_commits(repo: &str, commits: &[CommitItem]) {
    let Ok(json_bytes) = serde_json::to_vec(commits) else {
        return;
    };
    let compressed = encode_stored_loose_object(&json_bytes);
    let chunks: Vec<&str> = compressed
        .as_bytes()
        .chunks(COMMITS_SHARD_CHUNK_BYTES)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect();
    if chunks.is_empty() || chunks.len() > MAX_COMMITS_SHARDS {
        return;
    }
    let mut entries: Vec<(String, String)> = Vec::with_capacity(chunks.len() + 1);
    for (idx, &chunk) in chunks.iter().enumerate() {
        entries.push((repo_commits_chunk_key(repo, idx), chunk.to_string()));
    }
    entries.push((repo_commits_cache_key(repo), chunks.len().to_string()));
    cache_put_all(&entries, CACHE_TTL_META_SECS);
}
pub const ENV_GAS_WEB_APP_URL: &str = "GAS_WEB_APP_URL";
pub const ENV_GIT_COMMIT_PAGE_SIZE: &str = "GIT_COMMIT_PAGE_SIZE";
pub const DEFAULT_COMMIT_PAGE_SIZE: usize = 20;
pub const DEFAULT_BRANCH: &str = "refs/heads/main";
const HEAD_FILE_NAME: &str = "HEAD";
const REFS_FILE_NAME: &str = "refs.json";
const COMMITS_CACHE_FILE_NAME: &str = "commits_cache.json";
const OBJECTS_FOLDER_NAME: &str = "objects";
const MAX_COLD_SCAN_SECS: u64 = 200; // Allow up to 200s for cold legacy bundle scans (well under GAS 360s limit) before checkpointing

/// Validate and normalize a repository path segment (e.g. `"my-project.git"` -> `"my-project"`).
pub fn parse_project_segment(segment: &str) -> Result<String, String> {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return Err("Repository name cannot be empty".to_string());
    }
    let name = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("Invalid repository name '{}'", segment));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(format!(
            "Invalid repository name '{}': only ASCII alphanumeric, '-', '_', and '.' are allowed",
            name
        ));
    }
    Ok(name.to_string())
}

/// Parse a URL path (from `e.pathInfo` or `git_path`) into a `GitRoute`.

/// Metadata summary of a single Git repository stored in Google Drive (`<GIT_DRIVE_FOLDER_ID>/<name>.git`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct RepoSummary {
    pub name: String,
    pub folder_name: String,
    pub folder_id: String,
    pub folder_url: String,
    pub description: String,
    pub default_branch: String,
    pub head_oid: Option<String>,
    pub branch_count: usize,
    pub updated_at_ms: i64,
}


/// Read a setting (`GIT_DRIVE_FOLDER_ID`, ...) from GAS Script Properties (`gas:property`).
///
/// This used to try `std::env::var` first, but on GAS the WASI environment *is* the script properties (the JS
/// host fetched all of them on every call), so it only duplicated this lookup and bypassed the world's
/// declared imports. `std::env` is now rejected by clippy (`clippy.toml`).
pub fn get_env_or_script_property(key: &str) -> Option<String> {
    let props = properties_service::get_script_properties();
    props
        .get_property(key)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}


/// Retrieve the configured Google Drive Root Folder ID (`GIT_DRIVE_FOLDER_ID`).
pub fn get_root_drive_folder_id() -> Result<String, String> {
    get_env_or_script_property(ENV_GIT_DRIVE_FOLDER_ID).ok_or_else(|| {
        format!(
            "Environment variable '{}' (GAS Script Property) is not configured. \
             Please set '{}' to the Google Drive Folder ID where Git repositories will be stored.",
            ENV_GIT_DRIVE_FOLDER_ID, ENV_GIT_DRIVE_FOLDER_ID
        )
    })
}

/// Open the root Google Drive folder registered in `GIT_DRIVE_FOLDER_ID`.
fn open_root_drive_folder() -> Result<(String, GasFolder), String> {
    let folder_id = get_root_drive_folder_id()?;
    let folder = gas_drive_app::get_folder_by_id(&folder_id).ok_or_else(|| {
        format!(
            "Google Drive folder for {}='{}' was not found or cannot be accessed.",
            ENV_GIT_DRIVE_FOLDER_ID, folder_id
        )
    })?;
    Ok((folder_id, folder))
}

fn find_child_folder_by_name(parent: &GasFolder, name: &str) -> Option<GasFolder> {
    let iter = parent.get_folders_by_name(name);
    while iter.has_next() {
        let f = iter.next();
        if !f.is_trashed() {
            return Some(f);
        }
    }
    None
}

fn find_child_file_by_name(parent: &GasFolder, name: &str) -> Option<GasFile> {
    let iter = parent.get_files_by_name(name);
    while iter.has_next() {
        let f = iter.next();
        if !f.is_trashed() {
            return Some(f);
        }
    }
    None
}

fn read_text_file(parent: &GasFolder, name: &str) -> Option<String> {
    let file = find_child_file_by_name(parent, name)?;
    Some(file.get_blob().get_data_as_string(None))
}

fn write_text_file(parent: &GasFolder, name: &str, content: &str, mime_type: &str) -> GasFile {
    if let Some(existing) = find_child_file_by_name(parent, name) {
        existing.set_content(content);
        existing
    } else {
        parent.create_file(CreateFileInput::FromText(TextFileSpec {
            name: name.to_string(),
            content: content.to_string(),
            mime_type: Some(mime_type.to_string()),
        }))
    }
}

/// Create a binary file (pack / index) stored as Latin-1 text (see `pack` module docs).
fn create_latin1_file(parent: &GasFolder, name: &str, bytes: &[u8]) -> GasFile {
    let blob = GasBlob::new()
        .set_data_from_string(&pack::bytes_to_latin1(bytes), Some(pack::LATIN1_CHARSET))
        .set_content_type("application/octet-stream")
        .set_name(name);
    parent.create_file(CreateFileInput::FromBlob(blob))
}

fn read_latin1_file(file: &GasFile) -> Result<Vec<u8>, String> {
    let text = file.get_blob().get_data_as_string(Some(pack::LATIN1_CHARSET));
    pack::latin1_to_bytes(&text).map_err(|e| format!("{}: {}", file.get_name(), e))
}

/// Pack storage state of one request: which index files exist / were read and where every object is.
#[derive(Default)]
struct PackState {
    /// Pack files in `objects/` by name.
    files: BTreeMap<String, GasFile>,
    /// Index files not read yet (merged indexes are read first: `pop` takes from the end).
    unread_indexes: Vec<(String, GasFile)>,
    read_index_names: BTreeSet<String>,
    /// Chunks of every index read so far; `locations[..].chunk` points here.
    chunks: Vec<ChunkInfo>,
    chunk_ids: BTreeMap<String, u32>,
    locations: BTreeMap<ObjectId, IndexEntry>,
    /// Pack bytes read this request, by `(chunk, part)`.
    data: BTreeMap<(u32, u8), std::rc::Rc<Vec<u8>>>,
    data_bytes: usize,
}

impl PackState {
    fn add_index(&mut self, index: PackIndex) {
        let remap: Vec<u32> = index
            .chunks
            .into_iter()
            .map(|c| {
                if let Some(&pos) = self.chunk_ids.get(&c.id) {
                    return pos;
                }
                let pos = self.chunks.len() as u32;
                self.chunk_ids.insert(c.id.clone(), pos);
                self.chunks.push(c);
                pos
            })
            .collect();
        for mut e in index.entries {
            e.chunk = remap[e.chunk as usize];
            self.locations.entry(e.oid).or_insert(e);
        }
    }
}

/// Persistent Git Object and Reference Store backed by Google Drive (`DriveApp`).
///
/// Optimized for Google Apps Script latency:
/// - Pack storage: each pushed pack is stored as git packfiles split by object type plus an index (see the
///   `pack` module and `write_pack_chunk`), so history and directory browsing never read blob packs.
///   Repositories written before pack storage keep their JSON bundles (`bundle_*.json`), which are still read.
/// - Pure-Rust Base64: Uses `base64::engine::general_purpose::STANDARD` in Wasm linear memory
///   with zero JS host boundary crossing or `Array.from` heap allocation overhead.
/// - In-memory object and ref caching: Subsequent reads within the same request are served in 0ms.
pub struct GasGitStore {
    pub repo: String,
    /// Drive folder id of the repository (namespace of its object cache entries).
    folder_id: String,
    repo_folder: Option<GasFolder>,
    objects_folder: Option<GasFolder>,
    head_cache: Option<String>,
    refs_cache: Option<BTreeMap<String, ObjectId>>,
    /// Inflated raw loose objects (`<kind> <size>\0<body>`), bounded to `MAX_OBJECT_CACHE_BYTES`.
    object_cache: BTreeMap<ObjectId, Vec<u8>>,
    object_cache_bytes: usize,
    /// Compressed object strings (`z:<len>:<base64>` or `<base64>`) indexed from loaded bundles without eager decompression!
    compressed_object_index: BTreeMap<ObjectId, String>,
    blob_size_cache: BTreeMap<ObjectId, usize>,
    known_existing_objects: BTreeSet<ObjectId>,
    catalog_loaded: bool,
    has_separated_blob_bundles: bool,
    unloaded_commit_bundles: Vec<GasFile>,
    unloaded_meta_bundles: Vec<GasFile>,
    unloaded_blob_bundles: Vec<GasFile>,
    packs: PackState,
    base_cache: BaseCache,
}

impl GasGitStore {
    fn new(repo: String, folder_id: String, repo_folder: Option<GasFolder>) -> Self {
        Self {
            repo,
            folder_id,
            repo_folder,
            objects_folder: None,
            head_cache: None,
            refs_cache: None,
            object_cache: BTreeMap::new(),
            object_cache_bytes: 0,
            compressed_object_index: BTreeMap::new(),
            blob_size_cache: BTreeMap::new(),
            known_existing_objects: BTreeSet::new(),
            catalog_loaded: false,
            has_separated_blob_bundles: false,
            unloaded_commit_bundles: Vec::new(),
            unloaded_meta_bundles: Vec::new(),
            unloaded_blob_bundles: Vec::new(),
            packs: PackState::default(),
            base_cache: BaseCache::new(BASE_CACHE_BYTES),
        }
    }

    /// Open an existing Git repository `<project_name>.git` inside the Google Drive root folder (`GIT_DRIVE_FOLDER_ID`).
    /// Does NOT auto-create the repository or seed an initial commit.
    ///
    /// Uses GAS `CacheService.getScriptCache()` and lazy Drive folder resolution so that warm requests
    /// (such as `exec/<project_name>.git/<commit_hash>/<path>`) execute with **0 `DriveApp` RPC calls**.
    pub fn open(project_name: &str) -> Result<Self, String> {
        let normalized = parse_project_segment(project_name)?;
        let _root_id = get_root_drive_folder_id()?;

        let exists_key = repo_exists_cache_key(&normalized);
        if let Some(folder_id) = cache_get(&exists_key).filter(|v| !v.trim().is_empty()) {
            return Ok(Self::new(normalized, folder_id.trim().to_string(), None));
        }

        let (_root_id, root_folder) = open_root_drive_folder()?;
        let canonical_folder_name = format!("{}.git", normalized);
        let repo_folder = find_child_folder_by_name(&root_folder, &canonical_folder_name)
            .or_else(|| find_child_folder_by_name(&root_folder, &normalized))
            .ok_or_else(|| {
                format!(
                    "Repository '{}.git' does not exist in the configured Google Drive folder. \
                     Please create it from the Web UI first.",
                    normalized
                )
            })?;

        let folder_id = repo_folder.get_id();
        cache_put(&exists_key, &folder_id, CACHE_TTL_IMMUTABLE_SECS);

        Ok(Self::new(normalized, folder_id, Some(repo_folder)))
    }

    fn with_repo_folder<R>(&mut self, f: impl FnOnce(&GasFolder) -> R) -> Result<R, String> {
        if self.repo_folder.is_none() {
            let (_root_id, root_folder) = open_root_drive_folder()?;
            let canonical_folder_name = format!("{}.git", self.repo);
            let folder = find_child_folder_by_name(&root_folder, &canonical_folder_name)
                .or_else(|| find_child_folder_by_name(&root_folder, &self.repo))
                .ok_or_else(|| {
                    format!(
                        "Repository '{}.git' does not exist in the configured Google Drive folder.",
                        self.repo
                    )
                })?;
            self.repo_folder = Some(folder);
        }
        let folder = self
            .repo_folder
            .as_ref()
            .ok_or_else(|| "Repository folder unavailable".to_string())?;
        Ok(f(folder))
    }

    fn with_objects_folder<R>(&mut self, f: impl FnOnce(&GasFolder) -> R) -> Result<R, String> {
        if self.objects_folder.is_none() {
            let obj_folder = self.with_repo_folder(|repo_folder| {
                find_child_folder_by_name(repo_folder, OBJECTS_FOLDER_NAME)
                    .unwrap_or_else(|| repo_folder.create_folder(OBJECTS_FOLDER_NAME))
            })?;
            self.objects_folder = Some(obj_folder);
        }
        let folder = self
            .objects_folder
            .as_ref()
            .ok_or_else(|| "Objects folder unavailable".to_string())?;
        Ok(f(folder))
    }

    fn ensure_meta_loaded(&mut self) {
        if self.head_cache.is_some() && self.refs_cache.is_some() {
            return;
        }

        let meta_key = repo_meta_cache_key(&self.repo);
        if let Some(cached_json) = cache_get(&meta_key) {
            if let Ok(meta) = serde_json::from_str::<CachedRepoMeta>(&cached_json) {
                let mut refs_map = BTreeMap::new();
                for (k, v) in meta.refs {
                    if let Ok(oid) = ObjectId::from_hex(v.trim().as_bytes()) {
                        refs_map.insert(k, oid);
                    }
                }
                self.head_cache = Some(meta.head);
                self.refs_cache = Some(refs_map);
                return;
            }
        }

        let (head_raw, refs_map, raw_refs_str_map) = self
            .with_repo_folder(|repo_folder| {
                let head_raw = read_text_file(repo_folder, HEAD_FILE_NAME)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("ref: {}", DEFAULT_BRANCH));

                let mut refs_map = BTreeMap::new();
                let mut raw_refs_str_map = BTreeMap::new();
                if let Some(refs_json) = read_text_file(repo_folder, REFS_FILE_NAME) {
                    if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(&refs_json)
                    {
                        for (k, v) in parsed {
                            if let Ok(oid) = ObjectId::from_hex(v.trim().as_bytes()) {
                                raw_refs_str_map.insert(k.clone(), oid.to_hex().to_string());
                                refs_map.insert(k, oid);
                            }
                        }
                    }
                }
                (head_raw, refs_map, raw_refs_str_map)
            })
            .unwrap_or_else(|_| {
                (
                    format!("ref: {}", DEFAULT_BRANCH),
                    BTreeMap::new(),
                    BTreeMap::new(),
                )
            });

        if let Ok(meta_json) = serde_json::to_string(&CachedRepoMeta {
            head: head_raw.clone(),
            refs: raw_refs_str_map,
        }) {
            cache_put(&meta_key, &meta_json, CACHE_TTL_META_SECS);
        }

        self.head_cache = Some(head_raw);
        self.refs_cache = Some(refs_map);
    }

    /// Create a new empty Git repository `<project_name>.git` inside the registered Google Drive folder (`GIT_DRIVE_FOLDER_ID`).
    /// Never generates an automatic initial commit.
    pub fn create_repository(
        project_name: &str,
        description: Option<&str>,
    ) -> Result<RepoSummary, String> {
        let normalized = parse_project_segment(project_name)?;
        let (root_id, root_folder) = open_root_drive_folder()?;
        let folder_name = format!("{}.git", normalized);

        if find_child_folder_by_name(&root_folder, &folder_name).is_some()
            || find_child_folder_by_name(&root_folder, &normalized).is_some()
        {
            return Err(format!("Repository '{}' already exists.", folder_name));
        }

        let repo_folder = root_folder.create_folder(&folder_name);
        let clean_desc = description.map(|d| d.trim()).unwrap_or("");
        if !clean_desc.is_empty() {
            repo_folder.set_description(clean_desc);
        }

        let head_trimmed = format!("ref: {}", DEFAULT_BRANCH);
        let head_content = format!("{}\n", head_trimmed);
        write_text_file(&repo_folder, HEAD_FILE_NAME, &head_content, "text/plain");
        write_text_file(&repo_folder, REFS_FILE_NAME, "{}\n", "application/json");
        repo_folder.create_folder(OBJECTS_FOLDER_NAME);

        cache_put(
            &repo_exists_cache_key(&normalized),
            &repo_folder.get_id(),
            CACHE_TTL_IMMUTABLE_SECS,
        );
        if let Ok(meta_json) = serde_json::to_string(&CachedRepoMeta {
            head: head_trimmed,
            refs: BTreeMap::new(),
        }) {
            cache_put(&repo_meta_cache_key(&normalized), &meta_json, CACHE_TTL_META_SECS);
        }
        cache_remove_all(&[
            repos_list_cache_key(&root_id),
            repo_commits_cache_key(&normalized),
        ]);

        logger::log(&format!(
            "[gitoxide-gas] Created empty repository '{}' in Google Drive (folder_id={})",
            folder_name,
            repo_folder.get_id()
        ));

        Ok(Self::summarize_folder(&normalized, &repo_folder))
    }

    /// Delete a repository: move its Drive folder (`<name>.git`, with every object, ref and fork branch) to the
    /// Drive trash and drop its cache entries. The trash keeps it for 30 days (restorable from Drive, and still
    /// counted against the Drive quota until emptied). Callers hold the push lock and check permissions.
    pub fn delete_repository(project_name: &str) -> Result<String, String> {
        let normalized = parse_project_segment(project_name)?;
        let (root_id, root_folder) = open_root_drive_folder()?;
        let canonical = format!("{}.git", normalized);
        let folder = find_child_folder_by_name(&root_folder, &canonical)
            .or_else(|| find_child_folder_by_name(&root_folder, &normalized))
            .ok_or_else(|| format!("Repository '{}' does not exist.", canonical))?;
        let folder_id = folder.get_id();
        folder.set_trashed(true);

        let mut keys = vec![
            repo_exists_cache_key(&normalized),
            repo_meta_cache_key(&normalized),
            repo_commits_cache_key(&normalized),
            repos_list_cache_key(&root_id),
        ];
        keys.extend((0..MAX_COMMITS_SHARDS).map(|i| repo_commits_chunk_key(&normalized, i)));
        cache_remove_all(&keys);

        logger::log(&format!(
            "[gitoxide-gas] Moved repository '{}' to the Drive trash (folder_id={})",
            canonical, folder_id
        ));
        Ok(folder_id)
    }

    /// List all Git repositories stored inside the registered Google Drive folder (`GIT_DRIVE_FOLDER_ID`).
    /// Uses `CacheService.getScriptCache()` so repeated Web UI index accesses return in <5ms without
    /// scanning every folder and file in Google Drive.
    pub fn list_repositories() -> Result<Vec<RepoSummary>, String> {
        let root_id = get_root_drive_folder_id()?;
        let list_key = repos_list_cache_key(&root_id);
        if let Some(cached_json) = cache_get(&list_key) {
            if let Ok(repos) = serde_json::from_str::<Vec<RepoSummary>>(&cached_json) {
                return Ok(repos);
            }
        }

        let (_root_id, root_folder) = open_root_drive_folder()?;
        let iter = root_folder.get_folders();
        let mut repos = Vec::new();

        while iter.has_next() {
            let folder = iter.next();
            if folder.is_trashed() {
                continue;
            }
            let raw_name = folder.get_name();
            let project_name = if let Some(stripped) = raw_name.strip_suffix(".git") {
                if stripped.is_empty() {
                    continue;
                }
                stripped.to_string()
            } else if find_child_file_by_name(&folder, HEAD_FILE_NAME).is_some()
                || find_child_file_by_name(&folder, REFS_FILE_NAME).is_some()
            {
                raw_name.clone()
            } else {
                continue;
            };

            cache_put(
                &repo_exists_cache_key(&project_name),
                &folder.get_id(),
                CACHE_TTL_IMMUTABLE_SECS,
            );
            repos.push(Self::summarize_folder(&project_name, &folder));
        }

        repos.sort_by(|a, b| a.name.cmp(&b.name));
        if let Ok(serialized) = serde_json::to_string(&repos) {
            cache_put(&list_key, &serialized, CACHE_TTL_META_SECS);
        }
        Ok(repos)
    }

    fn summarize_folder(project_name: &str, folder: &GasFolder) -> RepoSummary {
        let meta_key = repo_meta_cache_key(project_name);
        let (head_raw, refs_map) = if let Some(cached_json) = cache_get(&meta_key)
            .and_then(|s| serde_json::from_str::<CachedRepoMeta>(&s).ok())
        {
            (cached_json.head, cached_json.refs)
        } else {
            let head_raw = read_text_file(folder, HEAD_FILE_NAME)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("ref: {}", DEFAULT_BRANCH));
            let mut refs_map: BTreeMap<String, String> = BTreeMap::new();
            if let Some(refs_json) = read_text_file(folder, REFS_FILE_NAME) {
                if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(&refs_json) {
                    refs_map = parsed;
                }
            }
            if let Ok(meta_json) = serde_json::to_string(&CachedRepoMeta {
                head: head_raw.clone(),
                refs: refs_map.clone(),
            }) {
                cache_put(&meta_key, &meta_json, CACHE_TTL_META_SECS);
            }
            (head_raw, refs_map)
        };

        let default_branch = head_raw
            .strip_prefix("ref:")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| DEFAULT_BRANCH.to_string());

        let head_oid = refs_map
            .get(&default_branch)
            .cloned()
            .or_else(|| refs_map.values().next().cloned());
        let branch_count = refs_map
            .keys()
            .filter(|k| k.starts_with("refs/heads/"))
            .count();

        RepoSummary {
            name: project_name.to_string(),
            folder_name: folder.get_name(),
            folder_id: folder.get_id(),
            folder_url: folder.get_url(),
            description: folder.get_description().unwrap_or_default(),
            default_branch,
            head_oid,
            branch_count,
            updated_at_ms: folder.get_last_updated(),
        }
    }

    /// Serialize any `gix_object::WriteTo` implementation into loose object format (`<kind> <size>\0<body>`),
    /// compute its SHA-1 `ObjectId` via `gix_object::compute_hash`, and persist it in the repository's Drive `objects/` folder.
    /// Note: writes one Drive file per object (legacy layout); pushes use `write_pack_chunk` instead.
    pub fn write_object(&mut self, object: &dyn WriteTo) -> Result<ObjectId, String> {
        let mut body = Vec::with_capacity(object.size() as usize);
        object
            .write_to(&mut body)
            .map_err(|e| format!("Failed to serialize git object: {}", e))?;
        self.write_raw_object(object.kind(), &body)
    }

    /// O(1) bounded in-memory object cache insertion.
    /// Never runs an O(N) scan; if `MAX_OBJECT_CACHE_BYTES` is reached, clears `object_cache` in O(1)
    /// (since `compressed_object_index` retains all compressed strings from loaded bundles in memory).
    fn cache_loose_in_memory(&mut self, oid: ObjectId, loose_bytes: Vec<u8>) {
        if self.should_cache_in_memory(oid, &loose_bytes) {
            self.insert_object_cache(oid, loose_bytes);
        }
    }

    /// Record metadata for `oid` and decide whether its inflated bytes are worth keeping in `object_cache`
    /// (large blobs are not cached, so callers can skip the copy entirely).
    fn should_cache_in_memory(&mut self, oid: ObjectId, loose_bytes: &[u8]) -> bool {
        self.known_existing_objects.insert(oid);
        if let Ok((kind, size, _)) = gix_object::decode::loose_header(loose_bytes) {
            if kind == ObjectKind::Blob {
                self.blob_size_cache.insert(oid, size as usize);
                if loose_bytes.len() > 2 * 1024 * 1024 {
                    return false;
                }
            }
        }
        !self.object_cache.contains_key(&oid)
    }

    fn insert_object_cache(&mut self, oid: ObjectId, loose_bytes: Vec<u8>) {
        if self.object_cache_bytes + loose_bytes.len() > MAX_OBJECT_CACHE_BYTES {
            self.object_cache.clear();
            self.object_cache_bytes = 0;
        }
        self.object_cache_bytes += loose_bytes.len();
        self.object_cache.insert(oid, loose_bytes);
    }

    /// Cache `decoded` (copying only when it will actually be retained) and return it to the caller.
    fn remember_decoded(&mut self, oid: ObjectId, decoded: Vec<u8>) -> Vec<u8> {
        if self.should_cache_in_memory(oid, &decoded) {
            self.insert_object_cache(oid, decoded.clone());
        }
        decoded
    }

    /// Compute SHA-1 `ObjectId` for `(kind, body)` and store the loose object inside `<repo>.git/objects/<oid>` on Google Drive.
    /// Note: one Drive file per object (legacy layout, still readable); pushes use `write_pack_chunk` instead.
    pub fn write_raw_object(&mut self, kind: ObjectKind, body: &[u8]) -> Result<ObjectId, String> {
        let oid = gix_object::compute_hash(HashKind::Sha1, kind, body)
            .map_err(|e| format!("Failed to compute SHA-1 hash: {}", e))?;

        if self.object_cache.contains_key(&oid)
            || self.compressed_object_index.contains_key(&oid)
            || self.known_existing_objects.contains(&oid)
        {
            return Ok(oid);
        }

        let header = gix_object::encode::loose_header(kind, body.len() as u64);
        let mut loose_bytes = Vec::with_capacity(header.len() + body.len());
        loose_bytes.extend_from_slice(&header);
        loose_bytes.extend_from_slice(body);

        let oid_hex = oid.to_hex().to_string();
        let encoded = encode_stored_loose_object(&loose_bytes);
        self.with_objects_folder(|objects_folder| {
            if find_child_file_by_name(objects_folder, &oid_hex).is_none() {
                objects_folder.create_file(CreateFileInput::FromText(TextFileSpec {
                    name: oid_hex.clone(),
                    content: encoded.clone(),
                    mime_type: Some("text/plain".to_string()),
                }));
            }
        })?;

        cache_put(&git_obj_cache_key(&self.folder_id, &oid_hex), &encoded, CACHE_TTL_IMMUTABLE_SECS);
        self.compressed_object_index.insert(oid, encoded);
        self.cache_loose_in_memory(oid, loose_bytes);
        Ok(oid)
    }

    fn record_pushed_commits_in_cache(
        &mut self,
        new_commits: &[CommitItem],
        commit_bundle_names: &[String],
    ) {
        if new_commits.is_empty() && commit_bundle_names.is_empty() {
            return;
        }
        let mut commits_by_oid: BTreeMap<String, CommitItem> = BTreeMap::new();
        let mut indexed_bundles: BTreeSet<String> = BTreeSet::new();
        let mut had_existing_cache = false;
        let mut was_complete = false;

        if let Ok(Some(cache_json)) =
            self.with_repo_folder(|rf| read_text_file(rf, COMMITS_CACHE_FILE_NAME))
        {
            if let Ok(stored) = serde_json::from_str::<StoredCommitsCache>(&cache_json) {
                had_existing_cache = true;
                was_complete = stored.complete;
                indexed_bundles = stored.indexed_bundles;
                if let Some(decompressed) = decode_stored_loose_object(&stored.commits_compressed) {
                    if let Ok(cached_list) = serde_json::from_slice::<Vec<CommitItem>>(&decompressed)
                    {
                        for item in cached_list {
                            commits_by_oid.insert(item.oid.clone(), item);
                        }
                    }
                }
            }
        }

        for bname in commit_bundle_names {
            indexed_bundles.insert(bname.clone());
        }
        for item in new_commits {
            commits_by_oid.insert(item.oid.clone(), item.clone());
        }

        // Verify whether all parent commits referenced by `commits_by_oid` are present in `commits_by_oid`.
        // If an incremental push occurs on a repository whose older bundles were never indexed into `commits_cache.json`,
        // `all_parents_present` will be `false`, ensuring `load_all_commits` scans the older bundles too!
        let all_parents_present = !commits_by_oid.is_empty()
            && commits_by_oid
                .values()
                .all(|c| c.parents.iter().all(|p| commits_by_oid.contains_key(p)));
        let is_complete = if had_existing_cache {
            was_complete && all_parents_present
        } else {
            all_parents_present
        };

        let list: Vec<CommitItem> = commits_by_oid.into_values().collect();
        let list = topological_sort_commits(list, None);

        if let Ok(commits_bytes) = serde_json::to_vec(&list) {
            let compressed = encode_stored_loose_object(&commits_bytes);
            let stored = StoredCommitsCache {
                head_oid: None, // Will be finalized with current head/refs on first read
                refs: BTreeMap::new(),
                complete: is_complete,
                indexed_bundles,
                frontier: Vec::new(),
                commits_compressed: compressed,
            };
            if let Ok(stored_json) = serde_json::to_string(&stored) {
                let _ = self.with_repo_folder(|rf| {
                    write_text_file(rf, COMMITS_CACHE_FILE_NAME, &stored_json, "application/json")
                });
            }
        }
    }

    /// Store one received pack (see the `pack` module docs): up to three pack files split by object type and
    /// an index built from the object ids the server computed, then merge index files if there are too many.
    /// `objects` holds every unpacked object (commit list, `CacheService` warm-up, resolved `REF_DELTA`s).
    pub fn write_pack_chunk(
        &mut self,
        chunk_id: &str,
        received: &[u8],
        entries: &[ReceivedEntry],
        objects: BTreeMap<ObjectId, (ObjectKind, Vec<u8>)>,
    ) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let split = pack::split_received_pack(chunk_id, received, entries, &objects)?;

        let mut new_commit_items: Vec<CommitItem> = Vec::new();
        let mut cache_entries: Vec<(String, String)> = Vec::new();
        let mut cache_batch_bytes: usize = 0;
        for (oid, (kind, body)) in &objects {
            self.known_existing_objects.insert(*oid);
            if *kind == ObjectKind::Blob {
                self.blob_size_cache.insert(*oid, body.len());
                continue;
            }
            let wants_cache = cache_entries.len() < 40 && body.len() <= 65_536;
            if *kind != ObjectKind::Commit && !wants_cache {
                continue;
            }
            let header = gix_object::encode::loose_header(*kind, body.len() as u64);
            let mut loose = Vec::with_capacity(header.len() + body.len());
            loose.extend_from_slice(&header);
            loose.extend_from_slice(body);
            if *kind == ObjectKind::Commit {
                if let Some(item) = parse_commit_item_from_loose(*oid, &loose) {
                    new_commit_items.push(item);
                }
            }
            if wants_cache {
                let encoded = encode_stored_loose_object(&loose);
                if encoded.len() <= 32_768 && cache_batch_bytes + encoded.len() <= 300_000 {
                    cache_batch_bytes += encoded.len();
                    cache_entries.push((git_obj_cache_key(&self.folder_id, &oid.to_hex().to_string()), encoded));
                }
            }
        }
        drop(objects);

        let pack::SplitPack { packs, index } = split;
        let index_bytes = pack::encode_index(&index)?;
        let index_name = pack::chunk_index_file_name(chunk_id);
        let created: Vec<(String, GasFile)> = self.with_objects_folder(|folder| {
            let mut created = Vec::new();
            for (part, data) in packs.iter().enumerate() {
                if let Some(data) = data {
                    let name = pack::pack_file_name(chunk_id, part as u8);
                    let file = create_latin1_file(folder, &name, data);
                    created.push((name, file));
                }
            }
            // The index last: an index on Drive means all of its packs are complete.
            create_latin1_file(folder, &index_name, &index_bytes);
            created
        })?;

        // Make the new objects readable for the rest of this request without reading Drive again.
        self.packs.read_index_names.insert(index_name);
        self.packs.files.extend(created);
        self.packs.add_index(index);
        if let Some(&chunk) = self.packs.chunk_ids.get(chunk_id) {
            for (part, data) in packs.into_iter().enumerate() {
                if let Some(data) = data {
                    self.keep_pack_data(chunk, part as u8, std::rc::Rc::new(data));
                }
            }
        }

        self.record_pushed_commits_in_cache(&new_commit_items, &[format!("pack:{}", chunk_id)]);
        if !cache_entries.is_empty() {
            cache_put_all(&cache_entries, CACHE_TTL_IMMUTABLE_SECS);
        }
        self.merge_indexes_if_needed();
        Ok(())
    }

    /// Merge all index files into one `packs-<sha1>.idx` once there are more than
    /// `MAX_UNMERGED_INDEX_FILES` per-chunk ones, then move the merged inputs to the trash. Readers that listed
    /// the old files can still read them; a reader that sees both reads duplicates of the same locations.
    /// Failures only cost lookup time, so they are logged, not returned.
    fn merge_indexes_if_needed(&mut self) {
        let listed = self.with_objects_folder(|folder| {
            let mut out: Vec<(String, GasFile)> = Vec::new();
            let iter = folder.get_files();
            while iter.has_next() {
                let file = iter.next();
                let name = file.get_name();
                if pack::is_index_file_name(&name) && !file.is_trashed() {
                    out.push((name, file));
                }
            }
            out
        });
        let Ok(files) = listed else {
            return;
        };
        if files.iter().filter(|(n, _)| n.starts_with("pack-")).count() <= MAX_UNMERGED_INDEX_FILES {
            return;
        }
        let mut indexes = Vec::with_capacity(files.len());
        for (name, file) in &files {
            match read_latin1_file(file).and_then(|b| pack::decode_index(&b)) {
                Ok(index) => indexes.push(index),
                Err(e) => {
                    logger::log(&format!("[gitoxide-gas] Not merging pack indexes: {}: {}", name, e));
                    return;
                }
            }
        }
        let merged = pack::merge_indexes(indexes);
        let bytes = match pack::encode_index(&merged) {
            Ok(b) => b,
            Err(e) => {
                logger::log(&format!("[gitoxide-gas] Not merging pack indexes: {}", e));
                return;
            }
        };
        let name = pack::merged_index_file_name(&bytes);
        let _ = self.with_objects_folder(|folder| create_latin1_file(folder, &name, &bytes));
        for (_, file) in &files {
            file.set_trashed(true);
        }
        logger::log(&format!(
            "[gitoxide-gas] Merged {} pack index files into {} ({} objects, {} chunks)",
            files.len(),
            name,
            merged.entries.len(),
            merged.chunks.len()
        ));
    }

    /// Read the next unread index file into `self.packs`; `false` when none is left.
    fn read_next_index(&mut self) -> bool {
        self.ensure_bundle_catalog_loaded();
        while let Some((name, file)) = self.packs.unread_indexes.pop() {
            if !self.packs.read_index_names.insert(name.clone()) {
                continue;
            }
            match read_latin1_file(&file).and_then(|b| pack::decode_index(&b)) {
                Ok(index) => {
                    self.packs.add_index(index);
                    return true;
                }
                Err(e) => logger::log(&format!("[gitoxide-gas] Skipping pack index {}: {}", name, e)),
            }
        }
        false
    }

    /// Where `oid` is stored in a pack, reading index files until it is found.
    fn locate_packed(&mut self, oid: &ObjectId) -> Option<IndexEntry> {
        loop {
            if let Some(e) = self.packs.locations.get(oid) {
                return Some(*e);
            }
            if !self.read_next_index() {
                return None;
            }
        }
    }

    fn keep_pack_data(&mut self, chunk: u32, part: u8, data: std::rc::Rc<Vec<u8>>) {
        if self.packs.data_bytes + data.len() > MAX_PACK_DATA_BYTES {
            self.packs.data.clear();
            self.packs.data_bytes = 0;
        }
        self.packs.data_bytes += data.len();
        self.packs.data.insert((chunk, part), data);
    }

    /// Bytes of a pack file (checked against its index record), read from Drive once per request.
    fn pack_data(&mut self, chunk: u32, part: u8) -> Result<std::rc::Rc<Vec<u8>>, String> {
        if let Some(data) = self.packs.data.get(&(chunk, part)) {
            return Ok(data.clone());
        }
        let (id, info) = self
            .packs
            .chunks
            .get(chunk as usize)
            .and_then(|c| c.packs[part as usize].map(|info| (c.id.clone(), info)))
            .ok_or_else(|| "pack index refers to a missing pack".to_string())?;
        let name = pack::pack_file_name(&id, part);
        let bytes = match self.packs.files.get(&name) {
            Some(file) => read_latin1_file(file)?,
            None => self
                .with_objects_folder(|folder| find_child_file_by_name(folder, &name).map(|f| read_latin1_file(&f)))?
                .ok_or_else(|| format!("pack file {} not found", name))??,
        };
        pack::verify_pack(&bytes, &info).map_err(|e| format!("{}: {}", name, e))?;
        let data = std::rc::Rc::new(bytes);
        self.keep_pack_data(chunk, part, data.clone());
        Ok(data)
    }

    /// Loose bytes (`<kind> <size>\0<body>`) of `oid` from the pack storage.
    fn read_packed_object(&mut self, oid: &ObjectId) -> Option<Vec<u8>> {
        let entry = self.locate_packed(oid)?;
        let result = self.pack_data(entry.chunk, entry.part).and_then(|data| {
            let key = (u64::from(entry.chunk) << 2) | u64::from(entry.part);
            pack::read_pack_object(&data, key, entry.offset as usize, &mut self.base_cache)
        });
        match result {
            Ok((kind, body)) if kind == entry.kind && body.len() == entry.size as usize => {
                let header = gix_object::encode::loose_header(kind, body.len() as u64);
                let mut loose = Vec::with_capacity(header.len() + body.len());
                loose.extend_from_slice(&header);
                loose.extend_from_slice(&body);
                Some(loose)
            }
            Ok(_) => {
                logger::log(&format!("[gitoxide-gas] Pack entry of {} does not match its index", oid.to_hex()));
                None
            }
            Err(e) => {
                logger::log(&format!("[gitoxide-gas] Cannot read {} from its pack: {}", oid.to_hex(), e));
                None
            }
        }
    }

    /// Read the commits of every pack chunk not tagged `pack:<chunk id>` in `indexed` yet (commit list
    /// rebuild). Returns `true` when the time budget ran out before all chunks were read.
    fn scan_packs_for_commits(
        &mut self,
        commits_by_oid: &mut BTreeMap<ObjectId, CommitItem>,
        indexed: &mut BTreeSet<String>,
        start_secs: u64,
    ) -> bool {
        while self.read_next_index() {}
        let mut by_chunk: BTreeMap<u32, Vec<ObjectId>> = BTreeMap::new();
        for e in self.packs.locations.values() {
            if e.kind == ObjectKind::Commit {
                by_chunk.entry(e.chunk).or_default().push(e.oid);
            }
        }
        let total = by_chunk.len();
        for (done, (chunk, oids)) in by_chunk.into_iter().enumerate() {
            let tag = format!("pack:{}", self.packs.chunks[chunk as usize].id);
            if indexed.contains(&tag) {
                continue;
            }
            for oid in oids {
                if commits_by_oid.contains_key(&oid) {
                    continue;
                }
                if let Some(item) = self
                    .read_loose_object(&oid)
                    .and_then(|loose| parse_commit_item_from_loose(oid, &loose))
                {
                    commits_by_oid.insert(oid, item);
                }
            }
            indexed.insert(tag);
            if done + 1 < total && current_unix_secs().saturating_sub(start_secs) >= MAX_COLD_SCAN_SECS {
                return true;
            }
        }
        false
    }

    /// Batch-prefetch multiple Git objects from GAS `CacheService.getScriptCache().getAll(...)`
    /// in a single host call so directory rendering doesn't make N separate cache calls.
    pub fn prefetch_objects(&mut self, oids: &[ObjectId]) {
        let missing: Vec<(ObjectId, String)> = oids
            .iter()
            .filter(|&oid| {
                !self.object_cache.contains_key(oid)
                    && !self.compressed_object_index.contains_key(oid)
                    && !self.blob_size_cache.contains_key(oid)
            })
            .take(100)
            .map(|oid| (*oid, git_obj_cache_key(&self.folder_id, &oid.to_hex().to_string())))
            .collect();
        if missing.is_empty() {
            return;
        }
        let keys: Vec<String> = missing.iter().map(|(_, k)| k.clone()).collect();
        let found = cache_get_all(&keys);
        if found.is_empty() {
            return;
        }
        let key_to_oid: BTreeMap<String, ObjectId> =
            missing.into_iter().map(|(oid, k)| (k, oid)).collect();
        for (k, encoded) in found {
            if let Some(&oid) = key_to_oid.get(&k) {
                self.known_existing_objects.insert(oid);
                self.compressed_object_index.insert(oid, encoded);
            }
        }
    }

    pub fn read_blob_size(&mut self, oid: &ObjectId) -> Option<usize> {
        if let Some(&sz) = self.blob_size_cache.get(oid) {
            return Some(sz);
        }
        if let Some(loose) = self.object_cache.get(oid) {
            if let Ok((ObjectKind::Blob, size, _)) = gix_object::decode::loose_header(loose) {
                return Some(size as usize);
            }
        }
        if let Some(e) = self.locate_packed(oid) {
            return (e.kind == ObjectKind::Blob).then_some(e.size as usize);
        }
        // Pop meta bundles on demand until `blob_size_cache` or `compressed_object_index` has `oid`
        while !self.blob_size_cache.contains_key(oid)
            && !self.compressed_object_index.contains_key(oid)
        {
            let Some(file) = self.unloaded_meta_bundles.pop() else {
                break;
            };
            self.index_bundle_file(&file);
        }
        if let Some(&sz) = self.blob_size_cache.get(oid) {
            return Some(sz);
        }
        let loose = self.read_loose_object(oid)?;
        let (kind, size, _) = gix_object::decode::loose_header(&loose).ok()?;
        if kind == ObjectKind::Blob {
            self.blob_size_cache.insert(*oid, size as usize);
            Some(size as usize)
        } else {
            None
        }
    }

    /// Index a single `bundle_commit_*.json`, `bundle_meta_*.json`, or legacy `bundle_*.json` file
    /// into `self.compressed_object_index` and `self.blob_size_cache` WITHOUT decompressing the objects!
    fn index_bundle_file(&mut self, file: &GasFile) {
        let json_str = file.get_blob().get_data_as_string(None);
        if let Ok(bundle) = serde_json::from_str::<BTreeMap<String, String>>(&json_str) {
            drop(json_str);
            for (hex_key, encoded_val) in bundle {
                if let Some(oid_hex) = hex_key.strip_prefix(BLOB_SIZE_PREFIX) {
                    if let (Ok(b_oid), Ok(sz)) = (
                        ObjectId::from_hex(oid_hex.as_bytes()),
                        encoded_val.trim().parse::<usize>(),
                    ) {
                        self.known_existing_objects.insert(b_oid);
                        self.blob_size_cache.insert(b_oid, sz);
                    }
                    continue;
                }
                if let Ok(b_oid) = ObjectId::from_hex(hex_key.as_bytes()) {
                    self.known_existing_objects.insert(b_oid);
                    self.compressed_object_index.insert(b_oid, encoded_val);
                }
            }
        }
    }

    /// Scan a single bundle file during `load_all_commits`, extracting `Commit` objects via the
    /// 16-byte stack header probe (`decode_if_commit_loose_object`) without retaining millions
    /// of bytes of non-commit `Tree` strings in memory across dozens of bundles.
    fn scan_bundle_for_commits(
        &mut self,
        file: &GasFile,
        commits_by_oid: &mut BTreeMap<ObjectId, CommitItem>,
        indexed_bundles: &mut BTreeSet<String>,
    ) {
        let fname = file.get_name();
        let fid = file.get_id();
        let bundle_tag = if fid.is_empty() {
            fname.clone()
        } else {
            format!("{}#{}", fname, fid)
        };
        if indexed_bundles.contains(&bundle_tag) || indexed_bundles.contains(&fname) {
            return;
        }
        let json_str = file.get_blob().get_data_as_string(None);
        if let Ok(bundle) = serde_json::from_str::<BTreeMap<String, String>>(&json_str) {
            drop(json_str);
            for (hex_key, encoded_val) in bundle {
                if let Some(oid_hex) = hex_key.strip_prefix(BLOB_SIZE_PREFIX) {
                    if let (Ok(b_oid), Ok(sz)) = (
                        ObjectId::from_hex(oid_hex.as_bytes()),
                        encoded_val.trim().parse::<usize>(),
                    ) {
                        self.known_existing_objects.insert(b_oid);
                        self.blob_size_cache.insert(b_oid, sz);
                    }
                    continue;
                }
                if let Ok(b_oid) = ObjectId::from_hex(hex_key.as_bytes()) {
                    self.known_existing_objects.insert(b_oid);
                    let mut is_commit = false;
                    if !commits_by_oid.contains_key(&b_oid) {
                        if let Some(loose) = decode_if_commit_loose_object(&encoded_val) {
                            if let Some(item) = parse_commit_item_from_loose(b_oid, &loose) {
                                commits_by_oid.insert(b_oid, item);
                                is_commit = true;
                            }
                        }
                    } else {
                        is_commit = true;
                    }
                    // Always keep Commit objects and cap non-commit Tree strings in `compressed_object_index`
                    // so scanning dozens of 4 MB `bundle_meta_*.json` files never bloats Wasm RAM!
                    if is_commit || self.compressed_object_index.len() < 2_500 {
                        self.compressed_object_index.insert(b_oid, encoded_val);
                    }
                }
            }
            indexed_bundles.insert(fname);
            indexed_bundles.insert(bundle_tag);
        }
    }

    /// Catalog all bundle files in `objects/` in a single `get_files()` pass without downloading
    /// their contents or calling `get_last_updated()` per file!
    /// Reverses the collected lists so `.pop()` yields the first (newest) file returned by Drive's `getFiles()`.
    pub fn ensure_bundle_catalog_loaded(&mut self) {
        if self.catalog_loaded {
            return;
        }
        self.catalog_loaded = true;

        let mut commit_files: Vec<GasFile> = Vec::new();
        let mut meta_files: Vec<GasFile> = Vec::new();
        let mut blob_files: Vec<GasFile> = Vec::new();
        let mut loose_files: Vec<(ObjectId, GasFile)> = Vec::new();
        let mut pack_files: Vec<(String, GasFile)> = Vec::new();
        let mut index_files: Vec<(String, GasFile)> = Vec::new();
        let mut found_separated_blobs = false;

        let _ = self.with_objects_folder(|objects_folder| {
            let iter = objects_folder.get_files();
            while iter.has_next() {
                let file = iter.next();
                if file.is_trashed() {
                    continue;
                }
                let name = file.get_name();
                if pack::is_pack_file_name(&name) {
                    pack_files.push((name, file));
                } else if pack::is_index_file_name(&name) {
                    index_files.push((name, file));
                } else if name.starts_with("bundle_commit_") && name.ends_with(".json") {
                    commit_files.push(file);
                } else if name.starts_with("bundle_blob_") && name.ends_with(".json") {
                    found_separated_blobs = true;
                    blob_files.push(file);
                } else if name.starts_with("bundle_") && name.ends_with(".json") {
                    meta_files.push(file);
                } else if name.len() == 40 && name.chars().all(|c| c.is_ascii_hexdigit()) {
                    if let Ok(l_oid) = ObjectId::from_hex(name.as_bytes()) {
                        loose_files.push((l_oid, file));
                    }
                }
            }
        });

        if found_separated_blobs {
            self.has_separated_blob_bundles = true;
        }
        for (l_oid, file) in loose_files {
            if !self.compressed_object_index.contains_key(&l_oid) {
                let encoded_val = file.get_blob().get_data_as_string(None);
                self.known_existing_objects.insert(l_oid);
                self.compressed_object_index.insert(l_oid, encoded_val);
            }
        }

        for (name, file) in pack_files {
            self.packs.files.entry(name).or_insert(file);
        }
        // Merged indexes cover most objects: read them first (`pop` takes from the end).
        index_files.retain(|(name, _)| !self.packs.read_index_names.contains(name));
        index_files.sort_by_key(|(name, _)| name.starts_with("packs-"));
        self.packs.unread_indexes = index_files;

        commit_files.reverse();
        meta_files.reverse();
        blob_files.reverse();

        self.unloaded_commit_bundles = commit_files;
        self.unloaded_meta_bundles = meta_files;
        self.unloaded_blob_bundles = blob_files;
    }

    /// Ensure all commit & metadata bundles are indexed into `self.compressed_object_index`.
    pub fn ensure_bundles_loaded(&mut self) {
        self.ensure_bundle_catalog_loaded();
        while let Some(file) = self.unloaded_commit_bundles.pop() {
            self.index_bundle_file(&file);
        }
        while let Some(file) = self.unloaded_meta_bundles.pop() {
            self.index_bundle_file(&file);
        }
    }

    /// Read loose object bytes (`<kind> <size>\0<body>`) by `ObjectId` using a 6-tier lazy hierarchy:
    /// 1. In-memory inflated `object_cache` (0ms)
    /// 2. In-memory `compressed_object_index` (~0.05ms single-object inflate)
    /// 3. GAS `CacheService.getScriptCache()` (~1-2ms, 0 `DriveApp` calls)
    /// 4. Pack storage: index files until `oid` is found, then its pack file (once per request)
    /// 5. Legacy bundles: on-demand newest-first pop of `unloaded_commit_bundles` and `unloaded_meta_bundles` (stops as soon as `oid` is indexed!)
    /// 6. On-demand newest-first pop of `unloaded_blob_bundles` (ONLY if `oid` is a Blob, never for Commit/Tree lookups!)
    pub fn read_loose_object(&mut self, oid: &ObjectId) -> Option<Vec<u8>> {
        if let Some(cached) = self.object_cache.get(oid) {
            return Some(cached.clone());
        }

        if let Some(decoded) = self
            .compressed_object_index
            .get(oid)
            .and_then(|encoded| decode_stored_loose_object(encoded))
        {
            return Some(self.remember_decoded(*oid, decoded));
        }

        let oid_hex = oid.to_hex().to_string();
        let cache_key = git_obj_cache_key(&self.folder_id, &oid_hex);

        if let Some(encoded) = cache_get(&cache_key) {
            if let Some(decoded) = decode_stored_loose_object(&encoded) {
                self.compressed_object_index.insert(*oid, encoded);
                return Some(self.remember_decoded(*oid, decoded));
            }
        }

        if let Some(loose) = self.read_packed_object(oid) {
            if loose.len() <= 65_536 {
                let encoded = encode_stored_loose_object(&loose);
                if encoded.len() <= 32_768 {
                    cache_put(&cache_key, &encoded, CACHE_TTL_IMMUTABLE_SECS);
                }
            }
            return Some(self.remember_decoded(*oid, loose));
        }

        // Legacy storage (JSON bundles / loose files of repositories created before pack storage).
        self.ensure_bundle_catalog_loaded();

        // If `oid` is not already known to be a separated Blob, check commit & meta bundles on-demand (newest first!)
        if !self.blob_size_cache.contains_key(oid) {
            while !self.compressed_object_index.contains_key(oid) {
                let Some(file) = self.unloaded_commit_bundles.pop() else {
                    break;
                };
                self.index_bundle_file(&file);
            }

            if let Some(decoded) = self.decode_indexed_and_share(oid, &cache_key) {
                return Some(decoded);
            }

            while !self.compressed_object_index.contains_key(oid)
                && !self.blob_size_cache.contains_key(oid)
            {
                let Some(file) = self.unloaded_meta_bundles.pop() else {
                    break;
                };
                self.index_bundle_file(&file);
            }

            if let Some(decoded) = self.decode_indexed_and_share(oid, &cache_key) {
                return Some(decoded);
            }
        }

        // Only scan `unloaded_blob_bundles` if `oid` is a known Blob in `blob_size_cache` (or if no meta bundles recorded blob sizes)
        let should_scan_blobs =
            self.blob_size_cache.contains_key(oid) || !self.has_separated_blob_bundles;

        if should_scan_blobs {
            while let Some(file) = self.unloaded_blob_bundles.pop() {
                let json_str = file.get_blob().get_data_as_string(None);
                let mut found_target: Option<Vec<u8>> = None;
                if let Ok(bundle) = serde_json::from_str::<BTreeMap<String, String>>(&json_str) {
                    drop(json_str);
                    for (hex_key, encoded_val) in bundle {
                        let Ok(b_oid) = ObjectId::from_hex(hex_key.as_bytes()) else {
                            continue;
                        };
                        self.known_existing_objects.insert(b_oid);
                        if b_oid == *oid {
                            if let Some(decoded) = decode_stored_loose_object(&encoded_val) {
                                if encoded_val.len() <= 32_768 {
                                    cache_put(&cache_key, &encoded_val, CACHE_TTL_IMMUTABLE_SECS);
                                }
                                found_target = Some(self.remember_decoded(b_oid, decoded));
                            }
                        } else if encoded_val.len() <= 65_536
                            && self.compressed_object_index.len() < 8_000
                        {
                            self.compressed_object_index.insert(b_oid, encoded_val);
                        }
                    }
                }
                if let Some(target_bytes) = found_target {
                    return Some(target_bytes);
                }
            }
        }

        None
    }

    /// Decode `oid` from `compressed_object_index` (if indexed), publish small objects to `CacheService`
    /// for later requests, and cache the inflated bytes in memory.
    fn decode_indexed_and_share(&mut self, oid: &ObjectId, cache_key: &str) -> Option<Vec<u8>> {
        let encoded = self.compressed_object_index.get(oid)?;
        let decoded = decode_stored_loose_object(encoded)?;
        if encoded.len() <= 32_768 {
            cache_put(cache_key, encoded, CACHE_TTL_IMMUTABLE_SECS);
        }
        Some(self.remember_decoded(*oid, decoded))
    }

    fn apply_commit_decorations(
        commits: &mut [CommitItem],
        head_sym: &str,
        head_oid: Option<ObjectId>,
        refs_map: &BTreeMap<String, ObjectId>,
    ) {
        let mut decoration_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (rname, roid) in refs_map {
            let mut labels = Vec::new();
            if Some(*roid) == head_oid && rname == head_sym {
                let short = rname.strip_prefix("refs/heads/").unwrap_or(rname);
                labels.push(format!("HEAD -> {}", short));
            } else if let Some(branch) = rname.strip_prefix("refs/heads/") {
                labels.push(branch.to_string());
            } else if let Some(tag) = rname.strip_prefix("refs/tags/") {
                labels.push(format!("tag: {}", tag));
            } else {
                labels.push(rname.clone());
            }
            decoration_map
                .entry(roid.to_hex().to_string())
                .or_default()
                .extend(labels);
        }
        if let Some(h_oid) = head_oid {
            let entry = decoration_map.entry(h_oid.to_hex().to_string()).or_default();
            if !entry.iter().any(|s| s.starts_with("HEAD")) {
                entry.insert(0, "HEAD".to_string());
            }
        }
        for c in commits.iter_mut() {
            c.refs = decoration_map.get(&c.oid).cloned().unwrap_or_default();
        }
    }

    /// Load all commits reachable from `HEAD` and `refs` using:
    /// 1. Sharded + zlib-compressed `CacheService` (`gcommits_v3:<repo>`, ~2ms, 0 Drive calls).
    /// 2. Persistent `commits_cache.json` in `repo_folder` on Google Drive (~250ms, 1 Drive file read).
    /// 3. Incremental / time-budgeted (`MAX_COLD_SCAN_SECS`) commit walk that never decompresses
    ///    `Tree` or `Blob` objects and checkpoints progress to `commits_cache.json` so initial index
    ///    access on huge repositories never approaches GAS's 6-minute timeout.
    pub fn load_all_commits(&mut self) -> Vec<CommitItem> {
        let start_secs = current_unix_secs();
        let head_sym = self
            .head_symref()
            .unwrap_or_else(|| DEFAULT_BRANCH.to_string());
        let head_oid = self.resolve_ref("HEAD");
        let refs_map = self.list_refs();
        let head_hex = head_oid.map(|h| h.to_hex().to_string());
        let refs_str_map: BTreeMap<String, String> = refs_map
            .iter()
            .map(|(k, v)| (k.clone(), v.to_hex().to_string()))
            .collect();

        let is_graph_complete = |map: &BTreeMap<ObjectId, CommitItem>| -> bool {
            if map.is_empty() {
                return false;
            }
            let mut roots: Vec<ObjectId> = Vec::new();
            if let Some(h) = head_oid {
                roots.push(h);
            }
            for (rname, &r) in &refs_map {
                if (rname.starts_with("refs/heads/") || map.contains_key(&r)) && !roots.contains(&r)
                {
                    roots.push(r);
                }
            }
            if roots.is_empty() {
                return false;
            }
            let mut seen = BTreeSet::new();
            let mut q: VecDeque<ObjectId> = roots.into_iter().collect();
            while let Some(curr) = q.pop_front() {
                if !seen.insert(curr) {
                    continue;
                }
                let Some(c_item) = map.get(&curr) else {
                    return false;
                };
                for p_hex in &c_item.parents {
                    if let Ok(p_oid) = ObjectId::from_hex(p_hex.as_bytes()) {
                        if !seen.contains(&p_oid) {
                            q.push_back(p_oid);
                        }
                    }
                }
            }
            // Also verify no commit in `map` has a dangling parent missing from `map`
            map.values().all(|c| {
                c.parents.iter().all(|p_hex| {
                    ObjectId::from_hex(p_hex.as_bytes())
                        .map(|p_oid| map.contains_key(&p_oid))
                        .unwrap_or(true)
                })
            })
        };

        if let Some(cached_commits) = cache_get_sharded_commits(&self.repo) {
            let temp_map: BTreeMap<ObjectId, CommitItem> = cached_commits
                .iter()
                .filter_map(|c| {
                    ObjectId::from_hex(c.oid.as_bytes())
                        .ok()
                        .map(|oid| (oid, c.clone()))
                })
                .collect();
            if is_graph_complete(&temp_map) {
                return cached_commits;
            }
        }

        // 1. Load persistent `commits_cache.json` from `repo_folder` if present
        let mut commits_by_oid: BTreeMap<ObjectId, CommitItem> = BTreeMap::new();
        let mut indexed_bundles: BTreeSet<String> = BTreeSet::new();

        if let Ok(Some(cache_json)) =
            self.with_repo_folder(|rf| read_text_file(rf, COMMITS_CACHE_FILE_NAME))
        {
            if let Ok(stored) = serde_json::from_str::<StoredCommitsCache>(&cache_json) {
                indexed_bundles = stored.indexed_bundles;
                if let Some(decompressed) = decode_stored_loose_object(&stored.commits_compressed) {
                    if let Ok(cached_list) =
                        serde_json::from_slice::<Vec<CommitItem>>(&decompressed)
                    {
                        for item in &cached_list {
                            if let Ok(c_oid) = ObjectId::from_hex(item.oid.as_bytes()) {
                                commits_by_oid.insert(c_oid, item.clone());
                            }
                        }
                        if stored.complete
                            && stored.head_oid == head_hex
                            && stored.refs == refs_str_map
                            && is_graph_complete(&commits_by_oid)
                        {
                            let mut sorted_list =
                                topological_sort_commits(cached_list, head_hex.as_deref());
                            Self::apply_commit_decorations(
                                &mut sorted_list,
                                &head_sym,
                                head_oid,
                                &refs_map,
                            );
                            cache_put_sharded_commits(&self.repo, &sorted_list);
                            return sorted_list;
                        }
                    }
                }
            }
        }

        // 2. Also include any commits already in `self.compressed_object_index` or `self.object_cache` (e.g. written in this request)
        for (&oid, loose) in self.object_cache.iter() {
            if !commits_by_oid.contains_key(&oid) && loose.starts_with(b"commit ") {
                if let Some(item) = parse_commit_item_from_loose(oid, loose) {
                    commits_by_oid.insert(oid, item);
                }
            }
        }
        for (&oid, encoded) in self.compressed_object_index.iter() {
            if !commits_by_oid.contains_key(&oid) {
                if let Some(loose) = decode_if_commit_loose_object(encoded) {
                    if let Some(item) = parse_commit_item_from_loose(oid, &loose) {
                        commits_by_oid.insert(oid, item);
                    }
                }
            }
        }

        // 3. Catalog `objects/` without downloading blobs
        self.ensure_bundle_catalog_loaded();

        let mut hit_time_budget = false;

        // First scan compact `bundle_commit_*.json` files (contain only Commit & Tag objects!)
        while let Some(file) = self.unloaded_commit_bundles.pop() {
            self.scan_bundle_for_commits(&file, &mut commits_by_oid, &mut indexed_bundles);
            if !commits_by_oid.is_empty()
                && current_unix_secs().saturating_sub(start_secs) >= MAX_COLD_SCAN_SECS
                && !self.unloaded_commit_bundles.is_empty()
            {
                hit_time_budget = true;
                break;
            }
        }

        // Pack storage: commits of chunks the commit list cache does not cover yet.
        if !hit_time_budget && !is_graph_complete(&commits_by_oid) {
            hit_time_budget =
                self.scan_packs_for_commits(&mut commits_by_oid, &mut indexed_bundles, start_secs);
        }

        // Next, if the commit graph from HEAD/refs is not yet complete in `commits_by_oid`,
        // scan unindexed `bundle_meta_*.json` / `bundle_*.json` files.
        // Retain `GasFile` handles so any subsequent `Tree` lookup in the same request still works!
        if !hit_time_budget && !is_graph_complete(&commits_by_oid) {
            let mut retained_meta: Vec<GasFile> = Vec::new();
            while let Some(file) = self.unloaded_meta_bundles.pop() {
                self.scan_bundle_for_commits(&file, &mut commits_by_oid, &mut indexed_bundles);
                let graph_done = is_graph_complete(&commits_by_oid);
                let more_remaining = !self.unloaded_meta_bundles.is_empty();
                retained_meta.push(file);
                if graph_done {
                    break;
                }
                if !commits_by_oid.is_empty()
                    && current_unix_secs().saturating_sub(start_secs) >= MAX_COLD_SCAN_SECS
                    && more_remaining
                {
                    hit_time_budget = true;
                    break;
                }
            }
            while let Some(f) = retained_meta.pop() {
                self.unloaded_meta_bundles.push(f);
            }
        }

        // Collect reachable commits from `HEAD` and `refs` (plus any indexed commits if `HEAD` was in a newer bundle
        // or if all bundles were scanned)
        let mut reachable: Vec<CommitItem> = Vec::new();
        let mut visited: BTreeSet<ObjectId> = BTreeSet::new();
        let mut queue: VecDeque<ObjectId> = VecDeque::new();

        if let Some(h) = head_oid {
            queue.push_back(h);
        }
        for roid in refs_map.values() {
            if !queue.contains(roid) {
                queue.push_back(*roid);
            }
        }

        while let Some(oid) = queue.pop_front() {
            if !visited.insert(oid) {
                continue;
            }
            if let Some(item) = commits_by_oid.get(&oid) {
                for p_hex in &item.parents {
                    if let Ok(p_oid) = ObjectId::from_hex(p_hex.as_bytes()) {
                        if !visited.contains(&p_oid) {
                            queue.push_back(p_oid);
                        }
                    }
                }
                reachable.push(item.clone());
            }
        }

        // Include any additional indexed commits (e.g. when a mid-history bundle was scanned before its child bundle,
        // or in repositories with loose commits) so progressive indexing never loses commits scanned from a bundle!
        for (oid, item) in &commits_by_oid {
            if !visited.contains(oid) {
                reachable.push(item.clone());
            }
        }

        let mut reachable = topological_sort_commits(reachable, head_hex.as_deref());
        Self::apply_commit_decorations(&mut reachable, &head_sym, head_oid, &refs_map);

        // Persist `commits_cache.json` to `repo_folder` so subsequent requests (or progressive continuation)
        // never re-download already-indexed bundles!
        if !reachable.is_empty() || !indexed_bundles.is_empty() {
            if let Ok(commits_bytes) = serde_json::to_vec(&reachable) {
                let compressed = encode_stored_loose_object(&commits_bytes);
                let stored = StoredCommitsCache {
                    head_oid: head_hex,
                    refs: refs_str_map,
                    complete: !hit_time_budget,
                    indexed_bundles,
                    frontier: Vec::new(),
                    commits_compressed: compressed,
                };
                if let Ok(stored_json) = serde_json::to_string(&stored) {
                    let _ = self.with_repo_folder(|rf| {
                        write_text_file(rf, COMMITS_CACHE_FILE_NAME, &stored_json, "application/json")
                    });
                }
            }
            if !hit_time_budget {
                cache_put_sharded_commits(&self.repo, &reachable);
            }
        }

        reachable
    }

    /// Read and decode `(ObjectKind, Vec<u8>)` (body without loose header) for `oid`.
    pub fn read_raw_object(&mut self, oid: &ObjectId) -> Result<Option<(ObjectKind, Vec<u8>)>, String> {
        let Some(loose) = self.read_loose_object(oid) else {
            return Ok(None);
        };
        let (kind, size, offset) = gix_object::decode::loose_header(&loose)
            .map_err(|e| format!("Corrupt loose object header for {}: {}", oid.to_hex(), e))?;
        let end = offset + (size as usize);
        if loose.len() < end {
            return Err(format!(
                "Truncated loose object {}: expected {} bytes, got {}",
                oid.to_hex(),
                end,
                loose.len()
            ));
        }
        Ok(Some((kind, loose[offset..end].to_vec())))
    }

    /// List all references (`refs/...`) in sorted order.
    pub fn list_refs(&mut self) -> BTreeMap<String, ObjectId> {
        self.ensure_meta_loaded();
        self.refs_cache.clone().unwrap_or_default()
    }

    /// Return the symbolic target of `HEAD` (e.g. `Some("refs/heads/main")`) if `HEAD` is a symref.
    pub fn head_symref(&mut self) -> Option<String> {
        self.ensure_meta_loaded();
        let head_val = self.head_cache.clone().unwrap_or_default();
        head_val
            .strip_prefix("ref:")
            .map(|target| target.trim().to_string())
    }

    /// Resolve a reference name (`HEAD` or `refs/...`) to its `ObjectId`.
    pub fn resolve_ref(&mut self, name: &str) -> Option<ObjectId> {
        self.ensure_meta_loaded();
        if name == "HEAD" {
            if let Some(sym) = self.head_symref() {
                if let Some(oid) = self.resolve_ref(&sym) {
                    return Some(oid);
                }
            }
            let head_raw = self.head_cache.clone().unwrap_or_default();
            if let Ok(oid) = ObjectId::from_hex(head_raw.trim().as_bytes()) {
                return Some(oid);
            }
            return self
                .refs_cache
                .as_ref()
                .and_then(|m| m.values().next().copied());
        }
        self.refs_cache
            .as_ref()
            .and_then(|m| m.get(name).copied())
    }

    /// Return `true` if `oid` is stored in this repository (cheap in-memory checks first, then a full lookup).
    pub fn has_object(&mut self, oid: &ObjectId) -> bool {
        self.known_existing_objects.contains(oid)
            || self.object_cache.contains_key(oid)
            || self.compressed_object_index.contains_key(oid)
            || self.locate_packed(oid).is_some()
            || self.read_loose_object(oid).is_some()
    }

    /// Update and/or delete several references (null `new_oid` = delete) and persist `refs.json`
    /// (and `HEAD` if needed) in Google Drive with a single write.
    pub fn apply_ref_updates(&mut self, updates: &[(String, ObjectId)]) -> Result<(), String> {
        for (ref_name, _) in updates {
            gix_validate::reference::name(ref_name.as_bytes().as_bstr())
                .map_err(|e| format!("Invalid reference name '{}': {}", ref_name, e))?;
        }

        self.ensure_meta_loaded();
        let current_sym = self.head_symref();

        let should_update_head = {
            let refs = self.refs_cache.get_or_insert_with(BTreeMap::new);
            let mut first_new_branch: Option<&str> = None;
            for (ref_name, new_oid) in updates {
                if new_oid.is_null() {
                    refs.remove(ref_name);
                } else {
                    refs.insert(ref_name.clone(), *new_oid);
                    if first_new_branch.is_none() && ref_name.starts_with("refs/heads/") {
                        first_new_branch = Some(ref_name.as_str());
                    }
                }
            }
            // Point HEAD at a pushed branch only when HEAD's current target does not exist.
            first_new_branch
                .filter(|_| {
                    current_sym
                        .as_ref()
                        .map(|sym| !refs.contains_key(sym))
                        .unwrap_or(true)
                })
                .map(str::to_string)
        };

        let serialized_map: BTreeMap<String, String> = self
            .refs_cache
            .as_ref()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.to_hex().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let json = serde_json::to_string_pretty(&serialized_map)
            .map_err(|e| format!("Failed to serialize refs.json: {}", e))?;

        let new_head_opt = should_update_head.map(|ref_name| {
            let new_head = format!("ref: {}", ref_name);
            self.head_cache = Some(new_head.clone());
            new_head
        });

        self.with_repo_folder(|repo_folder| {
            write_text_file(repo_folder, REFS_FILE_NAME, &json, "application/json");
            if let Some(new_head) = new_head_opt {
                write_text_file(
                    repo_folder,
                    HEAD_FILE_NAME,
                    &format!("{}\n", new_head),
                    "text/plain",
                );
            }
        })?;

        let head_str = self
            .head_cache
            .clone()
            .unwrap_or_else(|| format!("ref: {}", DEFAULT_BRANCH));
        if let Ok(meta_json) = serde_json::to_string(&CachedRepoMeta {
            head: head_str,
            refs: serialized_map,
        }) {
            cache_put(&repo_meta_cache_key(&self.repo), &meta_json, CACHE_TTL_META_SECS);
        }

        let mut invalidate_keys = vec![repo_commits_cache_key(&self.repo)];
        if let Ok(root_id) = get_root_drive_folder_id() {
            invalidate_keys.push(repos_list_cache_key(&root_id));
        }
        cache_remove_all(&invalidate_keys);

        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CommitItem {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub timestamp: i64,
    pub summary: String,
    pub body: String,
    pub refs: Vec<String>,
}

/// Abstract reader over a Git repository so `resolve_commit_browser_request`
/// works identically across Google Drive (`GasGitStore`) and in-memory unit tests.
pub trait GitObjectReader {
    fn read_loose(&mut self, oid: &ObjectId) -> Option<Vec<u8>>;
    fn list_commits(&mut self) -> Vec<CommitItem>;
    fn prefetch_objects(&mut self, _oids: &[ObjectId]) {}
    fn read_blob_size(&mut self, oid: &ObjectId) -> Option<usize> {
        let loose = self.read_loose(oid)?;
        let (kind, size, _) = gix_object::decode::loose_header(&loose).ok()?;
        if kind == ObjectKind::Blob {
            Some(size as usize)
        } else {
            None
        }
    }
}

impl GitObjectReader for GasGitStore {
    fn read_loose(&mut self, oid: &ObjectId) -> Option<Vec<u8>> {
        self.read_loose_object(oid)
    }

    fn list_commits(&mut self) -> Vec<CommitItem> {
        self.load_all_commits()
    }

    fn prefetch_objects(&mut self, oids: &[ObjectId]) {
        GasGitStore::prefetch_objects(self, oids);
    }

    fn read_blob_size(&mut self, oid: &ObjectId) -> Option<usize> {
        GasGitStore::read_blob_size(self, oid)
    }
}

/// Inflate exactly `expected_size` bytes from a zlib stream at the start of `input`.
/// Rejects sizes above `MAX_OBJECT_BYTES` (no attacker-sized allocation) and streams that
/// produce fewer bytes than declared (previously such objects were silently zero-padded).
pub fn inflate_pack_entry(
    inflate: &mut Inflate,
    input: &[u8],
    expected_size: usize,
) -> Result<(Vec<u8>, usize), String> {
    if expected_size > MAX_OBJECT_BYTES {
        return Err(format!(
            "object too large ({} bytes, limit {} bytes)",
            expected_size, MAX_OBJECT_BYTES
        ));
    }
    inflate.reset();
    let mut out = vec![0u8; expected_size.max(1)];
    let (status, consumed_in, produced_out) = inflate
        .once(input, &mut out)
        .map_err(|e| format!("zlib inflate error: {}", e))?;
    if status != ZlibStatus::StreamEnd || produced_out != expected_size {
        return Err(format!(
            "incomplete zlib stream in pack entry (status={:?}, expected={} bytes, got={})",
            status, expected_size, produced_out
        ));
    }
    out.truncate(expected_size);
    Ok((out, consumed_in))
}
