//! `tessera preset ...`: making, signing, checking and importing `.tesa` presets, and building
//! the catalog's `index.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use tessera_core::paths::{presets_dir, profiles_dir};
use tessera_core::{catalog, install, preset, profiles};

pub const USAGE: &str = "\
  tessera preset keygen <key file>          a new signing key (keep it out of any repository)
  tessera preset sign <folder> --key <key file> [-o <file.tesa>]   an official preset
  tessera preset pack <folder> [-o <file.tesa>]   an unsigned preset (to share your own)
  tessera preset verify <file.tesa>         official or not, and why
  tessera preset import <file.tesa> [--as-mine]   installs it (not official: only with --as-mine)
  tessera preset index <folder>             writes index.json for the catalog (official presets only)";

pub fn command(args: &[String]) -> Result<(), String> {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str);
    let arg = |i: usize| args.get(i).filter(|a| !a.starts_with("--") && *a != "-o").map(String::as_str);
    let usage = || format!("usage:\n{USAGE}");
    match args.first().map(String::as_str) {
        Some("keygen") => keygen(Path::new(arg(1).ok_or_else(usage)?)),
        Some("sign") => {
            let key = preset::key_from_text(&read_text(Path::new(flag("--key").ok_or("sign needs --key <key file>")?))?)?;
            pack(Path::new(arg(1).ok_or_else(usage)?), Some(&key), flag("-o"))
        }
        Some("pack") => pack(Path::new(arg(1).ok_or_else(usage)?), None, flag("-o")),
        Some("verify") => verify(Path::new(arg(1).ok_or_else(usage)?)),
        Some("import") => import(Path::new(arg(1).ok_or_else(usage)?), args.iter().any(|a| a == "--as-mine")),
        Some("index") => index(Path::new(arg(1).ok_or_else(usage)?)),
        _ => Err(usage()),
    }
}

fn read_text(p: &Path) -> Result<String, String> {
    fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn keygen(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{} exists already: nothing written", path.display()));
    }
    let key = preset::new_key();
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::write(path, preset::key_to_text(&key)).map_err(|e| format!("{}: {e}", path.display()))?;
    println!("private key  {} (never publish it, never commit it)", path.display());
    println!("public key   {}", preset::hex(key.verifying_key().as_bytes()));
    println!("To make the presets it signs official, add the public key to presets/official-keys.txt and rebuild.");
    Ok(())
}

fn pack(folder: &Path, key: Option<&ed25519_dalek::SigningKey>, out: Option<&str>) -> Result<(), String> {
    let mut files = BTreeMap::new();
    for e in fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if e.path().is_file() {
            files.insert(name, fs::read(e.path()).map_err(|err| format!("{}: {err}", e.path().display()))?);
        } else if name == "library" {
            add_tree(&e.path(), "library/", &mut files)?;
        }
    }
    let bytes = preset::write(&files, key)?;
    let p = preset::read(&bytes, &key.map(|k| vec![k.verifying_key()]).unwrap_or_default())?;
    let out = out.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("{}.{}", p.id, preset::EXTENSION)));
    fs::write(&out, &bytes).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("{}  {} version {} ({})", out.display(), p.id, p.version, if key.is_some() { "signed" } else { "unsigned" });
    if key.is_some() && preset::read(&bytes, &preset::official_keys())?.verdict != preset::Verdict::Official {
        println!("note: this key is not in presets/official-keys.txt, so this build of Tessera does not take it as official");
    }
    Ok(())
}

/// The files under `dir` into `files`, named `prefix` + their path with `/`.
fn add_tree(dir: &Path, prefix: &str, files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    for e in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        let name = format!("{prefix}{}", e.file_name().to_string_lossy());
        if e.path().is_dir() {
            add_tree(&e.path(), &format!("{name}/"), files)?;
        } else {
            files.insert(name, fs::read(e.path()).map_err(|err| format!("{}: {err}", e.path().display()))?);
        }
    }
    Ok(())
}

fn verify(file: &Path) -> Result<(), String> {
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let p = preset::read(&bytes, &preset::official_keys())?;
    println!("preset    {} ({})", p.id, p.name);
    println!("version   {}", p.version);
    println!("files     {}", p.files.keys().cloned().collect::<Vec<_>>().join(", "));
    if let Some(l) = p.library()? {
        println!("library   {} {} ({}): installed with the preset when it is official", l.id, l.version, l.name);
    }
    println!("sha256    {}", preset::sha256_hex(&bytes));
    match &p.verdict {
        preset::Verdict::Official => println!("official  yes, signed by a Tessera key"),
        preset::Verdict::Unsigned => println!("official  no: not signed"),
        preset::Verdict::Forged(why) => println!("official  NO, forged: {why}"),
    }
    Ok(())
}

fn import(file: &Path, as_mine: bool) -> Result<(), String> {
    let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (existing, _) = profiles::all(&profiles_dir());
    match install::install(&bytes, &preset::official_keys(), &existing, &presets_dir(), &profiles_dir(), &tessera_core::paths::libraries_dir(), as_mine)? {
        install::Installed::Official { id, version, path, replaced, library } => {
            let was = replaced.map_or(String::new(), |v| format!(", replacing version {v}"));
            println!("official preset {id} version {version} installed: {}{was}", path.display());
            if let Some(l) = library {
                println!("library {} {} installed in {}: loaded when a mod requires it", l.id, l.version, tessera_core::paths::libraries_dir().join(&l.id).display());
            }
        }
        install::Installed::Mine { id, path, .. } => println!("imported as your own preset {id}: {}", path.display()),
        install::Installed::PutBack { game } => println!("{game} is preinstalled with Tessera: back in the list"),
        install::Installed::Library { game, library } => println!(
            "{game} is built into Tessera and stays as it is; its library {} {} installed in {}: loaded when a mod requires it",
            library.id,
            library.version,
            tessera_core::paths::libraries_dir().join(&library.id).display()
        ),
    }
    Ok(())
}

fn index(folder: &Path) -> Result<(), String> {
    let index = catalog::build(folder, &preset::official_keys())?;
    let path = folder.join(catalog::INDEX);
    let json = serde_json::to_string_pretty(&index).map_err(|e| e.to_string())?;
    fs::write(&path, json + "\n").map_err(|e| format!("{}: {e}", path.display()))?;
    println!("{}: {} official preset(s)", path.display(), index.presets.len());
    Ok(())
}
