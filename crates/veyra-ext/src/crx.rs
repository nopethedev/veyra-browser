//! CRX3 package parsing, signature verification and installation.
//!
//! A CRX3 file is `Cr24`, a little-endian version (3), a little-endian header
//! length, a protobuf `CrxFileHeader`, then the ZIP archive. The header holds
//! SHA-256/RSA proofs over the signed header data and the archive:
//!
//! ```text
//! "CRX3 SignedData\0" || u32le(len(signed_header_data))
//!                     || signed_header_data || archive
//! ```
//!
//! `signed_header_data` is a protobuf `SignedData { bytes crx_id = 1; }`. The
//! CRX ID is the first 16 bytes of SHA-256 over the DER SubjectPublicKeyInfo,
//! written as 32 characters in the `a`–`p` alphabet — the same 32-character ID
//! Chrome shows. A package is accepted only when a RSA proof whose key derives
//! that ID verifies; a package whose CRC, signature, ID or manifest key does
//! not agree is refused before anything is written.
//!
//! Scope: RSA/SHA-256 (`sha256_with_rsa`) only. ECDSA proofs and CRX2 are
//! rejected with an explicit message rather than accepted without checking.

use std::path::{Path, PathBuf};

use rsa::pkcs8::DecodePublicKey;
use rsa::Pkcs1v15Sign;
use sha2::{Digest, Sha256};

use crate::zip::{self, Extracted, Limits};
use crate::{ExtensionPackage, LoadError};

const MAGIC: &[u8; 4] = b"Cr24";
const SIGNATURE_CONTEXT: &[u8] = b"CRX3 SignedData\0";
const MAX_HEADER: usize = 1 << 20;
pub const MAX_PACKAGE: u64 = 512 << 20;

#[derive(Clone, Debug)]
pub struct CrxInspection {
    pub id: String,
    /// DER SubjectPublicKeyInfo of the key that signed the package.
    pub key_der: Vec<u8>,
    pub signed_header_data: Vec<u8>,
    pub crx_id: Vec<u8>,
    pub zip_offset: usize,
    pub rsa_proofs: usize,
    pub ecdsa_proofs: usize,
}

impl CrxInspection {
    pub fn zip<'a>(&self, package: &'a [u8]) -> &'a [u8] {
        &package[self.zip_offset..]
    }
}

#[derive(Debug)]
pub struct CrxInstall {
    pub id: String,
    pub dir: PathBuf,
    pub package: ExtensionPackage,
    pub extracted: Extracted,
}

/// Parse the header and verify the signature. Nothing is written to disk.
pub fn parse_and_verify(bytes: &[u8]) -> Result<CrxInspection, LoadError> {
    if bytes.len() < 12 {
        return Err(LoadError::Package("CRX package is too short".into()));
    }
    if &bytes[0..4] != MAGIC {
        return Err(LoadError::Package(
            "not a CRX package (missing Cr24 magic)".into(),
        ));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version == 2 {
        return Err(LoadError::Package(
            "CRX2 is not supported: Chrome stopped accepting CRX2 packages, and this              installer only verifies the CRX3 signature. Pack it as CRX3 (Chrome 75 or              later) and try again."
                .into(),
        ));
    }
    if version != 3 {
        return Err(LoadError::Package(format!(
            "unsupported CRX version {version}; only CRX3 (version 3) is supported"
        )));
    }
    let header_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    if header_len > MAX_HEADER {
        return Err(LoadError::Package(format!(
            "CRX header is {header_len} bytes, above the {MAX_HEADER} byte limit"
        )));
    }
    let zip_offset = 12usize
        .checked_add(header_len)
        .ok_or_else(|| LoadError::Package("CRX header length overflows".into()))?;
    if zip_offset >= bytes.len() {
        return Err(LoadError::Package("CRX header runs past the package".into()));
    }
    let archive = &bytes[zip_offset..];
    if archive.len() < 22 || &archive[0..2] != b"PK" {
        return Err(LoadError::Package(
            "CRX payload is not a ZIP archive".into(),
        ));
    }

    let header = &bytes[12..zip_offset];
    let mut signed_header_data: Option<&[u8]> = None;
    let mut rsa_proofs: Vec<(&[u8], &[u8])> = Vec::new();
    let mut ecdsa_proofs = 0usize;
    let mut reader = Pb::new(header);
    while let Some((field, value)) = reader.next()? {
        match (field, value) {
            (2, PbValue::Bytes(proof)) => {
                let mut key = None;
                let mut signature = None;
                let mut p = Pb::new(proof);
                while let Some((f, v)) = p.next()? {
                    match (f, v) {
                        (1, PbValue::Bytes(key_der)) => key = Some(key_der),
                        (2, PbValue::Bytes(sig)) => signature = Some(sig),
                        _ => {}
                    }
                }
                match (key, signature) {
                    (Some(key), Some(sig)) => rsa_proofs.push((key, sig)),
                    _ => {
                        return Err(LoadError::Package(
                            "CRX RSA proof is missing its key or signature".into(),
                        ))
                    }
                }
            }
            (3, PbValue::Bytes(_)) => ecdsa_proofs += 1,
            (10000, PbValue::Bytes(data)) => signed_header_data = Some(data),
            _ => {}
        }
    }

    let signed_header_data = signed_header_data.ok_or_else(|| {
        LoadError::Package("CRX header has no signed header data".into())
    })?;
    let mut crx_id: Option<&[u8]> = None;
    let mut s = Pb::new(signed_header_data);
    while let Some((field, value)) = s.next()? {
        if let (1, PbValue::Bytes(id)) = (field, value) {
            crx_id = Some(id);
        }
    }
    let crx_id = crx_id.ok_or_else(|| {
        LoadError::Package("CRX signed header data has no extension ID".into())
    })?;
    if crx_id.len() != 16 {
        return Err(LoadError::Package(format!(
            "CRX extension ID is {} bytes, expected 16",
            crx_id.len()
        )));
    }
    if rsa_proofs.is_empty() {
        if ecdsa_proofs > 0 {
            return Err(LoadError::Package(
                "CRX package is signed with ECDSA only; only RSA/SHA-256 proofs are supported"
                    .into(),
            ));
        }
        return Err(LoadError::Package("CRX package has no RSA signature".into()));
    }

    let mut message = Vec::with_capacity(
        SIGNATURE_CONTEXT.len() + 4 + signed_header_data.len() + archive.len(),
    );
    message.extend_from_slice(SIGNATURE_CONTEXT);
    message.extend_from_slice(&(signed_header_data.len() as u32).to_le_bytes());
    message.extend_from_slice(signed_header_data);
    message.extend_from_slice(archive);

    let mut matched_key: Option<Vec<u8>> = None;
    let mut saw_matching_key = false;
    let rsa_proof_count = rsa_proofs.len();
    for (key_der, signature) in rsa_proofs {
        let derived = id_bytes(key_der);
        if derived != crx_id {
            continue;
        }
        saw_matching_key = true;
        let key = rsa::RsaPublicKey::from_public_key_der(key_der).map_err(|e| {
            LoadError::Package(format!("CRX public key is not a DER SubjectPublicKeyInfo: {e}"))
        })?;
        let digest = Sha256::digest(&message);
        key.verify(Pkcs1v15Sign::new::<Sha256>(), &digest, signature)
            .map_err(|_| {
                LoadError::Package(
                    "CRX signature does not verify; the package is corrupt or tampered with"
                        .into(),
                )
            })?;
        matched_key = Some(key_der.to_vec());
        break;
    }
    let key_der = matched_key.ok_or_else(|| {
        LoadError::Package(
            "CRX signature key does not derive the extension ID in the signed header".into(),
        )
    })?;
    if !saw_matching_key {
        return Err(LoadError::Package("CRX package has no usable RSA proof".into()));
    }
    let id = chrome_id(&key_der);

    Ok(CrxInspection {
        id,
        key_der,
        signed_header_data: signed_header_data.to_vec(),
        crx_id: crx_id.to_vec(),
        zip_offset,
        rsa_proofs: rsa_proof_count,
        ecdsa_proofs,
    })
}

/// The 16 raw bytes Chrome hashes into the extension ID.
pub fn id_bytes(key_der: &[u8]) -> Vec<u8> {
    Sha256::digest(key_der)[..16].to_vec()
}

/// Chrome's 32-character extension ID: first 16 bytes of SHA-256 over the DER
/// public key, each nibble mapped into `a`–`p`.
pub fn chrome_id(key_der: &[u8]) -> String {
    let digest = Sha256::digest(key_der);
    let mut id = String::with_capacity(32);
    for byte in &digest[..16] {
        id.push((b'a' + (byte >> 4)) as char);
        id.push((b'a' + (byte & 0x0f)) as char);
    }
    id
}

/// Verify, extract and validate a CRX package into `dest`.
///
/// `dest` is the final extension directory. Extraction is staged in a sibling
/// directory and renamed only after the manifest has loaded and the manifest
/// `key` (when present) matches the signing key, so a rejected package leaves
/// nothing behind.
pub fn install_crx(bytes: &[u8], dest: impl AsRef<Path>) -> Result<CrxInstall, LoadError> {
    let inspection = parse_and_verify(bytes)?;
    let dest = dest.as_ref();
    if dest.exists() {
        return Err(LoadError::Package(format!(
            "extension {} is already installed at {}",
            inspection.id,
            dest.display()
        )));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| LoadError::Package("extension destination has no parent".into()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| LoadError::Io(format!("create {}: {e}", parent.display())))?;
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extension");
    let stage = parent.join(format!(".{file_name}.part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    let extracted = match zip::extract(
        inspection.zip(bytes),
        &stage,
        &Limits::default(),
    ) {
        Ok(extracted) => extracted,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(LoadError::Package(format!("CRX archive: {e}")));
        }
    };
    let staged_package = match ExtensionPackage::load_unpacked_with_id(&stage, inspection.id.clone()) {
        Ok(package) => package,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e);
        }
    };
    if let Some(declared) = staged_package.manifest.declared_key() {
        let decoded = veyra_common::util::base64_decode(declared).ok_or_else(|| {
            LoadError::Package("manifest key is not valid base64".into())
        })?;
        if decoded != inspection.key_der {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(LoadError::Package(
                "manifest key does not match the CRX signing key".into(),
            ));
        }
    }
    if let Err(e) = std::fs::rename(&stage, dest) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(LoadError::Io(format!("install {}: {e}", dest.display())));
    }
    let package = ExtensionPackage::load_unpacked_with_id(dest, inspection.id.clone())?;
    Ok(CrxInstall {
        id: inspection.id,
        dir: dest.to_path_buf(),
        package,
        extracted,
    })
}

/// Install a CRX over an existing copy of the same extension. Used by the
/// Web Store update path: the new package is verified and staged first, then
/// the old directory is moved aside and the staged copy renamed into place.
pub fn install_crx_replacing(bytes: &[u8], dest: impl AsRef<Path>) -> Result<CrxInstall, LoadError> {
    let inspection = parse_and_verify(bytes)?;
    let dest = dest.as_ref();
    let parent = dest
        .parent()
        .ok_or_else(|| LoadError::Package("extension destination has no parent".into()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| LoadError::Io(format!("create {}: {e}", parent.display())))?;
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extension");
    let stage = parent.join(format!(".{file_name}.part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    let extracted = match zip::extract(inspection.zip(bytes), &stage, &Limits::default()) {
        Ok(extracted) => extracted,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(LoadError::Package(format!("CRX archive: {e}")));
        }
    };
    let staged_package = match ExtensionPackage::load_unpacked_with_id(&stage, inspection.id.clone()) {
        Ok(package) => package,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(e);
        }
    };
    if let Some(declared) = staged_package.manifest.declared_key() {
        let decoded = veyra_common::util::base64_decode(declared)
            .ok_or_else(|| LoadError::Package("manifest key is not valid base64".into()))?;
        if decoded != inspection.key_der {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(LoadError::Package(
                "manifest key does not match the CRX signing key".into(),
            ));
        }
    }
    let backup = parent.join(format!(".{file_name}.old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&backup);
    let had_old = dest.exists();
    if had_old {
        std::fs::rename(dest, &backup)
            .map_err(|e| LoadError::Io(format!("replace {}: {e}", dest.display())))?;
    }
    if let Err(e) = std::fs::rename(&stage, dest) {
        let _ = std::fs::remove_dir_all(&stage);
        if had_old {
            let _ = std::fs::rename(&backup, dest);
        }
        return Err(LoadError::Io(format!("install {}: {e}", dest.display())));
    }
    let _ = std::fs::remove_dir_all(&backup);
    let package = ExtensionPackage::load_unpacked_with_id(dest, inspection.id.clone())?;
    Ok(CrxInstall {
        id: inspection.id,
        dir: dest.to_path_buf(),
        package,
        extracted,
    })
}

// --- Minimal protobuf -----------------------------------------------------
//
// The CRX header is a handful of length-delimited fields. Pulling in a
// protobuf runtime for four fields would be more code than this reader.

enum PbValue<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

struct Pb<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Pb<'a> {
    fn new(data: &'a [u8]) -> Pb<'a> {
        Pb { data, at: 0 }
    }

    fn next(&mut self) -> Result<Option<(u64, PbValue<'a>)>, LoadError> {
        if self.at >= self.data.len() {
            return Ok(None);
        }
        let tag = self.varint()?;
        let field = tag >> 3;
        let wire = tag & 7;
        if field == 0 {
            return Err(LoadError::Package("invalid protobuf field 0 in CRX header".into()));
        }
        let value = match wire {
            0 => PbValue::Varint(self.varint()?),
            1 => {
                self.skip(8)?;
                return Ok(Some((field, PbValue::Varint(0))));
            }
            2 => {
                let len = self.varint()? as usize;
                if len > self.data.len().saturating_sub(self.at) {
                    return Err(LoadError::Package(
                        "protobuf field runs past the CRX header".into(),
                    ));
                }
                let bytes = &self.data[self.at..self.at + len];
                self.at += len;
                PbValue::Bytes(bytes)
            }
            5 => {
                self.skip(4)?;
                return Ok(Some((field, PbValue::Varint(0))));
            }
            other => {
                return Err(LoadError::Package(format!(
                    "unsupported protobuf wire type {other} in CRX header"
                )))
            }
        };
        Ok(Some((field, value)))
    }

    fn varint(&mut self) -> Result<u64, LoadError> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *self.data.get(self.at).ok_or_else(|| {
                LoadError::Package("truncated varint in CRX header".into())
            })?;
            self.at += 1;
            value |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(LoadError::Package("overlong varint in CRX header".into()))
    }

    fn skip(&mut self, n: usize) -> Result<(), LoadError> {
        if self.data.len().saturating_sub(self.at) < n {
            return Err(LoadError::Package("truncated protobuf field".into()));
        }
        self.at += n;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::EncodePublicKey;
    use crate::fixture::build_zip;

    fn pb_varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    fn pb_bytes(field: u64, data: &[u8], out: &mut Vec<u8>) {
        pb_varint((field << 3) | 2, out);
        pb_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    fn key_pair() -> rsa::RsaPrivateKey {
        rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).expect("test key")
    }

    fn public_der(key: &rsa::RsaPrivateKey) -> Vec<u8> {
        key.to_public_key()
            .to_public_key_der()
            .unwrap()
            .as_bytes()
            .to_vec()
    }

    fn sign(key: &rsa::RsaPrivateKey, message: &[u8]) -> Vec<u8> {
        let digest = Sha256::digest(message);
        key.sign(Pkcs1v15Sign::new::<Sha256>(), &digest).unwrap()
    }

    fn signed_message(signed_header_data: &[u8], zip: &[u8]) -> Vec<u8> {
        let mut message = Vec::new();
        message.extend_from_slice(SIGNATURE_CONTEXT);
        message.extend_from_slice(&(signed_header_data.len() as u32).to_le_bytes());
        message.extend_from_slice(signed_header_data);
        message.extend_from_slice(zip);
        message
    }

    fn build_crx(
        key: &rsa::RsaPrivateKey,
        zip: &[u8],
        override_id: Option<&[u8]>,
        override_signature: Option<Vec<u8>>,
    ) -> Vec<u8> {
        let key_der = public_der(key);
        let id = id_bytes(&key_der);
        let crx_id = override_id.unwrap_or(&id);
        let mut signed_data = Vec::new();
        pb_bytes(1, crx_id, &mut signed_data);
        let signature = override_signature.unwrap_or_else(|| sign(key, &signed_message(&signed_data, zip)));
        let mut proof = Vec::new();
        pb_bytes(1, &key_der, &mut proof);
        pb_bytes(2, &signature, &mut proof);
        let mut header = Vec::new();
        pb_bytes(2, &proof, &mut header);
        pb_bytes(10000, &signed_data, &mut header);
        let mut crx = Vec::new();
        crx.extend_from_slice(MAGIC);
        crx.extend_from_slice(&3u32.to_le_bytes());
        crx.extend_from_slice(&(header.len() as u32).to_le_bytes());
        crx.extend_from_slice(&header);
        crx.extend_from_slice(zip);
        crx
    }

    fn zip_bytes() -> Vec<u8> {
        build_zip(
            &[
                ("manifest.json", &br#"{"manifest_version":3,"name":"CRX Probe","version":"1.0"}"#[..]),
                ("background.js", &b"chrome.runtime.id;"[..]),
            ],
            8,
        )
    }

    #[test]
    fn verifies_a_signed_package_and_derives_chromes_id() {
        let key = key_pair();
        let crx = build_crx(&key, &zip_bytes(), None, None);
        let inspection = parse_and_verify(&crx).unwrap();
        assert_eq!(inspection.id, chrome_id(&public_der(&key)));
        assert_eq!(inspection.id.len(), 32);
        assert!(inspection.id.chars().all(|c| ('a'..='p').contains(&c)));
        assert_eq!(inspection.crx_id, id_bytes(&public_der(&key)));
        assert_eq!(inspection.rsa_proofs, 1);
    }

    #[test]
    fn rejects_a_tampered_archive_and_bad_signature() {
        let key = key_pair();
        let mut crx = build_crx(&key, &zip_bytes(), None, None);
        let last = crx.len() - 1;
        crx[last] ^= 0x40;
        let err = parse_and_verify(&crx).unwrap_err().to_string();
        assert!(err.contains("signature"), "{err}");

        let zip = zip_bytes();
        let crx = build_crx(&key, &zip, None, Some(vec![7u8; 256]));
        let err = parse_and_verify(&crx).unwrap_err().to_string();
        assert!(err.contains("signature"), "{err}");
    }

    #[test]
    fn rejects_an_id_that_does_not_match_the_key() {
        let key = key_pair();
        let crx = build_crx(&key, &zip_bytes(), Some(&[0x5a; 16]), None);
        let err = parse_and_verify(&crx).unwrap_err().to_string();
        assert!(err.contains("does not derive"), "{err}");
    }

    #[test]
    fn rejects_wrong_version_and_bad_magic() {
        let key = key_pair();
        let mut crx = build_crx(&key, &zip_bytes(), None, None);
        crx[4] = 2;
        let err = parse_and_verify(&crx).unwrap_err().to_string();
        assert!(err.contains("CRX2 is not supported"), "{err}");
        assert!(err.contains("CRX3"), "{err}");
        let mut crx = build_crx(&key, &zip_bytes(), None, None);
        crx[0] = b'X';
        assert!(parse_and_verify(&crx).unwrap_err().to_string().contains("Cr24"));
        let crx = build_crx(&key, &zip_bytes(), None, None);
        assert!(parse_and_verify(&crx[..20]).is_err());
    }

    #[test]
    fn installs_a_valid_package_and_rejects_a_manifest_key_mismatch() {
        let key = key_pair();
        let dir = std::env::temp_dir().join(format!("veyra-crx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crx = build_crx(&key, &zip_bytes(), None, None);
        let installed = install_crx(&crx, dir.join("good")).unwrap();
        assert_eq!(installed.id, chrome_id(&public_der(&key)));
        assert!(dir.join("good/manifest.json").is_file());
        assert_eq!(installed.package.manifest.name, "CRX Probe");
        // Installing again is refused rather than overwriting.
        assert!(install_crx(&crx, dir.join("good")).is_err());

        // A manifest whose `key` names a different public key is refused and
        // leaves no staged directory behind.
        let other = key_pair();
        let wrong_key = veyra_common::util::base64_encode(&public_der(&other));
        let manifest = format!(
            r#"{{"manifest_version":3,"name":"Mismatch","version":"1.0","key":"{wrong_key}"}}"#
        );
        let zip = build_zip(&[("manifest.json", manifest.as_bytes())], 8);
        let crx = build_crx(&key, &zip, None, None);
        let err = install_crx(&crx, dir.join("bad")).unwrap_err().to_string();
        assert!(err.contains("manifest key"), "{err}");
        assert!(!dir.join("bad").exists());
        let staged: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".part-"))
            .collect();
        assert!(staged.is_empty(), "staging directory left behind");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_an_archive_with_path_traversal_before_installing() {
        let key = key_pair();
        let zip = build_zip(
            &[
                ("manifest.json", &br#"{"manifest_version":3,"name":"x","version":"1"}"#[..]),
                ("../../escape.js", &b"x"[..]),
            ],
            8,
        );
        let crx = build_crx(&key, &zip, None, None);
        let dir = std::env::temp_dir().join(format!("veyra-crx-trav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let err = install_crx(&crx, dir.join("ext")).unwrap_err().to_string();
        assert!(err.contains("unsafe"), "{err}");
        assert!(!dir.join("ext").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
