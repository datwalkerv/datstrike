# DatStrike network protocol (version 5)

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
- **Room:** an empty `room` creates a new room, and anything else joins the room with that code. `Welcome` returns the code. See Rooms below.

## Client → server

| type | message | fields |
|---|---|---|
| 1 | Hello | `version u16, map_hash u64, weapons_hash u64, name str, room str` (room: empty, or ≤ 8 of `A–Z 0–9`) |
| 2 | Input | `view_tick f64, first_seq u32, count u8 (≤64), count × cmd` |
| 3 | Ping | `client_time f64, rtt_ms u16` |
| 4 | Rename | `name str` (cleaned and made unique like the Hello name; shown from the next Scores) |

`cmd` = `forward i8, side i8` (move intent ×127), `yaw f32, pitch f32` (degrees), `buttons u8` (1 jump, 2 duck, 4 walk, 8 attack, 16 reload, 32 attack2: right click, the silencer toggle or knife stab) and `weapon u8` (the weapon the player wants out). That's 12 bytes.

Commands are numbered: the commands in one Input have sequence numbers `first_seq, first_seq+1, …`. A command's sequence number is also the player's clock (`t = seq / 64` s) for weapon timers, so client and server agree on them. The client sends each frame's new commands, usually one per tick.

`view_tick` is the fractional server tick at which the client was drawing other players. The server uses it for lag compensation.

## Server → client

| type | message | fields |
|---|---|---|
| 1 | Welcome | `id u8, team u8 (0 T, 1 CT), tick u32, room str` |
| 2 | Reject | `reason str` |
| 3 | Snapshot | `tick u32, ack_seq u32, has_you u8, [you: actor], count u8, count × player, count u8, count × event` |
| 4 | Pong | `client_time f64` (echoed) |
| 5 | Scores | `count u8, count × (id u8, team u8, name str, kills u16, deaths u16, ping_ms u16)` (once per second) |

- `actor` is the receiver's full authoritative state after command `ack_seq`:
  - Movement: origin, velocity, flags (on ground, ducked), previous buttons.
  - Health and alive.
  - The whole weapon loadout: current weapon, punch, timers, the previous attack/attack2 buttons, and per weapon the clip, reserve, spray count, reload end, accuracy state, kick direction and `alt` (silencer on).
- `player` (38 bytes): `id, team, model, origin vec3, velocity vec3, yaw f32, pitch f32, flags u8 (1 ducked, 2 alive, 4 on ground, 8 reloading), weapon u8, death_seq u8`.
- `event`:
  - `1 Shot(player, weapon, alt u8, origin vec3, dir vec3)`. `alt` is a silenced M4A1 shot or a knife stab, so others hear the right sound; `origin`/`dir` are the bullet ray (eye and spread-applied direction), so others draw its tracer, hole and puff.
  - `2 Hit(attacker, victim, group i8, damage f32)`
  - `3 Kill(killer, victim, weapon, headshot)`. For a fall, `killer == victim` and `weapon = 255`.

Measured size: a snapshot for a 10-player game (own actor, 9 players, 4 events) is **560 bytes**, about **17.5 KB/s** down per client. The size test is `protocol::tests::ten_player_snapshot_size`. Upstream is about 64 Input messages per second of 22 bytes (one command each), plus WebSocket framing.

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
- **Respawn:** 3 s after death, at the next free spawn of the team. T players use `info_player_deathmatch` and CT players `info_player_start`. Teams are balanced on join.

## Rooms

- One server process hosts up to **64 rooms**, each an independent game: its own players, tick, events and scores.
- Every room shares the map and models loaded once at startup.
- Codes are 5 characters from `ABCDEFGHJKLMNPQRSTUVWXYZ23456789`. Confusable characters are left out because codes are read aloud and typed.
- A room holds at most **16 players**.
- A room exists only after its creator's Hello passes every check, so bad Hellos can't fill the server.
- An empty room stays joinable for 60 s, so a reload or a late invite still finds it, and is then removed.
- Rejections: `no room CODE`, `room CODE is full`, `server is full, try again later`.

## Measuring

The client's perf overlay (`` ` ``) shows:
- ping (RTT from Ping/Pong, using real time)
- snapshots received
- snapshot gaps: ticks with no snapshot. WebSocket is reliable, so these show server stalls, not packet loss.
- the last prediction error

The server prints the room and player counts and its tick duration (all rooms together) every 30 s, as p50, p99 and max against the 15.6 ms budget.
