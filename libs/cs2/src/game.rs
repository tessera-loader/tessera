//! The game's own machinery, found at run time in the loaded DLLs and checked before use.
//!
//! Nothing here is an address or an offset typed in from elsewhere. Each piece is found from
//! something the game itself names, then checked against something else the game says:
//!
//! - **Schema** (field offsets): `SchemaSystem_001` (CreateInterface of schemasystem.dll); its
//!   type scope for a module, then the class by name. A scope must be a
//!   `CSchemaSystemTypeScope` (its RTTI), a class must carry the name asked for.
//! - **Entities**: the server's `CGameEntitySystem`, a pointer of the engine's
//!   `GameResourceServiceServerV001` whose RTTI says so and whose entity 0 is the world
//!   (`CWorld`, "worldent"). An entity is taken only when its identity holds its handle and
//!   its instance points back to that identity, as the game's own lookup checks.
//! - **Tick**: `CSource2Server::GameFrame`, the slot of `Source2Server001` whose code names
//!   itself so (the game's profiler label); hooked through the vtable (data), taken off at
//!   unload. Everything that changes an entity runs there, on the game's thread.
//! - **Entity API**: the functions the game binds for its own scripts
//!   (`CBaseModelEntity_API::SetModel`, ...), found by the full name in their binding table,
//!   called with the game's own argument block. `SetScale` goes to the native function its
//!   binding calls, read from the binding's code, with the scene node offset read there too
//!   (checked: the node's owner is the entity).
//!
//! Checked against Counter-Strike 2 build 10955 (December 2026). If a check fails on another
//! build, that piece stays off and says which check failed.

use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use tessera_sdk::call::{Function, Value};
use tessera_sdk::modkit::{guard, Mod};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::LibraryLoader::GetProcAddress;
use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

// ---- memory, read without trusting it ----

/// `n` bytes at `addr`, or None if any of them is not readable (never faults).
pub fn read(addr: usize, n: usize) -> Option<Vec<u8>> {
    if addr < 0x10000 {
        return None;
    }
    let mut buf = vec![0u8; n];
    let mut got = 0usize;
    // SAFETY: ReadProcessMemory on this process checks the range and fails instead of faulting.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), addr as *const c_void, buf.as_mut_ptr().cast(), n, &mut got) };
    (ok != 0 && got == n).then_some(buf)
}

pub fn q(addr: usize) -> Option<usize> {
    read(addr, 8).map(|b| usize::from_le_bytes(b.try_into().unwrap()))
}

fn u32_at(addr: usize) -> Option<u32> {
    read(addr, 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn u16_at(addr: usize) -> Option<u16> {
    read(addr, 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()))
}

fn u8_at(addr: usize) -> Option<u8> {
    read(addr, 1).map(|b| b[0])
}

fn f32_at(addr: usize) -> Option<f32> {
    read(addr, 4).map(|b| f32::from_le_bytes(b.try_into().unwrap()))
}

/// A NUL-terminated string of at most 255 bytes.
pub fn cstr(addr: usize) -> Option<String> {
    let mut out = Vec::new();
    for chunk in 0..16 {
        let b = read(addr + chunk * 16, 16).or_else(|| read(addr + chunk * 16, 1))?;
        if let Some(end) = b.iter().position(|&c| c == 0) {
            out.extend_from_slice(&b[..end]);
            return Some(String::from_utf8_lossy(&out).into_owned());
        }
        out.extend_from_slice(&b);
    }
    None
}

/// The class name MSVC's RTTI gives a polymorphic object (`CWorld`), read through its vtable.
pub fn rtti(obj: usize) -> Option<String> {
    let col = q(q(obj)?.checked_sub(8)?)?;
    let h = read(col, 0x18)?;
    if u32::from_le_bytes(h[0..4].try_into().unwrap()) != 1 {
        return None; // not an x64 complete object locator
    }
    let td = u32::from_le_bytes(h[0xc..0x10].try_into().unwrap()) as usize;
    let me = u32::from_le_bytes(h[0x14..0x18].try_into().unwrap()) as usize;
    let name = cstr(col.checked_sub(me)? + td + 0x10)?;
    Some(name.strip_prefix(".?AV")?.strip_suffix("@@")?.to_string())
}

/// Where a game DLL is loaded and how big it is.
fn module_range(name: &str) -> Option<(usize, usize)> {
    let base = crate::module_of(name)?;
    // SAFETY: a loaded module's handle; `info` is ours.
    let mut info: MODULEINFO = unsafe { std::mem::zeroed() };
    if unsafe { GetModuleInformation(GetCurrentProcess(), base as _, &mut info, std::mem::size_of::<MODULEINFO>() as u32) } == 0 {
        return None;
    }
    Some((base, info.SizeOfImage as usize))
}

/// A module's image as loaded, page by page (pages that cannot be read come back as zeros).
fn image(name: &str) -> Option<(usize, Vec<u8>)> {
    let (base, size) = module_range(name)?;
    let mut out = vec![0u8; size];
    for p in (0..size).step_by(0x10000) {
        let n = 0x10000.min(size - p);
        match read(base + p, n) {
            Some(x) => out[p..p + n].copy_from_slice(&x),
            None => {
                for s in (p..p + n).step_by(0x1000) {
                    if let Some(x) = read(base + s, 0x1000.min(size - s)) {
                        out[s..s + x.len()].copy_from_slice(&x);
                    }
                }
            }
        }
    }
    Some((base, out))
}

fn interface(dll: &str, version: &str) -> Option<usize> {
    let h = crate::module_of(dll)?;
    // SAFETY: an export of a loaded module, declared as the Source SDK's CreateInterfaceFn.
    let f = unsafe { GetProcAddress(h as _, c"CreateInterface".as_ptr().cast()) }?;
    let f: unsafe extern "C" fn(*const i8, *mut i32) -> usize = unsafe { std::mem::transmute(f) };
    let v = CString::new(version).ok()?;
    let o = unsafe { f(v.as_ptr(), std::ptr::null_mut()) };
    (o != 0).then_some(o)
}

// ---- schema: the game's own description of its classes ----

/// Slots of `SchemaSystem_001` and `CSchemaSystemTypeScope`, read from their code: 13 is the
/// type scope of a module by name (it falls back to the global scope, slot 11), 2 the class
/// declared in a scope by name (written through an out pointer).
const FIND_TYPE_SCOPE: usize = 13;
const FIND_DECLARED_CLASS: usize = 2;

/// A class as the schema describes it (`SchemaClassInfoData_t`): name at +0x08, field count at +0x24, base class count at +0x29, fields at +0x30 (0x20 bytes each:
/// name, type, offset), bases at +0x38 (0x10 bytes each: offset, class).
#[derive(Clone, Copy)]
pub struct Class(usize);

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub offset: u32,
    pub ty: String,
}

fn scope(module: &str) -> Result<usize, String> {
    let sys = interface("schemasystem.dll", "SchemaSystem_001").ok_or("SchemaSystem_001 not found")?;
    let f = q(q(sys).ok_or("schema system unreadable")? + FIND_TYPE_SCOPE * 8).ok_or("schema system unreadable")?;
    let name = CString::new(module).map_err(|_| "module name with a NUL")?;
    // SAFETY: the slot checked by reading its code; arguments as it reads them.
    let f: unsafe extern "C" fn(usize, *const i8, *mut usize) -> usize = unsafe { std::mem::transmute(f) };
    let s = unsafe { f(sys, name.as_ptr(), std::ptr::null_mut()) };
    match rtti(s).as_deref() {
        Some("CSchemaSystemTypeScope") => Ok(s),
        other => Err(format!("schema: the scope of {module} is not a CSchemaSystemTypeScope ({other:?}); off")),
    }
}

impl Class {
    pub fn find(module: &str, name: &str) -> Result<Class, String> {
        let s = scope(module)?;
        let f = q(q(s).ok_or("scope unreadable")? + FIND_DECLARED_CLASS * 8).ok_or("scope unreadable")?;
        let cname = CString::new(name).map_err(|_| "class name with a NUL")?;
        // SAFETY: as `scope`; the result is written into `out`.
        let f: unsafe extern "C" fn(usize, *mut usize, *const i8) -> *mut usize = unsafe { std::mem::transmute(f) };
        let mut out = 0usize;
        unsafe { f(s, &mut out, cname.as_ptr()) };
        if out == 0 {
            return Err(format!("{module} declares no class {name}"));
        }
        let c = Class(out);
        if c.name().as_deref() != Some(name) {
            return Err(format!("schema: asked for {name}, got {:?}; off", c.name()));
        }
        Ok(c)
    }

    pub fn name(&self) -> Option<String> {
        cstr(q(self.0 + 8)?)
    }

    pub fn fields(&self) -> Vec<(String, Field)> {
        let n = u16_at(self.0 + 0x24).unwrap_or(0) as usize;
        let Some(arr) = q(self.0 + 0x30) else { return Vec::new() };
        (0..n)
            .filter_map(|i| {
                let e = arr + i * 0x20;
                let name = cstr(q(e)?)?;
                let ty = q(e + 8).and_then(|t| cstr(q(t + 8)?)).unwrap_or_default();
                Some((name, Field { offset: u32_at(e + 0x10)?, ty }))
            })
            .collect()
    }

    pub fn bases(&self) -> Vec<Class> {
        let n = u8_at(self.0 + 0x29).unwrap_or(0) as usize;
        let Some(arr) = q(self.0 + 0x38) else { return Vec::new() };
        (0..n).filter_map(|i| q(arr + i * 0x10 + 8).filter(|&c| c != 0).map(Class)).collect()
    }

    /// This class or one of its bases is `name`.
    pub fn is(&self, name: &str, depth: usize) -> bool {
        depth < 32 && (self.name().as_deref() == Some(name) || self.bases().iter().any(|b| b.is(name, depth + 1)))
    }
}

/// (module, class, field) -> what the schema says, asked once.
type FieldCache = HashMap<(String, String, String), Field>;
static FIELDS: Mutex<Option<FieldCache>> = Mutex::new(None);

/// A field's offset and type, from the schema of `module` ("server.dll", "client.dll").
pub fn field(module: &str, class: &str, name: &str) -> Result<Field, String> {
    let key = (module.to_string(), class.to_string(), name.to_string());
    if let Some(f) = FIELDS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(&key) {
        return Ok(f.clone());
    }
    let c = Class::find(module, class)?;
    let f = c
        .fields()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, f)| f)
        .ok_or_else(|| format!("{class} declares no field {name} in {module} (a base class may)"))?;
    if f.ty.starts_with("bitfield") {
        return Err(format!("{class}::{name} is a bitfield: its bit is not in the schema"));
    }
    FIELDS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key, f.clone());
    Ok(f)
}

// ---- the server's entities ----

/// Where `CGameEntitySystem` sits in the engine's resource service, once found.
static ES_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// Identities: chunks of 512, 0x70 bytes each, the chunk pointers from +0x10 (the layout the
/// game's own handle lookup uses; CEntityIdentity is 0x70 bytes in the schema).
const IDENTITY_SIZE: usize = 0x70;

fn identity(es: usize, index: u32) -> Option<usize> {
    let chunk = q(es + 0x10 + (index as usize >> 9) * 8)?;
    (chunk != 0).then(|| chunk + (index as usize & 0x1ff) * IDENTITY_SIZE)
}

fn is_entity_system(es: usize) -> bool {
    rtti(es).as_deref() == Some("CGameEntitySystem")
        && identity(es, 0).and_then(q).and_then(rtti).as_deref() == Some("CWorld")
}

/// The server's entity system (there is one while a map is loaded).
pub fn entity_system() -> Result<usize, String> {
    let svc = interface("engine2.dll", "GameResourceServiceServerV001").ok_or("GameResourceServiceServerV001 not found (no server running?)")?;
    let known = ES_OFFSET.load(Ordering::Relaxed);
    if known != 0 {
        if let Some(es) = q(svc + known).filter(|&es| is_entity_system(es)) {
            return Ok(es);
        }
    }
    for off in (0..0x200).step_by(8) {
        if let Some(es) = q(svc + off).filter(|&es| is_entity_system(es)) {
            ES_OFFSET.store(off, Ordering::Relaxed);
            return Ok(es);
        }
    }
    Err("no server entity system (CGameEntitySystem with the world at 0): is a map loaded?".into())
}

/// A live entity: its handle as the game gives it (index in the low 15 bits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entity {
    pub handle: u32,
    pub index: u32,
    pub identity: usize,
    pub instance: usize,
}

impl Entity {
    fn at(es: usize, index: u32) -> Option<Entity> {
        let id = identity(es, index)?;
        let instance = q(id).filter(|&i| i != 0)?;
        let handle = u32_at(id + 0x10)?;
        // The instance's m_pEntity (CEntityInstance +0x10 in the schema) points back.
        (handle & 0x7fff == index && q(instance + 0x10)? == id).then_some(Entity { handle, index, identity: id, instance })
    }

    pub fn get(handle: u32) -> Option<Entity> {
        let e = Entity::at(entity_system().ok()?, handle & 0x7fff)?;
        (e.handle == handle).then_some(e)
    }

    /// The name maps give it ("player", "chicken", "prop_physics_multiplayer").
    pub fn designer(&self) -> String {
        q(self.identity + 0x20).and_then(cstr).unwrap_or_default()
    }

    pub fn class(&self) -> String {
        rtti(self.instance).unwrap_or_default()
    }

    /// Its class in the server's schema, from its RTTI name.
    pub fn schema_class(&self) -> Option<Class> {
        Class::find("server.dll", &self.class()).ok()
    }

    /// Its scene node (position, scale), at the offset SetScale's binding reads it from.
    pub fn node(&self) -> Option<usize> {
        let off = scale_fn().ok()?.1;
        let n = q(self.instance + off)?;
        // CGameSceneNode::m_pOwner (+0x30 in the schema) is the entity.
        (q(n + node_owner_offset()?)? == self.instance).then_some(n)
    }

    /// The model it shows: CSkeletonInstance::m_modelState, CModelState::m_ModelName (its scene
    /// node must be a skeleton instance, by RTTI).
    pub fn model(&self) -> Option<String> {
        let n = self.node()?;
        if !rtti(n)?.contains("SkeletonInstance") {
            return None;
        }
        let state = field("server.dll", "CSkeletonInstance", "m_modelState").ok()?.offset as usize;
        let name = field("server.dll", "CModelState", "m_ModelName").ok()?.offset as usize;
        cstr(q(n + state + name)?).filter(|s| !s.is_empty())
    }

    /// Its model's resource handle (CModelState::m_hModel), as SetModel takes it.
    pub fn model_handle(&self) -> Option<usize> {
        let n = self.node()?;
        if !rtti(n)?.contains("SkeletonInstance") {
            return None;
        }
        let state = field("server.dll", "CSkeletonInstance", "m_modelState").ok()?.offset as usize;
        let h = field("server.dll", "CModelState", "m_hModel").ok()?.offset as usize;
        q(n + state + h).filter(|&h| h != 0)
    }

    /// How it is turned (pitch, yaw, roll): its scene node's CGameSceneNode::m_angAbsRotation.
    pub fn angles(&self) -> Option<[f32; 3]> {
        let n = self.node()?;
        let off = field("server.dll", "CGameSceneNode", "m_angAbsRotation").ok()?.offset as usize;
        Some([f32_at(n + off)?, f32_at(n + off + 4)?, f32_at(n + off + 8)?])
    }

    pub fn position(&self) -> Option<[f32; 3]> {
        let n = self.node()?;
        let off = field("server.dll", "CGameSceneNode", "m_vecAbsOrigin").ok()?.offset as usize;
        Some([f32_at(n + off)?, f32_at(n + off + 4)?, f32_at(n + off + 8)?])
    }
}

fn node_owner_offset() -> Option<usize> {
    field("server.dll", "CGameSceneNode", "m_pOwner").ok().map(|f| f.offset as usize)
}

/// Every live server entity whose designer name or class is `name` ("" for all), at most `max`.
pub fn find(name: &str, max: usize, from: u32) -> Result<Vec<Entity>, String> {
    let es = entity_system()?;
    let mut out = Vec::new();
    for chunk in 0..64u32 {
        if q(es + 0x10 + chunk as usize * 8).unwrap_or(0) == 0 {
            continue; // not allocated
        }
        for index in (chunk * 512).max(from)..(chunk + 1) * 512 {
            if out.len() >= max {
                return Ok(out);
            }
            if let Some(e) = Entity::at(es, index) {
                if name.is_empty() || e.designer() == name || e.class() == name {
                    out.push(e);
                }
            }
        }
    }
    Ok(out)
}

/// A field of an entity, read by the schema's type.
pub fn get(e: &Entity, class: &str, name: &str) -> Result<Vec<Value>, String> {
    let c = e.schema_class().ok_or_else(|| format!("{} is not in the server's schema", e.class()))?;
    if !c.is(class, 0) {
        return Err(format!("entity {} is a {}, not a {class}", e.index, e.class()));
    }
    let f = field("server.dll", class, name)?;
    let a = e.instance + f.offset as usize;
    let bad = || format!("{class}::{name}: unreadable");
    Ok(match f.ty.as_str() {
        "float32" | "GameTime_t" => vec![Value::Float(f64::from(f32_at(a).ok_or_else(bad)?))],
        "bool" => vec![Value::Bool(u8_at(a).ok_or_else(bad)? != 0)],
        "int8" => vec![Value::Int(i64::from(u8_at(a).ok_or_else(bad)? as i8))],
        "uint8" => vec![Value::Int(i64::from(u8_at(a).ok_or_else(bad)?))],
        "int16" => vec![Value::Int(i64::from(u16_at(a).ok_or_else(bad)? as i16))],
        "uint16" => vec![Value::Int(i64::from(u16_at(a).ok_or_else(bad)?))],
        "int32" | "GameTick_t" => vec![Value::Int(i64::from(u32_at(a).ok_or_else(bad)? as i32))],
        "uint32" => vec![Value::Int(i64::from(u32_at(a).ok_or_else(bad)?))],
        "int64" | "uint64" => vec![Value::Int(q(a).ok_or_else(bad)? as i64)],
        "Vector" | "QAngle" | "VectorWS" => (0..3).map(|i| f32_at(a + i * 4).map(|v| Value::Float(f64::from(v))).ok_or_else(bad)).collect::<Result<_, _>>()?,
        "Color" => (0..4).map(|i| u8_at(a + i).map(|v| Value::Int(i64::from(v))).ok_or_else(bad)).collect::<Result<_, _>>()?,
        "CUtlSymbolLarge" | "CUtlString" => vec![Value::Str(q(a).and_then(cstr).unwrap_or_default())],
        t if t.starts_with("CHandle<") => vec![Value::Int(i64::from(u32_at(a).ok_or_else(bad)?))],
        t if t.starts_with("char[") => vec![Value::Str(cstr(a).unwrap_or_default())],
        t => return Err(format!("{class}::{name} is a {t}: not a type cs2-lib reads")),
    })
}

/// The buttons a player holds now: CBasePlayerPawn::m_pMovementServices (a
/// CPlayer_MovementServices by RTTI), its m_nButtons, CInButtonState::m_pButtonStates[0]. The bits
/// are the game's IN_ flags (IN_JUMP 1<<1, IN_DUCK 1<<2, IN_FORWARD 1<<3, IN_BACK 1<<4, IN_USE
/// 1<<5, IN_MOVELEFT 1<<9, IN_MOVERIGHT 1<<10, IN_SPEED 1<<16).
pub fn buttons(e: &Entity) -> Result<u64, String> {
    let c = e.schema_class().ok_or_else(|| format!("{} is not in the server's schema", e.class()))?;
    if !c.is("CBasePlayerPawn", 0) {
        return Err(format!("entity {} is a {}, not a player's pawn", e.index, e.class()));
    }
    let ms = field("server.dll", "CBasePlayerPawn", "m_pMovementServices")?.offset as usize;
    let p = q(e.instance + ms).filter(|&p| p != 0).ok_or("buttons: the pawn has no movement services")?;
    if !rtti(p).is_some_and(|r| r.contains("MovementServices")) {
        return Err("buttons: m_pMovementServices is not a movement service (build changed?)".into());
    }
    let nb = field("server.dll", "CPlayer_MovementServices", "m_nButtons")?.offset as usize;
    let st = field("server.dll", "CInButtonState", "m_pButtonStates")?.offset as usize;
    q(p + nb + st).map(|v| v as u64).ok_or_else(|| "buttons: unreadable".into())
}

// ---- the entity API the game binds for its scripts ----

/// A binding entry: full name at +0x00, the function the script engine calls at +0x48, called
/// with (_, _, _, _, args) where args[1] points to the entity's handle and args[2..] to the
/// arguments (read from the stubs of SetModel, SetRenderColor, SetBodyGroupValue).
const BINDING_STUB: usize = 0x48;

static STUBS: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);

fn find_string(img: &[u8], s: &str) -> Vec<usize> {
    let needle: Vec<u8> = s.bytes().chain(Some(0)).collect();
    img.windows(needle.len()).enumerate().filter(|(i, w)| *w == &needle[..] && (*i == 0 || img[i - 1] == 0)).map(|(i, _)| i).collect()
}

fn find_pointer(img: &[u8], value: usize) -> Vec<usize> {
    let v = value.to_le_bytes();
    (0..img.len().saturating_sub(8)).step_by(8).filter(|&i| img[i..i + 8] == v).collect()
}

/// The stub the game's script engine calls for `full_name` ("CBaseModelEntity_API::SetModel").
fn binding(full_name: &str) -> Result<usize, String> {
    if let Some(&s) = STUBS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).get(full_name) {
        return Ok(s);
    }
    let (base, img) = image("server.dll").ok_or("server.dll not loaded")?;
    let names = find_string(&img, full_name);
    let [name] = names[..] else { return Err(format!("{full_name}: {} copies of the name in server.dll, not one", names.len())) };
    let entries = find_pointer(&img, base + name);
    let [entry] = entries[..] else { return Err(format!("{full_name}: {} binding entries, not one", entries.len())) };
    let stub = q(base + entry + BINDING_STUB).ok_or("binding unreadable")?;
    if stub < base || stub >= base + img.len() {
        return Err(format!("{full_name}: the binding's function is outside server.dll"));
    }
    // The stub looks its entity up first: `mov rdx, [reg+8]` (the handle's pointer) near its start.
    let code = &img[stub - base..(stub - base + 0x30).min(img.len())];
    if !code.windows(4).any(|w| w[0] == 0x48 && w[1] == 0x8B && matches!(w[2], 0x52 | 0x53 | 0x56 | 0x57) && w[3] == 0x08) {
        return Err(format!("{full_name}: the binding's code is not the shape checked (build changed?)"));
    }
    STUBS.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(full_name.to_string(), stub);
    Ok(stub)
}

/// Calls a binding with the entity and argument pointers; 0 when done, -2 when the game says
/// the entity is not one the function takes.
///
/// # Safety
/// On the game's thread; each argument pointer of the type the binding reads.
unsafe fn call_binding(stub: usize, handle: u32, args: &[*const c_void]) -> i32 {
    let mut block = [0usize; 8];
    block[1] = &handle as *const u32 as usize;
    for (i, a) in args.iter().enumerate().take(6) {
        block[2 + i] = *a as usize;
    }
    let f: unsafe extern "C" fn(usize, usize, usize, usize, *const usize, usize) -> i32 = std::mem::transmute(stub);
    f(0, 0, 0, 0, block.as_ptr(), 0)
}

/// The native function behind the script binding `CreateByClassname`: it creates an entity
/// of a class and spawns it. Found from the binding's registration (the code that loads the
/// name, then stores the function at +0x40 of the descriptor: `lea rcx, [rip+d32]`,
/// `mov [rdx+0x40], rcx`), checked by its own guard, which loads "Attempting to create an
/// entity too early..." first thing.
fn create_fn() -> Result<usize, String> {
    static FOUND: AtomicUsize = AtomicUsize::new(0);
    let known = FOUND.load(Ordering::Relaxed);
    if known != 0 {
        return Ok(known);
    }
    let (base, img) = image("server.dll").ok_or("server.dll not loaded")?;
    let names = find_string(&img, "CreateByClassname");
    let [name] = names[..] else { return Err(format!("CreateByClassname: {} copies of the name, not one", names.len())) };
    let refs: Vec<usize> = (0..img.len().saturating_sub(8))
        .filter(|&i| img[i] == 0x48 && img[i + 1] == 0x8D && img[i + 2] & 0xC7 == 0x05)
        .filter(|&i| (i as isize + 7 + i32::from_le_bytes(img[i + 3..i + 7].try_into().unwrap()) as isize) as usize == name)
        .collect();
    let [r] = refs[..] else { return Err(format!("CreateByClassname: {} registrations, not one", refs.len())) };
    let mut f = None;
    for i in r..(r + 0x100).min(img.len() - 11) {
        if img[i..i + 3] == [0x48, 0x8D, 0x0D] && img[i + 7..i + 11] == [0x48, 0x89, 0x4A, 0x40] {
            f = Some((i as isize + 7 + i32::from_le_bytes(img[i + 3..i + 7].try_into().unwrap()) as isize) as usize);
            break;
        }
    }
    let f = f.ok_or("CreateByClassname: the registration is not the shape checked")?;
    let guard = (f..(f + 0x40).min(img.len() - 7)).any(|i| {
        img[i] == 0x48 && img[i + 1] == 0x8D && img[i + 2] == 0x0D && {
            let t = (i as isize + 7 + i32::from_le_bytes(img[i + 3..i + 7].try_into().unwrap()) as isize) as usize;
            img.get(t..t + 40) == Some(b"Attempting to create an entity too early")
        }
    });
    if !guard {
        return Err("CreateByClassname: the function found does not start with the game's guard".into());
    }
    FOUND.store(base + f, Ordering::Relaxed);
    Ok(base + f)
}

/// Creates and spawns an entity of `class` ("prop_dynamic"), on the game's thread; its handle.
pub fn spawn(class: &str) -> Result<u32, String> {
    if !ON_GAME_THREAD.with(Cell::get) {
        return Err("spawn: only inside a tick function (on_tick), on the game's thread".into());
    }
    let f = create_fn()?;
    let c = CString::new(class).map_err(|_| "class name with a NUL")?;
    let before: std::collections::HashSet<u32> = find(class, usize::MAX, 0)?.into_iter().map(|e| e.handle).collect();
    // SAFETY: on the game's thread; the function reads only its second argument (the name).
    let f: unsafe extern "C" fn(usize, *const i8) -> usize = unsafe { std::mem::transmute(f) };
    unsafe { f(0, c.as_ptr()) };
    let new: Vec<u32> = find(class, usize::MAX, 0)?.into_iter().map(|e| e.handle).filter(|h| !before.contains(h)).collect();
    match new[..] {
        [h] => Ok(h),
        [] => Err(format!("spawn: the game made no {class}")),
        _ => Err(format!("spawn: {} new {class}, not one", new.len())),
    }
}

/// What the game's script function `SetPhysAngularVelocity` does, in two pieces: the function
/// that gives an entity's physics body (called with the entity and 0), and the slot of the
/// body's own SetAngularVelocity. Found from the script function's registration (the code that
/// loads the name "Script_SetPhysAngularVelocity", then stores the native function just before
/// asking the script system to register it: `lea rax, [rip+d32]`, `mov [rip+d32], rax`,
/// `mov rax, [rcx]`, `mov r8, [rax+0xC0]`), checked by its shape: it gets the body with
/// `xor edx, edx; mov rcx, rbx; call` and sets the spin with `call [r8+slot]`.
fn spin_fns() -> Result<(usize, usize), String> {
    static FOUND: Mutex<Option<(usize, usize)>> = Mutex::new(None);
    if let Some(f) = *FOUND.lock().unwrap_or_else(|e| e.into_inner()) {
        return Ok(f);
    }
    let (base, img) = image("server.dll").ok_or("server.dll not loaded")?;
    let rel = |i: usize| (i as isize + 7 + i32::from_le_bytes(img[i + 3..i + 7].try_into().unwrap()) as isize) as usize;
    let names = find_string(&img, "Script_SetPhysAngularVelocity");
    let [name] = names[..] else { return Err(format!("SetPhysAngularVelocity: {} copies of the name, not one", names.len())) };
    let refs: Vec<usize> = (0..img.len().saturating_sub(8))
        .filter(|&i| img[i] == 0x48 && img[i + 1] == 0x8D && img[i + 2] & 0xC7 == 0x05 && rel(i) == name)
        .collect();
    let [r] = refs[..] else { return Err(format!("SetPhysAngularVelocity: {} registrations, not one", refs.len())) };
    let tail = [0x48, 0x8B, 0x01, 0x4C, 0x8B, 0x80, 0xC0, 0x00, 0x00, 0x00];
    let mut native = None;
    for i in r..(r + 0x100).min(img.len() - 24) {
        if img[i..i + 3] == [0x48, 0x8D, 0x05] && img[i + 7..i + 10] == [0x48, 0x89, 0x05] && img[i + 14..i + 24] == tail {
            native = Some(rel(i));
            break;
        }
    }
    let native = native.ok_or("SetPhysAngularVelocity: the registration is not the shape checked")?;
    let code = img.get(native..native + 0xA0).ok_or("SetPhysAngularVelocity: the function is outside server.dll")?;
    let mut get_phys = None;
    for i in 0..code.len() - 10 {
        if code[i..i + 6] == [0x33, 0xD2, 0x48, 0x8B, 0xCB, 0xE8] {
            get_phys = Some((native + i + 10) as isize + i32::from_le_bytes(code[i + 6..i + 10].try_into().unwrap()) as isize);
            break;
        }
    }
    let mut slot = None;
    for i in 0..code.len() - 7 {
        if code[i..i + 3] == [0x41, 0xFF, 0x90] {
            slot = Some(u32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap()) as usize);
            break;
        }
    }
    let (Some(g), Some(slot)) = (get_phys, slot) else {
        return Err("SetPhysAngularVelocity: the function is not the shape checked (build changed?)".into());
    };
    if g < 0 || g as usize >= img.len() || slot % 8 != 0 || slot > 0x1000 {
        return Err("SetPhysAngularVelocity: what was read does not hold together".into());
    }
    let found = (base + g as usize, slot);
    *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
    Ok(found)
}

/// What the game's script function `GetPhysVelocity` reads: the slot of the physics body's own
/// GetVelocity(out). Found from the script function's registration (the name loaded, then the
/// native stored: `lea rax, [rip+d32]`, `mov [rip+d32], rax`, and the script system asked
/// within 0x30 bytes: `mov rax, [rcx]`, `mov r8, [rax+0xC0]`), checked by its shape: it gets
/// the body as `SetPhysAngularVelocity` does (`mov rcx, rbx` ... `xor edx, edx; call`, the
/// same function) and reads with `mov r8, [rcx+slot]; mov rcx, rax; call r8`.
fn getter_slot(script: &str, found: &AtomicUsize) -> Result<usize, String> {
    let known = found.load(Ordering::Relaxed);
    if known == usize::MAX {
        return Err(format!("{script}: not found in this build (looked once)"));
    }
    if known != 0 {
        return Ok(known);
    }
    let r = find_getter_slot(script);
    found.store(*r.as_ref().unwrap_or(&usize::MAX), Ordering::Relaxed);
    r
}

fn find_getter_slot(script: &str) -> Result<usize, String> {
    let (get_phys, _) = spin_fns()?;
    let (base, img) = image("server.dll").ok_or("server.dll not loaded")?;
    let rel = |i: usize| (i as isize + 7 + i32::from_le_bytes(img[i + 3..i + 7].try_into().unwrap()) as isize) as usize;
    let names = find_string(&img, script);
    let [name] = names[..] else { return Err(format!("{script}: {} copies of the name, not one", names.len())) };
    let refs: Vec<usize> = (0..img.len().saturating_sub(8))
        .filter(|&i| img[i] == 0x48 && img[i + 1] == 0x8D && img[i + 2] & 0xC7 == 0x05 && rel(i) == name)
        .collect();
    let [r] = refs[..] else { return Err(format!("{script}: {} registrations, not one", refs.len())) };
    // The native: `lea rax, [rip+d32]`, stored by `mov [rip+d32], rax` a few instructions on
    // (other stores may come between), before the script system is asked (the tail).
    let tail = [0x48, 0x8B, 0x01, 0x4C, 0x8B, 0x80, 0xC0, 0x00, 0x00, 0x00];
    let mut native = None;
    for i in r..(r + 0x100).min(img.len() - 0x60) {
        if img[i..i + 3] == [0x48, 0x8D, 0x05]
            && (i + 7..i + 0x20).any(|j| img[j..j + 3] == [0x48, 0x89, 0x05])
            && (i + 14..i + 0x40).any(|j| img[j..j + 10] == tail)
        {
            native = Some(rel(i));
            break;
        }
    }
    let native = native.ok_or_else(|| format!("{script}: the registration is not the shape checked"))?;
    let code = img.get(native..native + 0x100).ok_or_else(|| format!("{script}: the function is outside server.dll"))?;
    // The body, from the same function as SetPhysAngularVelocity's: `xor edx, edx`, perhaps
    // `mov rcx, rbx`, then the call.
    let call = (0..code.len() - 10)
        .find_map(|i| match code[i..i + 3] {
            [0x33, 0xD2, 0xE8] => Some(i + 2),
            _ if code[i..i + 6] == [0x33, 0xD2, 0x48, 0x8B, 0xCB, 0xE8] => Some(i + 5),
            _ => None,
        })
        .ok_or_else(|| format!("{script}: no body asked for"))?;
    let target = (native + call + 5) as isize + i32::from_le_bytes(code[call + 1..call + 5].try_into().unwrap()) as isize;
    if (base as isize + target) as usize != get_phys {
        return Err(format!("{script}: it asks for the body some other way (build changed?)"));
    }
    let read = (call + 5..code.len() - 13)
        .find(|&i| code[i..i + 3] == [0x4C, 0x8B, 0x81] && code[i + 7..i + 13] == [0x48, 0x8B, 0xC8, 0x41, 0xFF, 0xD0])
        .ok_or_else(|| format!("{script}: the read is not the shape checked"))?;
    let slot = u32::from_le_bytes(code[read + 3..read + 7].try_into().unwrap()) as usize;
    if slot % 8 != 0 || slot > 0x1000 {
        return Err(format!("{script}: what was read does not hold together"));
    }
    Ok(slot)
}

/// The velocity of an entity's physics body, as the physics has it (on the game's thread).
pub fn phys_velocity(handle: u32) -> Result<[f32; 3], String> {
    body_vector(handle, "Script_GetPhysVelocity", "phys_velocity")
}

/// A physics prop's spin (angular velocity, world axes) as the physics has it: what the game's
/// script function `GetPhysAngularVelocity` reads. On the game's thread only.
pub fn phys_spin(handle: u32) -> Result<[f32; 3], String> {
    body_vector(handle, "Script_GetPhysAngularVelocity", "phys_spin")
}

fn body_vector(handle: u32, script: &'static str, what: &str) -> Result<[f32; 3], String> {
    if !ON_GAME_THREAD.with(Cell::get) {
        return Err(format!("{what}: only in a tick function (on the game's thread)"));
    }
    let e = Entity::get(handle).ok_or_else(|| format!("{what}: the entity is gone"))?;
    let (get_phys, _) = spin_fns()?;
    static VELOCITY: AtomicUsize = AtomicUsize::new(0);
    static SPIN: AtomicUsize = AtomicUsize::new(0);
    let slot = getter_slot(script, if script.contains("Angular") { &SPIN } else { &VELOCITY })?;
    // SAFETY: on the game's thread; the functions were found and checked above.
    unsafe {
        let get_phys: unsafe extern "C" fn(usize, u32) -> usize = std::mem::transmute(get_phys);
        let body = get_phys(e.instance, 0);
        if body == 0 {
            return Err(format!("{what}: no physics body (not a physics prop?)"));
        }
        let f = q(q(body).ok_or("physics body unreadable")? + slot).ok_or("physics body unreadable")?;
        let f: unsafe extern "C" fn(usize, *mut [f32; 4]) = std::mem::transmute(f);
        let mut out = [0f32; 4];
        f(body, &mut out);
        Ok([out[0], out[1], out[2]])
    }
}

/// The vtable offset of the entity's Teleport(origin, angles, velocity), read from
/// `CBaseEntity_API::TeleportToPoint`: it zeroes r8 and r9 (no angles, no velocity), then
/// `mov rax, [rcx]` and `call [rax+d32]`.
fn teleport_slot() -> Result<usize, String> {
    static FOUND: AtomicUsize = AtomicUsize::new(0);
    let known = FOUND.load(Ordering::Relaxed);
    if known != 0 {
        return Ok(known);
    }
    let stub = binding("CBaseEntity_API::TeleportToPoint")?;
    let code = read(stub, 0x60).ok_or("TeleportToPoint's binding unreadable")?;
    let zeroes = code.windows(3).any(|w| w == [0x45, 0x33, 0xC9]) && code.windows(3).any(|w| w == [0x45, 0x33, 0xC0]);
    for i in 0..code.len() - 9 {
        if zeroes && code[i..i + 3] == [0x48, 0x8B, 0x01] && code[i + 3..i + 5] == [0xFF, 0x90] {
            let off = u32::from_le_bytes(code[i + 5..i + 9].try_into().unwrap()) as usize;
            if off % 8 == 0 && off < 0x2000 {
                FOUND.store(off, Ordering::Relaxed);
                return Ok(off);
            }
        }
    }
    Err("TeleportToPoint's binding is not the shape checked (build changed?)".into())
}

/// The resource type of `handle`, asked the way SetModel's binding asks it: in its code,
/// `mov rcx, [rip+d32]` (the resource system), `mov rdx, rbx`, `mov rax, [rcx]`,
/// `call [rax+d8]`, then `cmp rax, 'vmdl'`.
///
/// # Safety
/// `handle` must be a resource handle the game holds (read from a live entity).
unsafe fn model_type(stub: usize, handle: usize) -> Result<[u8; 4], String> {
    let code = read(stub, 0x80).ok_or("SetModel's binding unreadable")?;
    for i in 0..code.len() - 22 {
        let c = &code[i..];
        if c[..3] == [0x48, 0x8B, 0x0D] && c[7..13] == [0x48, 0x8B, 0xD3, 0x48, 0x8B, 0x01] && c[13..15] == [0xFF, 0x50] && c[16..18] == [0x48, 0x3D] {
            let d = i32::from_le_bytes(c[3..7].try_into().unwrap()) as isize;
            let system = q((stub + i + 7).wrapping_add_signed(d)).ok_or("resource system unreadable")?;
            let slot = c[15] as usize;
            let want = u32::from_le_bytes(c[18..22].try_into().unwrap());
            if &want.to_le_bytes() != b"vmdl" {
                break;
            }
            let f = q(q(system).ok_or("resource system unreadable")? + slot).ok_or("resource system unreadable")?;
            let f: unsafe extern "C" fn(usize, usize) -> u64 = std::mem::transmute(f);
            return Ok((f(system, handle) as u32).to_le_bytes());
        }
    }
    Err("SetModel's binding is not the shape checked (build changed?)".into())
}

/// The native function `CBaseEntity_SharedAPI::SetScale` calls, and the entity offset of the
/// scene node it gives it: read from the binding's code, `mov rcx, [rdi+disp32]` then
/// `call rel32` (the scale in xmm1).
fn scale_fn() -> Result<(usize, usize), String> {
    static FOUND: Mutex<Option<(usize, usize)>> = Mutex::new(None);
    if let Some(f) = *FOUND.lock().unwrap_or_else(|e| e.into_inner()) {
        return Ok(f);
    }
    let stub = binding("CBaseEntity_SharedAPI::SetScale")?;
    let code = read(stub, 0xa0).ok_or("SetScale's binding unreadable")?;
    for i in 0..code.len() - 12 {
        // 48 8B 8F d32 (mov rcx, [rdi+d32]) ; E8 r32 (call)
        if code[i..i + 3] == [0x48, 0x8B, 0x8F] && code[i + 7] == 0xE8 {
            let off = u32::from_le_bytes(code[i + 3..i + 7].try_into().unwrap()) as usize;
            let rel = i32::from_le_bytes(code[i + 8..i + 12].try_into().unwrap()) as isize;
            let f = (stub + i + 12).wrapping_add_signed(rel);
            let (base, size) = module_range("server.dll").ok_or("server.dll not loaded")?;
            if f < base || f >= base + size || off > 0x4000 {
                break;
            }
            *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some((f, off));
            return Ok((f, off));
        }
    }
    Err("SetScale's binding is not the shape checked (build changed?)".into())
}

/// A change to an entity, made on the game's thread.
#[derive(Clone, Debug)]
pub enum Change {
    Scale(f32),
    /// The model of another entity (its resource handle, CModelState::m_hModel).
    ModelFrom(u32),
    Color([u8; 4]),
    /// Where it goes, and optionally how it is turned (pitch, yaw, roll) and how fast it moves.
    Teleport(Option<[f32; 3]>, Option<[f32; 3]>, Option<[f32; 3]>),
    BodyGroup(String, i32),
    /// Its render alpha, 0 (unseen) to 255.
    Alpha(u8),
    /// A physics body's spin (its angular velocity, world axes), as the body takes it.
    Spin([f32; 3]),
}

/// # Safety
/// On the game's thread (inside the tick).
unsafe fn apply(handle: u32, change: &Change) -> Result<(), String> {
    let e = Entity::get(handle).ok_or("the entity is gone")?;
    let r = match change {
        Change::Scale(s) => {
            let (f, _) = scale_fn()?;
            let node = e.node().ok_or("no scene node (or not the entity's own)")?;
            let f: unsafe extern "C" fn(usize, f32, f32) = std::mem::transmute(f);
            f(node, *s, *s);
            0
        }
        Change::ModelFrom(source) => {
            let from = Entity::get(*source).ok_or("the model's source entity is gone")?;
            let model = from.model_handle().ok_or("the source has no model")?;
            let stub = binding("CBaseModelEntity_API::SetModel")?;
            // The binding checks the handle's resource type and, if it is not a model, sets
            // none (the entity vanishes): the same check first, so that never happens.
            if model_type(stub, model)? != *b"vmdl" {
                return Err("the source's model handle is not a model resource".into());
            }
            call_binding(stub, handle, &[&model as *const usize as *const c_void])
        }
        Change::Teleport(origin, angles, velocity) => {
            let slot = teleport_slot()?;
            let f = q(q(e.instance).ok_or("entity unreadable")? + slot).ok_or("entity unreadable")?;
            let f: unsafe extern "C" fn(usize, *const [f32; 3], *const [f32; 3], *const [f32; 3]) = std::mem::transmute(f);
            let opt = |v: &Option<[f32; 3]>| v.as_ref().map_or(std::ptr::null(), |v| v as *const [f32; 3]);
            f(e.instance, opt(origin), opt(angles), opt(velocity));
            0
        }
        Change::Color(rgba) => {
            let packed = u32::from_le_bytes(*rgba);
            call_binding(binding("CBaseModelEntity_API::SetRenderColor")?, handle, &[&packed as *const u32 as *const c_void])
        }
        Change::BodyGroup(group, value) => {
            let c = CString::new(group.as_str()).map_err(|_| "body group with a NUL")?;
            let p = c.as_ptr();
            call_binding(binding("CBaseModelEntity_API::SetBodyGroupValue")?, handle, &[&p as *const _ as *const c_void, value as *const i32 as *const c_void])
        }
        Change::Alpha(a) => {
            // SetRenderAlpha's binding reads an int from its argument and clamps it to 0..255.
            let v = i32::from(*a);
            call_binding(binding("CBaseModelEntity_API::SetRenderAlpha")?, handle, &[&v as *const i32 as *const c_void])
        }
        Change::Spin(w) => {
            let (get_phys, slot) = spin_fns()?;
            let get_phys: unsafe extern "C" fn(usize, u32) -> usize = std::mem::transmute(get_phys);
            let body = get_phys(e.instance, 0);
            if body == 0 {
                return Err("no physics body (not a physics prop?)".into());
            }
            let f = q(q(body).ok_or("physics body unreadable")? + slot).ok_or("physics body unreadable")?;
            let f: unsafe extern "C" fn(usize, *const [f32; 4]) = std::mem::transmute(f);
            let w = [w[0], w[1], w[2], 0f32];
            f(body, &w);
            0
        }
    };
    match r {
        0 => Ok(()),
        -2 => Err(format!("the game refuses {change:?} on a {} (not a model entity?)", e.class())),
        n => Err(format!("the game answered {n}")),
    }
}

// ---- the tick: CSource2Server::GameFrame ----

static ORIGINAL_FRAME: AtomicUsize = AtomicUsize::new(0);
static TICK: AtomicU64 = AtomicU64::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);
static IN_FRAME: AtomicUsize = AtomicUsize::new(0);
static TICKERS: Mutex<Vec<(u64, Function)>> = Mutex::new(Vec::new());
static QUEUE: Mutex<Vec<(u32, Change)>> = Mutex::new(Vec::new());
static ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

thread_local! {
    static ON_GAME_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// The slot of `Source2Server001` whose code loads the label "CSource2Server::GameFrame"
/// (`lea reg, [rip+d32]`) in its own first 0x100 bytes; exactly one must.
fn game_frame_slot(obj: usize) -> Result<usize, String> {
    let vt = q(obj).ok_or("Source2Server001 unreadable")?;
    let mut found = Vec::new();
    for i in 0..96 {
        let Some(f) = q(vt + i * 8) else { break };
        let Some(mut code) = read(f, 0x100) else { continue };
        // Only this function: up to its end (`ret` or `int3` followed by int3 padding), so a
        // short function does not lend the label of the one after it.
        if let Some(end) = code.windows(2).position(|w| matches!(w, [0xC3 | 0xCC, 0xCC])) {
            code.truncate(end + 1);
        }
        if code.len() < 8 {
            continue;
        }
        for j in 0..code.len() - 7 {
            if matches!(code[j], 0x48 | 0x4C) && code[j + 1] == 0x8D && code[j + 2] & 0xC7 == 0x05 {
                let d = i32::from_le_bytes(code[j + 3..j + 7].try_into().unwrap()) as isize;
                if cstr((f + j + 7).wrapping_add_signed(d)).as_deref() == Some("CSource2Server::GameFrame") {
                    found.push(i);
                    break;
                }
            }
        }
    }
    match found[..] {
        [i] => Ok(i),
        _ => Err(format!("GameFrame: {} slots name it, not one", found.len())),
    }
}

unsafe extern "C" fn game_frame(this: usize, simulating: u8, first: u8, last: u8) {
    let original: unsafe extern "C" fn(usize, u8, u8, u8) = std::mem::transmute(ORIGINAL_FRAME.load(Ordering::Acquire));
    original(this, simulating, first, last);
    if STOPPING.load(Ordering::Acquire) {
        return;
    }
    IN_FRAME.fetch_add(1, Ordering::AcqRel);
    ON_GAME_THREAD.with(|c| c.set(true));
    guard("cs2-lib tick", || {
        let n = TICK.fetch_add(1, Ordering::Relaxed) + 1;
        let tickers = TICKERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for (h, f) in &tickers {
            if TICKERS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(x, _)| x == h) {
                // SAFETY: kept by its giver until released (its handle).
                f.call(&[Value::Int(n as i64)]);
            }
        }
        let queued = std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()));
        for (handle, c) in queued {
            if let Err(e) = apply(handle, &c) {
                let mut errs = ERRORS.lock().unwrap_or_else(|e| e.into_inner());
                if errs.len() < 32 {
                    errs.push(e);
                }
            }
        }
    });
    ON_GAME_THREAD.with(|c| c.set(false));
    IN_FRAME.fetch_sub(1, Ordering::AcqRel);
}

/// Hooks the tick; once, at load. The hook is the mod's: taken off at unload.
pub fn hook_tick(m: &'static Mod) -> Result<(), String> {
    let obj = interface("server.dll", "Source2Server001").ok_or("Source2Server001 not found (server.dll not loaded yet?)")?;
    if rtti(obj).as_deref() != Some("CSource2Server") {
        return Err("Source2Server001 is not a CSource2Server".into());
    }
    let slot = game_frame_slot(obj)?;
    // SAFETY: a live singleton; the slot checked above; the detour has GameFrame's arguments.
    let original = unsafe { m.hook_vtable(obj, slot, game_frame as *const () as usize) }?;
    ORIGINAL_FRAME.store(original, Ordering::Release);
    m.on_unload(|| {
        STOPPING.store(true, Ordering::Release);
        // Wait for a tick in progress to leave our code before the hook is taken off.
        for _ in 0..200 {
            if IN_FRAME.load(Ordering::Acquire) == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        TICKERS.lock().unwrap_or_else(|e| e.into_inner()).clear();
    });
    Ok(())
}

pub fn ticking() -> bool {
    ORIGINAL_FRAME.load(Ordering::Acquire) != 0
}

pub fn tick_count() -> u64 {
    TICK.load(Ordering::Relaxed)
}

pub fn on_tick(h: u64, f: Function) {
    TICKERS.lock().unwrap_or_else(|e| e.into_inner()).push((h, f));
}

pub fn off_tick(h: u64) -> bool {
    let mut t = TICKERS.lock().unwrap_or_else(|e| e.into_inner());
    let n = t.len();
    t.retain(|(x, _)| *x != h);
    t.len() != n
}

/// Makes `change` now when on the game's thread (inside a tick function), at the next tick
/// otherwise.
pub fn change(handle: u32, change: Change) -> Result<(), String> {
    if !ticking() {
        return Err("no tick (Source2Server001 was not hooked): changes are off".into());
    }
    if ON_GAME_THREAD.with(Cell::get) {
        // SAFETY: on the game's thread.
        unsafe { apply(handle, &change) }
    } else {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push((handle, change));
        Ok(())
    }
}

/// Errors of queued changes since the last call.
pub fn take_errors() -> Vec<String> {
    std::mem::take(&mut *ERRORS.lock().unwrap_or_else(|e| e.into_inner()))
}
