//! Where a game is installed, whatever launcher put it there: the profile's own folders first,
//! then Steam's libraries, the Epic Games Launcher's manifests, the Rockstar Games Launcher's
//! and every installer's registry entries, the Xbox app's and GOG's folders, and the usual
//! game folders of every fixed drive. A folder counts when it holds the file asked for (the
//! game's executable, or its starter), itself or under `Content\` (Xbox app).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::profiles::Profile;

/// The folder of `p` that holds `file` (usually `p.exe` or `p.starter`).
pub fn find(p: &Profile, file: &str) -> Option<PathBuf> {
    if file.is_empty() {
        return None;
    }
    let own = p.install_dirs.iter().map(PathBuf::from);
    own.chain(launcher_folders()).flat_map(|d| [d.join("Content"), d]).find(|d| d.join(file).is_file())
}

static CACHE: Mutex<Option<(Instant, Vec<PathBuf>)>> = Mutex::new(None);
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// Every folder a launcher may have installed a game in. Read once (some tens of ms), then
/// given at once from memory: when it is older than a few seconds, a thread reads it again,
/// so a game installed while Tessera runs is found and a window drawing frames never waits.
pub fn launcher_folders() -> Vec<PathBuf> {
    let cached = CACHE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some((when, dirs)) = cached else {
        let dirs = read_launchers();
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), dirs.clone()));
        return dirs;
    };
    if when.elapsed() > Duration::from_secs(10) && !REFRESHING.swap(true, Ordering::AcqRel) {
        std::thread::spawn(|| {
            let dirs = read_launchers();
            *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), dirs));
            REFRESHING.store(false, Ordering::Release);
        });
    }
    dirs
}

fn read_launchers() -> Vec<PathBuf> {
    let mut games: Vec<PathBuf> = Vec::new();
    // Steam: each library's steamapps\common holds one folder a game.
    for library in steam_libraries() {
        games.extend(subfolders(&library.join("steamapps").join("common")));
    }
    // Epic Games Launcher: one manifest a game, with its folder.
    games.extend(epic_folders());
    // Rockstar Games Launcher, and every installer that registers an uninstaller.
    games.extend(registry_folders());
    // The usual folders, on every fixed drive.
    for drive in fixed_drives() {
        for root in ROOTS {
            games.extend(subfolders(&drive.join(root)));
        }
    }
    let mut seen = std::collections::HashSet::new();
    games.retain(|d| seen.insert(d.to_string_lossy().to_lowercase()));
    games
}

/// Folders that hold one folder a game, under a drive's root.
const ROOTS: &[&str] = &[
    r"Program Files\Rockstar Games",
    r"Program Files (x86)\Rockstar Games",
    r"Program Files\Epic Games",
    r"Epic Games",
    r"Program Files (x86)\Steam\steamapps\common",
    r"Program Files\Steam\steamapps\common",
    r"SteamLibrary\steamapps\common",
    r"Steam\steamapps\common",
    r"XboxGames",
    r"Program Files\ModifiableWindowsApps",
    r"GOG Games",
    r"Program Files (x86)\GOG Galaxy\Games",
    r"Program Files\EA Games",
    r"Program Files\Ubisoft\Ubisoft Game Launcher\games",
    r"Program Files (x86)\Ubisoft\Ubisoft Game Launcher\games",
    r"Games",
];

fn subfolders(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|it| it.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Steam's own folder and every library listed in its `libraryfolders.vdf`.
fn steam_libraries() -> Vec<PathBuf> {
    let mut steam: Vec<PathBuf> = Vec::new();
    for (root, key, value) in [
        (Root::User, r"Software\Valve\Steam", "SteamPath"),
        (Root::Machine, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        (Root::Machine, r"SOFTWARE\Valve\Steam", "InstallPath"),
    ] {
        if let Some(p) = reg_string(root, key, value) {
            steam.push(PathBuf::from(p.replace('/', "\\")));
        }
    }
    let mut libraries = steam.clone();
    for s in &steam {
        if let Ok(text) = std::fs::read_to_string(s.join("steamapps").join("libraryfolders.vdf")) {
            libraries.extend(vdf_paths(&text));
        }
    }
    libraries
}

/// The `"path"` values of a `libraryfolders.vdf`, backslashes unescaped.
fn vdf_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('"').filter(|s| !s.trim().is_empty());
            if parts.next()? != "path" {
                return None;
            }
            Some(PathBuf::from(parts.next()?.replace(r"\\", r"\")))
        })
        .collect()
}

/// `InstallLocation` of every Epic Games Launcher manifest.
fn epic_folders() -> Vec<PathBuf> {
    let data = std::env::var_os("PROGRAMDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let manifests = data.join(r"Epic\EpicGamesLauncher\Data\Manifests");
    let Ok(entries) = std::fs::read_dir(manifests) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("item")))
        .filter_map(|e| {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            Some(PathBuf::from(v.get("InstallLocation")?.as_str()?))
        })
        .collect()
}

/// The Rockstar Games Launcher's `InstallFolder`s, and every uninstaller's `InstallLocation`.
fn registry_folders() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for key in [r"SOFTWARE\WOW6432Node\Rockstar Games", r"SOFTWARE\Rockstar Games"] {
        for sub in reg_subkeys(Root::Machine, key) {
            if let Some(p) = reg_string(Root::Machine, &format!(r"{key}\{sub}"), "InstallFolder") {
                found.push(PathBuf::from(p));
            }
        }
    }
    let uninstall = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
    let wow = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
    for (root, key) in [(Root::Machine, uninstall), (Root::Machine, wow), (Root::User, uninstall)] {
        for sub in reg_subkeys(root, key) {
            if let Some(p) = reg_string(root, &format!(r"{key}\{sub}"), "InstallLocation") {
                let p = p.trim().trim_matches('"').trim_end_matches('\\');
                if !p.is_empty() {
                    found.push(PathBuf::from(p));
                }
            }
        }
    }
    found
}

#[derive(Clone, Copy)]
enum Root {
    User,
    Machine,
}

#[cfg(windows)]
fn hkey(root: Root) -> windows_sys::Win32::System::Registry::HKEY {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    match root {
        Root::User => HKEY_CURRENT_USER,
        Root::Machine => HKEY_LOCAL_MACHINE,
    }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A text value of the registry (REG_SZ, or REG_EXPAND_SZ expanded).
#[cfg(windows)]
fn reg_string(root: Root, key: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let (key, value) = (wide(key), wide(value));
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut size = 0u32;
    // SAFETY: NUL-terminated strings; a null buffer asks for the size.
    let rc = unsafe { RegGetValueW(hkey(root), key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) };
    if rc != 0 || size < 2 {
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: buf holds `size` bytes.
    let rc = unsafe { RegGetValueW(hkey(root), key.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut size) };
    if rc != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// The names of a registry key's subkeys.
#[cfg(windows)]
fn reg_subkeys(root: Root, key: &str) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, KEY_READ};
    let key = wide(key);
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: NUL-terminated name; h receives the opened key.
    if unsafe { RegOpenKeyExW(hkey(root), key.as_ptr(), 0, KEY_READ, &mut h) } != 0 {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut name = [0u16; 256];
    for i in 0.. {
        let mut len = name.len() as u32;
        // SAFETY: name holds len UTF-16 units; the other outputs are not asked for.
        let rc = unsafe { RegEnumKeyExW(h, i, name.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if rc != 0 {
            break;
        }
        names.push(String::from_utf16_lossy(&name[..len as usize]));
    }
    // SAFETY: h was opened above.
    unsafe { RegCloseKey(h) };
    names
}

/// The roots of the fixed drives (C:\, D:\ …).
#[cfg(windows)]
fn fixed_drives() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:\\", (b'A' + i) as char))
        // SAFETY: NUL-terminated root path.
        .filter(|root| unsafe { GetDriveTypeW(wide(root).as_ptr()) } == DRIVE_FIXED)
        .map(PathBuf::from)
        .collect()
}

#[cfg(not(windows))]
fn reg_string(_: Root, _: &str, _: &str) -> Option<String> {
    None
}
#[cfg(not(windows))]
fn reg_subkeys(_: Root, _: &str) -> Vec<String> {
    Vec::new()
}
#[cfg(not(windows))]
fn fixed_drives() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steam_library_paths_are_read_and_unescaped() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(vdf_paths(vdf), vec![PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
    }

    #[test]
    fn a_game_is_found_in_a_launcher_folder_and_under_content() {
        let base = std::env::temp_dir().join(format!("tessera-locate-{}", std::process::id()));
        let xbox = base.join("Game").join("Content");
        std::fs::create_dir_all(&xbox).unwrap();
        std::fs::write(xbox.join("Game.exe"), b"").unwrap();
        let mut p = Profile::parse("id = g\nexe = Game.exe\ninstall = C:\\Nowhere\\Game", false).unwrap();
        p.install_dirs.push(base.join("Game").to_string_lossy().into_owned());
        assert_eq!(find(&p, "Game.exe"), Some(xbox.clone()));
        assert_eq!(find(&p, ""), None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_launchers_of_this_machine_are_read_without_failing() {
        let dirs = launcher_folders();
        assert!(dirs.iter().all(|d| d.is_absolute()), "{dirs:?}");
    }

    /// `cargo test -p tessera-core where_are_the_games -- --ignored --nocapture`: what this
    /// machine has, and how long reading it takes.
    #[test]
    #[ignore]
    fn where_are_the_games() {
        let t = std::time::Instant::now();
        let dirs = read_launchers();
        println!("{} folders read in {:?}", dirs.len(), t.elapsed());
        for exe in ["GTA5_Enhanced.exe", "GTA5.exe", "PlayGTAV.exe", "cs2.exe"] {
            let p = Profile::parse(&format!("id = x\nexe = {exe}"), false).unwrap();
            println!("{exe}: {:?}", find(&p, exe));
        }
    }
}