Counter-Strike 2 - official Tessera gameset

Starts the game with -insecure (VAC off: no official servers, offline and community servers
that allow it) and -tools (the console Tessera talks to). Mods are never loaded into a game
started without -insecure.

cs2-lib, the library for mod makers, loads only when a mod needs it (requires = cs2-lib):
CreateInterface of the game's DLLs, where they are loaded, the console and its output;
the server's entities (find, read their schema fields, position, angles, model), a hook on
the server tick, and changes made on that tick (spawn, teleport, scale, model, color, alpha,
physics props' velocity and spin).

Version 2: cs2-lib 0.3.6 (entities, tick hook, spawning and physics props). Version 1
brought cs2-lib 0.1.0 (interfaces, modules, console).

For mod makers: tessera new my-mod --game cs2
