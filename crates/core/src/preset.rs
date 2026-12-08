//! `.tesa` presets: a game profile packed in a zip archive, with an Ed25519 signature that
//! makes it official.
//!
//! An archive is small, and holds only these files:
//! - `preset.txt` (required): the profile, in the format of `profiles/*.txt`, plus
//!   `version = <n>` (a whole number, raised at each release of the preset);
//! - `icon.png`, `README.txt` (optional);
//! - `library/...` (optional): the game's library for mod makers, a mod of its own
//!   (`library/manifest.txt`, its DLL, data files) with what mods need to use it
//!   (`library/dev/`: a Rust module, a C header). Installed only from an official preset, into
//!   `<data>\libraries\<its id>`, and loaded only when a mod `requires` it. See
//!   `docs/libraries.md`;
//! - `SIGNATURE` (official presets): `key = <public key, hex>` and `sig = <signature, hex>`.
//!
//! The signature covers every other file: Ed25519 over `CONTEXT` followed by the SHA-256 of
//! the files in name order, each as its name, a zero byte, its length (u64, little endian)
//! and its bytes. A preset is official only when that signature is valid and its key is one
//! of [`official_keys`], built into Tessera; anything else is the user's own preset at most.

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

/// The file extension of a preset archive.
pub const EXTENSION: &str = "tesa";
/// Prefixed to the digest before signing, so a signature over anything else never matches.
const CONTEXT: &[u8] = b"tessera-tesa-v1\n";
/// The files an archive may hold at its top.
const ALLOWED: &[&str] = &["preset.txt", "icon.png", "README.txt", "SIGNATURE"];
/// Where the optional library is, and what its files may be.
pub const LIBRARY: &str = "library/";
const LIBRARY_EXTENSIONS: &[&str] = &["txt", "dll", "h", "rs", "md", "json", "png", "toml"];
/// Limits, so a hostile archive cannot exhaust memory.
pub const MAX_ARCHIVE: usize = 16 << 20;
const MAX_FILE: u64 = 1 << 20;
/// A library's DLL may be bigger than the other files.
const MAX_DLL: u64 = 8 << 20;
const MAX_TOTAL: u64 = 48 << 20;

/// Why `name` may not be in an archive, if it may not.
fn refused(name: &str) -> Option<String> {
    if ALLOWED.contains(&name) {
        return None;
    }
    let Some(rest) = name.strip_prefix(LIBRARY) else {
        return Some(format!("fichier non permis dans un preset : {name:?} (permis : {}, et library/...)", ALLOWED.join(", ")));
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let ext = rest.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if parts.len() > 4
        || parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || !p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')))
        || !rest.contains('.')
        || !LIBRARY_EXTENSIONS.contains(&ext.as_str())
    {
        return Some(format!("{name:?} : un fichier de library/ a un nom simple (lettres, chiffres, . - _), 4 niveaux au plus, et une extension parmi {}", LIBRARY_EXTENSIONS.join(", ")));
    }
    None
}

fn limit(name: &str) -> u64 {
    if name.starts_with(LIBRARY) && name.to_ascii_lowercase().ends_with(".dll") {
        MAX_DLL
    } else {
        MAX_FILE
    }
}

/// A preset's library, as its manifest says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    pub id: String,
    pub version: String,
    pub name: String,
}

/// The public keys whose presets are official, one hex key per line in
/// `presets/official-keys.txt` (built in; `#` starts a comment).
pub fn official_keys() -> Vec<VerifyingKey> {
    parse_keys(include_str!("../../../presets/official-keys.txt"))
}

pub fn parse_keys(text: &str) -> Vec<VerifyingKey> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter_map(|l| from_hex::<32>(l).and_then(|b| VerifyingKey::from_bytes(&b).ok()))
        .collect()
}

/// Whether a preset is official, and if not, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Signed by an official key.
    Official,
    /// No `SIGNATURE` file: a preset anyone could have made.
    Unsigned,
    /// A `SIGNATURE` that does not hold: changed after signing, or a key that is not Tessera's.
    Forged(String),
}

/// A preset archive, read and checked.
#[derive(Debug, Clone)]
pub struct Preset {
    /// The files, by name (`SIGNATURE` excluded).
    pub files: BTreeMap<String, Vec<u8>>,
    pub id: String,
    pub name: String,
    pub version: u64,
    pub verdict: Verdict,
}

impl Preset {
    /// The text of `preset.txt`.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.files["preset.txt"]).into_owned()
    }
}

/// Reads and checks a `.tesa` archive against `keys` (normally [`official_keys`]).
pub fn read(bytes: &[u8], keys: &[VerifyingKey]) -> Result<Preset, String> {
    if bytes.len() > MAX_ARCHIVE {
        return Err(format!("archive de {} octets : la limite est {MAX_ARCHIVE}", bytes.len()));
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| format!("pas une archive .tesa lisible : {e}"))?;
    let mut files = BTreeMap::new();
    let mut signature = None;
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = f.name().map_err(|e| format!("nom de fichier illisible : {e}"))?.into_owned();
        // A folder entry of the library (some zip tools write them): nothing in it.
        if f.is_dir() && name.starts_with(LIBRARY) && refused(&format!("{}x.txt", name)).is_none() {
            continue;
        }
        if f.is_dir() {
            return Err(format!("dossier non permis dans un preset : {name:?}"));
        }
        if let Some(why) = refused(&name) {
            return Err(why);
        }
        let max = limit(&name);
        if f.size() > max {
            return Err(format!("{name} fait plus de {max} octets"));
        }
        let mut data = Vec::new();
        f.by_ref().take(max + 1).read_to_end(&mut data).map_err(|e| format!("{name} : {e}"))?;
        if data.len() as u64 > max {
            return Err(format!("{name} fait plus de {max} octets"));
        }
        total += data.len() as u64;
        if total > MAX_TOTAL {
            return Err(format!("plus de {MAX_TOTAL} octets une fois décompressé"));
        }
        if files.contains_key(&name) || (name == "SIGNATURE" && signature.is_some()) {
            return Err(format!("{name} apparaît deux fois"));
        }
        if name == "SIGNATURE" {
            signature = Some(data);
        } else {
            files.insert(name, data);
        }
    }
    let text = files.get("preset.txt").ok_or("pas de preset.txt dans l'archive")?;
    let text = std::str::from_utf8(text).map_err(|_| "preset.txt n'est pas du texte UTF-8")?;
    let profile = crate::profiles::Profile::parse(text, false)?;
    let fields = tessera_sdk::parse_manifest(text);
    let version = fields
        .iter()
        .find(|(k, _)| k == "version")
        .map(|(_, v)| v.parse::<u64>().map_err(|_| format!("version = {v} : un nombre entier est attendu")))
        .transpose()?
        .unwrap_or(0);
    let verdict = match signature {
        None => Verdict::Unsigned,
        Some(sig) => check_signature(&files, &sig, keys),
    };
    let p = Preset { files, id: profile.id, name: profile.name, version, verdict };
    p.library()?;
    Ok(p)
}

impl Preset {
    /// The library the preset brings, if any; an error when `library/` is not a mod for this
    /// preset's game.
    pub fn library(&self) -> Result<Option<Library>, String> {
        if !self.files.keys().any(|n| n.starts_with(LIBRARY)) {
            return Ok(None);
        }
        let text = self.files.get("library/manifest.txt").ok_or("library/ sans library/manifest.txt")?;
        let m = tessera_sdk::Manifest::parse(&String::from_utf8_lossy(text));
        if m.id.is_empty() || !m.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err("library/manifest.txt : id manquant ou pas un nom de dossier simple".into());
        }
        if !tessera_sdk::manifest_targets(&m.games, &self.id) {
            return Err(format!("la librairie {} n'est pas pour {} (games = {})", m.id, self.id, m.games));
        }
        if !self.files.contains_key(&format!("{LIBRARY}{}", m.entry)) {
            return Err(format!("la librairie {} n'a pas son DLL library/{}", m.id, m.entry));
        }
        Ok(Some(Library { id: m.id.clone(), version: m.version.clone(), name: m.name.clone() }))
    }

    /// Writes the library's files into `libraries/<its id>` (replacing an older copy). Only an
    /// official preset's library is installed: it is code that runs in the game.
    pub fn install_library(&self, libraries: &std::path::Path) -> Result<Option<Library>, String> {
        let Some(lib) = self.library()? else { return Ok(None) };
        if self.verdict != Verdict::Official {
            return Err(format!("la librairie {} d'un gameset non officiel n'est pas installée avec lui : c'est du code", lib.id));
        }
        let dir = libraries.join(&lib.id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("{} : {e} (le jeu tourne-t-il encore avec elle ?)", dir.display()))?;
        }
        for (name, data) in self.files.iter().filter(|(n, _)| n.starts_with(LIBRARY)) {
            let path = dir.join(&name[LIBRARY.len()..]);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("{} : {e}", parent.display()))?;
            }
            std::fs::write(&path, data).map_err(|e| format!("{} : {e}", path.display()))?;
        }
        Ok(Some(lib))
    }
}

fn digest(files: &BTreeMap<String, Vec<u8>>) -> [u8; 32] {
    let mut h = Sha256::new();
    for (name, data) in files {
        h.update(name.as_bytes());
        h.update([0u8]);
        h.update((data.len() as u64).to_le_bytes());
        h.update(data);
    }
    h.finalize().into()
}

fn message(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut m = CONTEXT.to_vec();
    m.extend_from_slice(&digest(files));
    m
}

fn check_signature(files: &BTreeMap<String, Vec<u8>>, sig: &[u8], keys: &[VerifyingKey]) -> Verdict {
    let text = String::from_utf8_lossy(sig);
    let fields = tessera_sdk::parse_manifest(&text);
    let get = |k: &str| fields.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let Some(key) = from_hex::<32>(&get("key")).and_then(|b| VerifyingKey::from_bytes(&b).ok()) else {
        return Verdict::Forged("SIGNATURE sans clé lisible".into());
    };
    let Some(sig) = from_hex::<64>(&get("sig")).map(|b| Signature::from_bytes(&b)) else {
        return Verdict::Forged("SIGNATURE sans signature lisible".into());
    };
    if !keys.contains(&key) {
        return Verdict::Forged(format!("signé par une clé qui n'est pas celle de Tessera ({}…)", &hex(key.as_bytes())[..12]));
    }
    match key.verify_strict(&message(files), &sig) {
        Ok(()) => Verdict::Official,
        Err(_) => Verdict::Forged("la signature ne correspond pas au contenu (modifié après signature ?)".into()),
    }
}

/// Packs `files` into a `.tesa` archive, signed with `key` when given.
pub fn write(files: &BTreeMap<String, Vec<u8>>, key: Option<&SigningKey>) -> Result<Vec<u8>, String> {
    for (name, data) in files {
        if name == "SIGNATURE" {
            return Err("SIGNATURE est écrit par la signature, pas fourni".into());
        }
        if let Some(why) = refused(name) {
            return Err(why);
        }
        if data.len() as u64 > limit(name) {
            return Err(format!("{name} fait plus de {} octets", limit(name)));
        }
    }
    let text = files.get("preset.txt").ok_or("pas de preset.txt")?;
    crate::profiles::Profile::parse(&String::from_utf8_lossy(text), false)?;
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        out.start_file(name.as_str(), options).map_err(|e| e.to_string())?;
        out.write_all(data).map_err(|e| e.to_string())?;
    }
    if let Some(key) = key {
        let sig = key.sign(&message(files));
        let text = format!("key = {}\nsig = {}\n", hex(key.verifying_key().as_bytes()), hex(&sig.to_bytes()));
        out.start_file("SIGNATURE", options).map_err(|e| e.to_string())?;
        out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    let bytes = out.finish().map_err(|e| e.to_string())?.into_inner();
    // Read back as any reader would: the library is checked, the limits too.
    read(&bytes, &[])?;
    Ok(bytes)
}

/// A new signing key (the private key: keep it out of any repository).
pub fn new_key() -> SigningKey {
    SigningKey::generate(&mut rand_core::OsRng)
}

/// A signing key file: `secret = <hex>`.
pub fn key_to_text(key: &SigningKey) -> String {
    format!("# Clé privée de signature des presets Tessera. Ne la publiez jamais.\nsecret = {}\n", hex(&key.to_bytes()))
}

pub fn key_from_text(text: &str) -> Result<SigningKey, String> {
    let fields = tessera_sdk::parse_manifest(text);
    let secret = fields.iter().find(|(k, _)| k == "secret").map(|(_, v)| v.as_str()).unwrap_or("");
    from_hex::<32>(secret).map(|b| SigningKey::from_bytes(&b)).ok_or_else(|| "fichier de clé illisible (secret = <64 chiffres hex>)".into())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn from_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim();
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(text: &str) -> BTreeMap<String, Vec<u8>> {
        BTreeMap::from([("preset.txt".to_string(), text.as_bytes().to_vec())])
    }

    const TEXT: &str = "id = testgame\nname = Test\nversion = 3\nexe = Test.exe\nstarter = Test.exe\n";

    #[test]
    fn signed_by_an_official_key() {
        let key = new_key();
        let keys = [key.verifying_key()];
        let p = read(&write(&files(TEXT), Some(&key)).unwrap(), &keys).unwrap();
        assert_eq!((p.id.as_str(), p.version, &p.verdict), ("testgame", 3, &Verdict::Official));
    }

    #[test]
    fn unsigned_and_forged() {
        let key = new_key();
        let other = new_key();
        let keys = [key.verifying_key()];
        assert_eq!(read(&write(&files(TEXT), None).unwrap(), &keys).unwrap().verdict, Verdict::Unsigned);
        // Signed by a key that is not Tessera's.
        assert!(matches!(read(&write(&files(TEXT), Some(&other)).unwrap(), &keys).unwrap().verdict, Verdict::Forged(_)));
        // Signed, then changed: the signature of one preset moved onto another.
        let good = write(&files(TEXT), Some(&key)).unwrap();
        let mut z = zip::ZipArchive::new(Cursor::new(good)).unwrap();
        let mut sig = Vec::new();
        z.by_name("SIGNATURE").unwrap().read_to_end(&mut sig).unwrap();
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        out.start_file("preset.txt", o).unwrap();
        out.write_all(TEXT.replace("Test.exe", "Evil.exe").as_bytes()).unwrap();
        out.start_file("SIGNATURE", o).unwrap();
        out.write_all(&sig).unwrap();
        let tampered = out.finish().unwrap().into_inner();
        assert!(matches!(read(&tampered, &keys).unwrap().verdict, Verdict::Forged(_)));
        // No official keys at all: nothing is official.
        assert!(matches!(read(&write(&files(TEXT), Some(&key)).unwrap(), &[]).unwrap().verdict, Verdict::Forged(_)));
    }

    #[test]
    fn hostile_archives_are_refused() {
        let keys = [new_key().verifying_key()];
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        out.start_file("preset.txt", o).unwrap();
        out.write_all(TEXT.as_bytes()).unwrap();
        out.start_file("../evil.dll", o).unwrap();
        out.write_all(b"x").unwrap();
        assert!(read(&out.finish().unwrap().into_inner(), &keys).unwrap_err().contains("non permis"));
        assert!(read(b"not a zip", &keys).is_err());
        assert!(read(&write(&BTreeMap::new(), None).unwrap_or_default(), &keys).is_err());
        let bad_version = files(&TEXT.replace("version = 3", "version = trois"));
        // Refused already when packing: write reads its archive back.
        assert!(write(&bad_version, None).unwrap_err().contains("version"));
    }

    #[test]
    fn keys_round_trip() {
        let k = new_key();
        assert_eq!(key_from_text(&key_to_text(&k)).unwrap().to_bytes(), k.to_bytes());
        assert_eq!(parse_keys(&format!("# c\n{}\nnot a key\n", hex(k.verifying_key().as_bytes()))), vec![k.verifying_key()]);
    }
}
