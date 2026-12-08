//! Firefox `.xpi` packages.
//!
//! An XPI is a ZIP with `manifest.json` and, when signed, a `META-INF/`
//! directory holding `manifest.mf` and Mozilla's PKCS#7 signature. This engine
//! does not verify the PKCS#7 signature; it verifies the per-file SHA-256
//! digests listed in `META-INF/manifest.mf` and records the signature status
//! honestly. Unsigned and self-signed packages install; a package whose listed
//! digest does not match is rejected before it is unpacked into place.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::zip::{self, Extracted, Limits};
use crate::{ExtensionPackage, LoadError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum XpiSignatureStatus {
    Unsigned,
    /// `META-INF/manifest.mf` exists and every digest it lists matched. The
    /// PKCS#7 block (`mozilla.rsa`/`.sf`) was not cryptographically verified.
    SignedSelfSigned,
    /// Signed files exist, but some digests use an algorithm this engine does
    /// not implement (for example SHA-1).
    SignedDigestPartiallyChecked,
}

impl XpiSignatureStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            XpiSignatureStatus::Unsigned => "unsigned",
            XpiSignatureStatus::SignedSelfSigned => "signed (self-signed, PKCS#7 not verified)",
            XpiSignatureStatus::SignedDigestPartiallyChecked => {
                "signed (some digests not checked, PKCS#7 not verified)"
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct XpiSignature {
    pub status: XpiSignatureStatus,
    pub files_checked: usize,
    pub files_skipped: usize,
    pub detail: String,
}

#[derive(Debug)]
pub struct XpiInstall {
    pub id: String,
    pub dir: PathBuf,
    pub package: ExtensionPackage,
    pub extracted: Extracted,
    pub signature: XpiSignature,
}

/// Base64 SHA-256 digest, the form `META-INF/manifest.mf` uses.
pub fn sha256_base64(data: &[u8]) -> String {
    veyra_common::util::base64_encode(&Sha256::digest(data))
}

/// Read and check the signature metadata of an XPI without writing anything.
pub fn inspect_signature(bytes: &[u8]) -> Result<XpiSignature, LoadError> {
    let entries = zip::list(bytes, &Limits::default())
        .map_err(|e| LoadError::Package(format!("XPI archive: {e}")))?;
    if !entries.iter().any(|e| e.name == "manifest.json") {
        return Err(LoadError::Package(
            "XPI has no manifest.json at the package root".into(),
        ));
    }
    if entries
        .iter()
        .any(|e| e.name.ends_with("/manifest.json") && e.name != "manifest.json")
    {
        return Err(LoadError::Package(
            "XPI manifest.json must be at the package root".into(),
        ));
    }
    let signed = entries.iter().any(|e| e.name == "META-INF/manifest.mf");
    if !signed {
        return Ok(XpiSignature {
            status: XpiSignatureStatus::Unsigned,
            files_checked: 0,
            files_skipped: 0,
            detail: "no META-INF/manifest.mf; accepted as an unsigned XPI".into(),
        });
    }
    let manifest = entries
        .iter()
        .find(|e| e.name == "META-INF/manifest.mf")
        .expect("checked above");
    let text = zip::read_entry(bytes, manifest, &Limits::default())
        .map_err(|e| LoadError::Package(format!("XPI signature manifest: {e}")))?;
    let text = String::from_utf8_lossy(&text);
    let mut checked = 0usize;
    let mut skipped = 0usize;
    let mut current: Option<String> = None;
    let mut digest: Option<(String, String)> = None;
    let mut files: Vec<(String, String, String)> = Vec::new();
    let flush = |current: &mut Option<String>,
                 digest: &mut Option<(String, String)>,
                 files: &mut Vec<(String, String, String)>| {
        if let (Some(name), Some((algorithm, value))) = (current.take(), digest.take()) {
            files.push((name, algorithm, value));
        }
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            flush(&mut current, &mut digest, &mut files);
            continue;
        }
        if let Some(name) = line.strip_prefix("Name: ") {
            current = Some(name.trim().to_string());
        } else if let Some(value) = line.strip_prefix("SHA256-Digest: ") {
            digest = Some(("sha256".into(), value.trim().to_string()));
        } else if line.starts_with("SHA1-Digest: ") || line.starts_with("SHA-1-Digest: ") {
            digest = Some(("sha1".into(), String::new()));
        }
    }
    flush(&mut current, &mut digest, &mut files);
    for (name, algorithm, expected) in files {
        if name.starts_with("META-INF/") {
            continue;
        }
        let Some(entry) = entries.iter().find(|e| e.name == name) else {
            return Err(LoadError::Package(format!(
                "XPI signature lists {name}, which is not in the archive"
            )));
        };
        if algorithm != "sha256" {
            skipped += 1;
            continue;
        }
        let data = zip::read_entry(bytes, entry, &Limits::default())
            .map_err(|e| LoadError::Package(format!("XPI {name}: {e}")))?;
        let actual = sha256_base64(&data);
        if actual != expected {
            return Err(LoadError::Package(format!(
                "XPI signature digest mismatch for {name}"
            )));
        }
        checked += 1;
    }
    let status = if skipped > 0 {
        XpiSignatureStatus::SignedDigestPartiallyChecked
    } else {
        XpiSignatureStatus::SignedSelfSigned
    };
    Ok(XpiSignature {
        status,
        files_checked: checked,
        files_skipped: skipped,
        detail: format!(
            "verified {checked} SHA-256 digest(s), skipped {skipped}; the PKCS#7 signature is not verified"
        ),
    })
}

/// Install an XPI under `<root>/<id>`. Extraction happens in a staging
/// directory and is renamed into place only after the manifest loads.
pub fn install_xpi(bytes: &[u8], root: impl AsRef<Path>) -> Result<XpiInstall, LoadError> {
    let signature = inspect_signature(bytes)?;
    let root = root.as_ref();
    std::fs::create_dir_all(root)
        .map_err(|e| LoadError::Io(format!("create {}: {e}", root.display())))?;
    let stage = root.join(format!(".xpi.part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&stage);
    let extracted = match zip::extract(bytes, &stage, &Limits::default()) {
        Ok(extracted) => extracted,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            return Err(LoadError::Package(format!("XPI archive: {e}")));
        }
    };
    if let Err(e) = ExtensionPackage::load_unpacked(&stage) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e);
    }
    // The staging directory name is the same for every install in a process,
    // so the unpacked path-derived ID would collide. An XPI's identity is its
    // bytes: the first 16 bytes of SHA-256 as 32 hex characters.
    let digest = Sha256::digest(bytes);
    let id: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    let dir = root.join(&id);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(LoadError::Package(format!(
            "extension {id} is already installed at {}",
            dir.display()
        )));
    }
    if let Err(e) = std::fs::rename(&stage, &dir) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(LoadError::Io(format!("install {}: {e}", dir.display())));
    }
    let package = ExtensionPackage::load_unpacked_with_id(&dir, id.clone())?;
    Ok(XpiInstall {
        id,
        dir,
        package,
        extracted,
        signature,
    })
}

/// The AMO download endpoint for the latest version of an add-on slug. This is
/// the `.xpi` file endpoint, not the add-on landing page.
pub fn amo_xpi_url(slug: &str) -> String {
    format!("https://addons.mozilla.org/firefox/downloads/latest/{slug}/latest.xpi")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::build_zip;
    use crate::zip::{crc32, Limits};

    const MANIFEST: &[u8] = br#"{"manifest_version":2,"name":"XPI Probe","version":"1.0"}"#;

    fn xpi(files: &[(&str, &[u8])]) -> Vec<u8> {
        build_zip(files, 8)
    }

    fn signed_xpi(files: &[(&str, &[u8])], break_digest: bool) -> Vec<u8> {
        let mut mf = String::from("Manifest-Version: 1.0\n\n");
        for (name, data) in files {
            let digest = sha256_base64(data);
            let digest = if break_digest {
                "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string()
            } else {
                digest
            };
            mf.push_str(&format!("Name: {name}\nSHA256-Digest: {digest}\n\n"));
        }
        let mut all: Vec<(&str, &[u8])> = files.to_vec();
        let mf_bytes = mf.into_bytes();
        all.push(("META-INF/manifest.mf", &mf_bytes));
        all.push(("META-INF/mozilla.rsa", b"placeholder-cms"));
        build_zip(&all, 8)
    }

    #[test]
    fn unsigned_xpi_installs_and_reports_unsigned() {
        let dir = std::env::temp_dir().join(format!("veyra-xpi-{}-u", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = xpi(&[("manifest.json", MANIFEST)]);
        let installed = install_xpi(&bytes, &dir).expect("unsigned XPI installs");
        assert_eq!(installed.signature.status, XpiSignatureStatus::Unsigned);
        assert_eq!(installed.package.manifest.name, "XPI Probe");
        assert!(installed.dir.join("manifest.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signed_xpi_checks_digests_and_reports_self_signed() {
        let dir = std::env::temp_dir().join(format!("veyra-xpi-{}-s", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = signed_xpi(&[("manifest.json", MANIFEST)], false);
        let installed = install_xpi(&bytes, &dir).expect("signed XPI installs");
        assert_eq!(
            installed.signature.status,
            XpiSignatureStatus::SignedSelfSigned
        );
        assert_eq!(installed.signature.files_checked, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_xpi_digest_is_rejected_without_installing() {
        let dir = std::env::temp_dir().join(format!("veyra-xpi-{}-c", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = signed_xpi(&[("manifest.json", MANIFEST)], true);
        let err = install_xpi(&bytes, &dir).expect_err("mismatched digest must fail");
        assert!(err.to_string().contains("digest mismatch"), "{err}");
        assert_eq!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_zip_and_missing_manifest_are_rejected() {
        let dir = std::env::temp_dir().join(format!("veyra-xpi-{}-b", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(install_xpi(b"not a zip at all", &dir).is_err());
        let no_manifest = build_zip(&[("other.txt", b"hi")], 8);
        let err = install_xpi(&no_manifest, &dir).expect_err("manifest required");
        assert!(err.to_string().contains("manifest.json"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_guards_still_apply_to_xpi() {
        let limits = Limits::default();
        let evil = build_zip(&[("../escape.txt", b"x")], 8);
        assert!(zip::list(&evil, &limits).is_err());
        assert_eq!(crc32(b""), 0);
    }
}
