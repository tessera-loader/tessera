# Tessera: the universal mod loader for Windows games

**One mod loader for every Windows game.** Not a loader for one game or one engine:
Tessera loads mods into any 64-bit Windows game, Unity, Unreal, Source 2, RAGE or a home-made
engine alike, and a game is known to it by a few lines of data, not by code written for it.

[Download](https://github.com/tessera-loader/tessera/releases/latest) ·
[Website and official gamesets](https://tessera-loader.github.io/tessera/) ·
[Discord](https://discord.gg/b5K3XgPTrY): help, suggestions, bug reports, mods.

> Tessera is for games you own, in single-player. Issues, gamesets, mods or support requests
> for pirated, cracked or leaked builds are closed and removed, here and on the Discord.
>
> Tessera is an independent project, not affiliated with or endorsed by Rockstar Games,
> Take-Two Interactive, Valve or any other game publisher. Game names and trademarks belong to
> their owners and are used only to say which game a gameset or library is for.

## Why Tessera

- **Universal.** Any Windows game: a game is a gameset, a few lines of data (`profiles/*.txt`,
  or a `.tesa` file, signed when official) that say how to start it and what to watch for. No game, no build: `tessera run
  --exe Game.exe` works with nothing set up.
- **Every way to load.** Waits for the game and loads at start, pausing it until the mods are
  in; starts the game paused and loads before its first line of code (as SKSE and Reloaded-II
  do); loads on the first call of a chosen function (as Unity Doorstop and Ultimate ASI Loader
  time it); or a `version.dll` proxy in the game's folder, no injection at all (as MelonLoader,
  BepInEx and UE4SS do).
- **Any language.** Mods in Rust, C or C++ (DLLs), Lua 5.4, or WebAssembly (from any language
  that compiles to it). They all call the same game libraries, by the names of their functions.
- **Game libraries.** What every mod of a game would redo (the game's natives, its frame, its
  interfaces) is written once, in a library an official gameset brings: today `gta5-lib`
  (GTA V Enhanced) and `cs2-lib` (Counter-Strike 2).
- **Real dependency handling.** `requires`, `recommends`, `conflicts`, `breaks`, load order,
  version ranges as in Fabric, game-build gates, bundled mods; cycles and missing mods are
  reported, never loaded blindly.
- **Made for making mods.** `tessera new` starts a project, `tessera dev` rebuilds it and
  replaces it in the running game at each save, `tessera log -f` follows the host's log; byte
  patterns live in files, so a game update needs a new file, not a new build.
- **Safe by design.** Single-player only: refuses to load while the game's anti-cheat runs and
  closes the game if one starts after. Official gamesets are signed (Ed25519) and checked at
  every read; code from anything else (an unsigned gameset's library) is never installed
  without a warning. Crash reports name the mod suspected. A frozen game is never left behind.
- **A desktop app.** Pick the game, turn mods on, launch; install official gamesets from the
  catalog; share mods (`.mdts`), gamesets (`.tesa`) and libraries (`.lbts`); the Atelier has
  Claude write a mod or a library from a description.

## In this repository

- `tessera.exe`: the command line (wait, pause, load, resume; list and install mods).
- `tessera_host.dll`: loaded into the game; loads each mod and hands it the API.
- `crates/sdk` (Rust) and `sdk/tessera.h` (C/C++): what a mod gets.
- `examples/hello`: the smallest mod. The app ships it, built in: it is put back at each
  start (staying on or off as you left it) and shows a banner over the game once loaded.
- `libs/`: the game libraries official gamesets bring for mod makers (`gta5-lib`, `cs2-lib`),
  loaded only when a mod requires one (see [docs/libraries.md](docs/libraries.md)), and the
  runtimes that come with Tessera for mods that are not DLLs (`lua-lib`, `wasm-lib`).
- `profiles/*.txt`: the gamesets preinstalled with Tessera, as data (built into `tessera.exe`;
  your own in `%LOCALAPPDATA%\Tessera\profiles\`): GTA V Enhanced, GTA V Legacy, and Grand
  Theft Auto VI as planned, until its PC release. One you remove in the app is listed in
  `%LOCALAPPDATA%\Tessera\presets\removed.txt`; the catalog puts it back.
- `site/`: the website and the official gameset catalog, published on
  https://tessera-loader.github.io/tessera/ (see [docs/presets.md](docs/presets.md)).
- `crates/dummy-game` and `scripts/e2e.ps1`: an end-to-end test that needs no game.

The desktop app (gamesets, mods, launching, the Atelier) is built elsewhere; its builds,
with `tessera.exe`, the host, the runtimes and `hello`, are in this repository's
[Releases](https://github.com/tessera-loader/tessera/releases).

No game's code or files are in this repository. What is known of a game's build (where its
native table is, its natives' names) is data beside the mod or library that needs it, for that
build only.

## Making a mod

```powershell
tessera new my-mod [--game gta5-enhanced] [--lua | --wasm | --c]   # a project to start from
cd my-mod
tessera dev --factice                   # builds it, tries it in a stand-in game, log live
tessera dev                             # with the game started through Tessera: each change
                                        # saved is rebuilt and replaced in the running game
tessera log -f                          # the host's log, followed
tessera new my-lib --library            # a library: functions for other mods, by name
tessera new try-it --lua --uses my-lib  # a Lua mod that calls it
tessera libs [<id>]                     # the libraries installed, their functions, how to call them
tessera doc [<topic>]                   # the guides, built into tessera.exe (French)
tessera <command> --help                # one command's options
```

In the app, the Atelier has Claude write a Lua mod, a Rust mod or a library from a description,
with the installed libraries' functions in front of it.

A Rust mod is a start function and `tessera_sdk::mod_main!(start)`: the id comes from the
manifest, panics go to the log instead of crashing the game, and what the mod made through
`tessera_sdk::modkit::Mod` (hooks, threads, channels) is undone when it is replaced. Hooks:
`tessera_sdk::hook` (inline, import table, vtable or any pointer slot). Guide, in French:
[docs/premier-mod.md](docs/premier-mod.md).

A mod need not be a DLL: `entry = main.lua` is run by `lua-lib` (Lua 5.4) and
`entry = my_mod.wasm` by `wasm-lib` (WebAssembly, from any language that compiles to it). Both
runtimes come with Tessera and load only when such a mod is there. Every game library answers
calls by the names of its functions (`tessera_sdk::call`, `call.<id>`), so Lua, WebAssembly,
C and Rust mods reach it the same way. In French: [docs/langages.md](docs/langages.md).

## For developers: making a game library

A game library is the one place where code touches a game, so that mods (Lua, WebAssembly,
C, Rust) only call functions by name. Full guides, in French:
[docs/creer-une-librairie.md](docs/creer-une-librairie.md) and
[docs/libraries.md](docs/libraries.md).

### Layout

```
libs/<game>/
  Cargo.toml          a cdylib that depends on tessera-sdk
  src/lib.rs          the code: finds what it needs in the game, answers calls by name
  mod/manifest.txt    id = <game>-lib, kind = backend, games = <preset id>, entry = <dll>, builds = ...
  mod/describe.txt    one line per function: name(arguments) -> results : what it does
  mod/signatures/     <game>-<version>.txt: byte patterns, outside the code
  mod/*.txt           data the library reads (tables of names, offsets), with its licence
  dev/                what a mod needs to use it: <game>.rs, tessera_<game>.h
```

Start from `tessera new <game>-lib --library --game <preset id>`, try it with
`tessera dev --factice`, then call it from a test mod: `tessera new try-it --lua --uses <game>-lib`.

### What makes a library correct

- **Gated to the builds it knows.** `builds =` in the manifest lists the game versions it was
  made for: on any other build it is not loaded, instead of reading the wrong memory.
- **Patterns, not hard-coded addresses.** Code and data are found with byte patterns in
  `signatures/<game>-<version>.txt` (`name = 48 8B 05 ?? ?? ?? ?? | +3 | rip`, read with
  `m.signature("name")`), so a game update needs a new file, not a new build. Wildcard (`??`)
  every byte that is an address or an offset, keep each pattern short (16 to 32 bytes) and
  unique in the module, and fail with a clear message when one is not found.
- **Every call checked.** Arguments are read with `a.int(i)`, `a.str(i)`... (a clear error
  when one is missing or of the wrong type), an unknown function name is an `Err`, nothing
  panics into the game (`modkit::guard`), and a pointer read from the game is checked before
  it is followed.
- **The game's thread rules.** What must run on the game's own thread (natives, script calls,
  rendering) runs there, from a hook, once per frame; long or blocking work runs on a thread
  of the library (`m.thread`, `m.every`), never inside a frame.
- **Undone on unload.** Hooks go through `m.hook_inline`, `m.hook_import`, `m.hook_vtable`
  and `m.hook_slot`, so they are removed when the library stops; a function a mod handed in
  is kept with a handle and dropped in `release`.
- **Described.** Every function is in `describe.txt` with its arguments, results and limits
  (which thread, blocking or not); the same functions are in `dev/` for Rust and C.
- **Single-player only.** The preset blocks the game's anti-cheat processes; the library
  stays off in any mode it knows to be online (as `cs2-lib` without `-insecure`), and changes
  nothing the game sends to a server.
- **No game files.** Never ship the game's code, assets or decompiled source. Data known
  about a build (names, offsets) is fine when it is yours or under a licence that allows it,
  with that licence beside it (as `gta5-lib` does with OpenV's MIT licence).

### Reverse-engineering toolbox

For finding what a library needs in a single-player game you own. Never use them on an
online mode or against an anti-cheat.

| What | Tools |
|---|---|
| Disassemble and decompile | [Ghidra](https://ghidra-sre.org/) (free), [IDA Free](https://hex-rays.com/ida-free), [Binary Ninja](https://binary.ninja/), [Cutter](https://cutter.re/) (rizin) |
| Debug the running game | [x64dbg](https://x64dbg.com/), [WinDbg](https://learn.microsoft.com/windows-hardware/drivers/debugger/) |
| Find values and structures in memory | [Cheat Engine](https://www.cheatengine.org/), [ReClass.NET](https://github.com/ReClassNET/ReClass.NET) |
| Make byte patterns | the SigMaker plugins for IDA and x64dbg, the makesig scripts for Ghidra |
| Look inside an exe or a DLL | [PE-bear](https://github.com/hasherezade/pe-bear), [Detect It Easy](https://github.com/horsicq/Detect-It-Easy), [Dependencies](https://github.com/lucasg/Dependencies), `dumpbin /exports` |
| Watch a process | [System Informer](https://systeminformer.sourceforge.io/), [Process Monitor](https://learn.microsoft.com/sysinternals/downloads/procmon), [API Monitor](http://www.rohitab.com/apimonitor) |
| Trace calls live | [Frida](https://frida.re/) |
| .NET and Unity (Mono) | [dnSpyEx](https://github.com/dnSpyEx/dnSpy), [ILSpy](https://github.com/icsharpcode/ILSpy) |
| Unity (IL2CPP) | [Il2CppDumper](https://github.com/Perfare/Il2CppDumper), [Cpp2IL](https://github.com/SamboyCoding/Cpp2IL) |
| Unreal Engine | [UE4SS](https://github.com/UE4SS-RE/RE-UE4SS) (live view, header dump), [Dumper-7](https://github.com/Encryqed/Dumper-7) |
| RAGE (GTA V) | the native database [nativedb.dotindustries.dev](https://nativedb.dotindustries.dev/), the OpenV tables `gta5-lib` reads |
| Source 2 (CS2) | the public Source SDK headers, the `CreateInterface` exports, the schema system |

A method that works for most games:

1. Read the executable first: exports, imports, strings, and its version (`tessera verify <game>`).
2. Find the function or table you need in a decompiler, then confirm it in the debugger, in the game.
3. Make a pattern for it, check it matches once in the module, put it in
   `signatures/<game>-<version>.txt` and resolve it at start with `m.signature`.
4. Wrap it in a function of the library, described in `describe.txt`, and call it from a Lua
   test mod (`tessera dev`) until it holds.
5. After a game update: start the library, read which signature is missing in the log
   (`tessera log`), add a signatures file for the new version and the version to `builds`.

### Making it official

A library reaches every player inside an official gameset (a `.tesa` signed by Tessera). Open
a pull request with `libs/<game>/` and its gameset in `presets/src/<gameset id>/`; once
reviewed, it is signed and published in the catalog by `scripts/publish-catalog.ps1` (see
[docs/presets.md](docs/presets.md)). Until then it works from your own mods folder, and the
app exports it as a `.lbts` to share by hand (official libraries are not exported). A library
is code that runs in the game: an unsigned `.tesa` that carries one installs without it, and
the app offers it apart, behind a warning. Questions while you make one: on the
[Discord](https://discord.gg/b5K3XgPTrY).

## Build

```powershell
cargo build --release
```

## Use

```powershell
tessera install examples\hello\mod      # after copying target\release\hello.dll into it
                                        # (the app installs hello itself, at each start)
tessera preset import cs2.tesa          # installs a gameset; one not official only with --as-mine,
                                        # and without its library
tessera list
tessera launch gta5-enhanced            # starts GTA V story mode (-nobattleye) and loads the mods
tessera run gta5-enhanced               # or: waits, then start the game yourself
tessera run --exe Game.exe --game mygame --block AntiCheat.exe
tessera profiles                        # games known, supported or planned
tessera verify gta5-enhanced            # the executable's version and signer, and the profile's verdict
tessera check examples\hello\mod        # a mod's manifest as the host reads it
tessera plan gta5-enhanced              # which installed mods would load, in what order, and why not
tessera start D:\Games\Game.exe          # starts the game paused, loads the mods before its first line
tessera proxy install mygame            # version.dll in the game's folder: mods without tessera.exe
tessera crashes                         # the latest crash reports, with the mod suspected
tessera new / dev / log                 # making mods: see "Making a mod" above
```

Ways to load, besides waiting for the game:

- `tessera start <Game.exe>`, or `launch = suspended` in a profile: Tessera starts the
  executable itself, paused, and the mods are in before the game runs a single line of its
  code (as SKSE and Reloaded-II do). Not for a game that must go through its launcher.
- `load_at = <dll>!<function>` in a profile (or `--load-at`): the mods load the first time the
  game calls that imported function (as Unity Doorstop and Ultimate ASI Loader time it).
- `tessera proxy install <profile>`: Tessera's `version.dll` in the game's folder; Windows loads
  it into the game at every start, no injection, no administrator rights (as MelonLoader,
  BepInEx and UE4SS do). Refused for a profile with an anti-cheat or a game that needs a switch
  such as `-insecure`, since the DLL loads on online starts too. `tessera proxy remove` undoes it.

When the game crashes, the host writes `bin\crashes\crash-<time>.txt` (the exception, the
module it happened in, the mods found on the crashing thread's stack) and a minidump. A game
that installs its own crash handler after the host replaces it: then nothing is written.

A profile can gate the executable: `signer` (its Authenticode publisher must be this one)
and `builds` (its file version must be listed); `status = planned` refuses the profile
outright. GTA V's profiles have no gate and behave as before.

Single-player only. `tessera run` refuses to inject while an anti-cheat process of the profile
runs (for GTA V: BattlEye), so start the game with the anti-cheat turned off, in story mode
(`tessera launch` passes Rockstar's own `-nobattleye`). Once mods are loaded, the host keeps
watching: if an anti-cheat process starts after all, it closes the game at once, before the
anti-cheat can see the mods.

Mods live in `%LOCALAPPDATA%\Tessera\mods\<id>\`: a `manifest.txt` and the mod's DLL.
A folder starting with `_` is off. The host's log is `%LOCALAPPDATA%\Tessera\bin\tessera.log`.

```
id = hello
name = Hello
version = 0.1.0
games = *              # profile ids, comma-separated, or * for any game
entry = hello.dll
# optional:
builds = 1.0.1158.16   # game file versions it is made for (1.0.1158.* for all of them); default any
kind = backend         # loaded before every other mod (a game's backend)
requires = gta6-backend >=1.2, natives  # needed, loaded first; a version range is optional
recommends = minimap   # works better with it: a warning when missing
conflicts = old-hud    # known to clash: both load, with a warning
breaks = old-trainer <2  # cannot run beside it: this mod is not loaded while it is
reason.old-trainer = both patch the clock   # shown with the message about that mod
after = camera-tools   # loaded after it when it is there (before = ... too), without needing it
abi = 1                # the host ABI minor it needs
update_url = https://example.org/hello.json  # {"latest": "1.3.0", "homepage": "...", "notes": "..."}
setting.speed = float 1.0 0.1..10 : Player speed   # bool, int, float, choice a|b|c, text
```

Version ranges are written as in Fabric: `1.2.3`, `>=1.2`, `<2`, `^1.2` (same first number),
`~1.2` (same first two), `1.x`, `*`; conditions separated by spaces must all hold, `|` separates
alternatives. Two copies of one mod: the newest version loads. Mods a mod ships with it go in
its `bundled\` folder. A load-order cycle is reported and never loaded blindly.

`setting.*` lines become a form in the app; the values are kept in `settings.txt` in the mod's
folder and read with `tessera_sdk::settings::Settings::load(mod_dir)` (or as `key = value` lines
from C). Byte patterns can live outside the code, per game and game version, in
`signatures\<game>[-<version>].txt` (`name = 48 8B 05 ?? ?? ?? ?? | +3 | rip`), read with
`Api::signature(mod_dir, name)`: a game update then needs a new file, not a new build.

When Windows refuses a mod's DLL, the host's log says why: the error, a DLL built for 32-bit,
or the DLLs it needs that are nowhere to be found. The mod's own folder is searched for them.

A mod's DLL exports `tessera_mod_init(const TesseraApi*, const char* mod_dir)` and returns 0
when it is loaded. The game stays paused until every mod's init has returned (20 s at most),
so a mod can patch the game before it runs.

ABI 1.1 appends to the API (mods built for 1.0 are unaffected): the game's file version,
and an interface registry, through which a game's backend publishes tables such as
`natives.v1` (`crates/sdk/src/natives.rs`, `sdk/tessera.h`) for the other mods.
Mods are loaded with `LoadLibraryW`; why not from memory: `docs/in-memory-loading.md`.

Plugins run with the game's rights: install only mods you trust.

## Licence

MIT or Apache-2.0, at your choice. Data taken from others keeps its own licence, beside it
(`libs/gta5/mod/OPENV-LICENSE.txt`).

Not affiliated with Rockstar Games, Take-Two Interactive, Valve or any game publisher; their
names and trademarks belong to them.
