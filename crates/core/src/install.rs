//! Installing a `.tesa` preset: an official one goes into the presets folder as it is (and is
//! checked again each time profiles are read); any other only becomes the user's own profile,
//! and only when they ask for it.

use std::fs;
use std::path::{Path, PathBuf};

use ed25519_dalek::VerifyingKey;

use crate::preset::{self, Verdict};
use crate::profiles::Profile;

/// What became of an imported preset.
#[derive(Debug, PartialEq, Eq)]
pub enum Installed {
    /// An official preset, now in the presets folder (`replaced`: the version it updated), with
    /// its library when it brings one (installed in the libraries folder).
    Official { id: String, version: u64, path: PathBuf, replaced: Option<u64>, library: Option<preset::Library> },
    /// An official preset for a game built into Tessera: the built-in profile stays as it is,
    /// only the library the preset brings is installed.
    Library { game: String, library: preset::Library },
    /// An official preset for a preinstalled game the player had removed, bringing no library:
    /// the preinstalled profile is back in the list.
    PutBack { game: String },
    /// Not official: saved as the user's own profile.
    Mine { id: String, path: PathBuf, verdict: Verdict },
}

/// Ids a preset may use: what a file name can safely hold.
fn usable_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Installs `bytes` (a `.tesa`). Official: into `presets_dir`, refusing an older version than
/// the one installed. Not official: refused, unless `as_mine`, then saved in `profiles_dir`.
/// `existing` are the profiles known now (built-in, official, the user's).
pub fn install(
    bytes: &[u8],
    keys: &[VerifyingKey],
    existing: &[Profile],
    presets_dir: &Path,
    profiles_dir: &Path,
    libraries_dir: &Path,
    as_mine: bool,
) -> Result<Installed, String> {
    let p = preset::read(bytes, keys)?;
    if !usable_id(&p.id) {
        return Err(format!("id {:?} : seulement lettres, chiffres, - et _ (64 au plus)", p.id));
    }
    let same = existing.iter().find(|e| e.id.eq_ignore_ascii_case(&p.id));
    // A preinstalled gameset (even one the player removed: its official .tesa puts it back).
    if let Some(id) = crate::profiles::built_in_ids().into_iter().find(|b| b.eq_ignore_ascii_case(&p.id)) {
        if p.verdict == Verdict::Official {
            let library = p.install_library(libraries_dir)?;
            let back = crate::profiles::put_back_built_in(presets_dir, &id)?;
            return match library {
                Some(library) => Ok(Installed::Library { game: id, library }),
                None if back => Ok(Installed::PutBack { game: id }),
                None => Err(format!("{id} est un gameset préinstallé avec Tessera : il est déjà là")),
            };
        }
        return Err(format!("{id} est un gameset préinstallé avec Tessera : un fichier ne peut pas le remplacer"));
    }
    match &p.verdict {
        Verdict::Official => {
            let path = presets_dir.join(format!("{}.{}", p.id, preset::EXTENSION));
            let replaced = match fs::read(&path) {
                Ok(old) => match preset::read(&old, keys) {
                    Ok(old) if old.verdict == Verdict::Official && old.version > p.version => {
                        return Err(format!("{} : la version {} est déjà installée, plus récente que la {}", p.id, old.version, p.version));
                    }
                    Ok(old) => Some(old.version),
                    Err(_) => None,
                },
                Err(_) => None,
            };
            let library = p.install_library(libraries_dir)?;
            fs::create_dir_all(presets_dir).map_err(|e| format!("{} : {e}", presets_dir.display()))?;
            fs::write(&path, bytes).map_err(|e| format!("{} : {e}", path.display()))?;
            Ok(Installed::Official { id: p.id, version: p.version, path, replaced, library })
        }
        verdict if !as_mine => Err(match verdict {
            Verdict::Forged(why) => format!("faux gameset officiel, refusé : {why}"),
            _ => "gameset non signé : il ne peut être importé que comme gameset à vous".to_string(),
        }),
        verdict => {
            if let Some(e) = same {
                return Err(format!("l'id {} est déjà pris ({})", e.id, if e.official { "gameset officiel" } else { "un de vos gamesets" }));
            }
            // The library is code: it is never installed with a gameset that is not official (only
            // preset.txt is kept). The app offers it on its own, behind a warning.
            let mut text = format!("# Importé d'un fichier .tesa non officiel ({verdict:?}).\n");
            text.push_str(&p.text());
            Profile::parse(&text, false)?;
            fs::create_dir_all(profiles_dir).map_err(|e| format!("{} : {e}", profiles_dir.display()))?;
            let path = profiles_dir.join(format!("{}.txt", p.id));
            fs::write(&path, text).map_err(|e| format!("{} : {e}", path.display()))?;
            Ok(Installed::Mine { id: p.id, path, verdict: verdict.clone() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn pack(text: &str, key: Option<&ed25519_dalek::SigningKey>) -> Vec<u8> {
        preset::write(&BTreeMap::from([("preset.txt".to_string(), text.as_bytes().to_vec())]), key).unwrap()
    }

    #[test]
    fn official_unsigned_and_rollback() {
        let base = std::env::temp_dir().join(format!("tessera-install-test-{}", std::process::id()));
        let (presets, mine, libs) = (base.join("presets"), base.join("profiles"), base.join("libraries"));
        let key = preset::new_key();
        let keys = [key.verifying_key()];
        let (none, _) = crate::profiles::all_from(&mine, &presets, &keys);

        let v2 = pack("id = cs\nversion = 2\nexe = cs.exe", Some(&key));
        let r = install(&v2, &keys, &none, &presets, &mine, &libs, false).unwrap();
        assert!(matches!(r, Installed::Official { version: 2, replaced: None, library: None, .. }), "{r:?}");
        let (now, _) = crate::profiles::all_from(&mine, &presets, &keys);
        assert!(now.iter().any(|p| p.id == "cs" && p.official));
        // An older official version does not replace a newer one.
        let v1 = pack("id = cs\nversion = 1\nexe = cs.exe", Some(&key));
        assert!(install(&v1, &keys, &now, &presets, &mine, &libs, false).unwrap_err().contains("plus récente"));
        // A forged "official" preset is refused, and as the user's own it may not take an official id.
        let forged = pack("id = cs\nversion = 9\nexe = cs.exe", Some(&preset::new_key()));
        assert!(install(&forged, &keys, &now, &presets, &mine, &libs, false).unwrap_err().contains("faux gameset"));
        assert!(install(&forged, &keys, &now, &presets, &mine, &libs, true).unwrap_err().contains("déjà pris"));
        // Unsigned: only as the user's own, under a free id.
        let unsigned = pack("id = mygame\nexe = my.exe", None);
        assert!(install(&unsigned, &keys, &now, &presets, &mine, &libs, false).is_err());
        assert!(matches!(install(&unsigned, &keys, &now, &presets, &mine, &libs, true).unwrap(), Installed::Mine { .. }));
        // Nothing replaces a built-in profile.
        let gta = pack("id = gta5\nversion = 5\nexe = GTA5.exe", Some(&key));
        assert!(install(&gta, &keys, &now, &presets, &mine, &libs, false).unwrap_err().contains("préinstallé"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn libraries_come_only_from_official_presets() {
        let base = std::env::temp_dir().join(format!("tessera-install-lib-{}", std::process::id()));
        let (presets, mine, libs) = (base.join("presets"), base.join("profiles"), base.join("libraries"));
        let key = preset::new_key();
        let keys = [key.verifying_key()];
        let files = |game: &str| {
            BTreeMap::from([
                ("preset.txt".to_string(), format!("id = {game}\nversion = 1\nexe = g.exe").into_bytes()),
                ("library/manifest.txt".to_string(), b"id = g-lib\nversion = 1.0.0\ngames = gamex\nkind = backend\nentry = g_lib.dll".to_vec()),
                ("library/g_lib.dll".to_string(), b"MZ not really".to_vec()),
                ("library/dev/g.rs".to_string(), b"// the mods' side".to_vec()),
            ])
        };
        let signed = preset::write(&files("gamex"), Some(&key)).unwrap();
        let r = install(&signed, &keys, &[], &presets, &mine, &libs, false).unwrap();
        assert!(matches!(&r, Installed::Official { library: Some(l), .. } if l.id == "g-lib"), "{r:?}");
        assert!(libs.join("g-lib").join("g_lib.dll").exists() && libs.join("g-lib").join("dev").join("g.rs").exists());
        // Unsigned: refused even as the user's own.
        let unsigned = preset::write(&files("gamey"), None);
        assert!(unsigned.is_err(), "a library for another game is refused when packing");
        let mut f = files("gamex");
        f.insert("preset.txt".into(), b"id = gamez\nexe = g.exe".to_vec());
        assert!(preset::write(&f, None).is_err());
        let mut f = files("gamex");
        f.insert("preset.txt".into(), b"id = gamex\nexe = g.exe".to_vec());
        let unsigned = preset::write(&f, None).unwrap();
        // As the user's own: the gameset is imported, its library is not installed.
        assert!(matches!(install(&unsigned, &keys, &[], &presets, &mine, &libs, true).unwrap(), Installed::Mine { .. }));
        assert!(fs::read_to_string(mine.join("gamex.txt")).unwrap().contains("exe = g.exe"));
        // Names that could leave the folder, or files that are not data, are refused.
        for bad in ["library/../x.txt", "library/a/b/c/d/e.txt", "library/run.exe", "library/x", "other/x.txt"] {
            let mut f = files("gamex");
            f.insert(bad.into(), b"x".to_vec());
            assert!(preset::write(&f, Some(&key)).is_err(), "{bad}");
        }
        let _ = fs::remove_dir_all(&base);
    }
}
