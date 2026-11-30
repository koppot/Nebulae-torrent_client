use crate::commands::torrent::{TorrentFileItem, TorrentTrackerItem};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TorrentPathHygieneReport {
    /// Definite unwanted junk files (e.g. desktop.ini, .DS_Store, AppleDouble ._*, _DS* variants, Thumbs.db)
    pub definite_unwanted: Vec<String>,
    /// Entries requiring review (e.g. AACS folders needing decryption verification, or other dot-prefixed items)
    pub needs_review: Vec<String>,
    /// Has any definite unwanted items
    pub has_unwanted: bool,
    /// Has any items requiring review
    pub has_review: bool,
    /// Recommendation message
    pub recommendation: String,
}

impl TorrentPathHygieneReport {
    pub fn is_clean(&self) -> bool {
        !self.has_unwanted && !self.has_review
    }
}

/// Normalizes path separators to '/' and trims whitespace.
pub fn normalize_torrent_path(path: &str) -> String {
    path.trim().replace('\\', "/")
}

/// Checks whether a single path component or relative path is definite unwanted junk.
/// Case-insensitive match for:
/// - desktop.ini
/// - .ds_store
/// - thumbs.db
/// - ._* (AppleDouble resource fork)
/// - _ds* (e.g. _ds_store)
pub fn is_definite_unwanted_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "desktop.ini"
        || lower == ".ds_store"
        || lower == "thumbs.db"
        || lower == "__macosx"
        || lower.starts_with("._")
        || lower.starts_with("_ds")
}

/// Inspects a list of relative paths for hygiene compliance against ADC tracker standards.
pub fn inspect_paths_hygiene(paths: &[String]) -> TorrentPathHygieneReport {
    let mut definite_unwanted = Vec::new();
    let mut needs_review = Vec::new();

    for raw_path in paths {
        let normalized = normalize_torrent_path(raw_path);
        if normalized.is_empty() {
            continue;
        }

        let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        let mut is_unwanted = false;
        let mut has_aacs = false;
        let mut has_dot_component = false;

        for seg in &segments {
            if is_definite_unwanted_entry(seg) {
                is_unwanted = true;
                break;
            }
            let seg_lower = seg.to_ascii_lowercase();
            if seg_lower == "aacs" {
                has_aacs = true;
            }
            if seg.starts_with('.') && !is_definite_unwanted_entry(seg) {
                has_dot_component = true;
            }
        }

        if is_unwanted {
            definite_unwanted.push(normalized);
        } else if has_aacs || has_dot_component {
            needs_review.push(normalized);
        }
    }

    definite_unwanted.sort();
    definite_unwanted.dedup();
    needs_review.sort();
    needs_review.dedup();

    let has_unwanted = !definite_unwanted.is_empty();
    let has_review = !needs_review.is_empty();

    let recommendation = if has_unwanted && has_review {
        "Definite unwanted OS junk files detected, and some entries (such as AACS or hidden items) need review. Remove unwanted files and ensure disc encryption is stripped before recreating your torrent."
            .to_string()
    } else if has_unwanted {
        "Definite unwanted OS junk files detected. Please delete these files from your source directory and recreate the torrent."
            .to_string()
    } else if has_review {
        "AACS directory or hidden entries detected. If uploading Blu-ray/UHD media, please verify all AACS encryption has been stripped."
            .to_string()
    } else {
        "Directory structure is clean and meets tracker standards.".to_string()
    };

    TorrentPathHygieneReport {
        definite_unwanted,
        needs_review,
        has_unwanted,
        has_review,
        recommendation,
    }
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RawMetainfo {
    pub announce: Option<String>,
    #[serde(rename = "announce-list")]
    pub announce_list: Option<Vec<Vec<String>>>,
    pub comment: Option<String>,
    #[serde(rename = "created by")]
    pub created_by: Option<String>,
    #[serde(rename = "creation date")]
    pub creation_date: Option<u64>,
    pub info: RawInfo,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RawInfo {
    pub name: Option<String>,
    #[serde(rename = "piece length")]
    pub piece_length: Option<u32>,
    #[serde(with = "serde_bytes", default)]
    pub pieces: Vec<u8>,
    pub length: Option<u64>,
    pub files: Option<Vec<RawFile>>,
    pub private: Option<u8>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct RawFile {
    pub length: u64,
    pub path: Vec<String>,
}

/// Returns the end offset of the bencoded value starting at `pos`.
fn bencode_value_end(b: &[u8], pos: usize, depth: u32) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    match *b.get(pos)? {
        b'i' => {
            let end = b[pos..].iter().position(|&c| c == b'e')?;
            Some(pos + end + 1)
        }
        b'l' => {
            let mut p = pos + 1;
            while *b.get(p)? != b'e' {
                p = bencode_value_end(b, p, depth + 1)?;
            }
            Some(p + 1)
        }
        b'd' => {
            let mut p = pos + 1;
            while *b.get(p)? != b'e' {
                p = bencode_value_end(b, p, depth + 1)?;
                p = bencode_value_end(b, p, depth + 1)?;
            }
            Some(p + 1)
        }
        b'0'..=b'9' => {
            let colon = b[pos..].iter().position(|&c| c == b':')?;
            let len: usize = std::str::from_utf8(&b[pos..pos + colon])
                .ok()?
                .parse()
                .ok()?;
            let end = pos.checked_add(colon + 1)?.checked_add(len)?;
            (end <= b.len()).then_some(end)
        }
        _ => None,
    }
}

/// Original bytes of the top-level "info" value of a .torrent file.
fn raw_info_slice(bytes: &[u8]) -> Option<&[u8]> {
    if *bytes.first()? != b'd' {
        return None;
    }
    let mut p = 1;
    while *bytes.get(p)? != b'e' {
        let key_end = bencode_value_end(bytes, p, 0)?;
        let colon = bytes[p..key_end].iter().position(|&c| c == b':')?;
        let key = &bytes[p + colon + 1..key_end];
        let val_end = bencode_value_end(bytes, key_end, 0)?;
        if key == b"info" {
            return Some(&bytes[key_end..val_end]);
        }
        p = val_end;
    }
    None
}

#[derive(Debug, Clone)]
pub struct ParsedTorrent {
    pub name: String,
    pub total_bytes: u64,
    pub piece_size: u32,
    pub total_pieces: u32,
    pub info_hash: String,
    pub raw_info_hash: [u8; 20],
    pub is_private: bool,
    pub is_multi_file: bool,
    pub files: Vec<TorrentFileItem>,
    pub trackers: Vec<TorrentTrackerItem>,
    pub comment: String,
    pub created_by: String,
}

impl ParsedTorrent {
    pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        let bytes = std::fs::read(path.as_ref())
            .map_err(|e| format!("Failed to read .torrent file: {e}"))?;
        Self::parse_bytes(&bytes)
    }

    pub fn parse_bytes(bytes: &[u8]) -> Result<Self, String> {
        let metainfo: RawMetainfo = serde_bencode::from_bytes(bytes)
            .map_err(|e| format!("Failed to decode bencode torrent metainfo: {e}"))?;

        // The info hash covers the original bytes of the 'info' dict. Re-encoding the typed
        // struct drops keys it does not model (e.g. "source"), which yields a different hash.
        let info_bytes = match raw_info_slice(bytes) {
            Some(raw) => raw.to_vec(),
            None => serde_bencode::to_bytes(&metainfo.info)
                .map_err(|e| format!("Failed to re-encode info dict for hash calculation: {e}"))?,
        };

        let mut hasher = Sha1::new();
        hasher.update(&info_bytes);
        let hash_result = hasher.finalize();
        let mut raw_info_hash = [0u8; 20];
        raw_info_hash.copy_from_slice(&hash_result);
        let info_hash = hex::encode(raw_info_hash);

        let name = metainfo
            .info
            .name
            .clone()
            .unwrap_or_else(|| "Unknown Torrent".to_string());

        let piece_size = metainfo.info.piece_length.unwrap_or(1_048_576);
        let total_pieces = (metainfo.info.pieces.len() / 20) as u32;
        let is_private = metainfo.info.private.unwrap_or(0) == 1;

        let mut files = Vec::new();
        let total_bytes: u64;
        let is_multi_file: bool;

        if let Some(raw_files) = &metainfo.info.files {
            is_multi_file = true;
            let mut sum = 0u64;
            for (idx, f) in raw_files.iter().enumerate() {
                let file_path = f.path.join("/");
                sum += f.length;
                files.push(TorrentFileItem {
                    index: idx as u32,
                    name: file_path,
                    size_bytes: f.length,
                    progress: 0.0,
                    priority: 1,
                });
            }
            total_bytes = sum;
        } else {
            is_multi_file = false;
            let len = metainfo.info.length.unwrap_or(0);
            total_bytes = len;
            files.push(TorrentFileItem {
                index: 0,
                name: name.clone(),
                size_bytes: len,
                progress: 0.0,
                priority: 1,
            });
        }

        // Collect all unique tracker URLs from announce and announce-list
        let mut tracker_urls = Vec::new();
        if let Some(ann) = &metainfo.announce {
            if !ann.trim().is_empty() {
                tracker_urls.push((0u32, ann.trim().to_string()));
            }
        }
        if let Some(list) = &metainfo.announce_list {
            for (tier_idx, tier) in list.iter().enumerate() {
                for url in tier {
                    if !url.trim().is_empty() && !tracker_urls.iter().any(|(_, u)| u == url.trim())
                    {
                        tracker_urls.push((tier_idx as u32, url.trim().to_string()));
                    }
                }
            }
        }

        let trackers = tracker_urls
            .into_iter()
            .map(|(tier, url)| TorrentTrackerItem {
                tier,
                url,
                status: "Queued".to_string(),
                seeds: None,
                peers: None,
                downloaded: 0,
                message: "Awaiting announce".to_string(),
                last_announce: None,
                next_announce: None,
            })
            .collect();

        Ok(ParsedTorrent {
            name,
            total_bytes,
            piece_size,
            total_pieces,
            info_hash,
            raw_info_hash,
            is_private,
            is_multi_file,
            files,
            trackers,
            comment: metainfo.comment.unwrap_or_default(),
            created_by: metainfo
                .created_by
                .unwrap_or_else(|| "Nebulae Metainfo".to_string()),
        })
    }
}

pub mod hex {
    pub fn encode<T: AsRef<[u8]>>(data: T) -> String {
        data.as_ref().iter().map(|b| format!("{:02x}", b)).collect()
    }
}

/// Perform an HTTP/HTTPS tracker announce to fetch real seed and peer counts.
pub async fn announce_http_tracker(
    tracker_url: &str,
    info_hash: &[u8; 20],
    peer_id: &[u8; 20],
    port: u16,
    left_bytes: u64,
) -> Result<(u32, u32), String> {
    if !tracker_url.starts_with("http://") && !tracker_url.starts_with("https://") {
        return Err("Only HTTP/HTTPS trackers supported directly".to_string());
    }

    // Binary URL-encode info_hash and peer_id
    let mut encoded_hash = String::with_capacity(60);
    for byte in info_hash {
        encoded_hash.push_str(&format!("%{:02x}", byte));
    }

    let mut encoded_peer_id = String::with_capacity(60);
    for byte in peer_id {
        encoded_peer_id.push_str(&format!("%{:02x}", byte));
    }

    let separator = if tracker_url.contains('?') { "&" } else { "?" };
    let full_url = format!(
        "{}{}info_hash={}&peer_id={}&port={}&uploaded=0&downloaded=0&left={}&compact=1&event=started",
        tracker_url, separator, encoded_hash, encoded_peer_id, port, left_bytes
    );

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        // FULL certificate/hostname validation, everywhere: an invalid or
        // misconfigured tracker cert fails the announce loudly instead of
        // being silently accepted (fail-closed contract).
        .user_agent("qBittorrent/4.6.5")
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {e}"))?;

    let resp = client
        .get(&full_url)
        .send()
        .await
        .map_err(|e| format!("Tracker request error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Tracker returned HTTP {}", resp.status()));
    }

    let body = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read tracker response body: {e}"))?;

    #[derive(Debug, Deserialize)]
    struct TrackerResponse {
        #[serde(rename = "failure reason")]
        failure_reason: Option<String>,
        complete: Option<u32>,
        incomplete: Option<u32>,
    }

    let tr_resp: TrackerResponse = serde_bencode::from_bytes(&body)
        .map_err(|e| format!("Failed to parse tracker bencode response: {e}"))?;

    if let Some(err) = tr_resp.failure_reason {
        return Err(format!("Tracker failure: {err}"));
    }

    let seeds = tr_resp.complete.unwrap_or(0);
    let peers = tr_resp.incomplete.unwrap_or(0);
    Ok((seeds, peers))
}

/// Create physical download directories and placeholder files on the filesystem.
pub fn ensure_torrent_storage(save_path: &Path, parsed: &ParsedTorrent) -> Result<PathBuf, String> {
    let content_dir = if parsed.is_multi_file {
        save_path.join(&parsed.name)
    } else {
        save_path.to_path_buf()
    };

    if save_path.exists() {
        let _ = std::fs::create_dir_all(&content_dir);

        // Create subdirectories for files if any
        for file in &parsed.files {
            let file_path = content_dir.join(&file.name);
            if let Some(parent) = file_path.parent() {
                if !parent.exists() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
        }
    }

    Ok(content_dir)
}

/// Error text returned when a creation job is cancelled.
pub const CREATE_TORRENT_CANCELLED: &str = "cancelled";

/// Writes `bytes` to `target` so that a cancel that arrives while the file is
/// being written leaves an existing `target` untouched: the bytes go to a
/// sibling temp file, the cancel check runs once more, and only then is the
/// temp file renamed over `target`.
fn write_unless_cancelled(
    target: &Path,
    bytes: &[u8],
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut tmp_name = target.as_os_str().to_owned();
    tmp_name.push(format!(".nebulae-tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    std::fs::write(&tmp, bytes).map_err(|e| {
        format!(
            "Failed to write .torrent file to '{}': {e}",
            target.display()
        )
    })?;
    if is_cancelled() {
        let _ = std::fs::remove_file(&tmp);
        return Err(CREATE_TORRENT_CANCELLED.to_string());
    }
    std::fs::rename(&tmp, target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!(
            "Failed to write .torrent file to '{}': {e}",
            target.display()
        )
    })
}

/// Create a real .torrent file from a source file or directory.
pub fn build_torrent_file(
    source: &Path,
    output_dir_or_file: &Path,
    piece_size_kib: u32,
    trackers: &[String],
    is_private: bool,
    comment: &str,
    created_by: &str,
) -> Result<PathBuf, String> {
    build_torrent_file_cancellable(
        source,
        output_dir_or_file,
        piece_size_kib,
        trackers,
        is_private,
        comment,
        created_by,
        &|| false,
    )
}

/// Same as [`build_torrent_file`], but `is_cancelled` is asked before every piece
/// is read and hashed, and once more right before the file is put in place.
/// When it answers true the job returns `Err(CREATE_TORRENT_CANCELLED)`; the
/// .torrent file is only created after all hashing succeeded, so a cancelled
/// job leaves no partial output and never touches an existing file of the same
/// name.
#[allow(clippy::too_many_arguments)]
pub fn build_torrent_file_cancellable(
    source: &Path,
    output_dir_or_file: &Path,
    piece_size_kib: u32,
    trackers: &[String],
    is_private: bool,
    comment: &str,
    created_by: &str,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<PathBuf, String> {
    let check_cancel = || {
        if is_cancelled() {
            Err(CREATE_TORRENT_CANCELLED.to_string())
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    if !source.exists() {
        return Err(format!("Source path '{}' does not exist", source.display()));
    }

    let piece_length = (piece_size_kib.max(16) as usize) * 1024;
    let name = source
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "content".to_string());

    let raw_info = if source.is_file() {
        let file_len = std::fs::metadata(source)
            .map_err(|e| format!("Failed to read metadata for '{}': {e}", source.display()))?
            .len();

        let mut f = std::fs::File::open(source)
            .map_err(|e| format!("Failed to open file '{}': {e}", source.display()))?;

        let mut pieces = Vec::new();
        let mut buf = vec![0u8; piece_length];
        use std::io::Read;
        loop {
            check_cancel()?;
            let mut read_in_piece = 0;
            while read_in_piece < piece_length {
                let n = f
                    .read(&mut buf[read_in_piece..])
                    .map_err(|e| format!("Error reading source file: {e}"))?;
                if n == 0 {
                    break;
                }
                read_in_piece += n;
            }
            if read_in_piece == 0 {
                break;
            }
            let mut hasher = Sha1::new();
            hasher.update(&buf[..read_in_piece]);
            pieces.extend_from_slice(&hasher.finalize());
            if read_in_piece < piece_length {
                break;
            }
        }

        RawInfo {
            name: Some(name.clone()),
            piece_length: Some(piece_length as u32),
            pieces,
            length: Some(file_len),
            files: None,
            private: Some(if is_private { 1 } else { 0 }),
        }
    } else if source.is_dir() {
        fn collect_files(
            root: &Path,
            dir: &Path,
            list: &mut Vec<(PathBuf, Vec<String>, u64)>,
        ) -> Result<(), String> {
            let entries = std::fs::read_dir(dir)
                .map_err(|e| format!("Failed to read directory '{}': {e}", dir.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("Directory read error: {e}"))?;
                let path = entry.path();
                let fname = entry.file_name().to_string_lossy().to_string();
                if fname.starts_with('.') || is_definite_unwanted_entry(&fname) {
                    continue; // Skip OS junk files like .DS_Store, Thumbs.db, desktop.ini
                }
                if path.is_dir() {
                    collect_files(root, &path, list)?;
                } else if path.is_file() {
                    let rel = path
                        .strip_prefix(root)
                        .map_err(|e| format!("Strip prefix error: {e}"))?;
                    let comps: Vec<String> = rel
                        .iter()
                        .map(|c| c.to_string_lossy().to_string())
                        .collect();
                    let len = entry
                        .metadata()
                        .map_err(|e| format!("File metadata error: {e}"))?
                        .len();
                    list.push((path, comps, len));
                }
            }
            Ok(())
        }

        let mut file_list = Vec::new();
        collect_files(source, source, &mut file_list)?;
        if file_list.is_empty() {
            return Err("Cannot create torrent from an empty directory".to_string());
        }
        file_list.sort_by(|a, b| a.1.cmp(&b.1));

        let mut pieces = Vec::new();
        let mut buf = vec![0u8; piece_length];
        let mut buf_pos = 0;

        use std::io::Read;
        for (fpath, _, _) in &file_list {
            check_cancel()?;
            let mut file = std::fs::File::open(fpath)
                .map_err(|e| format!("Failed to open '{}': {e}", fpath.display()))?;
            loop {
                check_cancel()?;
                let n = file
                    .read(&mut buf[buf_pos..])
                    .map_err(|e| format!("Read error on '{}': {e}", fpath.display()))?;
                if n == 0 {
                    break;
                }
                buf_pos += n;
                if buf_pos == piece_length {
                    let mut hasher = Sha1::new();
                    hasher.update(&buf);
                    pieces.extend_from_slice(&hasher.finalize());
                    buf_pos = 0;
                }
            }
        }
        if buf_pos > 0 {
            let mut hasher = Sha1::new();
            hasher.update(&buf[..buf_pos]);
            pieces.extend_from_slice(&hasher.finalize());
        }

        let raw_files: Vec<RawFile> = file_list
            .into_iter()
            .map(|(_, path, length)| RawFile { length, path })
            .collect();

        RawInfo {
            name: Some(name.clone()),
            piece_length: Some(piece_length as u32),
            pieces,
            length: None,
            files: Some(raw_files),
            private: Some(if is_private { 1 } else { 0 }),
        }
    } else {
        return Err("Source path must be a regular file or directory".to_string());
    };

    check_cancel()?;
    let announce = trackers.first().cloned();
    let announce_list = if trackers.len() > 1 {
        Some(trackers.iter().map(|t| vec![t.clone()]).collect())
    } else {
        None
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let raw_meta = RawMetainfo {
        announce,
        announce_list,
        comment: if comment.trim().is_empty() {
            None
        } else {
            Some(comment.trim().to_string())
        },
        created_by: if created_by.trim().is_empty() {
            None
        } else {
            Some(created_by.trim().to_string())
        },
        creation_date: Some(now),
        info: raw_info,
    };

    let bencode_bytes = serde_bencode::to_bytes(&raw_meta)
        .map_err(|e| format!("Failed to bencode metainfo: {e}"))?;

    let target_file_path = if output_dir_or_file.is_dir()
        || output_dir_or_file
            .extension()
            .map(|e| e != "torrent" && e != "adc")
            .unwrap_or(true)
    {
        std::fs::create_dir_all(output_dir_or_file).map_err(|e| {
            format!(
                "Failed to create output directory '{}': {e}",
                output_dir_or_file.display()
            )
        })?;
        output_dir_or_file.join(format!("{}.torrent", name))
    } else {
        if let Some(parent) = output_dir_or_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        output_dir_or_file.to_path_buf()
    };

    write_unless_cancelled(&target_file_path, &bencode_bytes, is_cancelled)?;

    Ok(target_file_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TmpDir(PathBuf);
    impl TmpDir {
        fn new() -> Self {
            use std::sync::atomic::AtomicU32;
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!(
                "nebulae-metainfo-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&p).unwrap();
            TmpDir(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cancelled_creation_writes_nothing_and_keeps_an_existing_torrent() {
        let dir = TmpDir::new();
        let src = dir.path().join("movie.bin");
        std::fs::write(&src, vec![7u8; 200_000]).unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let existing = out.join("movie.bin.torrent");
        std::fs::write(&existing, b"previous torrent").unwrap();

        let err = build_torrent_file_cancellable(
            &src,
            &out,
            16,
            &["http://t.example/announce".to_string()],
            true,
            "",
            "t",
            &|| true,
        )
        .unwrap_err();
        assert_eq!(err, CREATE_TORRENT_CANCELLED);
        assert_eq!(std::fs::read(&existing).unwrap(), b"previous torrent");
        let names: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "no extra or partial output: {names:?}");
    }

    #[test]
    fn cancel_flag_is_checked_for_directory_sources_too() {
        let dir = TmpDir::new();
        let src = dir.path().join("pack");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.bin"), vec![1u8; 70_000]).unwrap();
        std::fs::write(src.join("b.bin"), vec![2u8; 70_000]).unwrap();
        let out = dir.path().join("out");
        let err = build_torrent_file_cancellable(&src, &out, 16, &[], true, "", "t", &|| true)
            .unwrap_err();
        assert_eq!(err, CREATE_TORRENT_CANCELLED);
        assert!(!out.exists() || std::fs::read_dir(&out).unwrap().next().is_none());
    }

    /// A cancel that arrives while hashing is already under way (not one that
    /// was set before the job started) must stop it at the next piece.
    #[test]
    fn cancel_during_hashing_stops_at_the_next_piece_for_files_and_directories() {
        let dir = TmpDir::new();
        let file = dir.path().join("movie.bin");
        std::fs::write(&file, vec![5u8; 16 * 1024 * 8]).unwrap(); // 8 pieces of 16 KiB
        let pack = dir.path().join("pack");
        std::fs::create_dir_all(&pack).unwrap();
        std::fs::write(pack.join("a.bin"), vec![1u8; 16 * 1024 * 4]).unwrap();
        std::fs::write(pack.join("b.bin"), vec![2u8; 16 * 1024 * 4]).unwrap();

        for (src, name) in [(&file, "out-file"), (&pack, "out-dir")] {
            let out = dir.path().join(name);
            let asked = AtomicUsize::new(0);
            // Never cancelled: the answer is requested at least once per piece.
            build_torrent_file_cancellable(src, &out, 16, &[], true, "", "t", &|| {
                asked.fetch_add(1, Ordering::Relaxed);
                false
            })
            .unwrap();
            assert!(
                asked.load(Ordering::Relaxed) >= 8,
                "{name}: checked {} times for 8 pieces",
                asked.load(Ordering::Relaxed)
            );

            // Cancelled on the 3rd question: hashing stops there, nothing is written.
            let out2 = dir.path().join(format!("{name}-cancelled"));
            let asked = AtomicUsize::new(0);
            let err = build_torrent_file_cancellable(src, &out2, 16, &[], true, "", "t", &|| {
                asked.fetch_add(1, Ordering::Relaxed) + 1 >= 3
            })
            .unwrap_err();
            assert_eq!(err, CREATE_TORRENT_CANCELLED);
            assert_eq!(asked.load(Ordering::Relaxed), 3, "{name}: stopped at once");
            assert!(!out2.exists() || std::fs::read_dir(&out2).unwrap().next().is_none());
        }
    }

    #[test]
    fn cancel_while_the_file_is_written_leaves_an_existing_torrent_untouched() {
        let dir = TmpDir::new();
        let target = dir.path().join("movie.torrent");
        std::fs::write(&target, b"previous torrent").unwrap();

        // The cancel arrives after the bytes were written to the temp file.
        let err = write_unless_cancelled(&target, b"new torrent", &|| true).unwrap_err();
        assert_eq!(err, CREATE_TORRENT_CANCELLED);
        assert_eq!(std::fs::read(&target).unwrap(), b"previous torrent");
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 1, "temp file removed: {left:?}");

        // Not cancelled: the file is replaced.
        write_unless_cancelled(&target, b"new torrent", &|| false).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new torrent");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn uncancelled_creation_matches_the_plain_entry_point() {
        let dir = TmpDir::new();
        let src = dir.path().join("movie.bin");
        std::fs::write(&src, vec![9u8; 100_000]).unwrap();
        let trackers = ["http://t.example/announce".to_string()];
        let a =
            build_torrent_file(&src, &dir.path().join("a"), 16, &trackers, true, "c", "t").unwrap();
        let b = build_torrent_file_cancellable(
            &src,
            &dir.path().join("b"),
            16,
            &trackers,
            true,
            "c",
            "t",
            &|| false,
        )
        .unwrap();
        let pa = ParsedTorrent::parse_bytes(&std::fs::read(a).unwrap()).unwrap();
        let pb = ParsedTorrent::parse_bytes(&std::fs::read(b).unwrap()).unwrap();
        assert_eq!(pa.info_hash, pb.info_hash);
    }

    #[test]
    fn info_hash_covers_original_bytes_including_unmodelled_keys() {
        let mut info = b"d6:lengthi5e4:name1:a12:piece lengthi16384e6:pieces20:".to_vec();
        info.extend_from_slice(&[b'a'; 20]);
        info.extend_from_slice(b"7:privatei1e6:source3:ADCe");
        let mut torrent = b"d8:announce3:foo4:info".to_vec();
        torrent.extend_from_slice(&info);
        torrent.push(b'e');

        let expected = hex::encode(Sha1::digest(&info));
        let parsed = ParsedTorrent::parse_bytes(&torrent).expect("parse");
        assert_eq!(parsed.info_hash, expected);
    }

    #[test]
    fn test_path_hygiene_normalization_and_case() {
        let paths = vec![
            "BDMV\\STREAM\\00001.m2ts".to_string(),
            "Folder\\Subfolder/Desktop.ini".to_string(),
            "movie/sample/.DS_Store".to_string(),
            "disc/AACS/MKB_RO.inf".to_string(),
            "disc/AACS/Content000.cer".to_string(),
            "data/._file.mkv".to_string(),
            "data/_DS_Store".to_string(),
            "windows/folder/Thumbs.db".to_string(),
            "__MACOSX/._movie.mkv".to_string(),
            "clean/folder/video.mkv".to_string(),
            "hidden/.config/settings.json".to_string(),
        ];

        let report = inspect_paths_hygiene(&paths);

        // Check definite unwanted
        assert!(report.has_unwanted);
        assert!(report
            .definite_unwanted
            .contains(&"Folder/Subfolder/Desktop.ini".to_string()));
        assert!(report
            .definite_unwanted
            .contains(&"movie/sample/.DS_Store".to_string()));
        assert!(report
            .definite_unwanted
            .contains(&"data/._file.mkv".to_string()));
        assert!(report
            .definite_unwanted
            .contains(&"data/_DS_Store".to_string()));
        assert!(report
            .definite_unwanted
            .contains(&"windows/folder/Thumbs.db".to_string()));
        assert!(report
            .definite_unwanted
            .contains(&"__MACOSX/._movie.mkv".to_string()));
        assert_eq!(report.definite_unwanted.len(), 6);

        // Check needs review
        assert!(report.has_review);
        assert!(report
            .needs_review
            .contains(&"disc/AACS/MKB_RO.inf".to_string()));
        assert!(report
            .needs_review
            .contains(&"disc/AACS/Content000.cer".to_string()));
        assert!(report
            .needs_review
            .contains(&"hidden/.config/settings.json".to_string()));
        assert_eq!(report.needs_review.len(), 3);

        // Clean file should not be flagged in either
        assert!(!report
            .definite_unwanted
            .contains(&"clean/folder/video.mkv".to_string()));
        assert!(!report
            .needs_review
            .contains(&"clean/folder/video.mkv".to_string()));
        assert!(!report
            .definite_unwanted
            .contains(&"BDMV/STREAM/00001.m2ts".to_string()));
        assert!(!report
            .needs_review
            .contains(&"BDMV/STREAM/00001.m2ts".to_string()));
    }

    #[test]
    fn test_path_hygiene_clean_structure() {
        let clean_paths = vec![
            "BDMV/STREAM/00001.m2ts".to_string(),
            "BDMV/PLAYLIST/00000.mpls".to_string(),
            "BDMV/CLIPINF/00001.clpi".to_string(),
            "CERTIFICATE/app.discroot.crt".to_string(),
        ];

        let report = inspect_paths_hygiene(&clean_paths);
        assert!(report.is_clean());
        assert!(!report.has_unwanted);
        assert!(!report.has_review);
        assert!(report.definite_unwanted.is_empty());
        assert!(report.needs_review.is_empty());
    }

    #[test]
    fn test_aacs_warning_classification() {
        let aacs_paths = vec![
            "Movie.2024.UHD/AACS/Unit_Key_RO.inf".to_string(),
            "Movie.2024.UHD/BDMV/index.bdmv".to_string(),
        ];
        let report = inspect_paths_hygiene(&aacs_paths);
        assert!(!report.has_unwanted);
        assert!(report.has_review);
        assert!(report.recommendation.contains("AACS directory"));
        assert!(report
            .needs_review
            .contains(&"Movie.2024.UHD/AACS/Unit_Key_RO.inf".to_string()));
    }
}
