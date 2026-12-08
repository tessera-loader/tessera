//! The smallest Tessera mod: it reports what the host gave it, leaves a file behind and shows
//! a banner over the game for a few seconds, to show it ran. Game-agnostic: no address or pattern of any game.
//!
//! `tessera_sdk::mod_main!` writes the functions the host calls: the mod's id comes from its
//! manifest.txt, a panic goes to the log instead of ending the game, and `tessera dev` can
//! replace the mod in the running game when its code changes.

mod banner;

use std::time::Duration;

use tessera_sdk::modkit::Mod;

fn start(m: &'static Mod) -> Result<(), String> {
    let (base, size) = m.api().module();
    let game = m.api().game_id();
    m.log(format!("hello from inside {game}: main module at {base:#x}, {size:#x} bytes"));

    let note = format!("hello {} loaded in {game} (pid {}), main module at {base:#x}\n", m.manifest().version, std::process::id());
    std::fs::write(m.dir().join("hello.txt"), note).map_err(|e| format!("could not write hello.txt: {e}"))?;

    // Seen in the game: a banner over its window for a few seconds.
    let text = format!("Tessera  ·  Hello {} is loaded in {game}", m.manifest().version);
    m.thread("banner", move |m| banner::show(m, text));

    // A setting of the manifest (setting.every), changed in the app or in settings.txt.
    let every = m.settings().int("every").unwrap_or(0);
    if every > 0 {
        m.every(Duration::from_secs(every as u64), |m| m.log("still here"));
    }
    Ok(())
}

tessera_sdk::mod_main!(start);
