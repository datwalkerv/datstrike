<div align="center">

<img src="./web/public/favicon.svg" width="10%" alt="datstrike" style="border-radius: 16px; box-shadow: 0 10px 15px -3px rgba(0, 0, 0, 0.1), 0 4px 6px -2px rgba(0, 0, 0, 0.05);" />

# datstrike

**The CS 1.6 feeling, right in your browser**

 No install. No accounts. Just dust2

</div>

![datstrike main menu](./docs/screens/menu.jpg)

## ✨ Key Features

- **🌐 Plays in the Browser**: A custom Rust engine compiled to WebAssembly renders the real de_dust2 with WebGPU, and falls back to WebGL2 where WebGPU isn't available. Nothing to download or install.
- **🎯 Movement That Feels Right**: Gravity, friction, air strafing, 18-unit steps, crouching and walking follow GoldSrc's numbers on a fixed 64 Hz tick, whatever your frame rate.
- **🔫 All 24 Guns**: Every pistol, shotgun, SMG, rifle and the M249, with CS 1.6's damage, spread, recoil, fire rates and prices. Snipers zoom, the FAMAS and Glock burst, the USP and M4A1 take a silencer, shotguns load shell by shell.
- **🛒 The 1.6 Buy Menu**: Press B in your buy zone for the classic VGUI menu, with each weapon's picture and stats. Buy ammo with `,` and `.`, plus Kevlar, a helmet, a defuse kit and night vision (N switches it on: CS's green glow, and everyone near hears it).
- **🧨 The Bomb**: A terrorist gets the C4 each round. Plant it in a site by holding fire for 3 s; it beeps for 45 s, and CTs defuse it with E in 10 s, or 5 s with a kit. It drops when the carrier dies, and only terrorists can pick it up.
- **🛡️ The Tactical Shield**: CTs buy it for $2200 in place of a primary and carry it with a pistol, the knife or grenades. Right click raises it: you slow down and the crosshair goes, and bullets that hit it ring off harmlessly. It drops when you die or press G, and anyone without a primary can take it.
- **💣 Grenades**: HE, flashbang and smoke, thrown and bounced with CS 1.6's physics. The HE damages through walls with falloff, the flash blinds whoever can see it (harder if you face it), and the smoke cloud lasts about 25 s.
- **⏱️ Real CS Rounds**: CS 1.6 defaults: 5:00 rounds, 6 s freeze time, 1:30 to buy, $800 to start, the CS money and loss bonus, and a 20-minute match.
- **🛡️ Armor That Works**: Kevlar soaks damage with each gun's armor penetration, the helmet saves your head, and legs are never covered, exactly as in CS.
- **🧑‍🤝‍🧑 Teams and Classes**: Pick Terrorists or Counter-Terrorists and one of the 8 original skins. Dead players spectate their living teammates.
- **🔗 Rooms**: Create a room with your own name, max players and start money. Public rooms show up in Join Room; private ones are joined by invite link or code. No sign-up.
- **💬 Chat**: Y for everyone, U for your team, as in CS 1.6. Dead players talk among themselves.
- **🪂 Addons**: The always-open "[datstrike] Jutalom a nap végén" room has double jump, a parachute (hold E while falling) and `/rs` in chat to reset your score. It switches between de_dust2 and de_dust2_snow after every 20-minute match. Type `/rtv` in chat to rock the vote: once more than half the room has, a 10-second map vote opens (de_dust2 or de_dust2_snow in the Jutalom room, those plus de_dust2_crancy, de_dust2_magyar and de_dust2_press in the bhop room, which also moves to the next of them after every 20-minute match; every map in a room you create; not in the fy_snow room). All three always-open rooms have the Hungarian announcer: a call when a terrorist starts planting, another when the bomb is planted, its 10-to-1 countdown, first blood, kill streaks (3 to 10+ kills in a life), and headshot and knife kills (those two only for the killer and the victim). Any room can turn these on in Create Room. They also play a short song after every round (18 in turn, the same for the whole room); type `/korvegi` to turn it off or back on for yourself. Round-end music is on by default in Create Room. Every 2 minutes the three rooms also post a green `[Információ]` line in chat: their commands (`/korvegi`, `/rtv`, `/rs`) and the credits.
- **❄️ fy_snow**: The always-open "[datstrike] fy_snow" room plays fy_snow as CS 1.6 does: no buying, the guns, HE grenades and assault suits lying on the floor (back every round), no bomb, and a round that runs out of time is a draw.
- **📡 Authoritative Server**: The server decides every hit, rewinding players to what you saw (lag compensation). Your own movement is predicted, so it reacts instantly.
- **🖥️ The Original HUD**: Health, armor, ammo, money and the round timer drawn from the game's own sprites, with the kill feed, scoreboard and radio calls.
- **⚙️ Your Settings**: Sensitivity, FOV, volume, brightness, crosshair and key bindings, saved in your browser.
- **⚡ Quick to Load**: About 6 MB of compressed game data, loaded while you're in the menu, so Play starts right away.

![In game on dust2](./docs/screens/game.jpg)

![The buy menu](./docs/screens/buy-menu.jpg)

## 🛠️ Technology Stack

- **Engine**: [Rust](https://www.rust-lang.org/), compiled to [WebAssembly](https://webassembly.org/) with [wasm-bindgen](https://github.com/rustwasm/wasm-bindgen)
- **Graphics**: [wgpu](https://wgpu.rs/) (WebGPU, with a WebGL2 fallback)
- **Audio**: [Web Audio API](https://developer.mozilla.org/en-US/docs/Web/API/Web_Audio_API) with positional HRTF sound
- **Math**: [glam](https://github.com/bitshifter/glam-rs)
- **Game Server**: Rust with [Tokio](https://tokio.rs/) and [tokio-tungstenite](https://github.com/snapview/tokio-tungstenite) (WebSocket)
- **Game Data**: Custom parsers for GoldSrc BSP, WAD, MDL, SPR and WAV, packed and [zstd](https://github.com/KillingSpark/zstd-rs)-compressed
- **Website**: [Vite](https://vite.dev/) and [TypeScript](https://www.typescriptlang.org/)
- **Hosting**: [Fly.io](https://fly.io/) for the game server, [Vercel](https://vercel.com/) for the site

## 📂 How It Works

### One Simulation, Two Places
- Movement and weapons live in one shared Rust crate (`crates/sim`). The server runs it as the authority and your browser runs the same code to predict your moves.
- Every command carries its tick number, so both sides compute identical results. When the server's answer arrives, the client replays whatever it hasn't confirmed yet. In testing, the prediction error was exactly zero.

### Server and Rooms
- The server runs every room at 64 ticks per second and sends 32 snapshots per second. A 10-player snapshot is about 560 bytes.
- Shots are checked against each player's real hitboxes, posed as they were on your screen, up to half a second back.
- Every message is size-checked and validated. Commands are budgeted against real time, so a client can't speed itself up.

### Game Data
- The map, models, sounds and sprites are read straight from the original GoldSrc file formats, then baked into two compressed packs: the map and everything else.
- Weapons are plain data in `data/weapons.json`, and the buy menu's names and stats come from the game's own strings in `data/buymenu.json`.

### Coming Next
- The radar.

## ⚖️ Privacy

- datstrike has **no accounts, no database, no analytics and no cookies**.
- The server only sees what a game needs: the name you pick, your team, and your inputs while you play. Nothing is stored once the room closes.
- Your settings and name are kept in your own browser's local storage.

## 💛 Donate

If you enjoy datstrike, you can support it with crypto:

- **BTC**: `bc1qf2pnd0uglrq58h0vnvh5p0rajz8w8lgdey00zc`
- **SOL**: `DNf9BRzBXEfudCw8g6JXQ3wJjZ5Su1ddfL5Pchkcyaf5`

<br>

**No install. No accounts. Just dust2. 🎯**  
*Open a link. Pick a team. Go go go.*
