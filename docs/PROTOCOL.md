# DatStrike network protocol (version 13)

The code is in `crates/sim/src/protocol.rs`, the server in `crates/server`, and the client in `crates/client/src/net.rs` (the page owns the socket).

## Transport

- A WebSocket carries binary frames, one message per frame. The first byte is the message type.
- Integers and floats are little-endian. `f32`/`f64` values must be finite, and `bool` is a byte that's 0 or 1.
- Strings are a `u8` length followed by that many bytes of UTF-8. Lists are a `u8` count followed by the entries.
- The server drops a connection that sends:
  - a message over 4096 bytes
  - a malformed message (truncated, trailing bytes, unknown type, out-of-range values)
  - nothing but bytes and no valid hello within 10 s
  - so little reading that its 256-message outbox fills
- Timing: the simulation runs at **64 Hz** and the server sends a snapshot every 2 ticks (**32 Hz**).

## Handshake

1. The client sends `Hello`.
2. The server answers `Welcome`, or `Reject` with a reason and then closes.

`Hello` is checked as follows:
- **Version:** `version` must equal `VERSION`.
- **Map:** `map_hash` is FNV-1a 64 of the map's BSP bytes (`map.bsp` in the baked pak).
- **Weapons:** `weapons_hash` is FNV-1a 64 of `data/weapons.json`. Both sides must simulate identical maps and weapons, because prediction depends on it.
- **Name:** control characters are stripped, the name is cut to 24 characters, and it's made unique by appending the id.
- **Room:** an empty `room` creates a new room with the Hello's settings, and anything else joins the room with that code (the settings are then ignored). `Welcome` returns the code. See Rooms below.

## Client → server

| type | message | fields |
|---|---|---|
| 1 | Hello | `version u16, map_hash u64, weapons_hash u64, name str, room str` (room: empty, or ≤ 8 of `A–Z 0–9`), then the new room's settings: `room_name str, public u8, max_players u8 (2–16), start_money u16 (800–16000), map str` (empty: the server's map), `addons u8` (bit 1: double jump + parachute, bit 2: reset score) |
| 2 | Input | `view_tick f64, first_seq u32, count u8 (≤64), count × cmd` |
| 3 | Ping | `client_time f64, rtt_ms u16` |
| 4 | Rename | `name str` (cleaned and made unique like the Hello name; shown from the next Scores) |
| 5 | JoinTeam | `team u8 (0 T, 1 CT, 255 auto: the smaller team), skin u8 (0–3)`. Answered with Team |
| 6 | Buy | `item u8` (a weapon's def index, or 202–208: ammo, Kevlar, Kevlar+Helmet, defuse kit, night vision, tactical shield). Refusals come back as Notice |
| 7 | Drop | (none): drop the weapon in hand |
| 8 | NightVision | (none): switch night vision on or off. Living owners only, at most every 0.3 s; answered with an Item event (sound 5 on, 6 off) |
| 9 | ListRooms | `version u16`: sent instead of Hello on a fresh connection. Answered with Rooms (or Reject on a version mismatch), then the server closes the connection |
| 10 | Say | `team u8, text str (≤ 127 bytes)`: chat, CS `say` (key Y) or `say_team` (key U, `team` 1). See Chat below |

`cmd` = `forward i8, side i8` (move intent ×127), `yaw f32, pitch f32` (degrees), `buttons u8` (1 jump, 2 duck, 4 walk, 8 attack, 16 reload, 32 attack2: right click, the silencer toggle or knife stab, 64 use: defusing the bomb) and `weapon u8` (the weapon the player wants out). That's 12 bytes.

Commands are numbered: the commands in one Input have sequence numbers `first_seq, first_seq+1, …`. A command's sequence number is also the player's clock (`t = seq / 64` s) for weapon timers, so client and server agree on them. The client sends each frame's new commands, usually one per tick.

`view_tick` is the fractional server tick at which the client was drawing other players. The server uses it for lag compensation.

## Server → client

| type | message | fields |
|---|---|---|
| 1 | Welcome | `id u8, team u8 (0 T, 1 CT, 2 spectator: always 2 now, see JoinTeam), tick u32, room str` |
| 2 | Reject | `reason str` |
| 3 | Snapshot | `tick u32, ack_seq u32, has_you u8, [you: actor], round, count u8, count × player, count u8, count × item, count u8, count × event` |
| 4 | Pong | `client_time f64` (echoed) |
| 5 | Scores | `count u8, count × (id u8, team u8, name str, kills u16, deaths u16, ping_ms u16, alive u8, bomb u8)` (once per second; `bomb`: carries the C4) |
| 6 | Team | `team u8, refused u8` (the answer to JoinTeam: the team now; refused when the chosen team was full) |
| 7 | Notice | `text str` (a centre-screen message, e.g. a buy refusal) |
| 8 | Rooms | `count u8, count × map str` (maps a new room can use), `count u8, count × (code str, name str, map str, players u8, max u8, phase u8, addons u8)` (public rooms only, the pinned room first) |
| 9 | Chat | `format u8, team u8, name str, text str`: a chat line. `format` picks the CS `#Cstrike_Chat_*` string: 0 All, 1 AllDead, 2 AllSpec, 3 CT, 4 T, 5 CT_Dead, 6 T_Dead, 7 Spec; `team` is the sender's (colours the name) |

- `actor` is the receiver's full authoritative state after command `ack_seq`:
  - Movement: origin, velocity, flags (1 on ground, 2 ducked, 4 frozen, 8 helmet, 16 defuse kit, 32 night vision, 64 tactical shield, 128 shield raised), previous buttons.
  - Health, alive and frozen (freeze time: no moving or firing, ducking allowed).
  - The whole weapon loadout: current weapon, punch, timers, the previous attack/attack2 buttons, and per weapon the clip, reserve, spray count, reload end, accuracy state, kick direction, `alt` (silencer on), and the C4 arming (`armed_at`, `placing`) and grenade throw (`pin`, `thrown`, `idle_at`) state (the two timers only while arming or throwing), so the client's replay continues a plant instead of restarting it.
- `round`: `phase u8 (0 warmup, 1 freeze, 2 live, 3 bomb planted, 4 round end, 5 match end), time_left f32 (seconds left in the phase), score_t u8, score_ct u8, money u16, can_buy u8, has_bomb u8, [bomb_origin vec3, bomb_yaw f32]` (the receiver's own money; the planted bomb, if any). While planted, `time_left` is the bomb timer, and clients play its beeps and LED blink from it.
- `player` (38 bytes): `id, team, model, origin vec3, velocity vec3, yaw f32, pitch f32, flags u8 (1 ducked, 2 alive, 4 on ground, 8 reloading, 16 tactical shield, 32 shield raised: held and player models, animations and the shield hitbox), weapon u8, death_seq u8`.
- `item` (18 bytes, at most 64): `id u16, weapon u8, origin vec3, yaw f32`. A dropped gun or a flying grenade, drawn with that weapon's w_ model, or (weapon 255) a dropped tactical shield (`w_shield`); the client moves each id smoothly between snapshots.
- `event`:
  - `1 Shot(player, weapon, alt u8, origin vec3, dir vec3)`. `alt` is a silenced M4A1 shot or a knife stab, so others hear the right sound; `origin`/`dir` are the bullet ray (eye and spread-applied direction), so others draw its tracer, hole and puff.
  - `2 Hit(attacker, victim, group i8, damage f32)`. Group 8 is the tactical shield: no damage, a metal ricochet.
  - `3 Kill(killer, victim, weapon, headshot)`. For a fall, `killer == victim` and `weapon = 255`.
  - `4 RoundStart`, `5 RoundLive` (freeze time is over).
  - `6 RoundEnd(winner u8 (0 T, 1 CT, 2 draw), reason u8)`. Reasons: 0 eliminated, 1 time ran out, 2 bomb exploded, 3 bomb defused, 4 game commencing, 5 draw.
  - `7 MatchEnd(winner u8)`.
  - `8 Item(player, sound u8)`: a purchase or pickup sound, or night vision switching on (5) or off (6).
  - `9 Throw(player, weapon)`: a grenade leaves the hand (the thrower's team hears "Fire in the hole!"), or the C4 starts arming (the third-person animation only).
  - `10 Bounce(weapon, origin vec3)`: a grenade hit something (sound only).
  - `11 Explode(weapon, origin vec3)`: a grenade went off. The client draws the HE fireball or the smoke cloud and plays the sounds. Damage and blindness come from the server.
  - `12 Flash(player, hold f32, fade f32, alpha u8)`: `player` is blinded (CS `RadiusFlash`). It's white at `alpha` for `hold` s, then fades over `fade` s.
  - `13 BombPlanted(player)`: "The bomb has been planted!", the radio call and the plant sound.
  - `14 Defuse(player, seconds f32)`: `player` started defusing (5 s with a kit, 10 without), or stopped (0).
  - `15 BombDefused(player)`. The round end follows as `RoundEnd`; the explosion is `Explode` with the C4's def.

Measured size: a snapshot for a 10-player game (own actor, 9 players, 4 events) is **674 bytes**, about **21.1 KB/s** down per client. The size test is `protocol::tests::ten_player_snapshot_size`. Upstream is about 64 Input messages per second of 22 bytes (one command each), plus WebSocket framing.

## Simulation model

- **Server authority:**
  - Each tick, the server runs up to 8 queued commands per player through `sim::player::run_cmd`, the same code the client runs.
  - A player can't run more commands than the ticks elapsed since joining plus 64 (1 s of slack for jitter). This stops speed hacks by command flooding.
  - Commands are sanitized: move intents are clamped to −1..1, pitch to ±89°, unknown buttons are dropped, and an invalid weapon becomes weapon 0.
- **Prediction:**
  - The client runs its own commands immediately and keeps the unacknowledged ones.
  - On each snapshot it adopts `you`, the server state after `ack_seq`, and silently replays the newer commands.
  - A difference of up to 64 units from what was shown is blended out over about 0.1 s; larger ones (respawns) snap.
  - Because both sides run identical code, the measured prediction error is 0 in normal play.
- **Interpolation:**
  - Other players are drawn 100 ms (6.4 ticks) behind the estimated server clock, between the two snapshots around that time.
  - There's no extrapolation, and teleports over 128 units aren't smoothed.
  - The clock estimate follows the newest snapshot gently, and snaps if it is more than 16 ticks off.
- **Lag compensation:**
  - For every shot, the server rewinds the other players to the shooter's `view_tick`, clamped to at most 0.5 s ago.
  - It uses a per-tick history of origin, angles, velocity, stance, weapon and the animation clock (`PlayerAnim` is `Copy`, so past poses are reproduced exactly). The hitboxes are posed from that history, and the world trace uses the present.
- **No friendly fire:** teammates block bullets but take no damage.
- **Players are solid:** movement collides with every other living player's box, standing (32×32×72) or crouched (32×32×36). The client predicts against other players where it draws them. A box the mover already overlaps is ignored, so players who spawn inside each other can walk apart.
- **Teams:** players join as spectators (not in the world, not in snapshots) and pick a team and skin with JoinTeam. The `model` is `team × 4 + skin`, in `sim::player::PLAYER_MODELS` order (T: terror, leet, arctic, guerilla; CT: urban, gsg9, sas, gign). As in CS (`mp_limitteams 2`), a team may not get more than 2 players ahead of the other. A spectator spawns at once; switching while alive is a suicide; a new skin shows from the next spawn.
- **Rounds** (`crates/server/src/rules.rs`, competitive CS 1.6 settings):
  - Warmup until both teams have a player: respawn 3 s after death, no money. Then "Game Commencing!" (3 s) starts the match.
  - Each round: freeze 6 s, live 1:45 (35 s once the bomb is planted), result 5 s. Everyone respawns at the round start; survivors keep their loadout. Players who die, or join a team mid-round, wait for the next one.
  - Win: the other team eliminated, or CT on time running out (bomb not planted).
  - Money (CS values, capped at $16000): $800 start, kill $300, win $3250 ($3500 for the bomb), loss $1400 + $500 per further loss (at most $3400), +$800 to Ts who planted and lost.
  - Halftime after 15 rounds: teams swap, money resets. First to 16 wins; at 15–15 it's a draw. The final result shows for 10 s, then a new match.
  - Spawns: T players use `info_player_deathmatch` and CT players `info_player_start`.

## Addons

A room's `addons` bits are set on every player it spawns (`actor` ends with `addons u8`, then, when nonzero, `jump_flags u8` (air jumps left in bits 0–3, 16 parachute open, 32 parachute gravity, 64 E held since last on the ground: the parachute stays shut until E is let go) and `air_jump_at u32`). The shared simulation runs them, so prediction matches. Player snapshot flag 64 means the parachute is open.

Reset score (bit 2) is server-only: a chat line `/rs` or `/resetscore` (any case, `say` or `say_team`) zeroes the sender's kills and deaths, isn't relayed to anyone, and answers the sender with a centre notice.

**Double jump + parachute** (bit 1), rewritten from lonewolf's Enhanced MultiJump 0.7.1 and Enhanced Parachute Lite 0.2:
- One air jump per airtime, on a fresh Space press at least 0.2 s after the ground jump. Falling, it gives the full jump speed (268.33); rising, it reaches the first jump's apex plus one jump height (Torricelli). Horizontal speed above 1.2 × max speed is cut to 0.8 of that, as in a bunnyhop.
- Holding E in the air opens the parachute: below −100 u/s the fall is braked by 40 u/s per tick with gravity × 0.1337. Releasing E or landing closes it.
- Other players see amx_parachute's `parachute.mdl`: deploy (to frame 100/255), idle at framerate 0.4, detach on landing; gone at once when E is released in the air.

## Chat

Follows ReGameDLL `Host_Say`:
- At most one message per 0.66 s per player. The wait starts even when the message is dropped as empty.
- Control characters are stripped and the text is trimmed; empty text is dropped. It's cut to `125 − len(format key)` bytes (108 for `#Cstrike_Chat_All`).
- Team chat (`say_team`) reaches teammates only.
- The living and the dead don't hear each other. Spectators count as dead.
- The sender always gets their own line.

The client draws it like CS's `CHudSayText`: 5 lines at the bottom left, the top one scrolling away every 5 s, names in their team colour and the rest in `con_color` (255 180 30). `misc/talk.wav` plays for each line. A grenade throw also adds the CS radio line `<name> (RADIO): Fire in the hole!` for the thrower's team (drawn by the client from the Throw event, with the radio sound instead of talk.wav).

## Rooms

- The pinned room `JUTALOM`, "[datstrike] Jutalom a nap végén", always exists (16 players, $800, every addon) and never expires.
- One server process hosts up to **64 rooms**, each an independent game: its own players, tick, events and scores.
- Every room shares the map and models loaded once at startup.
- Codes are 5 characters from `ABCDEFGHJKLMNPQRSTUVWXYZ23456789`. Confusable characters are left out because codes are read aloud and typed.
- The creator picks the room's settings: name (empty: "<player>'s room"), public or private, max players (2–16), start money ($800–$16000, CS `mp_startmoney`, also used at a match restart) and map (only the loaded one).
- Public rooms are listed by ListRooms; a private room is joined only by code or link.
- A room exists only after its creator's Hello passes every check, so bad Hellos can't fill the server.
- An empty room stays joinable for 60 s, so a reload or a late invite still finds it, and is then removed.
- Rejections: `no room CODE`, `room CODE is full`, `server is full, try again later`, `no map NAME`, and out-of-range max players or start money.

## Measuring

The client's perf overlay (`` ` ``) shows:
- ping (RTT from Ping/Pong, using real time)
- snapshots received
- snapshot gaps: ticks with no snapshot. WebSocket is reliable, so these show server stalls, not packet loss.
- the last prediction error

The server prints the room and player counts and its tick duration (all rooms together) every 30 s, as p50, p99 and max against the 15.6 ms budget.
