# Librairies de jeu (support officiel)

Un preset officiel `.tesa` peut apporter, en plus du réglage du jeu, une **librairie** : un
mod qui donne aux autres mods ce que tout mod de ce jeu refait sinon de son côté. Elle est
facultative à deux titres :

- un preset n'est pas obligé d'en avoir une ;
- installée, elle ne se charge que si un mod activé la demande (`requires = <id>` ou
  `recommends = <id>` dans son `manifest.txt`). Sans mod qui la demande, rien ne change.

## Dans le `.tesa`

Un dossier `library/` : son `manifest.txt` (un mod de `kind = backend`, `games` = l'id du
preset), son DLL, ses fichiers de données, et `dev/` : ce dont un mod a besoin pour s'en
servir (un fichier Rust, un en-tête C). La signature couvre tout. Règles :

- noms simples, 4 niveaux au plus, extensions txt, dll, h, rs, md, json, png, toml ;
- 8 Mio au plus pour un DLL, 1 Mio pour les autres fichiers, 16 Mio l'archive ;
- **la librairie n'est installée que depuis un preset officiel** (c'est du code qui tourne
  dans le jeu) : un preset non signé qui en apporte une est refusé, même « comme le vôtre ».

À l'import, elle va dans `%LOCALAPPDATA%\Tessera\libraries\<id>\`. Pour un jeu intégré à
Tessera (GTA V Enhanced), le preset officiel n'apporte que la librairie : le réglage intégré
reste tel quel. `tessera plan <jeu>` montre si elle se chargerait (`libraries/<id>`).

## GTA V Enhanced : `gta5-lib`

Build 1.0.1158.16 uniquement, mode histoire (BattlEye coupé par le réglage du jeu).

- **Une frame** : des fonctions appelées une fois par frame sur le thread des scripts du jeu,
  là où les natives peuvent être appelées.
- **Les natives par leur nom** (6 601, table `names-1158.16.txt` d'OpenV, MIT), appelées avec
  le contexte d'appel du jeu ; aussi par l'interface `natives.v1` du SDK.

Côté mod : `src/gta5.rs` (`tessera new mon-mod --game gta5-enhanced` le place).

```rust
mod gta5;

fn start(m: &'static Mod) -> Result<(), String> {
    let gta = gta5::Gta5::get(m)?;
    gta.on_frame(m, |f| {
        let moi = f.call("PLAYER_PED_ID", &[])?[0];
        let (x, y, z) = gta5::vector(&f.call("GET_ENTITY_COORDS", &[moi, gta5::bool(true)])?);
        Ok(())
    })
}
```

Comment la frame est obtenue (comme l'exemple `trainer`) : le handler d'une native dans la
table des natives du jeu (des données, pas du code) est remplacé par celui de la librairie,
qui appelle les fonctions des mods une fois par frame puis le handler du jeu. La native est un
réglage (`frame_native`) : GET_FRAME_TIME par défaut, GET_GAME_TIMER ou PLAYER_PED_ID au
choix. L'exemple `trainer` prend aussi GET_FRAME_TIME : les deux ne tournent pas ensemble.

## Counter-Strike 2 : `cs2-lib`

Seulement dans un jeu lancé avec `-insecure` (VAC coupé, pas de serveurs officiels) : du code
dans le jeu avec VAC actif ferait bannir le compte. Sans `-insecure`, la librairie reste
éteinte et les mods qui la demandent ne se chargent pas.

- **`create_interface(module, version)`** : la fonction `CreateInterface` que les DLL du jeu
  exportent (vérifié sur le jeu installé, décembre 2026 : engine2, schemasystem, client,
  tier0), appelée comme la déclare le Source SDK public. Exemples de versions présentes dans
  les DLL installés : `SchemaSystem_001`, `Source2EngineToClient001`, `Source2Client002`,
  `GameResourceServiceClientV001`. Ce que sont ces objets n'est pas documenté par Valve.
- **`module(nom)`** : où un DLL du jeu est chargé.
- **`console(commande)`** : une commande et ce qu'elle affiche, par VConsole2 (le jeu lancé
  avec `-tools`), le client de `tessera console`. Bloquant : depuis un thread du mod. Chaque
  appel ouvre une connexion et relit l'historique de la console : compter environ une
  demi-seconde.
- **`send(commande)`** et **`watch(fonction)`** (0.2) : une connexion à la console gardée
  ouverte, pour un mod qui réagit pendant la partie. `send` lance une commande sans attendre ;
  `watch` appelle la fonction avec chaque ligne que la console affiche, jusqu'à ce que son
  handle soit rendu (`unwatch`, ou l'arrêt du mod). Avec `log on` et `sv_logecho 1`, le
  journal du serveur passe par là : `"A<..><BOT><CT>" [x y z] killed "B<..>" ... with "ak47"`.
  Vérifié dans le jeu (décembre 2026, build 10955) : des commandes 20 fois par seconde
  (`getpos`) et leurs réponses suivent. Limite : le jeu ne répond qu'à un client de la console
  à la fois ; tant qu'un mod garde la connexion, `tessera console` n'obtient plus rien.

**Le jeu lui-même, dans sa mémoire (0.3).** Rien n'y est une adresse ou un décalage recopié
d'ailleurs : chaque pièce est trouvée à partir de ce que le jeu nomme, puis vérifiée par autre
chose qu'il dit (`libs/cs2/src/game.rs`). Si une vérification échoue sur un autre build, la
pièce reste éteinte et le journal dit laquelle.

- **`schema(module, classe, champ)`** : décalage et type d'un champ, donnés par le système de
  schémas du jeu (`SchemaSystem_001`). La portée doit être un `CSchemaSystemTypeScope` (RTTI),
  la classe rendue doit porter le nom demandé.
- **`find(nom)`, `entity(h)`, `get(h, classe, champ)`, `position(h)`, `model(h)`** : les
  entités du serveur, par leur handle. Le `CGameEntitySystem` est pris dans
  `GameResourceServiceServerV001` (engine2) quand son RTTI le dit et que son entité 0 est le
  monde (`CWorld`) ; une entité n'est prise que si son identité contient son handle et que son
  instance pointe vers cette identité, comme la recherche du jeu le vérifie. `get` lit selon
  le type du schéma et refuse une classe que l'entité n'est pas (ni par ses bases).
- **`on_tick(fonction)`** : appelée à chaque tick du serveur (64 par seconde), sur le thread du
  jeu. C'est `CSource2Server::GameFrame` : le slot de `Source2Server001` dont le code charge
  l'étiquette de profilage de ce nom (un seul doit le faire), accroché par la vtable (des
  données) et décroché au déchargement.
- **`set_scale`, `copy_model`, `set_color`, `set_bodygroup`** : les fonctions que le jeu lie
  pour ses propres scripts (`CBaseEntity_SharedAPI::SetScale`,
  `CBaseModelEntity_API::SetModel`, `SetRenderColor`, `SetBodyGroupValue`), trouvées par leur
  nom complet dans leur table de liaison et appelées avec le bloc d'arguments du jeu. Le moteur
  les réplique : tous les clients voient le changement. Hors d'un tick, le changement attend le
  tick suivant (`errors()` dit ceux qui ont échoué). `SetModel` prend la ressource modèle d'une
  autre entité (pas un chemin : c'est ce que la fonction du jeu reçoit), et son type est vérifié
  comme le fait la fonction du jeu avant l'appel, sinon elle effacerait le modèle.

- **`teleport(h, x, y, z, pitch, yaw, roll, vx, vy, vz)`** : le `Teleport` virtuel de
  l'entité, dont le slot est lu dans le code de `CBaseEntity_API::TeleportToPoint` (la fonction
  liée qui l'appelle sans angles ni vitesse). Chaque triplet peut être nil : une vitesse seule
  est une poussée, l'entité reste où elle est. La vitesse donnée permet aux clients de dessiner
  le mouvement entre deux ticks.
- **`spawn(classe)`** : la fonction native derrière `CreateByClassname` des scripts du jeu,
  trouvée par son enregistrement, vérifiée par son message d'erreur (« Attempting to create an
  entity too early… »). Elle crée et fait apparaître l'entité ; son handle est celui qui
  n'existait pas avant l'appel. Sur le thread du jeu seulement (dans `on_tick`).
- **`find(nom, max, depuis)`** : 64 handles au plus par appel ; `depuis` (un index d'entité)
  donne la page suivante.
- **`buttons(pion)`** (0.3.3) : les touches qu'un joueur tient (`IN_FORWARD` 8, `IN_BACK` 16,
  `IN_MOVELEFT` 512, `IN_MOVERIGHT` 1024, `IN_JUMP` 2, `IN_DUCK` 4, `IN_USE` 32…). Lues dans
  `m_pMovementServices` du pion (vérifié par son RTTI « MovementServices »), puis
  `m_nButtons.m_pButtonStates`, deux champs donnés par le schéma.
- **`angles(h)`** (0.3.3) : l'orientation absolue de l'entité (`CGameSceneNode::m_angAbsRotation`).
- **`set_alpha(h, alpha)`** (0.3.3) : `CBaseModelEntity_API::SetRenderAlpha`, 0 (invisible) à
  255. À noter : un joueur invisible et en noclip pousse quand même les objets physiques qu'il
  touche.

Vérifié dans le jeu (décembre 2026, build 10955, de_dust2) : neuf bots changés en poulets
géants par le modèle d'un poulet de la carte, les couleurs changées à chaque tick, la taille
d'un joueur suivant sa santé (`examples/cs2-demos/shapeshift`) ; une tornade de 48 débris
créés par `spawn` et déplacés à 64 Hz, qui soulève et projette les bots
(`examples/cs2-demos/tornado`) ; des voitures de la carte collées aux bots, volables ; la voiture qu'on conduit
roule sur une coque physique de l'addon (`prop_physics_create`), qui heurte les murs et suit le
sol, ses roues tournant et braquant (`examples/cs2-demos/traffic`).

Pas dans la librairie, faute de le savoir à coup sûr : un modèle donné par son chemin (le mod
`traffic` fait charger les siens par la commande `prop_dynamic_create`, puis les copie),
supprimer une entité. Un mod ne doit jamais attendre la console (`console`) pendant qu'un tick
peut l'appeler : le jeu attendrait le mod et le mod le jeu. `send` n'attend pas.

## Depuis n'importe quel langage

Chaque librairie publie aussi ses fonctions par leur nom (`call.<id>`, voir
[langages.md](langages.md)) : un mod Lua, WebAssembly, C ou Rust les appelle de la même
façon, et `describe` les liste. `gta5-lib` : `native`, `native_float`, `native_bool`,
`native_vector`, `native_string`, `native_raw`, `on_frame`, `off_frame`, `joaat`, `build`,
`as_float`. `cs2-lib` : `create_interface`, `module`, `console`, `send`, `watch`, `unwatch`, `schema`,
`find`, `entity`, `get`, `position`, `model`, `on_tick`, `off_tick`, `tick`, `set_scale`, `copy_model`, `teleport`, `spawn`,
`set_color`, `set_bodygroup`, `errors`.

Pour qu'une librairie soit utilisable depuis tous les langages, elle sert ses fonctions avec
`tessera_sdk::call::serve` : une fonction Rust qui reçoit le nom et les valeurs.

## Publier une librairie

Les sources sont dans `libs/<nom>/` (`src/`, `mod/manifest.txt` et ses données, `dev/`).
`scripts/publish-catalog.ps1 -Key <clé>` compile chaque librairie et la met dans le preset
dont l'id est dans son `games`, avant de signer.
