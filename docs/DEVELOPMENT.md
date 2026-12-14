# datstrike: development notes

How datstrike is built, run, measured and deployed, milestone by milestone. The overview is in the [README](../README.md).

## Status

| Milestone | State |
|---|---|
| 1. Asset investigation | done: parsers in `crates/formats`, inventory in [`docs/ASSETS.md`](ASSETS.md) |
| 2. Rendering foundation | done: wgpu renderer (WebGPU, WebGL2 fallback), real de_dust2 with WAD textures, lightmaps, sky, PVS + frustum culling, free-fly camera |
| 3. FPS controller | done: shared `sim` crate with BSP hull traces and GoldSrc/CS-style movement on a fixed 64 Hz tick, interpolated rendering |
| 4. Models and sounds | done: skinned studio models (players with gait/aim layering, p_ weapons bone-merged, first-person viewmodels with draw/idle/shoot/reload), WebAudio with animation-event sounds, footsteps, jump/land |
| 5. Combat | done: data-driven weapons (CS 1.6 numbers) on the 64 Hz tick, spread/accuracy, recoil, ammo and reload, hitscan against MDL hitboxes with hitgroup damage, health, death and respawn, HUD |
| 6. Multiplayer | done: authoritative native server (WebSocket, 64 Hz tick, 32 Hz snapshots), shared simulation for client prediction with reconciliation, interpolated remote players, lag-compensated hitboxes, teams, scoreboard, kill feed, ping. See [`docs/PROTOCOL.md`](PROTOCOL.md) |
| 7. Website | done: menu (offline / join), server browser via `/api/servers`, settings, loading and pause screens; players bake their own game folder in the browser (no assets are hosted) |
| 8. Optimization and deployment | done: game data shipped zstd-compressed (4.9 MB) and loaded behind the menu, wasm-opt, solid players, no friendly fire, Docker image + Fly config, Vercel prebuilt deploy script |

## Assets (not in git)

The game data is proprietary and is **never committed to git** (see `.gitignore`). The project owner holds the rights to distribute it, so the two baked paks ship with the deployed site and the server image. To develop or deploy, put a copy under `assets/`:

```
assets/cs_dust.wad, assets/halflife.wad      map textures
assets/gfx/env/{des,snow,snowlake_}{up,dn,lf,rt,ft,bk}.tga   skyboxes (de_dust2, fy_snow, de_dust2_snow; cstrike/gfx/env)
assets/maps/dust2/de_dust2.{bsp,nav,res,txt}
assets/maps/fy_snow/fy_snow.bsp              the fy_snow room's map (textures embedded, plus halflife.wad)
assets/maps/dust2_snow/de_dust2_snow.bsp     the Jutalom room's second map (textures embedded)
assets/maps/dust2_{crancy,magyar,press}/de_dust2_*.bsp   bhop room maps (textures from the stock cstrike WADs incl. cs_bdog.wad, plus de_roid.wad; magyar's night sky in gfx/env)
assets/models/items/w_{kevlar,assault}.mdl   floor armor on fy_ maps (cstrike/models)
assets/models/{players,weapons}/**.mdl         players: terror, leet, arctic, guerilla, urban, gsg9, sas, gign
assets/sound/{player,weapons}/*.wav
assets/sound/materials.txt                   surface types for step and knife-hit sounds (cstrike/sound; optional: all concrete without it)
assets/sound/debris/{wood,glass}{1,2,3}.wav  knife hits on wood and glass (valve/sound/debris)
assets/sound/round_end/{1..18}.mp3            round-end music addon (AMXX "Round End" songs, re-encoded: lame -b 96)
assets/decals.wad                            bullet holes ({shot1-5}), HE scorch marks ({scorch1,2})
assets/sprites/muzzleflash{1,2,3}.spr, assets/sprites/wall_puff1.spr   shot effects
assets/sprites/black_smoke{1-4}.spr          smoke grenade's dark puffs (cstrike/sprites)
assets/ui/vgui/*.tga                         team/class menu pictures (cstrike/gfx/vgui)
```

The tools find WADs and TGAs anywhere under `assets/` by file name, and sounds by their path below a `sound/` or `sounds/` folder.

## Requirements

- Rust (stable), installed with rustup, plus the `wasm32-unknown-unknown` target
- `wasm-bindgen-cli` 0.2.130 (`cargo install wasm-bindgen-cli --version 0.2.130 --locked`); the version must match the crate
- Node 22.15+ (for zstd in `node:zlib`) and pnpm
- `wasm-opt` (binaryen, `brew install binaryen`) for release builds; optional but 27% smaller wasm
- To deploy: Docker, the Fly CLI (`flyctl`) and the Vercel CLI

## Commands

```sh
cargo test --workspace                                   # parser unit tests + tests against real assets (skipped if assets/ is absent)
cargo run -p bake -- inventory assets -o docs/ASSETS.md  # regenerate the asset inventory

# Run the client locally
cargo run -p bake -- pak assets assets/maps/dust2/de_dust2.bsp -o assets/baked/de_dust2.pak
cargo run -p bake -- pak assets assets/maps/fy_snow/fy_snow.bsp -o assets/baked/fy_snow.pak
cargo run -p bake -- pak assets assets/maps/dust2_snow/de_dust2_snow.bsp -o assets/baked/de_dust2_snow.pak
cargo run -p bake -- pak assets assets/maps/dust2_crancy/de_dust2_crancy.bsp -o assets/baked/de_dust2_crancy.pak
cargo run -p bake -- pak assets assets/maps/dust2_magyar/de_dust2_magyar.bsp -o assets/baked/de_dust2_magyar.pak
cargo run -p bake -- pak assets assets/maps/dust2_press/de_dust2_press.bsp -o assets/baked/de_dust2_press.pak
scripts/build-wasm.sh            # release build into web/src/wasm (use --dev for a faster debug build)
cd web && pnpm install && pnpm dev   # http://localhost:5173  (add ?renderer=webgl2 to force the fallback)

# Multiplayer (needs assets/baked/common.pak too: cargo run -p bake -- common assets -o assets/baked/common.pak)
cargo run -p server --release -- --assets assets/baked   # ws://[::]:27015 (IPv6 + IPv4); --map NAME (repeatable; default de_dust2 + fy_snow + de_dust2_snow + de_dust2_crancy + de_dust2_magyar + de_dust2_press), --bind ADDR, env PORT
# then open http://localhost:5173: Create room in one tab, and in another open the invite link
# (http://localhost:5173/?room=CODE) or type the code. ?play starts the offline sandbox (dev only).
```

The Vite dev server serves `assets/baked/` at `/dev-assets/`; `pnpm build` ships the same paks zstd-compressed. Controls: WASD to move, the mouse to look, click to fire, right click for the secondary (silencer, scope, burst mode, knife stab), R to reload, 1–5 to pick a weapon slot, Q for the last weapon, the mouse wheel to cycle, B for the buy menu, `,` and `.` to buy ammo, M for the team menu, H for the hand menu (right or left-handed), Space to jump, Ctrl or C to crouch, Shift to walk, Tab for the scoreboard, P to toggle PVS culling, `` ` `` for the performance overlay, Alt+Enter for fullscreen, and Esc for the pause menu.

## Layout

| Path | Purpose |
|---|---|
| `crates/formats` | Bounds-checked parsers: BSP v30, WAD3, Studio MDL v10, WAV PCM, CS NAV v1–5, `.res`. No dependencies |
| `crates/bake` | Asset baking. The library (`Baker`, `pak::build`, `common::build`) works on in-memory files and runs both in the CLI and in the browser; the CLI adds `inventory` (the asset report) |
| `crates/client` | Client. `world`, `vis` and `camera` are portable and tested natively; `web/` is the wasm32-only wgpu renderer and the `Engine` API |
| `crates/sim` | Deterministic simulation shared by client and server: `trace` (box sweeps through BSP clip hulls), `pmove` (player movement), `combat` (weapons, hitscan, damage), `player` (one command step), `anim`/`playeranim` (skeletal animation, also used by the server for hitboxes), `protocol` (wire format), `boxworld` (exact test geometry) |
| `crates/server` | Authoritative game server: `game` (pure game logic, tested without network), `main` (tokio WebSocket transport, tick loop, metrics) |
| `web/` | Vite + TypeScript page: `main.ts` (screens, game loop), `hud.ts` (CS sprite HUD), `menu-sounds.ts`, `assets.ts` (dev assets / folder bake / IndexedDB), `settings.ts`, `input.ts`, `perf.ts`; `api/servers.ts` is the Vercel function |

## Format notes and known limitations

- **BSP**: the parser checks every index at load, and tree nodes must be stored parent-before-child (every GoldSrc compiler writes them that way). That guarantees tree walks end even on corrupt files.
- **MDL**: v10 models with embedded textures and a single sequence group are supported. External `T.mdl` texture files and `NN.mdl` sequence groups return an explicit `Unsupported` error; none of the supplied models use them. Animation data is decoded on demand, and every animation stream is checked at load time.
- **WAV**: 8- and 16-bit PCM only. Odd-sized chunks with no pad byte (old Cool Edit files such as `death6.wav`) are handled. Chunks that aren't used are listed in the inventory, not dropped silently.
- **NAV**: the whole file is parsed and checked (`de_dust2.nav`: v5, 724 areas, built for this exact BSP). Bots are out of MVP scope.
- **`.res`**: treated as a download manifest. Its 18 `sound/misc` taunt sounds aren't supplied, and gameplay doesn't need them.
- **`decals.wad`** is referenced by the map but not supplied. It's only needed for bullet-hole decals, which are out of MVP scope.

## Renderer notes (M2)

- **One frame:** find the camera's leaf, decode the PVS row (only when the leaf changes), test each leaf's box against the frustum, mark its faces, drop back-facing faces on the CPU (exact for flat BSP polygons), and group the rest by texture into one reused index buffer. The result is one draw call per visible texture plus one for the sky. Nothing is allocated per frame once the buffers have warmed up.
- **Lighting:** texture × lightmap is computed in gamma space on a non-sRGB target, as GoldSrc did, with 2× overbright by default (`set_lighting`). Only the first light style is used, so switchable or animated lights are static.
- **Sky:** the six TGA faces sit in a 2D texture array and are drawn as one full-screen triangle at the far plane after the world, so only pixels the world didn't cover are shaded. Sky-textured faces aren't drawn.
- **Known limits:** animated (`+0`/`+a`) textures show only their first frame. Brush-entity render modes (transparency) aren't applied yet, and `func_breakable` and `func_illusionary` draw as solid. The release wasm is 3.8 MB before `wasm-opt`, which is planned for M8.

## Movement notes (M3)

- **Collision** sweeps a point through the BSP's precompiled clip hulls: hull 1 for standing (32×32×72) and hull 3 for crouching (32×32×36). Solid brush entities (`func_wall`, `func_breakable`, doors and similar) are traced too. Triggers, buyzones and `func_illusionary` aren't solid.
- **Movement** follows CS 1.6's defaults: gravity 800, friction 4, accelerate 5, air-accelerate 10 (air strafing works), stop speed 75, 18-unit steps, a 45-unit jump that needs a fresh press each time (no auto-bunnyhop), crouch speed ×0.333 and walk speed ×0.52. Stepping up and sliding along several walls use the GoldSrc approach (two candidate moves, keep the one that got further).
- **Ticks** are a fixed 64 Hz (`sim::pmove::TICK_DT`) whatever the frame rate. Rendering interpolates the eye between the last two ticks, and mouse look applies every frame. Key taps shorter than a frame or a tick are held until the next tick, so they aren't lost.
- **Simplifications compared with CS 1.6:** crouching is instant (the view eases over 0.15 s, which is cosmetic only). There's no stamina or landing slowdown after jumps, no ladders, no water movement, and no slowdown from the weapon you're carrying. The last one arrives with weapons in M5.
- **Tests:** 7 exact box-world tests (landing, top speed and friction, walk and crouch speeds, jump height, an 18-unit step climbable but not 19, wall sliding, crouching under a low ceiling). Plus dust2 tests: traces, all 40 spawns landing cleanly, and a 30 s random-input run from every spawn that must never leave the player embedded in solid or below the map.

## Models and sound notes (M4)

- **Animation** is computed on the CPU (sampling, interpolating between frames, lerping between blends, building the bone hierarchy). The GPU does the skinning, one bone per vertex as in GoldSrc. Each instance's data (view-projection, lighting and up to 64 bone matrices) is written into one per-frame uniform buffer and bound with a dynamic offset. Capacity is 64 instances; past that `push` returns false and the extra model isn't drawn.
- **Players** follow CS: the legs come from a gait sequence (idle, walk, run, crouch_idle, crouchrun) played at the rate that matches ground speed. The spine and above come from `ref_aim_<ext>` or `crouch_aim_<ext>`, with the aim pitch choosing between the two blends. Death sequences play once and hold the last frame. Held `p_` weapons copy the matrices of the player bones with the same names.
- **Viewmodel:** drawn in a second pass after clearing depth, with a near plane of 1, so it never clips into walls. Sequence names come from `data/weapons.json`. Sound events (5004) in the animations play when their frame passes.
- **Lighting:** each model is lit from the lightmap sample below its origin (a GoldSrc `R_LightPoint`-style trace) plus a fixed directional term, clamped so nothing is fully black.
- **Audio:** WAVs are decoded from the pak on first use and cached. Two fixed voice pools are reused: 24 positional (HRTF) and 8 for the player's own sounds. A missing sound gets one console warning and is never replaced.
- **Known limits:** chrome and additive textures (for example `Chrome3.bmp` on leet) draw as plain textures and are logged at load. Only submodel 0 of each body part is used. `?showcase` places four animated players near the spawn (since M5 they are shootable target dummies).
- **Measured** in Brave with WebGPU at 3024×1458, with 7 model instances plus the viewmodel: 120 fps (vsync), frame p50 8.3 ms and p99 9.3 ms, `engine.frame` CPU p50 1.1–1.3 ms (it was 0.2–0.4 ms without models, so the animation sampling costs about 1 ms), 47.6 MB of wasm memory.

## Combat notes (M5)

- **Weapons are data:** each entry in `data/weapons.json` has a `combat` block with damage, range, range falloff, cycle time, automatic or semi-automatic, clip and reserve, reload and deploy times, movement speed, spread per stance (air, moving, ducked, standing), an accuracy model and a recoil model. The values are CS 1.6's. Bad values are rejected at load (unknown fields, non-positive numbers, ammo without a reload sequence).
- **Simulation:** `sim::combat` runs the weapon state machine on the same fixed 64 Hz tick as movement. It covers the fire rate (the remainder carries between ticks, so the AK fires 11 shots in its first second, as at 0.0955 s per shot), semi-automatic fire on a fresh press only, the dry-fire click, manual reload and automatic reload when empty, and cancelling a reload by switching weapons. Shots use a shared random seeded by the tick number, so the M6 server and client prediction get the same spread.
- **Accuracy and recoil:**
  - Rifles use CS's spray accuracy: shots³ / divisor + offset, with integer division. The spray count winds down after the trigger is released.
  - The Glock uses CS's pistol accuracy: fast shots lose accuracy, slow ones keep it.
  - Rifle recoil is CS `KickBack`: kick grows with the spray, is capped, and flips direction at random. The Glock uses a fixed punch.
  - The punch decays with GoldSrc's `PM_DropPunchAngle`. It moves both the view and the bullets.
- **Hits:** each bullet is traced through the BSP (hull 0, brush entities included). It then tests the oriented hitboxes of every player, posed by their bone matrices. Damage = base × range_modifier^(distance/500) × hitgroup multiplier (head 4, stomach 1.25, legs 0.75). The knife is a 48-unit hitscan. CS's tactical-shield hitbox (group 8, a large invisible box on the left hand) is ignored, since nobody carries a shield.
- **Health:** you have 100 health. Fall damage follows GoldSrc: free up to 580 u/s, ×1.25 as in CS. Offline (and in an online room's warmup) you respawn 3 s after death with a full loadout; online matches play CS rounds (see docs/PROTOCOL.md). The dummies die with a hit-specific animation (`head`, `gutshot`, `crouch_die`, `death1-3`) and stand up again after 3 s. In the dev console, `engine.hurt(n)` damages you.
- **HUD:** the CS 1.6 HUD drawn from the game's own sprite sheets (`web/src/hud.ts` decodes `640hud1.spr`/`640hud7.spr` from `assets/ui/sprites/`, rects from `hud.txt`). Health, ammo, money (with a +/− flash) and the round timer are additive orange sprite digits that brighten on change and fade back; the kill feed shows weapon and headshot icons with team-coloured names; the scoreboard groups teams with their rounds won and marks the dead; round results show centre-screen with the radio announcement. Also a crosshair whose gap is the actual current spread in pixels, and a hit marker.
- **Not in the MVP:** armor, wall penetration, bullet decals and impact effects (`decals.wad` isn't supplied), muzzle-flash sprites, the knife's secondary stab, burst fire, the knife's hull trace when its line misses, and AI for the dummies (bots are out of scope). Dummies are hit-tested on the pose they were last drawn in. Lag compensation arrives with the server in M6.

## Multiplayer notes (M6)

- **Architecture:**
  - The server runs the same `sim::player::run_cmd` as the client: movement, fall damage, weapons and weapon switching all travel inside the command.
  - Its game logic (`crates/server/src/game.rs`) has no I/O. The tokio WebSocket layer (`main.rs`) feeds it messages and sends what each tick returns.
  - The page owns the browser WebSocket and passes bytes through `engine.net_receive` / `engine.net_take`, so all protocol code is Rust and tested natively.
- **Prediction:** the client applies its commands at once and reconciles on every snapshot by adopting the server state at the acknowledged command and replaying newer ones. Measured in Brave against the local server while strafing, jumping and running into walls, the prediction error stayed at exactly 0 units: the wasm client and the native server compute identical results.
- **Remote players** are drawn 100 ms in the past, interpolated between snapshots (angles take the short way round, and respawns aren't smoothed). They use the skin picked in the team menu (4 per side, as in CS) and play their death animation from the snapshot.
- **Hits** are decided only by the server, with lag compensation: the shot is tested against hitboxes posed at the tick the shooter was looking at, using up to 0.5 s of history. Tests show a rewound shot hitting a strafing target that the same shot at present time misses.
- **Abuse limits:**
  - Message and name sizes are capped and every value is validated; malformed input disconnects.
  - Movement and aim from commands are clamped.
  - Commands are budgeted against real time, so flooding can't speed a player up.
  - Clients that stop reading are dropped, and so are connections that never send a hello.
- **Measured:**
  - Server tick time with 3 players: p50 about 0.05 ms, p99 under 1 ms, max 5.8 ms (budget 15.6 ms).
  - A 10-player snapshot is 560 bytes (17.5 KB/s per client at 32 Hz).
  - Local ping was 6–17 ms with 0 snapshot gaps.
- **Not in the MVP:**
  - No player–player collision (players pass through each other).
  - No footsteps or third-person shooting animation for remote players.
  - Rounds and money are in; the buy menu and the bomb are not yet.
  - While dead in a round you spectate living teammates in first person (click for the next).
  - WebSocket only (the transport sits behind byte in/out, so WebTransport can be added later).
  - Hidden browser tabs send no input or pings while hidden (the browser stops their frames).

## Website notes (M7)

- **Screens:**
  - Main menu: name, **Create room**, **Join room** (a code, or a pasted invite link), Settings, and the loading status. A Region select appears when `/api/servers` lists more than one server; rooms are created on the chosen server.
  - The room code and **Copy invite link** appear on the Ready screen and the pause menu, and the code also shows on the scoreboard.
  - Invite links have the form `/?room=CODE`, plus `&server=` when the room isn't on the default (first-listed) server. Opening one joins as soon as the game has loaded.
  - Settings: sensitivity, invert mouse, FOV (70–110; the viewmodel stays at 90), volume, brightness, renderer (WebGPU with WebGL2 fallback, or forced WebGL2, applied after a reload), key bindings and fullscreen. Stored in `localStorage` as `datstrike.settings`, and every value is validated when loaded.
  - Pause (Esc): Resume, Settings, Quit to menu.
- **Dev:** `pnpm dev` serves `assets/baked` at `/dev-assets` and answers `/api/servers` with the same handler as Vercel. Without `DATSTRIKE_SERVERS` set, the list shows `ws://localhost:27015`.
- **`DATSTRIKE_SERVERS`** (Vercel env var): a JSON array of servers, for example `[{"name":"Frankfurt","url":"wss://datstrike.fly.dev"}]`. Entries that aren't `ws:`/`wss:` URLs are dropped. An https page can only reach `wss://` servers, and the page says so instead of failing silently.
- **Limits:**
  - One map (de_dust2).
  - There are no bots, so there is no offline mode in the menu (`?play` in dev only). Only public rooms are listed in Join Room, and only the selected region's server; private rooms are joined by code or link.
  - Quit to menu reloads the page.

## Optimization and deployment notes (M8)

- **Gameplay changes:**
  - **No friendly fire.** The server flag that enabled it is removed.
  - **Players are solid.** `sim::solids::WithPlayers` adds a box per living player to the movement world, on the server and in the client's prediction. Tested in `sim` and `server`; the details are in `docs/PROTOCOL.md`.
- **Game data:**
  - `bake common` now packs only what the game uses:
    - the 8 player models
    - the weapons' view and player models
    - the weapons' sounds and the sounds their animation events play
    - the numbered player sounds the client plays
  - That's 57 entries and 11.2 MB, down from 259 files and 14.6 MB. Anything missing fails the bake with its name.
  - `vite build` stores each pak zstd-compressed (level 19) under a content-hashed name, cached as immutable (`vercel.json`). The engine decodes it in wasm (`client::unpack`, `ruzstd`).
  - zstd's long window finds the animation data the four player models share:

    | Pak | Raw | gzip -9 | zstd -19 (shipped) |
    |---|---|---|---|
    | de_dust2.pak | 4.36 MB | 2.53 MB | **2.35 MB** |
    | common.pak | 11.4 MB | — | **2.55 MB** |

- **Startup:**
  - The page downloads the wasm and both paks in parallel and builds the world while the menu shows, so Play starts immediately.
  - Measured with `vite preview` on localhost (Chrome, WebGPU), so network time is near zero; on a real connection, add the download time of about 6.1 MB:
    - First visit: ready 425 ms after navigation.
    - Repeat visit: ready 357 ms.
    - Engine phases: zstd decode 114–153 ms, world mesh 4–6 ms, GPU init 5–22 ms, world upload 26–37 ms, models 90–99 ms, audio 3–4 ms.
  - The page logs `startup ms` to the console on every load, and `Engine.load_timings()` returns the phases.
- **wasm:**
  - `scripts/build-wasm.sh` runs `wasm-opt -O3` on release builds: 4.27 MB → 3.10 MB, and 1.32 → 1.18 MB gzipped.
  - Production bundle: JS 85 KB (25 KB gzip) and 4.9 MB of paks.
- **Frame time** (Chrome, WebGPU, 3024×1570, spawn view, measured by wrapping `engine.frame` for 10 s, 1200 frames):
  - Steady state, from 11 s after load: p50 0.6 ms, p99 2.2 ms, max 5.0 ms.
  - In the first seconds after load, 3% of frames take 5–22 ms, on both WebGPU and WebGL2.
  - `Engine.take_frame_phases()` reports the worst time per phase (net, move, events, animate, vis, queue, render).
- **Browsers:** measured in Chrome (WebGPU and the forced WebGL2 path). Firefox and Safari aren't tested yet.

## Deployment

The server and the site deploy separately. Assets never go to git: both deploys are built from this machine, where `assets/baked` exists.

```sh
# 1. Bake (once, and whenever the assets or bake rules change)
cargo run -p bake --release -- pak assets assets/maps/dust2/de_dust2.bsp -o assets/baked/de_dust2.pak
cargo run -p bake --release -- pak assets assets/maps/fy_snow/fy_snow.bsp -o assets/baked/fy_snow.pak
cargo run -p bake --release -- pak assets assets/maps/dust2_snow/de_dust2_snow.bsp -o assets/baked/de_dust2_snow.pak
cargo run -p bake --release -- pak assets assets/maps/dust2_crancy/de_dust2_crancy.bsp -o assets/baked/de_dust2_crancy.pak
cargo run -p bake --release -- pak assets assets/maps/dust2_magyar/de_dust2_magyar.bsp -o assets/baked/de_dust2_magyar.pak
cargo run -p bake --release -- pak assets assets/maps/dust2_press/de_dust2_press.bsp -o assets/baked/de_dust2_press.pak
cargo run -p bake --release -- common assets -o assets/baked/common.pak

# 2. Game server on Fly.io (image = server binary + the two paks)
fly launch --no-deploy --copy-config      # first time: creates the app named in fly.toml (change app/region there)
fly deploy --ha=false                     # one machine = one game; wss://<app>.fly.dev
docker build -t datstrike-server . && docker run -p 27015:27015 datstrike-server   # same image locally

# 3. Site on Vercel (project root: web/)
cd web && vercel link && cd ..            # first time
vercel env add DATSTRIKE_SERVERS production   # e.g. [{"name":"Frankfurt","url":"wss://datstrike.fly.dev"}]
scripts/deploy-web.sh --prod             # builds wasm + site here, uploads prebuilt (Vercel has no Rust or assets)
```

Environment: `DATSTRIKE_SERVERS` (Vercel, server list). `PORT` (server, optional; overrides the port of `--bind`).
