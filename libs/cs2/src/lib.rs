//! cs2-lib: Counter-Strike 2's library for mod makers, brought by the official `cs2` preset
//! and loaded only when a mod `requires` it, into a game started with `-insecure`.
//!
//! It gives mods what is known for sure about the game, and nothing guessed:
//! - `create_interface`: the `CreateInterface` function the game's DLLs export (checked in
//!   the installed game's export tables), called as the public Source SDK declares it;
//! - `module`: where a game DLL is loaded;
//! - `console`: a console command and its output, through VConsole2 (the game started with
//!   `-tools`), with Tessera's own client of it (`crates/core/src/vconsole.rs`, checked
//!   against the game);
//! - `send` and `watch`: one console connection kept open, for mods that react as the game
//!   goes: a command sent without waiting, each printed line handed to the mod's function.
//!
//! - (0.3) the game itself, in its memory: field offsets from its schema, the server's
//!   entities, a function called at each server tick on the game's thread, and changes made
//!   through the game's own entity API (scale, model, colour, body group). Each piece is found
//!   from what the game names and checked before use: see `game.rs`.

#[path = "../dev/cs2.rs"]
mod cs2;
mod game;
#[path = "../../../crates/core/src/vconsole.rs"]
mod vconsole;

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tessera_sdk::call::{Function, Value};

use cs2::Cs2V1;
use tessera_sdk::modkit::Mod;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `-insecure` among the game's arguments: VAC is off for this run.
fn insecure(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().skip(1).any(|a| a.eq_ignore_ascii_case("-insecure"))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// The module `name` of this process, if loaded.
pub(crate) fn module_of(name: &str) -> Option<usize> {
    // SAFETY: NUL-terminated name; the handle is not counted (not freed by us).
    let h = unsafe { GetModuleHandleW(wide(name).as_ptr()) };
    (!h.is_null()).then_some(h as usize)
}

unsafe extern "C" fn create_interface(module: *const c_char, version: *const c_char) -> *mut c_void {
    if module.is_null() || version.is_null() {
        return std::ptr::null_mut();
    }
    let Some(h) = module_of(&CStr::from_ptr(module).to_string_lossy()) else { return std::ptr::null_mut() };
    let Some(f) = GetProcAddress(h as _, c"CreateInterface".as_ptr().cast()) else { return std::ptr::null_mut() };
    // The Source SDK's CreateInterfaceFn.
    let f: unsafe extern "C" fn(*const c_char, *mut i32) -> *mut c_void = std::mem::transmute(f);
    let mut code = 0i32;
    f(version, &mut code)
}

unsafe extern "C" fn module(name: *const c_char, size: *mut usize) -> usize {
    if name.is_null() {
        return 0;
    }
    let Some(h) = module_of(&CStr::from_ptr(name).to_string_lossy()) else { return 0 };
    let mut info: MODULEINFO = std::mem::zeroed();
    if GetModuleInformation(GetCurrentProcess(), h as _, &mut info, std::mem::size_of::<MODULEINFO>() as u32) == 0 {
        return 0;
    }
    if !size.is_null() {
        *size = info.SizeOfImage as usize;
    }
    info.lpBaseOfDll as usize
}

/// Writes `text` into `out` (NUL-terminated, cut to `cap`); the bytes written.
unsafe fn put(text: &str, out: *mut c_char, cap: usize) -> i64 {
    if out.is_null() || cap == 0 {
        return 0;
    }
    let n = text.len().min(cap - 1);
    std::ptr::copy_nonoverlapping(text.as_ptr(), out.cast::<u8>(), n);
    *out.add(n) = 0;
    n as i64
}

fn run(command: &str, window: Duration) -> Result<String, String> {
    let mut c = vconsole::Console::connect(vconsole::DEFAULT_PORT)?;
    c.skip_history(Duration::from_secs(5))?;
    c.send(command)?;
    let noise = |l: &str| l.chars().all(|ch| ch == '=') || l.starts_with("VConsole client connection from");
    Ok(c.output(window)?.into_iter().filter(|l| !noise(l)).collect::<Vec<_>>().join("\n"))
}

// ---- send / watch: one console connection kept open, for mods that react as the game goes ----

/// The connection's sending half; its reading half is on the reader thread.
static LINK: Mutex<Option<vconsole::Console>> = Mutex::new(None);
/// Functions given to `watch`, each with its handle: called with each line the console prints.
static WATCHERS: Mutex<Vec<(u64, Function)>> = Mutex::new(Vec::new());
static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

/// The sending half, connected (with a thread reading the other half) if it was not.
fn link() -> Result<std::sync::MutexGuard<'static, Option<vconsole::Console>>, String> {
    let mut link = LINK.lock().unwrap_or_else(|e| e.into_inner());
    if link.is_none() {
        let mut reader = vconsole::Console::connect(vconsole::DEFAULT_PORT)?;
        reader.skip_history(Duration::from_secs(5))?;
        *link = Some(reader.try_clone()?);
        std::thread::spawn(move || read_lines(reader));
    }
    Ok(link)
}

/// Reads the console until the connection ends; each printed line goes to every watcher.
fn read_lines(mut reader: vconsole::Console) {
    loop {
        match reader.read(Duration::from_secs(1)) {
            Ok(Some(chunk)) => {
                let Some(text) = chunk.printed() else { continue };
                let watchers = WATCHERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
                for line in text.lines().filter(|l| !l.is_empty()) {
                    for (h, f) in &watchers {
                        // One released meanwhile is not called.
                        if WATCHERS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(x, _)| x == h) {
                            // SAFETY: kept by its giver until released (its handle).
                            unsafe { f.call(&[Value::Str(line.to_string())]) };
                        }
                    }
                }
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    // Gone (the game closed its console): the next send or watch connects again.
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Runs `command` without waiting for what it prints (watchers see it).
fn send(command: &str) -> Result<(), String> {
    let mut link = link()?;
    let sent = link.as_mut().map_or(Err("no console".to_string()), |c| c.send(command));
    if sent.is_err() {
        *link = None;
    }
    sent
}

/// Calls `f` with each line the console prints, until its handle is released.
fn watch(f: Function) -> Result<u64, String> {
    drop(link()?);
    let h = NEXT_WATCH.fetch_add(1, Ordering::SeqCst);
    WATCHERS.lock().unwrap_or_else(|e| e.into_inner()).push((h, f));
    Ok(h)
}

/// Releases a handle given by `watch` or `on_tick` (they share one numbering).
fn release(handle: u64) -> bool {
    unwatch(handle) || game::off_tick(handle)
}

fn unwatch(handle: u64) -> bool {
    let mut w = WATCHERS.lock().unwrap_or_else(|e| e.into_inner());
    let n = w.len();
    w.retain(|(h, _)| *h != handle);
    w.len() != n
}

unsafe extern "C" fn console(command: *const c_char, window_ms: u32, out: *mut c_char, cap: usize) -> i64 {
    if command.is_null() {
        put("no command", out, cap);
        return -1;
    }
    let command = CStr::from_ptr(command).to_string_lossy().into_owned();
    match std::panic::catch_unwind(|| run(&command, Duration::from_millis(u64::from(window_ms)))) {
        Ok(Ok(text)) => put(&text, out, cap),
        Ok(Err(e)) => {
            put(&e, out, cap);
            -1
        }
        Err(_) => {
            put("cs2-lib: the console client panicked", out, cap);
            -1
        }
    }
}

static CS2_V1: Cs2V1 = Cs2V1 { size: std::mem::size_of::<Cs2V1>() as u32, create_interface, module, console };

// ---- call.cs2-lib: the same, by name, for every language (tessera_sdk::call) ----

/// One function per line: mod/describe.txt, also what `tessera libs` shows without the game.
const DESCRIBE_CALLS: &str = include_str!("../mod/describe.txt");

fn answer_call(a: &tessera_sdk::call::Args) -> Result<Vec<tessera_sdk::call::Value>, String> {
    use std::ffi::CString;
    use tessera_sdk::call::Value;
    let c = |i: usize| a.str(i).and_then(|s| CString::new(s).map_err(|_| format!("{}: argument {} has a NUL", a.name, i + 1)));
    Ok(match a.name {
        // SAFETY: NUL-terminated strings, alive through the call.
        "create_interface" => vec![Value::Int(unsafe { create_interface(c(0)?.as_ptr(), c(1)?.as_ptr()) } as i64)],
        "module" => {
            let mut size = 0usize;
            // SAFETY: as above; `size` is ours.
            let base = unsafe { module(c(0)?.as_ptr(), &mut size) };
            vec![Value::Int(base as i64), Value::Int(if base == 0 { 0 } else { size as i64 })]
        }
        "console" => {
            let ms = a.int_or(1, 1500)?.clamp(0, 60_000) as u64;
            vec![Value::Str(run(a.str(0)?, Duration::from_millis(ms))?)]
        }
        "send" => {
            send(a.str(0)?)?;
            vec![]
        }
        "watch" => vec![Value::Handle(watch(a.function(0)?)?)],
        "unwatch" => vec![Value::Bool(unwatch(a.handle(0)?))],
        // ---- 0.3: the game's memory ----
        "schema" => {
            let f = game::field(a.str(0)?, a.str(1)?, a.str(2)?)?;
            vec![Value::Int(i64::from(f.offset)), Value::Str(f.ty)]
        }
        "find" => {
            let max = a.int_or(1, 64)?.clamp(1, tessera_sdk::call::MAX_VALUES as i64) as usize;
            let name = if a.is_empty() || matches!(a.values.first(), Some(Value::Nil)) { "" } else { a.str(0)? };
            // From an entity index on (2): the next page after the last index seen, plus one.
            let from = a.int_or(2, 0)?.clamp(0, 32767) as u32;
            game::find(name, max, from)?.into_iter().map(|e| Value::Int(i64::from(e.handle))).collect()
        }
        "entity" => match game::Entity::get(entity_handle(a, 0)?) {
            Some(e) => vec![Value::Int(i64::from(e.index)), Value::Str(e.designer()), Value::Str(e.class())],
            None => vec![],
        },
        "get" => {
            let e = game::Entity::get(entity_handle(a, 0)?).ok_or("get: the entity is gone")?;
            game::get(&e, a.str(1)?, a.str(2)?)?
        }
        "position" => {
            let e = game::Entity::get(entity_handle(a, 0)?).ok_or("position: the entity is gone")?;
            let p = e.position().ok_or("position: no scene node")?;
            p.iter().map(|&v| Value::Float(f64::from(v))).collect()
        }
        "buttons" => {
            let e = game::Entity::get(entity_handle(a, 0)?).ok_or("buttons: the entity is gone")?;
            vec![Value::Int(game::buttons(&e)? as i64)]
        }
        "angles" => {
            let e = game::Entity::get(entity_handle(a, 0)?).ok_or("angles: the entity is gone")?;
            let p = e.angles().ok_or("angles: no scene node")?;
            p.iter().map(|&v| Value::Float(f64::from(v))).collect()
        }
        "phys_spin" => game::phys_spin(entity_handle(a, 0)?)?.iter().map(|&v| Value::Float(f64::from(v))).collect(),
        "phys_velocity" => game::phys_velocity(entity_handle(a, 0)?)?.iter().map(|&v| Value::Float(f64::from(v))).collect(),
        "model" => match game::Entity::get(entity_handle(a, 0)?).and_then(|e| e.model()) {
            Some(m) => vec![Value::Str(m)],
            None => vec![],
        },
        "on_tick" => {
            let h = NEXT_WATCH.fetch_add(1, Ordering::SeqCst);
            game::on_tick(h, a.function(0)?);
            vec![Value::Handle(h)]
        }
        "off_tick" => vec![Value::Bool(game::off_tick(a.handle(0)?))],
        "tick" => vec![Value::Int(game::tick_count() as i64), Value::Bool(game::ticking())],
        "set_scale" => {
            let s = a.float(1)? as f32;
            if !(0.01..=100.0).contains(&s) {
                return Err(format!("set_scale: {s} is outside 0.01..100"));
            }
            game::change(entity_handle(a, 0)?, game::Change::Scale(s))?;
            vec![]
        }
        "copy_model" => {
            game::change(entity_handle(a, 0)?, game::Change::ModelFrom(entity_handle(a, 1)?))?;
            vec![]
        }
        "spawn" => vec![Value::Int(i64::from(game::spawn(a.str(0)?)?))],
        "teleport" => {
            let v = |i: usize| -> Result<Option<[f32; 3]>, String> {
                if matches!(a.values.get(i), None | Some(Value::Nil)) {
                    return Ok(None);
                }
                let x = [a.float(i)? as f32, a.float(i + 1)? as f32, a.float(i + 2)? as f32];
                if x.iter().any(|c| !c.is_finite() || c.abs() > 65536.0) {
                    return Err(format!("teleport: {x:?} is not a place on a map"));
                }
                Ok(Some(x))
            };
            // Any of the three may be nil: velocity alone is a push, the entity stays where it is.
            let (origin, angles, velocity) = (v(1)?, v(4)?, v(7)?);
            if origin.is_none() && angles.is_none() && velocity.is_none() {
                return Err("teleport: a place, angles or a velocity".into());
            }
            game::change(entity_handle(a, 0)?, game::Change::Teleport(origin, angles, velocity))?;
            vec![]
        }
        "set_color" => {
            let b = |i: usize, d: i64| a.int_or(i, d).map(|v| v.clamp(0, 255) as u8);
            game::change(entity_handle(a, 0)?, game::Change::Color([b(1, 255)?, b(2, 255)?, b(3, 255)?, b(4, 255)?]))?;
            vec![]
        }
        "set_alpha" => {
            game::change(entity_handle(a, 0)?, game::Change::Alpha(a.int(1)?.clamp(0, 255) as u8))?;
            vec![]
        }
        "stop_spin" => {
            game::change(entity_handle(a, 0)?, game::Change::Spin([0.0; 3]))?;
            vec![]
        }
        "set_spin" => {
            let w = |i: usize| a.float(i).map(|v| v as f32);
            game::change(entity_handle(a, 0)?, game::Change::Spin([w(1)?, w(2)?, w(3)?]))?;
            vec![]
        }
        "set_bodygroup" => {
            game::change(entity_handle(a, 0)?, game::Change::BodyGroup(a.str(1)?.to_string(), a.int(2)? as i32))?;
            vec![]
        }
        "errors" => game::take_errors().into_iter().map(Value::Str).collect(),
        other => return Err(format!("cs2-lib has no function {other} (its functions: describe)")),
    })
}
/// An entity handle argument (the game's 32-bit handle, as `find` gives it).
fn entity_handle(a: &tessera_sdk::call::Args, i: usize) -> Result<u32, String> {
    u32::try_from(a.int(i)?).map_err(|_| format!("{}: argument {} is not an entity handle", a.name, i + 1))
}

fn start(m: &'static Mod) -> Result<(), String> {
    if !insecure(std::env::args()) {
        return Err("the game was not started with -insecure: VAC is on, and code in the game would get the account banned; off".into());
    }
    // SAFETY: a static of the right layout, alive for the process.
    if !unsafe { m.api().register_interface(cs2::NAME, &CS2_V1 as *const Cs2V1 as *const c_void) } {
        return Err(format!("{} is already registered: another copy of cs2-lib?", cs2::NAME));
    }
    tessera_sdk::call::serve(m.api(), "cs2-lib", tessera_sdk::call::Handlers { describe: DESCRIBE_CALLS, call: answer_call, release })?;
    let seen: Vec<&str> = ["engine2.dll", "schemasystem.dll", "client.dll", "tier0.dll"].into_iter().filter(|d| module_of(d).is_some()).collect();
    // The tick needs the server (server.dll is loaded with the first map): hooked as soon as
    // it is there.
    m.every(Duration::from_secs(1), |m| {
        static TRIED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if game::ticking() || TRIED.load(Ordering::Relaxed) || module_of("server.dll").is_none() {
            return;
        }
        // Source2Server001 is there once server.dll has started.
        match game::hook_tick(m) {
            Ok(()) => {
                TRIED.store(true, Ordering::Relaxed);
                m.log("server tick hooked (CSource2Server::GameFrame): entity changes on");
            }
            Err(e) if e.contains("not found") => {}
            Err(e) => {
                TRIED.store(true, Ordering::Relaxed);
                m.log(format!("server tick not hooked, entity changes off: {e}"));
            }
        }
    });
    m.log(format!("cs2.v1 offered (-insecure); loaded now: {}", if seen.is_empty() { "none of engine2, schemasystem, client, tier0".into() } else { seen.join(", ") }));
    Ok(())
}

tessera_sdk::mod_main!(start);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_insecure() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(insecure(args(&["cs2.exe", "-tools", "-INSECURE"])));
        assert!(!insecure(args(&["cs2.exe", "-tools"])));
        // The executable's own path does not count, nor a word that only contains it.
        assert!(!insecure(args(&["-insecure", "+map", "de_dust2"])));
        assert!(!insecure(args(&["cs2.exe", "-insecure2"])));
    }

    #[test]
    fn modules_and_interfaces() {
        unsafe {
            let mut size = 0usize;
            assert_ne!(module(c"kernel32.dll".as_ptr(), &mut size), 0);
            assert!(size > 0x1000);
            assert_eq!(module(c"no-such-module.dll".as_ptr(), &mut size), 0);
            // kernel32 exports no CreateInterface: null, nothing called.
            assert!(create_interface(c"kernel32.dll".as_ptr(), c"SchemaSystem_001".as_ptr()).is_null());
        }
        // The same by name.
        use tessera_sdk::call::{Args, Value};
        let v = answer_call(&Args { name: "module", values: &[Value::Str("kernel32.dll".into())] }).unwrap();
        assert!(matches!(v[..], [Value::Int(b), Value::Int(s)] if b != 0 && s > 0x1000));
        assert_eq!(answer_call(&Args { name: "module", values: &[Value::Str("no-such.dll".into())] }), Ok(vec![Value::Int(0), Value::Int(0)]));
        assert_eq!(answer_call(&Args { name: "create_interface", values: &[Value::Str("kernel32.dll".into()), Value::Str("X".into())] }), Ok(vec![Value::Int(0)]));
        assert!(answer_call(&Args { name: "module", values: &[] }).is_err());
    }

    #[test]
    fn console_without_game_says_why() {
        let mut out = [0 as c_char; 256];
        // Nothing listens on VConsole's port in a test (if a game with -tools runs, skip).
        if std::net::TcpStream::connect(("127.0.0.1", vconsole::DEFAULT_PORT)).is_ok() {
            return;
        }
        let n = unsafe { console(c"status".as_ptr(), 100, out.as_mut_ptr(), out.len()) };
        assert_eq!(n, -1);
        let text = unsafe { CStr::from_ptr(out.as_ptr()) }.to_string_lossy();
        assert!(text.contains("-tools"), "{text}");
    }
}
