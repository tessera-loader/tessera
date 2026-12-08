//! The script runtimes that come with Tessera (`lua-lib`, `wasm-lib`): built beside
//! `tessera.exe`, put in `<data>\libraries\<id>` when the host is staged, so a mod whose entry
//! is a `.lua` or `.wasm` file finds its runtime (loaded only when such a mod is there).

use std::fs;
use std::path::Path;

/// Each runtime: its id, its manifest, its DLL, what it offers mods (`describe.txt`).
pub const RUNTIMES: [(&str, &str, &str, &str); 2] = [
    ("lua-lib", include_str!("../../../libs/lua/mod/manifest.txt"), "lua_lib.dll", include_str!("../../../libs/lua/mod/describe.txt")),
    ("wasm-lib", include_str!("../../../libs/wasm/mod/manifest.txt"), "wasm_lib.dll", include_str!("../../../libs/wasm/mod/describe.txt")),
];

/// Copies the runtimes built in `from` (the folder of `tessera.exe`) into `libraries`. A DLL
/// in use by a running game is left as it is. What was not done, in words.
pub fn install(from: &Path, libraries: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    for (id, manifest, dll, describe) in RUNTIMES {
        let built = from.join(dll);
        if !built.is_file() {
            notes.push(format!("{id}: no {} (cargo build --release -p {id})", built.display()));
            continue;
        }
        let dir = libraries.join(id);
        if let Err(e) = fs::create_dir_all(&dir) {
            notes.push(format!("{id}: {}: {e}", dir.display()));
            continue;
        }
        for (name, text) in [("manifest.txt", manifest), ("describe.txt", describe)] {
            if fs::read_to_string(dir.join(name)).ok().as_deref() != Some(text) {
                if let Err(e) = fs::write(dir.join(name), text) {
                    notes.push(format!("{id}: {name}: {e}"));
                }
            }
        }
        let same = fs::metadata(&built).ok().zip(fs::metadata(dir.join(dll)).ok()).is_some_and(|(a, b)| a.len() == b.len() && a.modified().ok() <= b.modified().ok());
        if !same && fs::copy(&built, dir.join(dll)).is_err() && !dir.join(dll).is_file() {
            notes.push(format!("{id}: {dll} could not be copied"));
        }
    }
    notes
}

/// The mods that come with Tessera: built beside `tessera.exe` like the runtimes, put in the
/// mods folder at each start (their settings, and their being turned off, are kept).
pub const MODS: [(&str, &str, &str); 1] = [("hello", include_str!("../../../examples/hello/mod/manifest.txt"), "hello.dll")];

/// A mod that comes with Tessera (not shared, not deleted: it is put back at each start).
pub fn is_built_in_mod(id: &str) -> bool {
    MODS.iter().any(|m| m.0.eq_ignore_ascii_case(id))
}

/// Copies the mods built in `from` into `mods` (into `_<id>` when the player turned it off).
/// What was not done, in words.
pub fn install_mods(from: &Path, mods: &Path) -> Vec<String> {
    let mut notes = Vec::new();
    for (id, manifest, dll) in MODS {
        let built = from.join(dll);
        if !built.is_file() {
            notes.push(format!("{id}: no {} (cargo build --release -p {id})", built.display()));
            continue;
        }
        let off = mods.join(format!("_{id}"));
        let dir = if off.is_dir() { off } else { mods.join(id) };
        if let Err(e) = fs::create_dir_all(&dir) {
            notes.push(format!("{id}: {}: {e}", dir.display()));
            continue;
        }
        if fs::read_to_string(dir.join("manifest.txt")).ok().as_deref() != Some(manifest) {
            if let Err(e) = fs::write(dir.join("manifest.txt"), manifest) {
                notes.push(format!("{id}: manifest.txt: {e}"));
            }
        }
        let same = fs::metadata(&built).ok().zip(fs::metadata(dir.join(dll)).ok()).is_some_and(|(a, b)| a.len() == b.len() && a.modified().ok() <= b.modified().ok());
        if !same && fs::copy(&built, dir.join(dll)).is_err() && !dir.join(dll).is_file() {
            notes.push(format!("{id}: {dll} could not be copied"));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtimes_are_installed_beside_the_libraries() {
        let t = std::env::temp_dir().join(format!("tessera-rt-{}", std::process::id()));
        let (from, libs) = (t.join("bin"), t.join("libraries"));
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("lua_lib.dll"), b"MZ lua").unwrap();
        let notes = install(&from, &libs);
        assert_eq!(fs::read(libs.join("lua-lib").join("lua_lib.dll")).unwrap(), b"MZ lua");
        let m = tessera_sdk::Manifest::parse(&fs::read_to_string(libs.join("lua-lib").join("manifest.txt")).unwrap());
        assert_eq!((m.id.as_str(), m.games.as_str(), m.is_backend()), ("lua-lib", "*", true));
        assert!(notes.iter().any(|n| n.starts_with("wasm-lib: no ")), "{notes:?}");
        // The ids are the ones the SDK sends .lua and .wasm mods to.
        for (ext, lib) in tessera_sdk::runtime::RUNTIMES {
            assert!(RUNTIMES.iter().any(|r| r.0 == *lib), "{ext}");
        }
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn built_in_mods_are_put_back_and_stay_off() {
        let t = std::env::temp_dir().join(format!("tessera-bm-{}", std::process::id()));
        let (from, mods) = (t.join("bin"), t.join("mods"));
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("hello.dll"), b"MZ hello").unwrap();
        assert!(install_mods(&from, &mods).is_empty());
        assert_eq!(fs::read(mods.join("hello").join("hello.dll")).unwrap(), b"MZ hello");
        // Turned off by the player, settings kept: it stays so.
        fs::write(mods.join("hello").join("settings.txt"), "every = 5\n").unwrap();
        fs::rename(mods.join("hello"), mods.join("_hello")).unwrap();
        install_mods(&from, &mods);
        assert!(!mods.join("hello").exists() && mods.join("_hello").join("settings.txt").is_file());
        assert!(is_built_in_mod("Hello") && !is_built_in_mod("traffic"));
        let _ = fs::remove_dir_all(&t);
    }
}
