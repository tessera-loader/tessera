//! `tessera proxy install|remove|status <profile>`: Tessera's `version.dll` in the game's folder,
//! so Windows loads the mods into the game at its start, with tessera.exe not running.
//!
//! Refused for a profile with anti-cheat processes, and for a game that needs a switch to run
//! without its anti-cheat (`-insecure`...): the DLL loads on every start, online ones too.

use std::fs;
use std::path::{Path, PathBuf};

use tessera_core::paths::{data_dir, profiles_dir};
use tessera_core::profiles;

use tessera_core::proxy::{is_ours, DLL, SETTINGS};

/// Folders Tessera never writes into.
fn forbidden(dir: &Path) -> Option<&'static str> {
    let d = dir.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    if d.starts_with(r"c:\gta_vi") {
        return Some("this folder is kept read-only");
    }
    if d.contains(r"\windowsapps\") || d.contains(r"\xboxgames\") {
        return Some("an Xbox / Microsoft Store game folder: Tessera does not touch it");
    }
    None
}

pub fn command(args: &[String]) -> Result<(), String> {
    let usage = "usage: tessera proxy install|remove|status <profile> [--dir <install folder>]";
    let what = args.first().map(String::as_str).ok_or(usage)?;
    let name = args.get(1).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let (all, _) = profiles::all(&profiles_dir());
    let p = all.into_iter().find(|p| p.id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no profile {name} (tessera profiles)"))?;
    let dir = match args.iter().position(|a| a == "--dir").and_then(|i| args.get(i + 1)) {
        Some(d) => PathBuf::from(d),
        None => tessera_core::locate::find(&p, &p.exe).ok_or_else(|| format!("{} not found (its usual folders, Steam, Epic, Rockstar, Xbox and the drives' game folders): give the game's folder with --dir", p.exe))?,
    };
    if !dir.join(&p.exe).exists() {
        return Err(format!("{} is not in {}", p.exe, dir.display()));
    }
    let dll = dir.join(DLL);
    match what {
        "status" => {
            if !dll.exists() {
                println!("{}: no {DLL}: the mods load only through tessera run/launch", dir.display());
            } else if is_ours(&dll) {
                let off = fs::read_to_string(dir.join(SETTINGS)).unwrap_or_default().lines().any(|l| l.replace(' ', "") == "off=1");
                println!("{}: Tessera's {DLL} is there{}: the mods load at every start of {}", dir.display(), if off { " but turned off" } else { "" }, p.exe);
            } else {
                println!("{}: a {DLL} that is not Tessera's is there (another mod loader?)", dir.display());
            }
            Ok(())
        }
        "remove" => {
            if !dll.exists() {
                println!("nothing to remove in {}", dir.display());
                return Ok(());
            }
            if !is_ours(&dll) {
                return Err(format!("{} is not Tessera's: left alone", dll.display()));
            }
            fs::remove_file(&dll).map_err(|e| format!("{}: {e} (is the game running?)", dll.display()))?;
            let _ = fs::remove_file(dir.join(SETTINGS));
            println!("removed Tessera's {DLL} from {}", dir.display());
            Ok(())
        }
        "install" => {
            if let Some(why) = p.not_ready() {
                return Err(why);
            }
            if let Some(why) = forbidden(&dir) {
                return Err(format!("{}: {why}", dir.display()));
            }
            if !p.blockers.is_empty() {
                return Err(format!(
                    "{} has an anti-cheat ({}): a DLL that loads at every start would be there online too. Use tessera launch instead",
                    p.id,
                    p.blockers.join(", ")
                ));
            }
            if let Some(a) = p.starter_args.iter().find(|a| a.eq_ignore_ascii_case("-insecure") || a.to_ascii_lowercase().contains("anticheat")) {
                return Err(format!(
                    "{} runs without its anti-cheat only when started with {a}; the DLL would load without it too. Use tessera launch instead",
                    p.id
                ));
            }
            if tessera_core::process::image_bits(&dir.join(&p.exe)) == Some(32) {
                return Err(format!("{} is a 32-bit program; Tessera's host is 64-bit", p.exe));
            }
            if dll.exists() && !is_ours(&dll) {
                return Err(format!("{} already exists and is not Tessera's (another mod loader?): left alone", dll.display()));
            }
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let built = exe.with_file_name("tessera_proxy.dll");
            if !built.exists() {
                return Err(format!("no {} (cargo build first)", built.display()));
            }
            // The host and this game's session, where tessera run keeps them.
            let host = super::stage_host(&p.id, &p.blockers, &p.load_at)?;
            let session = data_dir().join("bin").join(format!("session-{}.txt", p.id));
            fs::write(&session, super::session_text(&p.id, &p.blockers, &p.load_at)).map_err(|e| format!("{}: {e}", session.display()))?;
            fs::copy(&built, &dll).map_err(|e| format!("{}: {e} (is the game running? does the folder need administrator rights?)", dll.display()))?;
            let text = format!(
                "# Written by tessera proxy install: Tessera's version.dll loads this host into {} at its start.\n# off = 1 turns it off without removing it.\nhost = {}\nsession = {}\n",
                p.exe,
                host.display(),
                session.display()
            );
            fs::write(dir.join(SETTINGS), text).map_err(|e| e.to_string())?;
            println!("installed {} (Tessera's) in {}", DLL, dir.display());
            println!("the mods now load at every start of {}, without tessera.exe; tessera proxy remove {} undoes it", p.exe, p.id);
            Ok(())
        }
        _ => Err(usage.into()),
    }
}
