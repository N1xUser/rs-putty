//! Key files: reading, writing, conversion and the key generator.
use crate::dialog;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use russh::keys::{self, HashAlg};
use sha1::{Digest, Sha1};
use ssh_key::{
    Algorithm, Certificate, EcdsaCurve, LineEnding, PrivateKey, PublicKey,
    encoding::{Decode, Encode},
    private::{KeypairData, RsaKeypair},
};
use std::path::Path;
use zeroize::Zeroizing;

/// A private key and the certificate stored with it, if any.
#[derive(Clone)]
pub struct UserKey {
    pub key: PrivateKey,
    pub certificate: Option<Certificate>,
}
/// What a key file says without its passphrase.
pub struct Info {
    pub encrypted: bool,
    pub comment: String,
    pub public: Option<PublicKey>,
    pub certificate: Option<Certificate>,
    /// False for files that only hold a public key.
    pub private: bool,
}

type Bytes = Zeroizing<Vec<u8>>;
fn put(out: &mut Vec<u8>, data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(data);
}
fn take<'a>(data: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (len, rest) = data.split_first_chunk().context("Truncated key")?;
    let (head, rest) = rest
        .split_at_checked(u32::from_be_bytes(*len) as usize)
        .context("Truncated key")?;
    *data = rest;
    Ok(head)
}
/// Splits the private half of a key as OpenSSH stores it.
fn fields(key: &KeypairData) -> Result<(String, Vec<Bytes>)> {
    let data = Zeroizing::new(key.encode_vec()?);
    let mut rest = data.as_slice();
    let name = String::from_utf8(take(&mut rest)?.to_vec())?;
    let mut out = vec![];
    while !rest.is_empty() {
        out.push(Zeroizing::new(take(&mut rest)?.to_vec()));
    }
    Ok((name, out))
}
/// The private half in the layout of PuTTY's own files.
fn private_blob(key: &KeypairData) -> Result<Bytes> {
    let (name, f) = fields(key)?;
    let mut out = Zeroizing::new(vec![]);
    match name.as_str() {
        "ssh-rsa" => {
            for i in [2, 4, 5, 3] {
                put(&mut out, &f[i]);
            }
        }
        "ssh-dss" => put(&mut out, &f[4]),
        "ssh-ed25519" => put(&mut out, &f[1][..32]),
        n if n.starts_with("ecdsa-sha2-") => put(&mut out, &f[2]),
        n if n.starts_with("ssh-mldsa") => {
            let (seed, other) = f[1].split_at_checked(32).context("Invalid key")?;
            let mut inner = Zeroizing::new(vec![]);
            if n.contains("ed25519") {
                put(&mut inner, other);
            } else {
                // Already the length and the number, as in the file
                inner.extend(other);
            }
            put(&mut out, seed);
            put(&mut out, &inner);
        }
        other => bail!("Keys of type {other} cannot be saved in this format"),
    }
    Ok(out)
}
/// Rebuilds a key from its public half and PuTTY's private half.
fn join(public: &PublicKey, private: &[u8]) -> Result<KeypairData> {
    let blob = public.to_bytes()?;
    let mut p = blob.as_slice();
    let name = take(&mut p)?.to_vec();
    let text = String::from_utf8(name.clone())?;
    let mut s = private;
    let mut out = Zeroizing::new(vec![]);
    put(&mut out, &name);
    match text.as_str() {
        "ssh-rsa" => {
            let (e, n) = (take(&mut p)?, take(&mut p)?);
            let (d, a, b, iqmp) = (take(&mut s)?, take(&mut s)?, take(&mut s)?, take(&mut s)?);
            for part in [n, e, d, iqmp, a, b] {
                put(&mut out, part);
            }
        }
        "ssh-ed25519" => {
            let public = take(&mut p)?;
            let mut secret = Zeroizing::new(take(&mut s)?.to_vec());
            secret.resize(32, 0);
            secret.extend(public);
            put(&mut out, public);
            put(&mut out, &secret);
        }
        n if n.starts_with("ssh-mldsa") => {
            put(&mut out, take(&mut p)?);
            let mut secret = Zeroizing::new(take(&mut s)?.to_vec());
            let mut inner = take(&mut s)?;
            if n.contains("ed25519") {
                secret.extend(take(&mut inner)?);
                secret.resize(64, 0);
            } else {
                secret.extend(inner);
            }
            put(&mut out, &secret);
        }
        _ => {
            out.extend(p);
            put(&mut out, take(&mut s)?);
        }
    }
    Ok(KeypairData::decode(
        &mut ssh_key::encoding::Decoder::from_bytes(&out)?,
    )?)
}

/// How to protect a PuTTY key file.
#[derive(Clone)]
pub struct PpkOptions {
    pub version: u8,
    pub kdf: argon2::Algorithm,
    pub memory: u32,
    /// Zero chooses the number of passes from `time`.
    pub passes: u32,
    pub time: u32,
    pub parallelism: u32,
}
impl Default for PpkOptions {
    fn default() -> Self {
        Self {
            version: 3,
            kdf: argon2::Algorithm::Argon2id,
            memory: 8192,
            passes: 0,
            time: 100,
            parallelism: 1,
        }
    }
}
const KDFS: [(&str, argon2::Algorithm); 3] = [
    ("Argon2id", argon2::Algorithm::Argon2id),
    ("Argon2i", argon2::Algorithm::Argon2i),
    ("Argon2d", argon2::Algorithm::Argon2d),
];
/// Cipher key, initial vector and MAC key.
struct Secrets {
    key: Bytes,
    iv: [u8; 16],
    mac: Bytes,
}
fn derive_v2(pass: &str) -> Secrets {
    let part = |n: u8| Sha1::new().chain_update([0, 0, 0, n]).chain_update(pass);
    let mut key = Zeroizing::new(part(0).finalize().to_vec());
    key.extend(part(1).finalize());
    key.truncate(32);
    Secrets {
        key,
        iv: [0; 16],
        mac: mac_key_v2(pass),
    }
}
fn mac_key_v2(pass: &str) -> Bytes {
    let hash = Sha1::new()
        .chain_update("putty-private-key-file-mac-key")
        .chain_update(pass);
    Zeroizing::new(hash.finalize().to_vec())
}
fn derive_v3(o: &PpkOptions, pass: &str, salt: &[u8]) -> Result<Secrets> {
    ensure!(
        o.memory <= 1 << 20 && o.passes <= 1 << 10 && o.parallelism <= 64,
        "The key file asks for too much work to check its passphrase"
    );
    let params = argon2::Params::new(o.memory, o.passes, o.parallelism, None)
        .map_err(|e| anyhow::anyhow!("Invalid Argon2 parameters: {e}"))?;
    let mut out = Zeroizing::new(vec![0; 80]);
    argon2::Argon2::new(o.kdf, argon2::Version::V0x13, params)
        .hash_password_into(pass.as_bytes(), salt, &mut out)
        .map_err(|e| anyhow::anyhow!("Argon2: {e}"))?;
    Ok(Secrets {
        key: Zeroizing::new(out[..32].to_vec()),
        iv: out[32..48].try_into()?,
        mac: Zeroizing::new(out[48..].to_vec()),
    })
}
fn mac(version: u8, key: &[u8], parts: [&[u8]; 5]) -> Vec<u8> {
    use hmac::{Hmac, KeyInit, Mac};
    let mut data = Zeroizing::new(vec![]);
    for part in parts {
        put(&mut data, part);
    }
    if version >= 3 {
        let mut h = Hmac::<sha2::Sha256>::new_from_slice(key).unwrap();
        h.update(&data);
        h.finalize().into_bytes().to_vec()
    } else {
        let mut h = Hmac::<Sha1>::new_from_slice(key).unwrap();
        h.update(&data);
        h.finalize().into_bytes().to_vec()
    }
}
fn aes(secrets: &Secrets, data: &mut [u8], encrypt: bool) -> Result<()> {
    use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::NoPadding};
    let bad = |_| anyhow::anyhow!("Invalid key data");
    if encrypt {
        let n = data.len();
        cbc::Encryptor::<aes::Aes256>::new_from_slices(&secrets.key, &secrets.iv)?
            .encrypt_padded::<NoPadding>(data, n)
            .map_err(|_| anyhow::anyhow!("Invalid key data"))?;
    } else {
        cbc::Decryptor::<aes::Aes256>::new_from_slices(&secrets.key, &secrets.iv)?
            .decrypt_padded::<NoPadding>(data)
            .map_err(bad)?;
    }
    Ok(())
}
fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(text: &str) -> Result<Vec<u8>> {
    ensure!(text.len() % 2 == 0 && text.is_ascii(), "Invalid key file");
    (0..text.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&text[i..i + 2], 16)?))
        .collect()
}
/// Writes a key in PuTTY's own format.
pub fn to_ppk(k: &UserKey, pass: &str, o: &PpkOptions) -> Result<Zeroizing<String>> {
    let (public, name) = match &k.certificate {
        Some(c) => (c.to_bytes()?, c.algorithm().to_certificate_type()),
        None => (
            k.key.public_key().to_bytes()?,
            k.key.algorithm().as_str().into(),
        ),
    };
    let comment = k.key.comment().to_string().replace(['\r', '\n'], " ");
    let mut private = private_blob(k.key.key_data())?;
    let cipher = if pass.is_empty() {
        "none"
    } else {
        "aes256-cbc"
    };
    let mut out = Zeroizing::new(format!(
        "PuTTY-User-Key-File-{}: {name}\r\nEncryption: {cipher}\r\nComment: {comment}\r\n",
        o.version
    ));
    let lines = |out: &mut String, label: &str, data: &[u8]| {
        let text = Zeroizing::new(STANDARD.encode(data));
        *out += &format!("{label}-Lines: {}\r\n", text.len().div_ceil(64));
        for line in text.as_bytes().chunks(64) {
            *out += std::str::from_utf8(line).unwrap();
            *out += "\r\n";
        }
    };
    lines(&mut out, "Public", &public);
    let mut o = o.clone();
    let mut secrets = None;
    if !pass.is_empty() {
        // PuTTY fills the last block with the hash of the key
        let hash = Sha1::digest(&private);
        let missing = private.len().next_multiple_of(16) - private.len();
        private.extend(&hash[..missing]);
        secrets = Some(if o.version >= 3 {
            let salt: [u8; 16] = rand::random();
            if o.passes == 0 {
                // Grow until one attempt takes the requested time
                let (mut a, mut b) = (1, 1);
                loop {
                    o.passes = b;
                    let start = std::time::Instant::now();
                    derive_v3(&o, pass, &salt)?;
                    if start.elapsed().as_millis() >= u128::from(o.time) || b >= 600 {
                        break;
                    }
                    (a, b) = (b, a + b);
                }
            }
            let kdf = KDFS.iter().find(|(_, a)| *a == o.kdf).unwrap().0;
            *out += &format!(
                "Key-Derivation: {kdf}\r\nArgon2-Memory: {}\r\nArgon2-Passes: {}\r\n\
                 Argon2-Parallelism: {}\r\nArgon2-Salt: {}\r\n",
                o.memory,
                o.passes,
                o.parallelism,
                hex(&salt)
            );
            derive_v3(&o, pass, &salt)?
        } else {
            derive_v2(pass)
        });
    }
    let mac_key = match &secrets {
        Some(s) => s.mac.clone(),
        None if o.version >= 3 => Bytes::default(),
        None => mac_key_v2(""),
    };
    let code = mac(
        o.version,
        &mac_key,
        [
            name.as_bytes(),
            cipher.as_bytes(),
            comment.as_bytes(),
            &public,
            &private,
        ],
    );
    if let Some(s) = &secrets {
        aes(s, &mut private, true)?;
    }
    lines(&mut out, "Private", &private);
    *out += &format!("Private-MAC: {}\r\n", hex(&code));
    Ok(out)
}
#[derive(Default)]
struct Ppk {
    version: u8,
    name: String,
    encryption: String,
    comment: String,
    public: Vec<u8>,
    private: Bytes,
    kdf: String,
    memory: u32,
    passes: u32,
    parallelism: u32,
    salt: Vec<u8>,
    mac: Vec<u8>,
}
fn parse_ppk(text: &str) -> Result<Ppk> {
    let mut lines = text.lines();
    let mut p = Ppk::default();
    let head = lines
        .next()
        .and_then(|l| l.strip_prefix("PuTTY-User-Key-File-"))
        .and_then(|l| l.split_once(": "))
        .context("Not a PuTTY key file")?;
    p.version = head.0.parse()?;
    ensure!(
        (2..=3).contains(&p.version),
        "Unsupported version of the PuTTY key format: {}",
        p.version
    );
    p.name = head.1.trim().into();
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.strip_prefix(' ').unwrap_or(value);
        match key {
            "Encryption" => p.encryption = value.into(),
            "Comment" => p.comment = value.into(),
            "Key-Derivation" => p.kdf = value.into(),
            "Argon2-Memory" => p.memory = value.parse()?,
            "Argon2-Passes" => p.passes = value.parse()?,
            "Argon2-Parallelism" => p.parallelism = value.parse()?,
            "Argon2-Salt" => p.salt = unhex(value)?,
            "Private-MAC" => p.mac = unhex(value)?,
            "Public-Lines" | "Private-Lines" => {
                let mut data = Zeroizing::new(String::new());
                for _ in 0..value.parse::<usize>()? {
                    data.push_str(lines.next().context("Truncated key file")?.trim());
                }
                let data = STANDARD.decode(data.as_bytes())?;
                if key == "Public-Lines" {
                    p.public = data;
                } else {
                    p.private = data.into();
                }
            }
            _ => bail!("Invalid PuTTY key file"),
        }
    }
    Ok(p)
}
impl Ppk {
    fn public(&self) -> Result<(PublicKey, Option<Certificate>)> {
        let (mut key, certificate) = if self.name.contains("-cert-v0") {
            let c = Certificate::from_bytes(&self.public)?;
            (PublicKey::from(c.public_key().clone()), Some(c))
        } else {
            (PublicKey::from_bytes(&self.public)?, None)
        };
        key.set_comment(self.comment.as_str());
        Ok((key, certificate))
    }
    fn open(mut self, pass: &str) -> Result<UserKey> {
        let secrets = match self.encryption.as_str() {
            "none" => None,
            "aes256-cbc" if self.version == 2 => Some(derive_v2(pass)),
            "aes256-cbc" => {
                let kdf = KDFS.iter().find(|(n, _)| *n == self.kdf);
                let o = PpkOptions {
                    kdf: kdf.context("Unknown key derivation")?.1,
                    memory: self.memory,
                    passes: self.passes,
                    parallelism: self.parallelism,
                    ..Default::default()
                };
                Some(derive_v3(&o, pass, &self.salt)?)
            }
            other => bail!("Unknown encryption: {other}"),
        };
        if let Some(s) = &secrets {
            aes(s, &mut self.private, false)?;
        }
        let mac_key = match &secrets {
            Some(s) => s.mac.clone(),
            None if self.version >= 3 => Bytes::default(),
            None => mac_key_v2(""),
        };
        let code = mac(
            self.version,
            &mac_key,
            [
                self.name.as_bytes(),
                self.encryption.as_bytes(),
                self.comment.as_bytes(),
                &self.public,
                &self.private,
            ],
        );
        // Constant time is not needed: the reader already has the whole file
        if code != self.mac {
            bail!(if secrets.is_some() {
                "Wrong passphrase"
            } else {
                "The key file is damaged"
            });
        }
        let (public, certificate) = self.public()?;
        let data = join(&public, &self.private)?;
        Ok(UserKey {
            key: PrivateKey::new(data, self.comment.as_str())?,
            certificate,
        })
    }
}

fn read(path: &str) -> Result<Zeroizing<String>> {
    let data = std::fs::read(path).with_context(|| format!("Could not open \"{path}\""))?;
    ensure!(data.len() < 1 << 20, "\"{path}\" is not a key file");
    Ok(Zeroizing::new(String::from_utf8_lossy(&data).into_owned()))
}
/// Reads the public key formats of OpenSSH and RFC 4716.
fn parse_public(text: &str) -> Result<PublicKey> {
    if text.starts_with("---- BEGIN SSH2 PUBLIC KEY") {
        let (mut data, mut comment, mut header) = (String::new(), String::new(), false);
        for line in text.lines().skip(1).take_while(|l| !l.starts_with("----")) {
            if header || line.contains(':') {
                if let Some(c) = line.strip_prefix("Comment: ") {
                    comment = c.trim_matches('"').trim_end_matches('\\').into();
                }
                header = line.ends_with('\\');
            } else {
                data += line.trim();
            }
        }
        let mut key = PublicKey::from_bytes(&STANDARD.decode(data)?)?;
        key.set_comment(comment);
        return Ok(key);
    }
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .context("Empty file")?;
    if line.contains("-cert-v0") {
        let c = Certificate::from_openssh(line)?;
        return Ok(PublicKey::new(c.public_key().clone(), c.comment()));
    }
    PublicKey::from_openssh(line).context("Not a public key")
}
pub fn inspect_text(text: &str) -> Result<Info> {
    if text.starts_with("PuTTY-User-Key-File-") {
        let p = parse_ppk(text)?;
        let (public, certificate) = p.public().ok().unzip();
        return Ok(Info {
            encrypted: p.encryption != "none",
            public,
            certificate: certificate.flatten(),
            comment: p.comment,
            private: true,
        });
    }
    if text.contains("BEGIN OPENSSH PRIVATE KEY") {
        let k = PrivateKey::from_openssh(text.trim())?;
        return Ok(Info {
            encrypted: k.is_encrypted(),
            comment: k.comment().to_string(),
            public: Some(k.public_key().clone()),
            certificate: None,
            private: true,
        });
    }
    ensure!(
        !text.contains("BEGIN SSH2 ENCRYPTED PRIVATE KEY") && !text.starts_with("SSH PRIVATE KEY"),
        "SSH-1 and ssh.com private keys are not supported"
    );
    if text.contains("PRIVATE KEY-----") {
        let encrypted = text.contains("ENCRYPTED");
        let open = (!encrypted).then(|| keys::decode_secret_key(text, None).ok());
        return Ok(Info {
            encrypted,
            comment: String::new(),
            public: open.flatten().map(|k| k.public_key().clone()),
            certificate: None,
            private: true,
        });
    }
    let public = parse_public(text)?;
    Ok(Info {
        encrypted: false,
        comment: public.comment().to_string(),
        public: Some(public),
        certificate: None,
        private: false,
    })
}
pub fn inspect(path: &str) -> Result<Info> {
    inspect_text(&read(path)?)
}
/// Opens a private key together with its certificate.
pub fn open(path: &str, pass: &str) -> Result<UserKey> {
    open_text(&read(path)?, pass)
}
pub fn open_text(text: &str, pass: &str) -> Result<UserKey> {
    if text.starts_with("PuTTY-User-Key-File-") {
        return parse_ppk(text)?.open(pass);
    }
    let info = inspect_text(text)?;
    ensure!(info.private, "The file does not hold a private key");
    let mut key = if text.contains("BEGIN OPENSSH PRIVATE KEY") {
        let key = PrivateKey::from_openssh(text.trim())?;
        if key.is_encrypted() {
            key.decrypt(pass).context("Wrong passphrase")?
        } else {
            key
        }
    } else {
        keys::decode_secret_key(text, (!pass.is_empty()).then_some(pass))?
    };
    if key.comment().to_string().is_empty() {
        key.set_comment("imported-openssh-key");
    }
    Ok(UserKey {
        key,
        certificate: None,
    })
}
pub fn load(path: &str, pass: &str) -> Result<PrivateKey> {
    Ok(open(path, pass)?.key)
}

pub fn generate(algorithm: &str, bits: u32) -> Result<PrivateKey> {
    let rng = &mut rand::rng();
    let curve = |bits| match bits {
        256 => Ok(EcdsaCurve::NistP256),
        384 => Ok(EcdsaCurve::NistP384),
        521 => Ok(EcdsaCurve::NistP521),
        _ => bail!("ECDSA keys can have 256, 384 or 521 bits"),
    };
    let algorithm = match algorithm {
        "rsa" => {
            ensure!(
                (1024..=16384).contains(&bits),
                "RSA keys can have from 1024 to 16384 bits"
            );
            let pair = RsaKeypair::random(rng, bits as usize)?;
            return Ok(PrivateKey::new(KeypairData::Rsa(pair), "")?);
        }
        "dsa" => {
            ensure!(bits == 1024, "SSH only accepts DSA keys of 1024 bits");
            Algorithm::Dsa
        }
        "ecdsa" => Algorithm::Ecdsa {
            curve: curve(bits)?,
        },
        "ed25519" => Algorithm::Ed25519,
        "eddsa" if matches!(bits, 255 | 256) => Algorithm::Ed25519,
        "mldsa44-ed25519" => Algorithm::MlDsa44Ed25519,
        "mldsa87-p384" => Algorithm::MlDsa87P384,
        "ed448" | "eddsa" => bail!("Ed448 keys are not supported"),
        "rsa1" => bail!("SSH-1 keys are not supported"),
        other => bail!("Unknown key type '{other}'"),
    };
    Ok(PrivateKey::random(rng, algorithm)?)
}
/// The comment that PuTTYgen gives to a new key, such as `rsa-key-20260131`.
fn new_comment(key: &PrivateKey) -> String {
    let t = crate::logging::now();
    let name = key.algorithm().to_string();
    let kind = match name.as_str() {
        "ssh-dss" => "dsa",
        n if n.starts_with("ecdsa") => "ecdsa",
        n if n.starts_with("ssh-mldsa") => "mldsa",
        "ssh-ed25519" => "eddsa",
        _ => "rsa",
    };
    format!("{kind}-key-{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay)
}
fn bits(key: &PublicKey) -> u32 {
    let name = key.algorithm().to_string();
    match name.as_str() {
        "ssh-rsa" | "ssh-dss" => {
            let blob = key.to_bytes().unwrap_or_default();
            let mut b = blob.as_slice();
            let _ = take(&mut b);
            if name == "ssh-rsa" {
                let _ = take(&mut b);
            }
            let n = take(&mut b).unwrap_or(&[]);
            let start = n.iter().position(|x| *x != 0).unwrap_or(0);
            let top = n.get(start).map_or(0, |x| x.leading_zeros());
            (n.len() - start) as u32 * 8 - top
        }
        "ecdsa-sha2-nistp256" => 256,
        "ecdsa-sha2-nistp384" => 384,
        "ecdsa-sha2-nistp521" => 521,
        "ssh-ed25519" => 255,
        _ => 0,
    }
}
pub fn fingerprint(key: &PublicKey, md5: bool) -> String {
    let size = match bits(key) {
        0 => String::new(),
        n => format!("{n} "),
    };
    let hash = if md5 {
        use md5::{Digest, Md5};
        let pairs: Vec<_> = Md5::digest(key.to_bytes().unwrap_or_default())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        pairs.join(":")
    } else {
        key.fingerprint(HashAlg::Sha256).to_string()
    };
    format!("{} {size}{hash}", key.algorithm())
}
/// The public key in the RFC 4716 format.
fn to_rfc4716(key: &PublicKey) -> Result<String> {
    let comment = key.comment().to_string();
    let comment = comment.replace('\\', "\\\\").replace('"', "\\\"");
    let mut out = format!("---- BEGIN SSH2 PUBLIC KEY ----\r\nComment: \"{comment}\"\r\n");
    for line in STANDARD.encode(key.to_bytes()?).as_bytes().chunks(64) {
        out += std::str::from_utf8(line)?;
        out += "\r\n";
    }
    Ok(out + "---- END SSH2 PUBLIC KEY ----\r\n")
}
fn to_openssh(k: &UserKey, pass: &str) -> Result<Zeroizing<String>> {
    let key = if pass.is_empty() {
        k.key.clone()
    } else {
        k.key.encrypt(&mut rand::rng(), pass)?
    };
    Ok(key.to_openssh(LineEnding::LF)?)
}
fn describe_certificate(c: &Certificate) -> String {
    let time = |t: u64| {
        if t == 0 || t >= i64::MAX as u64 {
            return "forever".to_string();
        }
        let days = (t / 86400) as i64 + 719468;
        let era = days.div_euclid(146097);
        let doe = days.rem_euclid(146097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let (day, month) = (doy - (153 * mp + 2) / 5 + 1, (mp + 2) % 12 + 1);
        let year = yoe + era * 400 + i64::from(month <= 2);
        let s = t % 86400;
        format!(
            "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
            s / 3600,
            s / 60 % 60,
            s % 60
        )
    };
    let kind = if c.cert_type().is_host() {
        "host key"
    } else {
        "user authentication key"
    };
    let ca = PublicKey::from(c.signature_key().clone());
    let mut out = format!(
        "Certificate type: {kind}\nCertificate ID string: {}\nCertificate serial number: {}\n\
         Certificate authority: {}\nValid from: {}\nValid to: {}\n",
        c.key_id(),
        c.serial(),
        fingerprint(&ca, false),
        time(c.valid_after()),
        time(c.valid_before())
    );
    if c.valid_principals().is_empty() {
        out += "Valid principals: any\n";
    } else {
        out += &format!("Valid principals: {}\n", c.valid_principals().join(", "));
    }
    for (label, map) in [
        ("Critical option", c.critical_options()),
        ("Extension", c.extensions()),
    ] {
        for (name, value) in map.iter() {
            out += &format!("{label}: {name} {value}\n");
        }
    }
    out
}
/// Every number of the key, as `name=0x...`.
fn dump(k: &UserKey) -> Result<Zeroizing<String>> {
    let (name, f) = fields(k.key.key_data())?;
    let names: &[&str] = match name.as_str() {
        "ssh-rsa" => &["n", "e", "d", "iqmp", "p", "q"],
        "ssh-dss" => &["p", "q", "g", "y", "x"],
        "ssh-ed25519" => &["public", "private"],
        n if n.starts_with("ecdsa") => &["curve", "public_point", "private_exponent"],
        _ => &["public", "private_seeds"],
    };
    let mut out = Zeroizing::new(format!("key_type={name}\n"));
    for (label, value) in names.iter().zip(&f) {
        *out += &if *label == "curve" {
            format!("curve={}\n", String::from_utf8_lossy(value))
        } else {
            format!("{label}=0x{}\n", hex(value))
        };
    }
    Ok(out)
}
fn add_certificate(k: &mut UserKey, path: &str) -> Result<()> {
    let c = Certificate::from_openssh(read(path)?.trim()).context("Not an OpenSSH certificate")?;
    ensure!(
        c.public_key() == k.key.public_key().key_data(),
        "The certificate belongs to another key"
    );
    k.certificate = Some(c);
    Ok(())
}
/// Creates the file only if needed and never leaves half a key behind.
fn save(path: &str, text: &str) -> Result<()> {
    crate::write_file(Path::new(path), text.as_bytes())
        .with_context(|| format!("Could not save \"{path}\""))
}

pub const USAGE: &str = "PuTTYgen-compatible key generator and converter
Usage: rs-puttygen ( keyfile | -t type [ -b bits ] )
                   [ -C comment ] [ -P ] [ -q ] [ -E fptype ]
                   [ -o output-keyfile ] [ -O type | -l | -L | -p ]
  -t    key type: ed25519, eddsa, ecdsa, rsa, dsa, mldsa87-p384, mldsa44-ed25519
  -b    number of bits
  -C    change or specify the comment
  -P    change the passphrase
  -q    do not print progress
  -O    output type: private, private-openssh, private-openssh-new, public,
        public-openssh, fingerprint, cert-info, text
  -o    output file
  -l    same as -O fingerprint        -L    same as -O public-openssh
  -p    same as -O public             --dump   same as -O text
  -E    fingerprint type: sha256, md5
  --cert-info, --certificate file, --remove-certificate
  --reencrypt                         save the key with fresh encryption
  --old-passphrase file, --new-passphrase file
  --ppk-param key=value[,...]         version, kdf, memory, time, passes, parallelism";

fn first_line(path: &str) -> Result<Zeroizing<String>> {
    let text = read(path)?;
    Ok(Zeroizing::new(text.lines().next().unwrap_or("").into()))
}
/// Whether to open the window instead of reading the command line.
pub fn wants_window(args: &[String]) -> bool {
    let own_console = crate::dialog::graphical();
    args.is_empty() || own_console && args.len() == 1 && !args[0].starts_with('-')
}
/// The command line of `rs-puttygen`.
pub fn main(args: &[String]) -> Result<i32> {
    let (mut kind, mut size, mut comment, mut out, mut input) = (None, None, None, None, None);
    let (mut old, mut new, mut cert) = (None, None, None);
    let (mut change, mut quiet, mut md5, mut remove, mut again) =
        (false, false, false, false, false);
    let mut output = None;
    let mut ppk = PpkOptions::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ if arg.len() > 2 && arg.starts_with('-') && !arg.starts_with("--") => {
                (&arg[..2], Some(arg[2..].to_string()))
            }
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| args.next().cloned())
                .with_context(|| format!("Option {name} needs a value"))
        };
        match name {
            "-t" => kind = Some(value()?),
            "-b" => size = Some(value()?.parse::<u32>().context("Invalid number of bits")?),
            "-C" => comment = Some(value()?),
            "-o" => out = Some(value()?),
            "-O" => output = Some(value()?),
            "-l" => output = Some("fingerprint".into()),
            "-L" => output = Some("public-openssh".into()),
            "-p" => output = Some("public".into()),
            "--dump" => output = Some("text".into()),
            "--cert-info" => output = Some("cert-info".into()),
            "-P" => change = true,
            "-q" => quiet = true,
            "-E" => {
                md5 = match value()?.as_str() {
                    "md5" => true,
                    "sha256" => false,
                    other => bail!("Unknown fingerprint type '{other}'"),
                }
            }
            "--certificate" => cert = Some(value()?),
            "--remove-certificate" => remove = true,
            "--reencrypt" => again = true,
            "--old-passphrase" => old = Some(first_line(&value()?)?),
            "--new-passphrase" => new = Some(first_line(&value()?)?),
            "--ppk-param" => {
                for pair in value()?.split(',') {
                    let (key, v) = pair.split_once('=').context("Expected key=value")?;
                    match key {
                        "kdf" => {
                            ppk.kdf = KDFS
                                .iter()
                                .find(|(n, _)| n.eq_ignore_ascii_case(v))
                                .context("Unknown key derivation function")?
                                .1
                        }
                        "version" => ppk.version = v.parse()?,
                        "memory" => ppk.memory = v.parse()?,
                        "time" => (ppk.time, ppk.passes) = (v.parse()?, 0),
                        "passes" => ppk.passes = v.parse()?,
                        "parallelism" => ppk.parallelism = v.parse()?,
                        _ => bail!("Unknown key file parameter '{key}'"),
                    }
                }
                ensure!((2..=3).contains(&ppk.version), "Unknown key file version");
            }
            "--primes" if value()? == "probable" => {}
            "--primes" | "--strong-rsa" => {
                bail!("Only conventional probable primes are supported")
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(0);
            }
            "-V" | "--version" => {
                println!("rs-puttygen {}", crate::VERSION);
                return Ok(0);
            }
            _ if arg.starts_with('-') && arg.len() > 1 => bail!("Unknown option {arg}\n{USAGE}"),
            _ => {
                ensure!(input.is_none(), "Only one input file can be given");
                input = Some(arg.clone());
            }
        }
    }
    ensure!(
        kind.is_some() != input.is_some(),
        "Specify a key file or a key type, and not both\n{USAGE}"
    );
    let changes = change || again || remove || comment.is_some() || cert.is_some();
    let output = match output {
        Some(o) => o,
        None => {
            ensure!(
                kind.is_some() || changes || out.is_some(),
                "No action was requested\n{USAGE}"
            );
            "private".into()
        }
    };
    let private = output.starts_with("private");
    if private && out.is_none() {
        // The key file is replaced when only its passphrase, comment or certificate change
        ensure!(
            input.is_some() && output == "private",
            "Specify an output file with -o"
        );
        out = input.clone();
    }
    let secret = |label: &str| -> Result<Zeroizing<String>> {
        Ok(Zeroizing::new(rpassword::prompt_password(label)?))
    };
    let mut pass = Zeroizing::default();
    let mut public = None;
    let mut key = None;
    if let Some(kind) = &kind {
        let size = size.unwrap_or(match kind.as_str() {
            "ecdsa" => 384,
            "eddsa" => 255,
            "dsa" => 1024,
            _ => 2048,
        });
        if !quiet && kind == "rsa" {
            eprintln!("Generating a {size}-bit RSA key...");
        }
        let mut k = generate(kind, size)?;
        k.set_comment(new_comment(&k));
        key = Some(UserKey {
            key: k,
            certificate: None,
        });
        change = true;
    } else if let Some(path) = &input {
        let info = inspect(path)?;
        let needed = private || output == "text" || output == "cert-info" || cert.is_some();
        if info.private && (needed || info.public.is_none()) {
            if info.encrypted {
                pass = match old {
                    Some(p) => p,
                    None => secret("Enter passphrase to load key: ")?,
                };
            }
            key = Some(open(path, &pass)?);
        } else {
            ensure!(!needed, "\"{path}\" does not hold a private key");
            public = info.public;
        }
    }
    if let Some(k) = &mut key {
        if let Some(c) = &comment {
            k.key.set_comment(c.as_str());
        }
        if remove {
            k.certificate = None;
        }
        if let Some(path) = &cert {
            add_certificate(k, path)?;
        }
    }
    let public = match (&key, public) {
        (Some(k), _) => {
            let mut public = k.key.public_key().clone();
            public.set_comment(k.key.comment().clone());
            public
        }
        (_, Some(mut public)) => {
            if let Some(c) = comment {
                public.set_comment(c);
            }
            public
        }
        _ => bail!("Could not read the public key"),
    };
    if private && (change || new.is_some()) {
        pass = match new {
            Some(p) => p,
            None => {
                let first = secret("Enter passphrase to save key: ")?;
                ensure!(
                    first == secret("Re-enter passphrase to verify: ")?,
                    "The passphrases do not match"
                );
                first
            }
        };
    }
    let text: Zeroizing<String> = match output.as_str() {
        "private" => to_ppk(key.as_ref().context("No private key")?, &pass, &ppk)?,
        "private-openssh" | "private-openssh-new" => {
            to_openssh(key.as_ref().context("No private key")?, &pass)?
        }
        "private-sshcom" => bail!("The ssh.com private key format is not supported"),
        "public" => to_rfc4716(&public)?.into(),
        "public-openssh" => match key.as_ref().and_then(|k| k.certificate.as_ref()) {
            Some(c) => (c.to_openssh()? + "\n").into(),
            None => (public.to_openssh()? + "\n").into(),
        },
        "fingerprint" => (fingerprint(&public, md5) + "\n").into(),
        "cert-info" => key
            .as_ref()
            .and_then(|k| k.certificate.as_ref())
            .map(|c| describe_certificate(c).into())
            .context("The key has no certificate")?,
        "text" => dump(key.as_ref().context("No private key")?)?,
        other => bail!("Unknown output type '{other}'"),
    };
    match out {
        Some(path) => save(&path, &text)?,
        None => print!("{}", text.as_str()),
    }
    Ok(0)
}

pub use window::show_window as gui;
mod window {
    use super::*;
    use dialog::{Form, Handler, *};
    use std::{
        cell::{Cell, RefCell},
        sync::mpsc,
    };
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::{Controls::*, WindowsAndMessaging::*},
    };

    const TITLE: &str = "RS-Puttygen";
    const DISPLAY: i32 = 110;
    const NO_KEY: i32 = 111;
    const PROGRESS: i32 = 112;
    const COMMENT: i32 = 121;
    const PRINT: i32 = 123;
    const PASS1: i32 = 125;
    const PASS2: i32 = 127;
    const GENERATE: i32 = 130;
    const LOAD: i32 = 131;
    const SAVE_PUBLIC: i32 = 132;
    const SAVE: i32 = 133;
    const RSA: i32 = 140;
    const DSA: i32 = 141;
    const ECDSA: i32 = 142;
    const EDDSA: i32 = 143;
    const MLDSA: i32 = 144;
    const BITS_LABEL: i32 = 145;
    const BITS: i32 = 146;
    const CURVE: i32 = 147;
    const VARIANT: i32 = 148;
    const EXPORT: i32 = 160;
    const ADD_CERT: i32 = 161;
    const REMOVE_CERT: i32 = 162;
    const CERT_INFO: i32 = 163;
    const SHA256: i32 = 164;
    const MD5: i32 = 165;
    const PARAMS: i32 = 166;
    const ABOUT: i32 = 167;
    /// Controls that only make sense when there is a key.
    const WITH_KEY: [i32; 9] = [
        DISPLAY,
        COMMENT,
        PRINT,
        PASS1,
        PASS2,
        COMMENT - 1,
        PRINT - 1,
        PASS1 - 1,
        PASS2 - 1,
    ];

    #[derive(Default)]
    struct Window {
        key: RefCell<Option<UserKey>>,
        md5: Cell<bool>,
        params: RefCell<PpkOptions>,
        work: RefCell<Option<mpsc::Receiver<Result<PrivateKey>>>>,
        start: RefCell<Option<String>>,
    }
    fn menu(h: HWND) {
        use windows_sys::Win32::Foundation::RECT;
        unsafe {
            let bar = CreateMenu();
            for (name, items) in [
                (
                    "&File",
                    &[
                        (LOAD, "&Load private key"),
                        (SAVE_PUBLIC, "Save p&ublic key"),
                        (SAVE, "&Save private key"),
                        (0, ""),
                        (IDCANCEL, "E&xit"),
                    ][..],
                ),
                (
                    "&Key",
                    &[
                        (GENERATE, "&Generate key pair"),
                        (0, ""),
                        (ADD_CERT, "Add &certificate to key"),
                        (REMOVE_CERT, "&Remove certificate from key"),
                        (CERT_INFO, "Certificate &info"),
                        (0, ""),
                        (SHA256, "Show fingerprint as S&HA256"),
                        (MD5, "Show fingerprint as &MD5"),
                        (0, ""),
                        (PARAMS, "&Parameters for saving key files..."),
                    ],
                ),
                (
                    "Con&versions",
                    &[(LOAD, "&Import key"), (EXPORT, "Export &OpenSSH key")],
                ),
                ("&Help", &[(ABOUT, "&About")]),
            ] {
                let sub = CreatePopupMenu();
                for (id, text) in items {
                    let kind = if *id == 0 { MF_SEPARATOR } else { MF_STRING };
                    AppendMenuW(sub, kind, *id as usize, w(text).as_ptr());
                }
                AppendMenuW(bar, MF_POPUP, sub as usize, w(name).as_ptr());
            }
            let [mut before, mut after, mut whole] = [RECT::default(); 3];
            GetClientRect(h, &mut before);
            SetMenu(h, bar);
            // The bar takes its height from the controls, so the window grows by the same
            GetClientRect(h, &mut after);
            GetWindowRect(h, &mut whole);
            let height = whole.bottom - whole.top + before.bottom - after.bottom;
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            SetWindowPos(
                h,
                std::ptr::null_mut(),
                0,
                0,
                whole.right - whole.left,
                height,
                flags,
            );
        }
    }
    impl Window {
        fn update(&self, h: HWND) {
            let key = self.key.borrow();
            let busy = self.work.borrow().is_some();
            for id in WITH_KEY {
                show(h, id, key.is_some() && !busy);
            }
            show(h, NO_KEY, key.is_none() && !busy);
            show(h, PROGRESS, busy);
            show(h, PROGRESS + 1, busy);
            enable(h, SAVE, key.is_some() && !busy);
            enable(h, SAVE_PUBLIC, key.is_some() && !busy);
            for id in [GENERATE, LOAD, RSA, DSA, ECDSA, EDDSA, MLDSA] {
                enable(h, id, !busy);
            }
            unsafe {
                let bar = GetMenu(h);
                let certified = key.as_ref().is_some_and(|k| k.certificate.is_some());
                for (id, on) in [
                    (SAVE, key.is_some()),
                    (SAVE_PUBLIC, key.is_some()),
                    (EXPORT, key.is_some()),
                    (ADD_CERT, key.is_some()),
                    (REMOVE_CERT, certified),
                    (CERT_INFO, certified),
                    (GENERATE, true),
                    (LOAD, true),
                ] {
                    let flag = if on && !busy { MF_ENABLED } else { MF_GRAYED };
                    EnableMenuItem(bar, id as u32, flag);
                }
                let shown = if self.md5.get() { MD5 } else { SHA256 };
                CheckMenuRadioItem(bar, SHA256 as u32, MD5 as u32, shown as u32, MF_BYCOMMAND);
            }
            if let Some(k) = &*key {
                let mut public = k.key.public_key().clone();
                public.set_comment(k.key.comment().clone());
                let text = match &k.certificate {
                    Some(c) => c.to_openssh(),
                    None => public.to_openssh(),
                };
                set(h, DISPLAY, &text.unwrap_or_default());
                set(h, PRINT, &fingerprint(&public, self.md5.get()));
            }
        }
        fn take_key(&self, h: HWND, key: UserKey, pass: &str) {
            // Setting the comment box replaces the comment, so the key goes in first
            let comment = key.key.comment().to_string();
            *self.key.borrow_mut() = Some(key);
            set(h, COMMENT, &comment);
            set(h, PASS1, pass);
            set(h, PASS2, pass);
            self.update(h);
        }
        fn kind(&self, h: HWND) -> (String, u32) {
            let choice = |id| send(h, id, CB_GETCURSEL, 0, 0);
            if checked(h, DSA) {
                ("dsa".into(), 1024)
            } else if checked(h, ECDSA) {
                let bits = [256, 384, 521][choice(CURVE).clamp(0, 2) as usize];
                ("ecdsa".into(), bits)
            } else if checked(h, EDDSA) {
                ("ed25519".into(), 255)
            } else if checked(h, MLDSA) {
                let names = ["mldsa87-p384", "mldsa44-ed25519"];
                (names[choice(VARIANT).clamp(0, 1) as usize].into(), 0)
            } else {
                ("rsa".into(), get(h, BITS).trim().parse().unwrap_or(0))
            }
        }
        fn generate(&self, h: HWND) -> Result<()> {
            let (kind, bits) = self.kind(h);
            let short = kind == "rsa" && (1024..2048).contains(&bits);
            if short
                && !confirm(
                    h,
                    TITLE,
                    "Keys shorter than 2048 bits are not secure. Create it anyway?",
                )
            {
                return Ok(());
            }
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || tx.send(super::generate(&kind, bits)));
            *self.work.borrow_mut() = Some(rx);
            unsafe { SetTimer(h, 1, 50, None) };
            send(h, PROGRESS + 1, PBM_SETMARQUEE, 1, 30);
            self.update(h);
            Ok(())
        }
        fn load(&self, h: HWND, path: &str) -> Result<()> {
            let info = inspect(path)?;
            ensure!(info.private, "\"{path}\" does not hold a private key");
            let mut pass = Zeroizing::default();
            let mut text = format!("Passphrase for key: {}", info.comment);
            loop {
                if info.encrypted {
                    pass = password(h, TITLE, &text)?;
                }
                match open(path, &pass) {
                    Ok(key) => {
                        self.take_key(h, key, &pass);
                        return Ok(());
                    }
                    Err(e) if info.encrypted && e.to_string().contains("passphrase") => {
                        text = format!("Wrong passphrase. Try again: {}", info.comment);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        fn save_private(&self, h: HWND, openssh: bool) -> Result<()> {
            let pass = get(h, PASS1);
            ensure!(
                pass == get(h, PASS2),
                "The two passphrases given do not match."
            );
            if pass.is_empty()
                && !confirm(
                    h,
                    TITLE,
                    "Are you sure you want to save this key without a passphrase to protect it?",
                )
            {
                return Ok(());
            }
            let filters: Filters = if openssh {
                &[]
            } else {
                &[("PuTTY private key files", "*.ppk")]
            };
            let Some(path) = file(h, true, "Save private key as:", filters) else {
                return Ok(());
            };
            let key = self.key.borrow().clone().context("There is no key")?;
            let text = if openssh {
                to_openssh(&key, &pass)?
            } else {
                to_ppk(&key, &pass, &self.params.borrow())?
            };
            save(&path, &text)
        }
        fn run(&self, h: HWND, id: i32, code: u32) -> Result<()> {
            const PPK: Filters = &[("PuTTY private key files", "*.ppk")];
            match id {
                IDCANCEL => close(h, 0),
                GENERATE => self.generate(h)?,
                LOAD => {
                    if let Some(path) = file(h, false, "Load private key:", PPK) {
                        self.load(h, &path)?;
                    }
                }
                SAVE => self.save_private(h, false)?,
                EXPORT => self.save_private(h, true)?,
                SAVE_PUBLIC => {
                    if let Some(path) = file(h, true, "Save public key as:", &[]) {
                        let key = self.key.borrow().clone().context("There is no key")?;
                        let mut public = key.key.public_key().clone();
                        public.set_comment(key.key.comment().clone());
                        save(&path, &to_rfc4716(&public)?)?;
                    }
                }
                COMMENT if code == EN_CHANGE => {
                    if let Some(k) = &mut *self.key.borrow_mut() {
                        k.key.set_comment(get(h, COMMENT).as_str());
                    }
                    self.update(h);
                }
                RSA | DSA | ECDSA | EDDSA | MLDSA => {
                    show(h, BITS_LABEL, id != EDDSA);
                    show(h, BITS, id == RSA);
                    show(h, CURVE, id == ECDSA);
                    show(h, VARIANT, id == MLDSA);
                    set(
                        h,
                        BITS_LABEL,
                        match id {
                            RSA => "Number of &bits in a generated key:",
                            DSA => "DSA keys always have 1024 bits.",
                            ECDSA => "Cur&ve to use for generating this key:",
                            _ => "Variant to use for generating this key:",
                        },
                    );
                }
                SHA256 | MD5 => {
                    self.md5.set(id == MD5);
                    self.update(h);
                }
                ADD_CERT => {
                    if let Some(path) = file(h, false, "Load certificate:", &[]) {
                        let mut key = self.key.borrow().clone().context("There is no key")?;
                        add_certificate(&mut key, &path)?;
                        *self.key.borrow_mut() = Some(key);
                        self.update(h);
                    }
                }
                REMOVE_CERT => {
                    if let Some(k) = &mut *self.key.borrow_mut() {
                        k.certificate = None;
                    }
                    self.update(h);
                }
                CERT_INFO => {
                    let text = self
                        .key
                        .borrow()
                        .as_ref()
                        .and_then(|k| k.certificate.as_ref().map(describe_certificate));
                    if let Some(text) = text {
                        notify(h, "Certificate info", &text, false);
                    }
                }
                PARAMS => {
                    let mut o = self.params.borrow().clone();
                    if parameters(h, &mut o)? {
                        *self.params.borrow_mut() = o;
                    }
                }
                ABOUT => notify(
                    h,
                    "About RS-Puttygen",
                    &format!(
                        "RS-Puttygen {}\n\nKey generator of RS-Putty.",
                        crate::VERSION
                    ),
                    false,
                ),
                _ => {}
            }
            Ok(())
        }
    }
    impl Handler for Window {
        fn init(&self, h: HWND) {
            menu(h);
            for name in ["nistp256", "nistp384", "nistp521"] {
                add(h, CURVE, CB_ADDSTRING, name);
            }
            for name in ["ML-DSA-87 + ECDSA P384", "ML-DSA-44 + Ed25519"] {
                add(h, VARIANT, CB_ADDSTRING, name);
            }
            send(h, CURVE, CB_SETCURSEL, 0, 0);
            send(h, VARIANT, CB_SETCURSEL, 0, 0);
            set_checked(h, RSA, true);
            self.command(h, RSA, 0);
            self.update(h);
            if let Some(path) = self.start.take()
                && let Err(e) = self.load(h, &path)
            {
                notify(h, TITLE, &format!("{e:#}"), true);
            }
        }
        fn command(&self, h: HWND, id: i32, code: u32) {
            if let Err(e) = self.run(h, id, code)
                && e.to_string() != "Operation cancelled."
            {
                notify(h, TITLE, &format!("{e:#}"), true);
            }
        }
        fn message(&self, h: HWND, msg: u32, _: usize, _: isize) -> Option<isize> {
            if msg != WM_TIMER {
                return None;
            }
            let done = self.work.borrow().as_ref().and_then(|w| w.try_recv().ok());
            if let Some(result) = done {
                unsafe { KillTimer(h, 1) };
                *self.work.borrow_mut() = None;
                send(h, PROGRESS + 1, PBM_SETMARQUEE, 0, 0);
                self.update(h);
                match result {
                    Ok(mut key) => {
                        key.set_comment(new_comment(&key));
                        let certificate = None;
                        self.take_key(h, UserKey { key, certificate }, "");
                    }
                    Err(e) => notify(h, TITLE, &format!("{e:#}"), true),
                }
            }
            Some(0)
        }
    }
    struct Parameters(RefCell<PpkOptions>);
    impl Handler for Parameters {
        fn init(&self, h: HWND) {
            let o = self.0.borrow();
            set_checked(h, if o.version == 2 { 201 } else { 202 }, true);
            for (name, _) in KDFS {
                add(h, 203, CB_ADDSTRING, name);
            }
            let at = KDFS.iter().position(|(_, a)| *a == o.kdf).unwrap_or(0);
            send(h, 203, CB_SETCURSEL, at, 0);
            set(h, 204, &o.memory.to_string());
            set_checked(h, if o.passes == 0 { 205 } else { 206 }, true);
            let amount = if o.passes == 0 { o.time } else { o.passes };
            set(h, 207, &amount.to_string());
            set(h, 208, &o.parallelism.to_string());
        }
        fn command(&self, h: HWND, id: i32, _: u32) {
            if id == IDOK {
                let number = |id| get(h, id).trim().parse::<u32>().unwrap_or(0);
                let passes = checked(h, 206);
                let o = PpkOptions {
                    version: if checked(h, 201) { 2 } else { 3 },
                    kdf: KDFS[send(h, 203, CB_GETCURSEL, 0, 0).clamp(0, 2) as usize].1,
                    memory: number(204),
                    passes: if passes { number(207) } else { 0 },
                    time: if passes { 100 } else { number(207) },
                    parallelism: number(208),
                };
                if number(207) == 0 || o.parallelism == 0 || o.memory < 8 * o.parallelism {
                    notify(h, TITLE, "The parameters are not valid.", true);
                    return;
                }
                *self.0.borrow_mut() = o;
            }
            if id == IDOK || id == IDCANCEL {
                close(h, id as isize);
            }
        }
    }
    fn parameters(owner: HWND, o: &mut PpkOptions) -> Result<bool> {
        let combo = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
        let form = Form {
            title: "Parameters for saving key files",
            size: [220, 128],
            items: vec![
                label("PPK file version:", 1, [8, 9, 80, 10]),
                radio("&2", 201, [110, 8, 30, 11], true),
                radio("&3", 202, [150, 8, 30, 11], false),
                label("&Key derivation function:", 2, [8, 27, 95, 10]),
                item("COMBOBOX", "", 203, [110, 25, 100, 60], combo),
                label("&Memory to use (Kbyte):", 3, [8, 45, 95, 10]),
                edit("", 204, [110, 43, 60, 13], ES_NUMBER),
                label("Time to use:", 4, [8, 63, 50, 10]),
                radio("Milli&seconds", 205, [60, 62, 60, 11], true),
                radio("&Passes", 206, [124, 62, 40, 11], false),
                edit("", 207, [168, 61, 42, 13], ES_NUMBER),
                label("P&arallelism for passphrase hashing:", 5, [8, 81, 130, 10]),
                edit("", 208, [168, 79, 42, 13], ES_NUMBER),
                button("OK", IDOK, [102, 106, 50, 14]),
                button("Cancel", IDCANCEL, [160, 106, 50, 14]),
            ],
        };
        let p = Parameters(RefCell::new(o.clone()));
        let ok = run(owner, form, &p) == IDOK as isize;
        *o = p.0.into_inner();
        Ok(ok)
    }
    /// Shows the generator. The optional file is loaded at once.
    pub fn show_window(path: Option<String>) {
        let combo = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
        let multi = WS_BORDER
            | WS_TABSTOP
            | WS_VSCROLL
            | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32;
        let read = ES_READONLY;
        let form = Form {
            title: "RS-Puttygen key generator",
            size: [318, 250],
            items: vec![
                group("Key", [4, 3, 310, 130]),
                label("No key.", NO_KEY, [12, 18, 200, 10]),
                label("Generating the key...", PROGRESS, [12, 18, 200, 10]),
                item(
                    "msctls_progress32",
                    "",
                    PROGRESS + 1,
                    [12, 32, 294, 10],
                    PBS_MARQUEE,
                ),
                item("EDIT", "", DISPLAY, [10, 14, 298, 46], multi),
                label("Key f&ingerprint:", PRINT - 1, [10, 66, 66, 10]),
                edit("", PRINT, [84, 64, 224, 13], read),
                label("Key &comment:", COMMENT - 1, [10, 83, 66, 10]),
                edit("", COMMENT, [84, 81, 224, 13], 0),
                label("Key p&assphrase:", PASS1 - 1, [10, 100, 66, 10]),
                edit("", PASS1, [84, 98, 224, 13], ES_PASSWORD),
                label("C&onfirm passphrase:", PASS2 - 1, [10, 117, 74, 10]),
                edit("", PASS2, [84, 115, 224, 13], ES_PASSWORD),
                group("Actions", [4, 136, 310, 60]),
                label("Generate a public/private key pair", 1, [10, 149, 140, 10]),
                button("&Generate", GENERATE, [238, 146, 70, 14]),
                label("Load an existing private key file", 2, [10, 164, 140, 10]),
                button("&Load", LOAD, [238, 162, 70, 14]),
                label("Save the generated key", 3, [10, 180, 100, 10]),
                button("Save p&ublic key", SAVE_PUBLIC, [164, 178, 70, 14]),
                button("&Save private key", SAVE, [238, 178, 70, 14]),
                group("Parameters", [4, 199, 310, 47]),
                label("Type of key to generate:", 4, [10, 211, 90, 10]),
                radio("&RSA", RSA, [104, 210, 32, 11], true),
                radio("&DSA", DSA, [138, 210, 32, 11], false),
                radio("&ECDSA", ECDSA, [172, 210, 40, 11], false),
                radio("Ed255&19", EDDSA, [214, 210, 44, 11], false),
                radio("&ML-DSA", MLDSA, [260, 210, 46, 11], false),
                label("", BITS_LABEL, [10, 229, 180, 10]),
                edit("2048", BITS, [262, 227, 46, 13], ES_NUMBER),
                item("COMBOBOX", "", CURVE, [198, 227, 110, 60], combo),
                item("COMBOBOX", "", VARIANT, [198, 227, 110, 60], combo),
            ],
        };
        let window = Window {
            start: RefCell::new(path),
            ..Default::default()
        };
        run(std::ptr::null_mut(), form, &window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(kind: &str, bits: u32) -> UserKey {
        let mut key = generate(kind, bits).unwrap();
        key.set_comment("a comment: with punctuation");
        UserKey {
            key,
            certificate: None,
        }
    }
    #[test]
    fn ppk_round_trip() -> Result<()> {
        let quick = PpkOptions {
            passes: 1,
            memory: 64,
            ..Default::default()
        };
        let old = PpkOptions {
            version: 2,
            ..quick.clone()
        };
        for (kind, bits) in [
            ("ed25519", 0),
            ("ecdsa", 256),
            ("ecdsa", 521),
            ("mldsa44-ed25519", 0),
            ("mldsa87-p384", 0),
            ("rsa", 1024),
            ("dsa", 1024),
        ] {
            let k = key(kind, bits);
            for (pass, o) in [
                ("", &quick),
                ("secret", &quick),
                ("", &old),
                ("secret", &old),
            ] {
                let text = to_ppk(&k, pass, o)?;
                let info = inspect_text(&text)?;
                assert_eq!(info.encrypted, !pass.is_empty());
                assert_eq!(info.comment, "a comment: with punctuation");
                let back = parse_ppk(&text)?.open(pass)?;
                assert_eq!(back.key.key_data(), k.key.key_data(), "{kind}");
                if !pass.is_empty() {
                    assert!(parse_ppk(&text)?.open("other").is_err());
                }
                // Another reader of the same format agrees, for the types it knows
                if !kind.starts_with("mldsa") {
                    let other = keys::decode_secret_key(&text, Some(pass))?;
                    assert_eq!(other.key_data(), k.key.key_data(), "{kind}");
                }
            }
            let text = to_openssh(&k, "secret")?;
            assert!(inspect_text(&text)?.encrypted);
        }
        Ok(())
    }
    #[test]
    fn public_formats() -> Result<()> {
        let k = key("ed25519", 0);
        let mut public = k.key.public_key().clone();
        public.set_comment("say \"hi\"");
        for text in [to_rfc4716(&public)?, public.to_openssh()?] {
            let info = inspect_text(&text)?;
            assert!(!info.private);
            assert_eq!(info.public.unwrap().key_data(), public.key_data());
        }
        assert!(fingerprint(&public, false).starts_with("ssh-ed25519 255 SHA256:"));
        assert_eq!(fingerprint(&public, true).split(':').count(), 16);
        assert_eq!(bits(key("rsa", 1024).key.public_key()), 1024);
        Ok(())
    }
}
