//! A deliberately small ZIP reader for extension packages.
//!
//! CRX packages wrap a ZIP archive. We only need extraction, so this module
//! reads the central directory, supports stored and deflated entries, and
//! refuses everything else. Every read is bounded: this parser is the place
//! where a hostile package is stopped, so it treats the archive as untrusted
//! input rather than as a file format to be lenient about.
//!
//! Guards:
//! - path traversal: absolute paths, `..`, `.`, backslashes, drive letters,
//!   control characters and empty names are rejected;
//! - symlinks and other non-regular entries are rejected;
//! - duplicate entry names are rejected (an archive must not overwrite itself);
//! - entry count, per-file uncompressed size, total uncompressed size and
//!   compression ratio are capped;
//! - ZIP64 and encrypted entries are rejected rather than half-supported;
//! - the inflated length and CRC-32 must match the central directory.

use std::path::{Path, PathBuf};

/// Extraction limits. The defaults are generous for extension packages
/// (uBlock Origin Lite is ~9 MB) and far below anything that could exhaust a
/// phone or a laptop profile.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_entries: usize,
    pub max_file_size: u64,
    pub max_total_size: u64,
    pub max_name_len: usize,
    /// Uncompressed:compressed ratio allowed above `RATIO_FLOOR` bytes.
    pub max_compression_ratio: u64,
    pub max_central_directory: u64,
}

pub const RATIO_FLOOR: u64 = 1 << 20;

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            max_entries: 8192,
            max_file_size: 64 << 20,
            max_total_size: 320 << 20,
            max_name_len: 1024,
            max_compression_ratio: 200,
            max_central_directory: 16 << 20,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub flags: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub local_offset: u64,
    pub external_attrs: u32,
    /// Unix mode bits for entries made on Unix, or 0.
    pub unix_mode: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    pub fn is_symlink(&self) -> bool {
        self.unix_mode & 0o170000 == 0o120000
    }
}

#[derive(Clone, Debug, Default)]
pub struct Extracted {
    pub files: Vec<String>,
    pub total_bytes: u64,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Find the End Of Central Directory record. The record is at the end of the
/// archive, optionally followed by a comment of at most 65535 bytes.
fn find_eocd(bytes: &[u8]) -> Result<usize, String> {
    const SIG: u32 = 0x0605_4b50;
    let min = bytes.len().saturating_sub(65_535 + 22);
    let mut at = bytes.len().saturating_sub(22);
    loop {
        if at < min {
            break;
        }
        if u32_at(bytes, at) == Some(SIG) {
            // A candidate whose comment length exactly reaches the end wins.
            let comment = u16_at(bytes, at + 20).unwrap_or(0) as usize;
            if at + 22 + comment <= bytes.len() {
                return Ok(at);
            }
        }
        if at == 0 {
            break;
        }
        at -= 1;
    }
    Err("not a ZIP archive (no end-of-central-directory record)".into())
}

/// Parse and validate the central directory. This does not decompress.
pub fn list(bytes: &[u8], limits: &Limits) -> Result<Vec<Entry>, String> {
    let eocd = find_eocd(bytes)?;
    let disk = u16_at(bytes, eocd + 4).unwrap_or(0);
    let cd_disk = u16_at(bytes, eocd + 6).unwrap_or(0);
    let disk_entries = u16_at(bytes, eocd + 8).unwrap_or(0);
    let total_entries = u16_at(bytes, eocd + 10).unwrap_or(0) as usize;
    let cd_size = u32_at(bytes, eocd + 12).unwrap_or(0) as u64;
    let cd_offset = u32_at(bytes, eocd + 16).unwrap_or(0) as u64;
    if disk != 0 || cd_disk != 0 || disk_entries != total_entries as u16 {
        return Err("multi-disk ZIP archives are not supported".into());
    }
    if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err("ZIP64 archives are not supported (package is too large)".into());
    }
    if total_entries > limits.max_entries {
        return Err(format!(
            "archive has {total_entries} entries, more than the {} allowed",
            limits.max_entries
        ));
    }
    if cd_size > limits.max_central_directory {
        return Err(format!(
            "central directory is {cd_size} bytes, more than the {} allowed",
            limits.max_central_directory
        ));
    }
    let cd_end_u64 = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "central directory overflows the archive".to_string())?;
    if cd_end_u64 > bytes.len() as u64 || cd_offset > eocd as u64 {
        return Err("central directory lies outside the archive".into());
    }
    let cd_end = cd_end_u64 as usize;

    let mut entries = Vec::with_capacity(total_entries.min(1024));
    let mut at = cd_offset as usize;
    for _ in 0..total_entries {
        if u32_at(bytes, at) != Some(0x0201_4b50) {
            return Err("bad central directory entry signature".into());
        }
        let made_by = u16_at(bytes, at + 4).unwrap_or(0);
        let flags = u16_at(bytes, at + 8).unwrap_or(0);
        let method = u16_at(bytes, at + 10).unwrap_or(0);
        let crc32 = u32_at(bytes, at + 16).unwrap_or(0);
        let compressed_size = u32_at(bytes, at + 20).unwrap_or(0) as u64;
        let uncompressed_size = u32_at(bytes, at + 24).unwrap_or(0) as u64;
        let name_len = u16_at(bytes, at + 28).unwrap_or(0) as usize;
        let extra_len = u16_at(bytes, at + 30).unwrap_or(0) as usize;
        let comment_len = u16_at(bytes, at + 32).unwrap_or(0) as usize;
        let internal_attrs = u16_at(bytes, at + 36).unwrap_or(0);
        let external_attrs = u32_at(bytes, at + 38).unwrap_or(0);
        let local_offset = u32_at(bytes, at + 42).unwrap_or(0) as u64;
        let name_at = at + 46;
        let name_end = name_at
            .checked_add(name_len)
            .ok_or_else(|| "entry name length overflows".to_string())?;
        if name_end > bytes.len() || name_end > cd_end {
            return Err("entry name lies outside the central directory".into());
        }
        let name = std::str::from_utf8(&bytes[name_at..name_end])
            .map_err(|_| "entry name is not valid UTF-8".to_string())?
            .to_string();
        at = name_end + extra_len + comment_len;
        if at > cd_end {
            return Err("central directory entry overruns its declared size".into());
        }
        if compressed_size == 0xFFFF_FFFF || uncompressed_size == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF {
            return Err("ZIP64 entries are not supported (package is too large)".into());
        }
        if name_len > limits.max_name_len {
            return Err(format!("entry name is {name_len} bytes, longer than allowed"));
        }
        validate_name(&name)?;
        if flags & 0x0001 != 0 {
            return Err(format!("encrypted entry is not supported: {name}"));
        }
        if method != 0 && method != 8 {
            return Err(format!(
                "compression method {method} is not supported (stored and deflate only): {name}"
            ));
        }
        if uncompressed_size > limits.max_file_size {
            return Err(format!(
                "entry is {uncompressed_size} bytes uncompressed, more than the {} allowed: {name}",
                limits.max_file_size
            ));
        }
        if compressed_size > 0
            && uncompressed_size > RATIO_FLOOR
            && uncompressed_size / compressed_size > limits.max_compression_ratio
        {
            return Err(format!(
                "entry expands {}:{} , above the {}:1 limit: {name}",
                uncompressed_size / compressed_size.max(1),
                1,
                limits.max_compression_ratio
            ));
        }
        let unix_mode = if made_by >> 8 == 3 { external_attrs >> 16 } else { 0 };
        let entry = Entry {
            name,
            method,
            flags,
            crc32,
            compressed_size,
            uncompressed_size,
            local_offset,
            external_attrs,
            unix_mode,
        };
        if entry.is_symlink() {
            return Err(format!("symbolic link entries are not allowed: {}", entry.name));
        }
        if !entry.is_dir() && unix_mode & 0o170000 != 0 && unix_mode & 0o170000 != 0o100000 {
            return Err(format!("only regular files and directories are allowed: {}", entry.name));
        }
        let _ = internal_attrs;
        entries.push(entry);
    }
    // Duplicate names would let an archive overwrite a file it already wrote.
    let mut seen = std::collections::HashSet::new();
    for entry in &entries {
        if !seen.insert(entry.name.as_str()) {
            return Err(format!("duplicate entry name: {}", entry.name));
        }
    }
    Ok(entries)
}

/// Validate an archive path. Rejects every form that could escape the
/// extraction root or name a device on any supported host.
fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty entry name".into());
    }
    if name.len() > 1024 {
        return Err("entry name is too long".into());
    }
    if name.starts_with('/') || name.starts_with('\\') {
        return Err(format!("absolute entry path is not allowed: {name}"));
    }
    if name.contains('\\') {
        return Err(format!("backslash in entry path is not allowed: {name}"));
    }
    if name.contains('\0') || name.chars().any(|c| (c as u32) < 0x20 && c != '\t') {
        return Err(format!("control character in entry path: {name}"));
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' {
        return Err(format!("drive-qualified entry path is not allowed: {name}"));
    }
    let check = name.trim_end_matches('/');
    if check.is_empty() {
        return Err("entry path has no name".into());
    }
    for part in check.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("unsafe path component in entry: {name}"));
        }
    }
    Ok(())
}

/// The uncompressed bytes of one entry, with length and CRC checked.
pub fn read_entry<'a>(bytes: &'a [u8], entry: &Entry, limits: &Limits) -> Result<Vec<u8>, String> {
    let local = entry.local_offset as usize;
    if u32_at(bytes, local) != Some(0x0403_4b50) {
        return Err(format!("bad local header for {}", entry.name));
    }
    let name_len = u16_at(bytes, local + 26).unwrap_or(0) as usize;
    let extra_len = u16_at(bytes, local + 28).unwrap_or(0) as usize;
    let data_at = local
        .checked_add(30 + name_len + extra_len)
        .ok_or_else(|| format!("local header overflows for {}", entry.name))?;
    let data_end = data_at
        .checked_add(entry.compressed_size as usize)
        .ok_or_else(|| format!("entry data overflows for {}", entry.name))?;
    if data_end > bytes.len() {
        return Err(format!("entry data runs past the archive for {}", entry.name));
    }
    let raw = &bytes[data_at..data_end];
    let data = match entry.method {
        0 => {
            if raw.len() as u64 != entry.uncompressed_size {
                return Err(format!("stored entry has inconsistent size: {}", entry.name));
            }
            raw.to_vec()
        }
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(raw, limits.max_file_size as usize)
            .map_err(|_| format!("corrupt deflate stream for {}", entry.name))?,
        _ => return Err(format!("unsupported compression method for {}", entry.name)),
    };
    if data.len() as u64 != entry.uncompressed_size {
        return Err(format!(
            "entry expands to {} bytes but declares {}: {}",
            data.len(),
            entry.uncompressed_size,
            entry.name
        ));
    }
    if crc32(&data) != entry.crc32 {
        return Err(format!("CRC-32 mismatch for {}", entry.name));
    }
    Ok(data)
}

/// Extract into `dest`, which must not already exist or must be empty. The
/// caller stages into a fresh directory so a failed install cannot leave a
/// half-written extension in place.
pub fn extract(bytes: &[u8], dest: &Path, limits: &Limits) -> Result<Extracted, String> {
    let entries = list(bytes, limits)?;
    let mut total = 0u64;
    let mut out = Extracted::default();
    std::fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    let root = dest
        .canonicalize()
        .map_err(|e| format!("resolve {}: {e}", dest.display()))?;
    for entry in &entries {
        let rel = entry.name.trim_end_matches('/');
        let target = root.join(rel);
        // `validate_name` already rejects escapes; this is a second lock on the
        // same door in case the joining rules ever differ by host.
        if !target.starts_with(&root) {
            return Err(format!("entry escapes the extraction root: {}", entry.name));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&target)
                .map_err(|e| format!("create {rel}: {e}"))?;
            continue;
        }
        total = total
            .checked_add(entry.uncompressed_size)
            .ok_or_else(|| "archive size overflows".to_string())?;
        if total > limits.max_total_size {
            return Err(format!(
                "archive expands to more than the {} byte limit",
                limits.max_total_size
            ));
        }
        let data = read_entry(bytes, entry, limits)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create {rel}: {e}"))?;
        }
        write_new(&target, &data)?;
        out.files.push(rel.to_string());
    }
    out.total_bytes = total;
    Ok(out)
}

fn write_new(path: &PathBuf, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    file.write_all(data)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(())
}

/// CRC-32 (IEEE 802.3) as ZIP stores it.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fixture::build_zip;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("veyra-zip-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn extracts_stored_and_deflated_files() {
        for method in [0u16, 8] {
            let zip = build_zip(&[("manifest.json", b"{\"a\":1}"), ("js/a.js", b"let x = 1;")], method);
            let dest = scratch(&format!("ok{method}"));
            let got = extract(&zip, &dest, &Limits::default()).unwrap();
            assert_eq!(got.files, ["manifest.json", "js/a.js"]);
            assert_eq!(std::fs::read(dest.join("js/a.js")).unwrap(), b"let x = 1;");
            let _ = std::fs::remove_dir_all(&dest);
        }
    }

    #[test]
    fn rejects_path_traversal_absolute_and_backslash() {
        for name in ["../escape.js", "/etc/passwd", "js/../../x.js", "js\\x.js", "C:/x.js", "./x.js"] {
            let zip = build_zip(&[(name, b"x")], 0);
            let err = list(&zip, &Limits::default()).unwrap_err();
            assert!(
                err.contains("unsafe") || err.contains("absolute") || err.contains("backslash") || err.contains("drive"),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_and_encrypted_entries() {
        let zip = build_zip(&[("a.js", b"1"), ("a.js", b"2")], 0);
        assert!(list(&zip, &Limits::default()).unwrap_err().contains("duplicate"));
        let mut zip = build_zip(&[("a.js", b"1")], 0);
        // Set the encryption bit in both the local and central headers.
        zip[6] |= 1;
        let cd = zip.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
        zip[cd + 8] |= 1;
        assert!(list(&zip, &Limits::default()).unwrap_err().contains("encrypted"));
    }

    #[test]
    fn rejects_symlink_entries() {
        let mut zip = build_zip(&[("link", b"/etc/passwd")], 0);
        let cd = zip.windows(4).position(|w| w == 0x0201_4b50u32.to_le_bytes()).unwrap();
        // Unix host (3), symlink mode 0o120777 in the upper 16 bits.
        zip[cd + 4] = 0x14;
        zip[cd + 5] = 0x03;
        zip[cd + 38..cd + 42].copy_from_slice(&(0o120777u32 << 16).to_le_bytes());
        let err = list(&zip, &Limits::default()).unwrap_err();
        assert!(err.contains("symbolic link"), "{err}");
    }

    #[test]
    fn rejects_declared_size_ratio_and_total_limits() {
        let zip = build_zip(&[("big.bin", &vec![0u8; 4096])], 0);
        let mut limits = Limits::default();
        limits.max_file_size = 1024;
        assert!(list(&zip, &limits).unwrap_err().contains("uncompressed"));

        let zip = build_zip(&[("bomb", &vec![0u8; 4 << 20])], 8);
        let mut limits = Limits::default();
        limits.max_compression_ratio = 10;
        assert!(list(&zip, &limits).unwrap_err().contains("expands"));

        let zip = build_zip(&[("a", b"1234"), ("b", b"5678")], 0);
        let mut limits = Limits::default();
        limits.max_total_size = 6;
        let dest = scratch("total");
        assert!(extract(&zip, &dest, &limits).unwrap_err().contains("byte limit"));
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn detects_corrupt_data_and_crc() {
        let mut zip = build_zip(&[("a.js", b"hello world")], 0);
        let at = zip.windows(11).position(|w| w == b"hello world").unwrap();
        zip[at] = b'j';
        let entries = list(&zip, &Limits::default()).unwrap();
        let err = read_entry(&zip, &entries[0], &Limits::default()).unwrap_err();
        assert!(err.contains("CRC-32"), "{err}");
    }

    #[test]
    fn rejects_zip64_and_bad_archives() {
        let mut zip = build_zip(&[("a", b"x")], 0);
        let eocd = find_eocd(&zip).unwrap();
        zip[eocd + 10..eocd + 12].copy_from_slice(&0xffffu16.to_le_bytes());
        zip[eocd + 8..eocd + 10].copy_from_slice(&0xffffu16.to_le_bytes());
        assert!(find_eocd(&zip).is_ok());
        assert!(list(&zip, &Limits::default()).unwrap_err().contains("ZIP64"));
        assert!(list(b"not a zip at all", &Limits::default()).is_err());
    }

    #[test]
    fn crc32_matches_the_known_vector() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
