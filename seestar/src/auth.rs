//! Port 4700 authentication (firmware 7.18+) and message encryption (10.03+).
//!
//! The telescope sends a challenge, the client signs it with an RSA key
//! (SHA-1, PKCS#1 v1.5). Firmware 10.03 additionally returns a wrapped session
//! secret, after which every message is an AES-128-GCM `rpc1:` record.
//!
//! This crate does not include the key; supply your own PEM file.

use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes128Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hkdf::Hkdf;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::{Oaep, Pkcs1v15Sign, RsaPrivateKey};
use serde_json::{json, Value};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::{Error, Result};

const RECORD_PREFIX: &str = "rpc1:";
const ENVELOPE_LABEL: &str = "seestar-rpc-envelope-v1:";
const AAD_PREFIX: &[u8] = b"seestar-field-v1";
/// "json" plus three empty strings, each as 2-byte length + bytes.
const AAD_CONTEXT: &[u8] = b"\x00\x04json\x00\x00\x00\x00\x00\x00";
const HEADER_LEN: usize = 36; // session id 16, seq 8, nonce prefix 4, seq 8
const TAG_LEN: usize = 16;

/// The RSA private key used to answer the telescope's challenge.
#[derive(Clone)]
pub struct SigningKey(RsaPrivateKey);

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SigningKey(..)")
    }
}

impl SigningKey {
    /// Parse a PEM private key (PKCS#8 or PKCS#1).
    ///
    /// Lenient about layout, as Python's `cryptography` is: header lines, odd
    /// line lengths, indentation and surrounding text are all accepted.
    pub fn from_pem(pem: &str) -> Result<Self> {
        // Keys copied out of source code can hold a literal "\n".
        let pem = pem.replace("\\r", "").replace("\\n", "\n");
        let mut problem = "there is no private key in this file (it should contain a line \
                           \"-----BEGIN PRIVATE KEY-----\")"
            .to_owned();
        for block in pem.split("-----BEGIN ").skip(1) {
            let Some((label, rest)) = block.split_once("-----") else { continue };
            if !label.ends_with("PRIVATE KEY") {
                continue; // a certificate or public key
            }
            let Some((body, _)) = rest.split_once("-----END ") else {
                problem = "the key is cut off: its END line is missing".into();
                continue;
            };
            if label.starts_with("ENCRYPTED") || body.contains("ENCRYPTED") {
                problem =
                    "this key is protected by a password; an unprotected one is needed".into();
                continue;
            }
            match parse_body(body) {
                Ok(key) => return Ok(SigningKey(key)),
                Err(e) => problem = e,
            }
        }
        Err(Error::Key(problem))
    }

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let fail = |e: String| Error::Key(format!("{}: {e}", path.display()));
        let bytes = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
        Self::from_pem(&decode_text(&bytes)).map_err(|e| match e {
            Error::Key(m) => fail(m),
            e => e,
        })
    }

    /// Load the key from the places seestarpy uses: `SEESTAR_KEY_PATH`,
    /// `./seestar.pem`, then `~/.seestarpy/seestar.pem`.
    pub fn discover() -> Result<Option<Self>> {
        let candidates = [
            std::env::var_os("SEESTAR_KEY_PATH").map(PathBuf::from),
            Some(PathBuf::from("seestar.pem")),
            std::env::home_dir().map(|h| h.join(".seestarpy").join("seestar.pem")),
        ];
        match candidates.into_iter().flatten().find(|p| p.is_file()) {
            Some(path) => Self::from_file(path).map(Some),
            None => Ok(None),
        }
    }

    /// Base64 RSA-SHA1 signature of a challenge string.
    pub fn sign(&self, challenge: &str) -> Result<String> {
        self.0
            .sign(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(challenge.as_bytes()))
            .map(|sig| B64.encode(sig))
            .map_err(|e| Error::Key(e.to_string()))
    }

    fn open_envelope(&self, envelope: &Value, challenge: &str) -> Result<[u8; 48]> {
        for (field, want) in [
            ("version", json!(1)),
            ("wrap", json!("RSA-OAEP-SHA256")),
            ("kdf", json!("HKDF-SHA256")),
            ("cipher", json!("AES-128-GCM")),
        ] {
            if envelope[field] != want {
                return Err(Error::Auth(format!(
                    "unsupported key envelope: {field}={}, expected {want}",
                    envelope[field]
                )));
            }
        }
        let data = B64
            .decode(envelope["data"].as_str().unwrap_or_default())
            .map_err(|e| Error::Auth(format!("key envelope is not valid base64: {e}")))?;
        let padding = Oaep::new_with_label::<Sha256, _>(format!("{ENVELOPE_LABEL}{challenge}"));
        let secret = self
            .0
            .decrypt(padding, &data)
            .map_err(|e| Error::Auth(format!("could not unwrap the key envelope: {e}")))?;
        let len = secret.len();
        secret
            .try_into()
            .map_err(|_| Error::Auth(format!("key envelope held {len} bytes, expected 48")))
    }
}

/// Windows PowerShell's `>` writes UTF-16.
fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|b| unit([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, ..] => utf16(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => utf16(u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Parse what is between the BEGIN and END lines. Errors describe the problem
/// without quoting the file.
fn parse_body(body: &str) -> std::result::Result<RsaPrivateKey, String> {
    let is_key_data =
        |l: &&str| l.bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b));
    let lines: Vec<&str> = body.split_whitespace().collect();
    let everything = lines.concat();
    // Second attempt: leave out whole lines that cannot be key data, such as
    // "Comment: ..." headers.
    let filtered: String = body.lines().map(str::trim).filter(is_key_data).collect();
    let mut problem = "the text between BEGIN and END is not valid key data";
    for text in [everything, filtered] {
        let Ok(der) = B64.decode(&text) else { continue };
        if let Ok(key) =
            RsaPrivateKey::from_pkcs8_der(&der).or_else(|_| RsaPrivateKey::from_pkcs1_der(&der))
        {
            return Ok(key);
        }
        problem = "the key data is damaged or is not an RSA key";
    }
    let extra = body.lines().map(str::trim).filter(|l| !is_key_data(l)).count();
    Err(match extra {
        0 => problem.into(),
        n => format!("{problem} ({n} lines inside it are not part of a key)"),
    })
}

fn direction_key(secret: &[u8; 48], direction: &str) -> (Aes128Gcm, [u8; 4]) {
    let mut okm = [0u8; 20];
    Hkdf::<Sha256>::new(Some(&secret[..16]), &secret[16..])
        .expand(format!("seestar-rpc-v1/json/{direction}").as_bytes(), &mut okm)
        .expect("20 bytes is a valid HKDF length");
    let cipher = Aes128Gcm::new_from_slice(&okm[..16]).expect("16-byte key");
    (cipher, okm[16..].try_into().expect("4 bytes"))
}

fn aad(direction: u8, header: &[u8]) -> Vec<u8> {
    [AAD_PREFIX, &[direction], header, AAD_CONTEXT].concat()
}

/// Split a 48-byte session secret into its sending and receiving halves.
pub fn secure_session(secret: &[u8; 48]) -> (Sealer, Opener) {
    let id: [u8; 16] = secret[..16].try_into().expect("16 bytes");
    let (send, prefix) = direction_key(secret, "c2s");
    let (recv, _) = direction_key(secret, "s2c");
    (Sealer { id, cipher: send, prefix, seq: 0 }, Opener { id, cipher: recv, seq: 0 })
}

/// Encrypts outgoing messages on one connection.
pub struct Sealer {
    id: [u8; 16],
    cipher: Aes128Gcm,
    prefix: [u8; 4],
    seq: u64,
}

impl Sealer {
    pub fn seal(&mut self, text: &str) -> String {
        self.seq += 1;
        let seq = self.seq.to_be_bytes();
        let mut record = [&self.id[..], &seq, &self.prefix, &seq].concat();
        let sealed = self
            .cipher
            .encrypt(
                Nonce::from_slice(&record[24..]),
                Payload { msg: text.as_bytes(), aad: &aad(0, &record) },
            )
            .expect("AES-GCM encryption of a short message cannot fail");
        record.extend_from_slice(&sealed);
        format!("{RECORD_PREFIX}{}", B64.encode(record))
    }
}

/// Decrypts incoming messages on one connection.
pub struct Opener {
    id: [u8; 16],
    cipher: Aes128Gcm,
    seq: u64,
}

impl Opener {
    /// Open an `rpc1:` record. Any other line is returned unchanged, because
    /// the firmware answers plain requests in plain JSON.
    pub fn open(&mut self, line: &str) -> Result<String> {
        let fail = |m: &str| Err(Error::SecureChannel(m.into()));
        let Some(body) = line.strip_prefix(RECORD_PREFIX) else {
            return Ok(line.to_owned());
        };
        let Ok(raw) = B64.decode(body) else {
            return fail("record is not valid base64");
        };
        if raw.len() < HEADER_LEN + TAG_LEN {
            return fail("record is too short");
        }
        let (header, sealed) = raw.split_at(HEADER_LEN);
        if header[..16] != self.id {
            return fail("record belongs to another session");
        }
        let seq = u64::from_be_bytes(header[16..24].try_into().expect("8 bytes"));
        if seq <= self.seq {
            return fail("record replayed or out of order");
        }
        let Ok(text) = self.cipher.decrypt(
            Nonce::from_slice(&header[24..]),
            Payload { msg: sealed, aad: &aad(1, header) },
        ) else {
            return fail("record failed authentication");
        };
        self.seq = seq;
        String::from_utf8(text).or_else(|_| fail("record is not UTF-8"))
    }
}

pub(crate) type Session = Option<(Sealer, Opener)>;

/// Run the handshake over `exchange`, which sends one message (sealed when a
/// session is given) and returns the reply with the same id.
pub(crate) fn handshake(
    key: Option<&SigningKey>,
    mut exchange: impl FnMut(Value, &mut Session) -> Result<Value>,
) -> Result<Session> {
    let mut session: Session = None;
    let reply = exchange(
        json!({"id": 1001, "method": "get_verify_str", "params": "verify"}),
        &mut session,
    )?;
    let challenge = match &reply["result"] {
        Value::Object(o) => o.get("str").and_then(Value::as_str),
        other => other.as_str(),
    };
    // Code 103 (or no challenge) means firmware that predates authentication.
    let challenge = match challenge {
        Some(c) if !c.is_empty() && reply["code"] != 103 => c.to_owned(),
        _ => return Ok(None),
    };
    let key = key.ok_or(Error::KeyRequired)?;

    let reply = exchange(
        json!({"id": 1002, "method": "verify_client",
               "params": {"sign": key.sign(&challenge)?, "data": challenge}}),
        &mut session,
    )?;
    if reply["code"] != 0 {
        return Err(Error::Auth(format!(
            "the telescope rejected the signature (code {}); the key does not match this firmware",
            reply["code"]
        )));
    }

    let envelope = &reply["result"]["key_envelope"];
    if envelope.is_object() {
        match envelope.get("msg_fmt").and_then(Value::as_str).unwrap_or("none") {
            // 9.75 sends an envelope that only covers Wi-Fi password fields.
            "none" | "enc1" => {}
            "rpc1" => session = Some(secure_session(&key.open_envelope(envelope, &challenge)?)),
            other => {
                return Err(Error::Auth(format!("unsupported message format {other:?}")));
            }
        }
    }

    // A non-zero code here is not fatal; the official app ignores it too.
    exchange(json!({"id": 1003, "method": "pi_is_verified", "params": "verify"}), &mut session)?;
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEM: &str = include_str!("../tests/data/test_key.pem");

    #[test]
    fn accepts_untidy_keys() {
        let header = |h: &str| PEM.replacen("KEY-----\n", &format!("KEY-----\n{h}\n"), 1);
        let want = SigningKey::from_pem(PEM).unwrap().sign("x").unwrap();
        for (what, text) in [
            ("header", header("Comment: from somewhere\n")),
            ("header without a blank line", header("Name: x")),
            ("CRLF", PEM.replace('\n', "\r\n")),
            ("one line", PEM.replace('\n', "")),
            ("escaped newlines", PEM.replace('\n', "\\n")),
            ("indented", PEM.replace('\n', "\n    ")),
            ("text around it", format!("Found: 1 key\n{PEM}\nDone: yes")),
            ("stray BEGIN first", format!("-----BEGIN PRIVATE KEY-----\njunk: a\n{PEM}")),
        ] {
            let key = SigningKey::from_pem(&text).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_eq!(key.sign("x").unwrap(), want, "{what}");
        }
    }

    #[test]
    fn reads_powershell_output() {
        let path = std::env::temp_dir().join(format!("seestar-key-{}.pem", std::process::id()));
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend(PEM.encode_utf16().flat_map(u16::to_le_bytes));
        std::fs::write(&path, bytes).unwrap();
        let key = SigningKey::from_file(&path);
        std::fs::remove_file(path).unwrap();
        key.unwrap();
    }

    #[test]
    fn explains_unusable_keys() {
        for (text, want) in [
            ("hello", "no private key"),
            ("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----", "no private key"),
            ("-----BEGIN PRIVATE KEY-----\nAAAA", "cut off"),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nAAAA\n-----END RSA",
                "password",
            ),
            ("-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----", "damaged"),
            ("-----BEGIN PRIVATE KEY-----\nA: b\n%s\n-----END PRIVATE KEY-----", "2 lines"),
        ] {
            let error = SigningKey::from_pem(text).unwrap_err().to_string();
            assert!(error.contains(want), "{error}");
        }
    }
}