//! tessera: the mod loader's command line.
//!
//! `tessera run <profile>` waits for the game's process, pauses it, loads `tessera_host.dll`
//! into it (which loads the mods), and lets the game go on once the mods are in.

mod dev;
mod doc;
mod inject;
mod libs;
mod presets;
mod proxy;

use tessera_core::paths::{data_dir, mods_dir, profiles_dir};
use tessera_core::profiles::{self, Profile};
use tessera_core::{process, trust};

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs};

const USAGE: &str = "\
tessera: a mod loader that loads mods into a game as it starts

  tessera launch <profile> [--dir <install folder>]   starts the game single-player, then as run
  tessera run <profile> [--ready graphics|window|none] [--delay <s>] [--timeout <s>]
  tessera attach <profile>         loads the mods into the game already running
  tessera run --exe <Game.exe> [--game <id>] [--block <Process.exe>]... [--ready ...] [--delay <s>]
  tessera list                     mods, on or off, and which games they are for
  tessera install <folder>         copies a mod folder (with its manifest.txt) into the mods folder
  tessera where                    the folders used
  tessera profiles                 the games known by name, and their state
  tessera verify <profile|Game.exe>  what tessera checks about a game's executable
  tessera check <mod folder> [<profile>]  reads a mod's manifest as the host would
  tessera plan <profile> [--version <game version>]
                                   which installed mods would load, in what order, and why not
  tessera start <Game.exe> [--game <id>] [--load-at <dll>!<function>] [-- <arguments>]
                                   starts the game paused, loads the mods before its first
                                   line of code runs, then lets it go
  tessera proxy install|remove|status <profile> [--dir <install folder>]
                                   loads the mods without tessera.exe or injection: a version.dll
                                   in the game's folder (single-player games without anti-cheat)
  tessera crashes                  the latest crash reports written by the host
  tessera load <mod folder>        loads a mod into the running game (a rebuilt one comes in as new code)
  tessera send <channel> <text>    hands a line to the running mod serving <channel>, prints its answer
  tessera console [--port <n>] [--wait <ms>] <command | ->
                                   runs a command in the console of a Source 2 game started with
                                   -tools (Counter-Strike 2), prints its output; nothing is injected.
                                   With -, one command per line of standard input, on one connection
  tessera preset ...               .tesa presets: keygen, sign, pack, verify, import, index
  tessera new <id> [--game <profile>] [--lua | --wasm | --c | --library] [--uses <library>] [--in <folder>]
                                   a project to start from: a mod in Rust (the default), Lua,
                                   WebAssembly or C, or a library for other mods (--library)
  tessera dev [<folder>] [--factice] [--game <profile>]
                                   builds the mod, installs it, shows the host's log live, and
                                   replaces it in the running game at each change saved;
                                   --factice tries it in a stand-in game instead
  tessera log [-n <lines>] [-f]    the end of the host's log; -f follows it
  tessera libs [<id>]              the libraries mods can use, and what each offers
  tessera doc [<topic>]            the guides: first mod, languages, libraries, manifest, presets
  tessera <command> --help         that command, and the guide that goes with it

New here: tessera doc premier-mod. Start `tessera run` first, then the game. Story / single-player only: the loader refuses
to inject while an anti-cheat process of the profile runs.";

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    // `tessera <command> --help`, `tessera help <command>`.
    let asked = match args.first().map(String::as_str) {
        Some("help") => args.get(1).cloned(),
        Some(c) if args.iter().skip(1).any(|a| a == "--help" || a == "-h") => Some(c.to_string()),
        _ => None,
    };
    if let Some(command) = asked {
        help(&command);
        return;
    }
    let result = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..], false, false),
        Some("launch") => run(&args[1..], true, false),
        Some("attach") => run(&args[1..], false, true),
        Some("list") => list(),
        Some("send") => send(&args[1..]),
        Some("console") => console(&args[1..]),
        Some("load") => match args.get(1) {
            Some(dir) => fs::canonicalize(dir)
                .map_err(|e| format!("{dir}: {e}"))
                .and_then(|p| send(&["host".to_string(), format!("load {}", p.to_string_lossy().trim_start_matches(r"\\?\"))])),
            None => Err("usage: tessera load <mod folder>".into()),
        },
        Some("install") => install(&args[1..]),
        Some("where") => {
            println!("data  {}\nmods  {}\nlog   {}", data_dir().display(), mods_dir().display(), data_dir().join("bin").join("tessera.log").display());
            Ok(())
        }
        Some("profiles") => {
            let (all, warnings) = profiles::all(&profiles_dir());
            for w in warnings {
                eprintln!("tessera: {w}");
            }
            for p in all {
                let exe = if p.exe.is_empty() { "(unknown)" } else { &p.exe };
                let blocked = if p.blockers.is_empty() { "-".to_string() } else { p.blockers.join(", ") };
                let from = if p.built_in { "" } else if p.official { "  (official preset)" } else { "  (yours)" };
                println!("{:<15} {:<10} {:<22} blocked while: {blocked}{from}", p.id, p.status, exe);
                if let Some(why) = p.not_ready() {
                    println!("{:<15} {why}", "");
                }
            }
            Ok(())
        }
        Some("preset") => presets::command(&args[1..]),
        Some("verify") => verify(&args[1..]),
        Some("check") => check(&args[1..]),
        Some("plan") => plan(&args[1..]),
        Some("start") => start(&args[1..]),
        Some("proxy") => proxy::command(&args[1..]),
        Some("crashes") => crashes(),
        Some("new") => dev::new(&args[1..]),
        Some("dev") => dev::dev(&args[1..]),
        Some("log") => dev::log(&args[1..]),
        Some("libs") => libs::command(&args[1..]),
        Some("doc") => doc::command(&args[1..]),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("tessera: {e}");
        std::process::exit(1);
    }
}

/// The usage lines of `command` (and the lines that go on under them), and its guide.
fn help(command: &str) {
    let mut lines = Vec::new();
    let mut inside = false;
    for l in USAGE.lines() {
        let starts = l.trim_start().strip_prefix("tessera ").is_some_and(|rest| rest.split_whitespace().next() == Some(command));
        if starts {
            inside = true;
            lines.push(l);
        } else if inside && l.starts_with("                    ") {
            lines.push(l);
        } else {
            inside = false;
        }
    }
    if lines.is_empty() {
        println!("{USAGE}");
        return;
    }
    println!("{}", lines.join("\n"));
    if let Some(topic) = doc::topic_for(command) {
        println!("\nGuide : tessera doc {topic}");
    }
}

/// `tessera send <channel> <text...>`: one line to a running mod's channel, its answer printed.
fn send(args: &[String]) -> Result<(), String> {
    let (Some(name), true) = (args.first(), args.len() > 1) else {
        return Err("usage: tessera send <channel> <text>".into());
    };
    print!("{}", ask(name, &args[1..].join(" "))?);
    Ok(())
}

/// One line to the channel `name` of the running game, its answer.
pub(crate) fn ask(name: &str, line: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    let path = tessera_sdk::channel::pipe_path(name);
    let mut pipe = fs::OpenOptions::new().read(true).write(true).open(&path).map_err(|e| format!("no mod serves {name} ({path}): {e}"))?;
    pipe.write_all(format!("{line}\n").as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = Vec::new();
    // The mod answers, then lets go: the end of the pipe ends the answer.
    let _ = pipe.read_to_end(&mut reply);
    Ok(String::from_utf8_lossy(&reply).into_owned())
}

/// `tessera console <command>`: through VConsole2, the console Valve's tools use.
fn console(args: &[String]) -> Result<(), String> {
    use tessera_core::vconsole;
    let mut port = vconsole::DEFAULT_PORT;
    let mut wait = 800u64;
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--port" => port = it.next().and_then(|v| v.parse().ok()).ok_or("--port <number>")?,
            "--wait" => wait = it.next().and_then(|v| v.parse().ok()).ok_or("--wait <milliseconds>")?,
            _ => words.push(a.as_str()),
        }
    }
    if words.is_empty() {
        return Err("usage: tessera console [--port <n>] [--wait <ms>] <command>".into());
    }
    let mut c = vconsole::Console::connect(port)?;
    // The game first replays its console so far: read and dropped.
    c.skip_history(Duration::from_secs(5))?;
    // The end of the history's banner, and the game's own note of this connection, are not
    // the command's output.
    let noise = |l: &str| l.chars().all(|ch| ch == '=') || l.starts_with("VConsole client connection from");
    // `-`: one command per line of standard input, all over this one connection (a script
    // driving the game many times a second), the game's output printed as it comes.
    if words == ["-"] {
        use std::io::BufRead;
        for line in std::io::stdin().lock().lines() {
            let line = line.map_err(|e| e.to_string())?;
            if !line.trim().is_empty() {
                c.send(line.trim())?;
            }
            // What the game said meanwhile, so its output never piles up unread.
            for out in c.output(Duration::from_millis(1))?.into_iter().filter(|l| !noise(l)) {
                println!("{out}");
            }
        }
        for out in c.output(Duration::from_millis(wait))?.into_iter().filter(|l| !noise(l)) {
            println!("{out}");
        }
        return Ok(());
    }
    c.send(&words.join(" "))?;
    for line in c.output(Duration::from_millis(wait))?.into_iter().skip_while(|l| noise(l)) {
        println!("{line}");
    }
    Ok(())
}

fn find_profile(name: &str) -> Result<Profile, String> {
    let (all, _) = profiles::all(&profiles_dir());
    all.into_iter().find(|p| p.id.eq_ignore_ascii_case(name)).ok_or_else(|| format!("no profile {name} (tessera profiles)"))
}

/// `tessera verify <profile|Game.exe>`: the signer and version of an executable, and whether
/// a profile's gates accept it.
fn verify(args: &[String]) -> Result<(), String> {
    let what = args.first().ok_or("usage: tessera verify <profile|Game.exe>")?;
    let (exe, profile) = if what.to_ascii_lowercase().ends_with(".exe") {
        (PathBuf::from(what), None)
    } else {
        let p = find_profile(what)?;
        if let Some(why) = p.not_ready() {
            return Err(why);
        }
        let dir = install_dir(&p, flag(args, "--dir"))?;
        (dir.join(&p.exe), Some(p))
    };
    if !exe.exists() {
        return Err(format!("{}: no such file", exe.display()));
    }
    println!("file      {}", exe.display());
    println!("version   {}", tessera_sdk::version::file_version(&exe).unwrap_or_else(|| "(none)".into()));
    match trust::signature(&exe) {
        trust::Signature::Valid(name) => println!("signature valid, by {name}"),
        trust::Signature::Invalid(code) => println!("signature none or not valid (WinVerifyTrust {:#010x})", code as u32),
    }
    if let Some(p) = profile {
        match trust::check(&exe, &p.signer, &p.builds) {
            Ok(seen) if seen.is_empty() => println!("profile   {}: no gate on the executable", p.id),
            Ok(seen) => println!("profile   {}: accepted ({seen})", p.id),
            Err(e) => println!("profile   {}: refused: {e}", p.id),
        }
    }
    Ok(())
}

/// `tessera check <mod folder> [<profile>]`: the manifest as the host reads it.
fn check(args: &[String]) -> Result<(), String> {
    let dir = Path::new(args.first().ok_or("usage: tessera check <mod folder> [<profile>]")?);
    let text = fs::read_to_string(dir.join("manifest.txt")).map_err(|e| format!("{}: {e}", dir.join("manifest.txt").display()))?;
    let m = tessera_sdk::Manifest::parse(&text);
    println!("id        {}
name      {}
version   {}
games     {}
entry     {}", m.id, m.name, m.version, m.games, m.entry);
    println!("kind      {}", if m.is_backend() { "backend (loaded before the other mods)" } else { "mod" });
    println!("builds    {}", if m.builds.is_empty() { "any".to_string() } else { m.builds.join(", ") });
    let deps = |l: &[tessera_sdk::Dep]| if l.is_empty() { "-".to_string() } else { l.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ") };
    println!("requires  {}", deps(&m.requires));
    for (label, l) in [("recommends", &m.recommends), ("conflicts", &m.conflicts), ("breaks", &m.breaks)] {
        if !l.is_empty() {
            println!("{label:<10}{}", deps(l));
        }
    }
    if !m.after.is_empty() || !m.before.is_empty() {
        println!("order     after {} · before {}", if m.after.is_empty() { "-".into() } else { m.after.join(", ") }, if m.before.is_empty() { "-".into() } else { m.before.join(", ") });
    }
    for (id, why) in &m.reasons {
        println!("reason    {id}: {why}");
    }
    for st in &m.settings {
        println!("setting   {} = {} ({:?}){}", st.name, st.default, st.kind, if st.label.is_empty() { String::new() } else { format!(" · {}", st.label) });
    }
    if !m.update_url.is_empty() {
        println!("updates   {}", m.update_url);
    }
    println!("abi       1.{} (this host: 1.{})", m.abi_minor, tessera_sdk::ABI_MINOR);
    let entry_found = !m.entry.is_empty() && dir.join(&m.entry).exists();
    let script = tessera_sdk::runtime::runtime_for(&m.entry);
    let mut problems = Vec::new();
    if let Some(runtime) = script {
        println!("script    {} (run by {runtime}, which comes with Tessera)", if entry_found { "found" } else { "missing" });
        if !entry_found {
            problems.push(format!("{} missing beside manifest.txt", m.entry));
        }
    } else {
        println!("dll       {}", if entry_found { "found" } else { "missing (build it and copy it beside manifest.txt)" });
    }
    if script.is_none() {
        if !entry_found {
            problems.push("entry DLL missing".to_string());
        } else {
            // What Windows would object to, read from the DLL file itself.
            problems.extend(tessera_sdk::pe::diagnose(&dir.join(&m.entry), None).into_iter().map(|w| format!("{}: {w}", m.entry)));
        }
    }
    problems.extend(m.dependency_errors().into_iter().map(|e| format!("manifest.txt: {e}")));
    problems.extend(m.setting_errors.iter().map(|e| format!("manifest.txt: {e}")));
    if let Some(e) = tessera_sdk::settings::Settings::load(dir).refused.first() {
        problems.push(format!("settings.txt: {e}"));
    }
    if let Some(game) = args.get(1) {
        let p = find_profile(game)?;
        if let Some(why) = m.refusal(&p.id, None, tessera_sdk::ABI_MINOR).filter(|_| m.builds.is_empty()) {
            problems.push(why);
        } else if let Some(why) = m.refusal(&p.id, Some(m.builds.first().map_or("", String::as_str)), tessera_sdk::ABI_MINOR) {
            problems.push(why);
        }
        if let Some(why) = p.not_ready() {
            problems.push(why);
        }
    } else if let Some(why) = m.refusal(m.games.split(',').next().unwrap_or("").trim(), m.builds.first().map(String::as_str), tessera_sdk::ABI_MINOR) {
        problems.push(why);
    }
    if problems.is_empty() {
        println!("ok");
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// `tessera plan <profile>`: what the host would do with the mods installed.
fn plan(args: &[String]) -> Result<(), String> {
    let game = args.first().filter(|a| !a.starts_with("--")).ok_or("usage: tessera plan <profile> [--version <game version>]")?;
    let game = find_profile(game).map(|p| p.id).unwrap_or_else(|_| game.clone());
    let mods = tessera_sdk::plan::with_libraries(tessera_sdk::plan::candidates(&mods_dir()), &tessera_core::paths::libraries_dir(), &game);
    let plan = tessera_sdk::plan::Plan::new(mods, &game, flag(args, "--version"), tessera_sdk::ABI_MINOR);
    if plan.order.is_empty() {
        println!("no mod would load into {game}");
    }
    for (i, c) in plan.order.iter().enumerate() {
        let kind = if c.manifest.is_backend() { "  (backend)" } else { "" };
        println!("{:>2}. {:<20} {:<10} {}{kind}", i + 1, c.manifest.id, c.manifest.version, c.folder);
    }
    for (folder, why) in &plan.skipped {
        println!("skipped  {folder}: {why}");
    }
    for w in &plan.warnings {
        println!("warning  {w}");
    }
    Ok(())
}

/// `tessera crashes`: the host's latest crash reports.
fn crashes() -> Result<(), String> {
    let dir = tessera_core::paths::crash_dir();
    let mut reports: Vec<_> = fs::read_dir(&dir).map(|r| r.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "txt")).collect()).unwrap_or_default();
    if reports.is_empty() {
        println!("no crash report in {}", dir.display());
        return Ok(());
    }
    reports.sort_by_key(|e| e.file_name());
    for r in reports.iter().rev().take(3) {
        println!("==== {}", r.path().display());
        println!("{}", fs::read_to_string(r.path()).unwrap_or_default());
    }
    Ok(())
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn flags<'a>(args: &'a [String], name: &str) -> Vec<&'a str> {
    args.windows(2).filter(|w| w[0] == name).map(|w| w[1].as_str()).collect()
}

/// `attach`: into a game already running (the mods hook it as it is, nothing to restart).
fn run(args: &[String], launch: bool, attach: bool) -> Result<(), String> {
    let mut profile = None;
    let (game, exe, blockers): (String, String, Vec<String>) = if let Some(exe) = flag(args, "--exe") {
        let game = flag(args, "--game").map_or_else(|| exe.trim_end_matches(".exe").to_ascii_lowercase(), str::to_string);
        // A game whose profile has gates (planned, signer, builds) goes through its profile:
        // --exe/--game cannot step around them. Profiles without gates (GTA V) work as before.
        let (all, _) = profiles::all(&profiles_dir());
        // A planned profile's executable name is not known: its signer is checked on the
        // running process below, before anything is injected.
        if let Some(p) = all.iter().filter(|p| p.gated()).find(|p| p.id.eq_ignore_ascii_case(&game) || (!p.exe.is_empty() && p.exe.eq_ignore_ascii_case(exe))) {
            return Err(format!("{} is the profile {}: use tessera run {} (without --exe)", exe, p.id, p.id));
        }
        (game, exe.to_string(), flags(args, "--block").into_iter().map(str::to_string).collect())
    } else {
        let name = args.first().filter(|a| !a.starts_with("--")).ok_or("which game? (tessera profiles)")?;
        let p = find_profile(name)?;
        if let Some(why) = p.not_ready() {
            return Err(why);
        }
        let r = (p.id.clone(), p.exe.clone(), p.blockers.clone());
        profile = Some(p);
        r
    };
    let seconds = |name: &str, default: u64| flag(args, name).and_then(|s| s.parse().ok()).unwrap_or(default);
    // When the game is ready: the profile says (a window and a graphics module by default);
    // with --exe, as soon as its process is there, as before. --ready and --delay override.
    let (ready, delay) = profile.as_ref().map_or((process::Ready::None, profiles::DEFAULT_DELAY), |p| (p.ready, p.delay));
    let ready = match flag(args, "--ready") {
        Some(r) => process::Ready::parse(r)?,
        None => ready,
    };
    let delay = Duration::from_secs(seconds("--delay", delay));
    let timeout = Duration::from_secs(seconds("--timeout", 900));

    let already = process::list().iter().any(|p| p.name.eq_ignore_ascii_case(&exe));
    if attach && !already {
        return Err(format!("{exe} is not running: start it, or use launch"));
    }
    if !attach && already {
        return Err(format!("{exe} is already running: close it first, the mods load as it starts"));
    }
    let load_at = flag(args, "--load-at").map(str::to_string).or_else(|| profile.as_ref().map(|p| p.load_at.clone())).unwrap_or_default();
    let host = stage_host(&game, &blockers, &load_at)?;
    if launch {
        let p = profile.as_ref().ok_or("launch needs a profile (tessera profiles); with --exe, start the game yourself and use run")?;
        if p.suspended || args.iter().any(|a| a == "--suspended") {
            let dir = install_dir_of_exe(p, flag(args, "--dir"))?;
            return start_paused(&dir.join(&p.exe), &p.starter_args, &blockers, profile.as_ref(), &host);
        }
        start_game(p, flag(args, "--dir"))?;
    }
    println!("tessera: waiting for {exe} (game {game}, mods in {}) ...", mods_dir().display());

    let started = Instant::now();
    let pid = loop {
        let running = process::list();
        if let Some(b) = blockers.iter().find(|b| running.iter().any(|p| p.name.eq_ignore_ascii_case(b))) {
            return Err(format!(
                "{b} is running: that is the anti-cheat. Start the game with it turned off (story mode); nothing was injected"
            ));
        }
        if let Some(p) = running.iter().find(|p| p.name.eq_ignore_ascii_case(&exe)) {
            break p.pid;
        }
        if started.elapsed() > timeout {
            return Err(format!("{exe} did not start within {} s", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(250));
    };
    // Tessera's host is a 64-bit DLL: a 32-bit game cannot load it.
    if process::is_64_bit(pid) == Some(false) {
        return Err(format!("{exe} is a 32-bit program; Tessera loads mods into 64-bit games only: nothing was injected"));
    }
    if process::modules(pid).iter().any(|m| m == "tessera_host.dll") {
        return Err(format!(
            "Tessera is already in {exe} (pid {pid}): its mods are loaded. To add one while the game runs: tessera load <mod folder>"
        ));
    }
    if !attach {
        let found = Instant::now();
        if ready == process::Ready::None {
            println!("tessera: {exe} started (pid {pid}); loading in {} s", delay.as_secs());
        } else {
            println!("tessera: {exe} started (pid {pid}); loading once it is ready (ready = {}), {} s at least", ready.name(), delay.as_secs());
        }
        let mut said = None;
        loop {
            let running = process::list();
            if let Some(b) = blockers.iter().find(|b| running.iter().any(|p| p.name.eq_ignore_ascii_case(b))) {
                return Err(format!("{b} started with the game: nothing was injected"));
            }
            if !running.iter().any(|p| p.pid == pid) {
                return Err(format!("{exe} closed before it was ready: nothing was injected"));
            }
            let missing = ready.missing(pid);
            // A process whose modules cannot be read at all (access refused): no use waiting.
            if missing.is_some() && ready == process::Ready::Graphics && found.elapsed() >= Duration::from_secs(15) && process::has_window(pid) && process::modules(pid).is_empty() {
                return Err(format!(
                    "cannot see which modules {exe} has loaded (access refused): start Tessera as administrator, or give its profile ready = window; nothing was injected"
                ));
            }
            if missing.is_none() && found.elapsed() >= delay {
                break;
            }
            if missing.is_some() && missing != said && found.elapsed() >= Duration::from_secs(10) {
                println!("tessera: waiting for {exe}: no {} yet", missing.unwrap_or_default());
                said = missing;
            }
            if started.elapsed() > timeout {
                let what = missing.map_or_else(|| "its delay was not over".to_string(), |m| format!("still no {m}"));
                return Err(format!("{exe} was not ready within {} s ({what}; ready = {}): nothing was injected", timeout.as_secs(), ready.name()));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        if ready == process::Ready::Graphics {
            if let Some(m) = process::graphics_module(pid) {
                println!("tessera: {exe} is ready (window, {m})");
            }
        }
    }
    // The anti-cheat can start alongside the game: looked at once more right before.
    let running = process::list();
    if let Some(b) = blockers.iter().find(|b| running.iter().any(|p| p.name.eq_ignore_ascii_case(b))) {
        return Err(format!("{b} started with the game: nothing was injected"));
    }
    // The profile's gates on the executable (signer, accepted builds), on the file running.
    if let Some(p) = profile.as_ref().filter(|p| !p.signer.is_empty() || !p.builds.is_empty()) {
        let image = trust::process_image(pid).ok_or_else(|| format!("cannot read where {exe} runs from: nothing was injected"))?;
        let seen = trust::check(&image, &p.signer, &p.builds).map_err(|e| format!("{e}: nothing was injected"))?;
        println!("tessera: {} checked: {seen}", image.display());
    }
    // With --exe: an executable signed by a gated profile's publisher is that profile's,
    // whatever its name (a planned profile's name is not known yet).
    if profile.is_none() {
        let image = trust::process_image(pid).ok_or_else(|| format!("cannot read where {exe} runs from: nothing was injected"))?;
        let signer = match trust::signature(&image) {
            trust::Signature::Valid(name) => name,
            trust::Signature::Invalid(_) => String::new(),
        };
        let (all, _) = profiles::all(&profiles_dir());
        if let Some(p) = profiles::gated_by_signer(&all, &exe, &signer) {
            let why = p.not_ready().unwrap_or_else(|| format!("use tessera run {} (without --exe)", p.id));
            return Err(format!("{} is signed by {signer}, as the profile {} expects: {why}; nothing was injected", image.display(), p.id));
        }
    }
    let report = inject::load_paused(pid, &host)?;
    println!("tessera: {report}");
    println!("tessera: the host's log is {}", host.with_file_name("tessera.log").display());
    Ok(())
}

/// What the host reads at its start: the game, the mods folder, the anti-cheat names, when to load.
pub(crate) fn session_text(game: &str, blockers: &[String], load_at: &str) -> String {
    let mut s = format!("game = {game}\nmods = {}\nblock = {}\n", mods_dir().display(), blockers.join(", "));
    if !load_at.is_empty() {
        s.push_str(&format!("load_at = {load_at}\n"));
    }
    s
}

/// The install folder that holds the profile's executable itself (for a paused start).
fn install_dir_of_exe(p: &Profile, dir: Option<&str>) -> Result<PathBuf, String> {
    match dir {
        Some(d) => Ok(PathBuf::from(d)),
        None => p
            .install_dirs
            .iter()
            .map(PathBuf::from)
            .find(|d| d.join(&p.exe).exists())
            .ok_or_else(|| format!("{} not found in the usual places: give the install folder with --dir", p.exe)),
    }
}

/// `tessera start <Game.exe>`: the executable started paused, the mods loaded before its first
/// line of code runs.
fn start(args: &[String]) -> Result<(), String> {
    let (before, after) = match args.iter().position(|a| a == "--") {
        Some(i) => (&args[..i], args[i + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let exe = PathBuf::from(before.first().filter(|a| !a.starts_with("--")).ok_or("usage: tessera start <Game.exe> [--game <id>] [--load-at <dll>!<function>] [-- <arguments>]")?);
    let exe = fs::canonicalize(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    // canonicalize gives `\\?\C:\...`; some games find their files from their own path and
    // do not understand that form (Counter-Strike 2: "unable to load gameinfo.gi"). A plain
    // drive path is kept plain.
    let exe = match exe.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
        _ => exe,
    };
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (all, _) = profiles::all(&profiles_dir());
    // A profile's gates cannot be stepped around by naming its executable.
    let profile = all.iter().find(|p| !p.exe.is_empty() && p.exe.eq_ignore_ascii_case(&name)).cloned();
    if let Some(p) = profile.as_ref().filter(|p| p.gated()) {
        if let Some(why) = p.not_ready() {
            return Err(why);
        }
    }
    let game = flag(before, "--game").map(str::to_string).or_else(|| profile.as_ref().map(|p| p.id.clone())).unwrap_or_else(|| name.trim_end_matches(".exe").to_ascii_lowercase());
    let blockers = profile.as_ref().map(|p| p.blockers.clone()).unwrap_or_default();
    let load_at = flag(before, "--load-at").map(str::to_string).or_else(|| profile.as_ref().map(|p| p.load_at.clone())).unwrap_or_default();
    let host = stage_host(&game, &blockers, &load_at)?;
    start_paused(&exe, &after, &blockers, profile.as_ref(), &host)
}

fn start_paused(exe: &Path, args: &[String], blockers: &[String], profile: Option<&Profile>, host: &Path) -> Result<(), String> {
    let running = process::list();
    if let Some(b) = blockers.iter().find(|b| running.iter().any(|p| p.name.eq_ignore_ascii_case(b))) {
        return Err(format!("{b} is running: that is the anti-cheat; nothing was started"));
    }
    if process::image_bits(exe) == Some(32) {
        return Err(format!("{} is a 32-bit program; Tessera loads mods into 64-bit games only", exe.display()));
    }
    if let Some(p) = profile.filter(|p| !p.signer.is_empty() || !p.builds.is_empty()) {
        let seen = trust::check(exe, &p.signer, &p.builds).map_err(|e| format!("{e}: nothing was started"))?;
        println!("tessera: {} checked: {seen}", exe.display());
    }
    let started = inject::start_suspended(exe, args)?;
    println!("tessera: {} started paused (pid {}); loading the mods before it runs", exe.display(), started.pid);
    // With load_at, the mods wait for the game's own call: it runs as soon as the host is in.
    let early = fs::read_to_string(host.with_file_name("session.txt")).unwrap_or_default().lines().any(|l| l.trim_start().starts_with("load_at"));
    let report = inject::load_then(started.pid, host, || {
        if early {
            started.resume();
        }
    });
    // Whatever happened, the game is let go: a paused game is never left behind.
    started.resume();
    let report = report?;
    println!("tessera: {report}; the game runs");
    println!("tessera: the host's log is {}", host.with_file_name("tessera.log").display());
    Ok(())
}

/// The profile's install folder: `--dir`, or the first usual place that has its starter.
fn install_dir(p: &Profile, dir: Option<&str>) -> Result<PathBuf, String> {
    match dir {
        Some(d) => Ok(PathBuf::from(d)),
        None => p
            .install_dirs
            .iter()
            .map(PathBuf::from)
            .find(|d| d.join(&p.starter).exists())
            .ok_or_else(|| format!("{} not found in the usual places: give the install folder with --dir", p.starter)),
    }
}

/// Starts the game through its own starter with the profile's single-player arguments.
fn start_game(p: &Profile, dir: Option<&str>) -> Result<(), String> {
    let dir = install_dir(p, dir)?;
    let starter = dir.join(&p.starter);
    std::process::Command::new(&starter)
        .args(&p.starter_args)
        .current_dir(&dir)
        .spawn()
        .map_err(|e| format!("{}: {e}", starter.display()))?;
    println!("tessera: started {} {}", starter.display(), p.starter_args.join(" "));
    Ok(())
}

/// Copies the host DLL next to this program into the data folder (so a rebuild is never
/// locked by a running game) and writes the session file the host reads there.
fn stage_host(game: &str, blockers: &[String], load_at: &str) -> Result<PathBuf, String> {
    let exe = env::current_exe().map_err(|e| e.to_string())?;
    let built = exe.with_file_name("tessera_host.dll");
    if !built.exists() {
        return Err(format!("no {} (cargo build first)", built.display()));
    }
    let bin = data_dir().join("bin");
    fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    fs::create_dir_all(mods_dir()).map_err(|e| format!("{}: {e}", mods_dir().display()))?;
    let host = bin.join("tessera_host.dll");
    if let Err(e) = fs::copy(&built, &host) {
        // In use by a game still running: the copy there serves.
        if !host.exists() {
            return Err(format!("{}: {e}", host.display()));
        }
        println!("tessera: {} is in use; the copy already there is used", host.display());
    }
    // The runtimes of .lua and .wasm mods, built beside this program.
    if let Some(from) = exe.parent() {
        for note in tessera_core::runtimes::install(from, &tessera_core::paths::libraries_dir()) {
            if !note.contains(" no ") {
                println!("tessera: {note}");
            }
        }
    }
    let mut session = session_text(game, blockers, load_at);
    // Tests only: the host holds still before or after pausing the game
    // (TESSERA_TEST_HOST_STALL=before:<ms> or after:<ms>).
    if let Ok(ms) = env::var("TESSERA_TEST_HOST_STALL") {
        session.push_str(&format!("test_host_stall = {ms}\n"));
    }
    fs::write(bin.join("session.txt"), session).map_err(|e| e.to_string())?;
    Ok(host)
}

struct ModInfo {
    folder: String,
    id: String,
    version: String,
    games: String,
    entry: String,
    on: bool,
}

fn read_mods() -> Vec<ModInfo> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(mods_dir()) else { return out };
    let mut dirs: Vec<_> = entries.flatten().filter(|e| e.path().is_dir()).collect();
    dirs.sort_by_key(|e| e.file_name());
    for d in dirs {
        let folder = d.file_name().to_string_lossy().into_owned();
        if folder.starts_with('.') {
            continue;
        }
        let text = fs::read_to_string(d.path().join("manifest.txt")).unwrap_or_default();
        let m = tessera_sdk::parse_manifest(&text);
        let get = |k: &str| m.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone()).unwrap_or_default();
        out.push(ModInfo {
            on: !folder.starts_with('_'),
            id: get("id"),
            version: get("version"),
            games: get("games"),
            entry: get("entry"),
            folder,
        });
    }
    out
}

fn list() -> Result<(), String> {
    let mods = read_mods();
    if mods.is_empty() {
        println!("no mods in {}", mods_dir().display());
    }
    for m in mods {
        let state = if m.on { "on " } else { "off" };
        let warn = if m.entry.is_empty() { "  (no entry in manifest.txt)" } else { "" };
        println!("{state} {:<24} {:<16} {:<10} games: {}{warn}", m.folder, m.id, m.version, m.games);
    }
    Ok(())
}

fn install(args: &[String]) -> Result<(), String> {
    let from = Path::new(args.first().ok_or("install what? (a folder with manifest.txt)")?);
    let text = fs::read_to_string(from.join("manifest.txt")).map_err(|e| format!("{}: {e}", from.join("manifest.txt").display()))?;
    let m = tessera_sdk::parse_manifest(&text);
    let id = m.iter().find(|(k, _)| k == "id").map(|(_, v)| v.clone()).ok_or("manifest.txt has no id")?;
    if id.is_empty() || id.contains(['\\', '/', ':', '.']) {
        return Err(format!("not a usable id: {id:?}"));
    }
    let to = mods_dir().join(&id);
    copy_dir(from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
    println!("installed {id} in {}", to.display());
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}
