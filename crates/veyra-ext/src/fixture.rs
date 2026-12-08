//! Test-support helpers for signed CRX packages.
//!
//! These build a real RSA/SHA-256 signed CRX3 package from a PKCS#8 PEM key so
//! the engine acceptance tests exercise the same verifier as a downloaded
//! package. They are public because integration tests in another crate need
//! them; they are not part of the browser's install path.

use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey};
use rsa::Pkcs1v15Sign;
use sha2::{Digest, Sha256};

use crate::zip::crc32;

pub struct FixtureCrx {
    pub bytes: Vec<u8>,
    pub id: String,
    pub key_der: Vec<u8>,
}

const MAGIC: &[u8; 4] = b"Cr24";
const SIGNATURE_CONTEXT: &[u8] = b"CRX3 SignedData\0";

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

/// A minimal ZIP writer: stored (0) or deflated (8) entries with correct local
/// headers, central directory and EOCD.
pub fn build_zip(files: &[(&str, &[u8])], method: u16) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let crc = crc32(data);
        let payload = if method == 8 {
            miniz_oxide::deflate::compress_to_vec(data, 6)
        } else {
            data.to_vec()
        };
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&0x0314u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0o100644u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Sign `files` into a CRX3 package with the PKCS#8 PEM key. Deflate is used
/// so signature verification covers a compressed archive, as it does for a
/// store download.
pub fn make_crx(pem: &str, files: &[(&str, &[u8])]) -> Result<FixtureCrx, String> {
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(pem).map_err(|e| format!("test key: {e}"))?;
    let key_der = key
        .to_public_key()
        .to_public_key_der()
        .map_err(|e| format!("test key DER: {e}"))?
        .as_bytes()
        .to_vec();
    let id_bytes = Sha256::digest(&key_der)[..16].to_vec();
    let mut signed_data = Vec::new();
    pb_bytes(1, &id_bytes, &mut signed_data);
    let zip = build_zip(files, 8);
    let mut message = Vec::new();
    message.extend_from_slice(SIGNATURE_CONTEXT);
    message.extend_from_slice(&(signed_data.len() as u32).to_le_bytes());
    message.extend_from_slice(&signed_data);
    message.extend_from_slice(&zip);
    let signature = key
        .sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(&message))
        .map_err(|e| format!("test signature: {e}"))?;
    let mut proof = Vec::new();
    pb_bytes(1, &key_der, &mut proof);
    pb_bytes(2, &signature, &mut proof);
    let mut header = Vec::new();
    pb_bytes(2, &proof, &mut header);
    pb_bytes(10000, &signed_data, &mut header);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&header);
    bytes.extend_from_slice(&zip);
    Ok(FixtureCrx {
        bytes,
        id: crate::chrome_id(&key_der),
        key_der,
    })
}
