import init, { Engine, rooms_request, decode_rooms } from "./wasm/client.js";
import { Input } from "./input";
import { Perf, jsHeapMB } from "./perf";
import * as assets from "./assets";
import * as config from "./settings";
import { menuSounds } from "./menu-sounds";
import { Hud, TEAM_RGB, type KillEntry } from "./hud";
import { Chat, type ChatLine } from "./chat";
import { tgaCanvas } from "./tga";
import type { ServerEntry } from "../api/servers";
import weaponsJson from "../../data/weapons.json?raw";
import buyMenuJson from "../../data/buymenu.json?raw";

import { defaultMap } from "virtual:game-data";

/** The map the engine has built (the default loads behind the menu; a room may need another). */
let currentMap = defaultMap;
const params = new URLSearchParams(location.search);

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const canvas = $<HTMLCanvasElement>("game");
const overlay = $<HTMLDivElement>("overlay");
const status = $<HTMLParagraphElement>("status");
const progress = $<HTMLProgressElement>("progress");
const play = $<HTMLButtonElement>("play");
const perfEl = $<HTMLDivElement>("perf");
const hud = {
  root: $<HTMLDivElement>("hud"),
  crosshair: $<HTMLDivElement>("crosshair"),
  fps: $<HTMLDivElement>("fps"),
  hit: $<HTMLDivElement>("hitmarker"),
  sprites: $<HTMLCanvasElement>("hud-sprites"),
  dead: $<HTMLDivElement>("dead"),
  center: $<HTMLDivElement>("center"),
  scope: $<HTMLDivElement>("scope"),
  flash: $<HTMLDivElement>("flash"),
  nvg: $<HTMLDivElement>("nvg"),
  bartime: $<HTMLDivElement>("bartime"),
  feed: $<HTMLOListElement>("feed"),
  scoreboard: $<HTMLDivElement>("scoreboard"),
  dealt: $<HTMLDivElement>("dealt"),
};
type WeaponJson = { id: string; buy?: { price: number; team?: "t" | "ct"; menu: string } };
const weaponDefs = (JSON.parse(weaponsJson) as { weapons: WeaponJson[] }).weapons;
const weaponIds = weaponDefs.map((w) => w.id);
/** The 1.6 buy menu's names and stat tables (scripts/buymenu.py). */
const BUY = JSON.parse(buyMenuJson) as {
  title: string;
  menus: { id: string; label: string; title: string; items: string[] }[];
  items: Record<string, { label: string; picture: string; stats: [string, string][] }>;
};
/** `Engine::buy` codes for what isn't a weapon (`sim::protocol::buy`); weapons use their index. */
const BUY_CODE: Record<string, number> = { primammo: 202, secammo: 203, vest: 204, vesthelm: 205, defuser: 206, nvg: 207, shield: 208 };
const AMMO_PACK = { primary: 200, secondary: 201 };

// ---- teams (protocol `team`: 0 T, 1 CT, 2 spectator, 255 auto) ----
const SPEC = 2;
// protocol `phase`
const PHASE_WARMUP = 0;
const PHASE_FREEZE = 1;
const PHASE_LIVE = 2;
const AUTO = 255;
/** Class menu per team, in `PLAYER_MODELS` skin order: VGUI picture, CS class name, a short blurb. */
const CLASSES = [
  [
    ["terror", "Phoenix Connexion", "A ruthless Eastern European cell, notorious for its bombings."],
    ["leet", "L337 Krew", "Middle Eastern bank robbers turned hired guns, fast and fearless."],
    ["arctic", "Arctic Avengers", "A Swedish faction in white winter gear, at home in the cold."],
    ["guerilla", "Guerilla Warfare", "Jungle fighters from the Middle East, used to fighting on their own terms."],
  ],
  [
    ["urban", "SEAL Team 6", "The US Navy's elite counter-terrorism unit, ready to deploy worldwide."],
    ["gsg9", "GSG-9", "Germany's federal police tactical unit, formed after the 1972 Munich crisis."],
    ["sas", "SAS", "The British Special Air Service, veterans of the 1980 Iranian Embassy siege."],
    ["gign", "GIGN", "France's gendarmerie intervention group, specialists in hostage rescue."],
  ],
] as const;
const vguiUrls = import.meta.glob<string>("@ui/vgui/*.tga", { query: "?url", import: "default", eager: true });
const vguiCache = new Map<string, Promise<HTMLCanvasElement>>();
/** A canvas with the CS VGUI picture `name` (gfx/vgui/<name>.tga), filled in once decoded;
 * `tint` recolours it keeping its alpha (the CS logo is drawn in the menu's amber). */
function vgui(name: string, tint?: string): HTMLCanvasElement {
  const c = document.createElement("canvas");
  const url = Object.entries(vguiUrls).find(([k]) => k.endsWith(`/${name}.tga`))?.[1];
  if (!url) return c;
  if (!vguiCache.has(url)) vguiCache.set(url, tgaCanvas(url));
  vguiCache.get(url)!.then((src) => {
    [c.width, c.height] = [src.width, src.height];
    const g = c.getContext("2d")!;
    g.drawImage(src, 0, 0);
    if (tint) {
      g.globalCompositeOperation = "source-in";
      g.fillStyle = tint;
      g.fillRect(0, 0, c.width, c.height);
    }
  }, (e) => console.warn(`vgui/${name}.tga`, e));
  return c;
}
// The HUD sprite sheets load at boot alongside the engine.
const hudReady = Hud.load(hud.sprites, hud.feed);
const chat = new Chat($("chat"));

let settings = config.load();
const input = new Input(canvas);
/** The running game, once started (one per page load; quitting reloads the page). */
let game: { engine: Engine; ws: WebSocket | null } | null = null;

// ---- screens ----
type Screen = "main" | "settings" | "loading" | "pause" | "team";
/** "game" while the overlay is hidden and the player is in control. */
let current: Screen | "game" = "main";
/** Where Settings/Servers' Back returns to. */
let backTo: Screen = "main";
function show(screen: Screen | null) {
  overlay.hidden = screen === null;
  overlay.dataset.screen = screen ?? ""; // the menu art shows behind the main screen and options
  for (const s of overlay.querySelectorAll<HTMLElement>("[data-screen]")) s.hidden = s.dataset.screen !== screen;
  current = screen ?? "game";
  if (screen) {
    overlay.querySelector<HTMLElement>(`[data-screen="${screen}"] button:not([hidden])`)?.focus();
  }
}
for (const b of overlay.querySelectorAll<HTMLButtonElement>("[data-back]")) b.onclick = () => show(backTo);

function loading(label: string, fraction: number | null) {
  status.textContent = label;
  status.classList.remove("error");
  progress.hidden = fraction === null;
  if (fraction !== null) progress.value = fraction;
}

function fail(msg: string) {
  show("loading");
  $("loading-title").textContent = "Can't play";
  status.textContent = msg;
  status.classList.add("error");
  progress.hidden = play.hidden = true;
  $("loading-back").hidden = false;
}
// Back to the menu reloads: the engine and socket are per page.
// shortcut: reload instead of tearing the engine down; fine while startup takes ~1 s from cache.
/** Set when leaving on purpose (Quit), so the leave-game prompt stays quiet. */
let quitting = false;
const toMenu = () => {
  quitting = true;
  location.href = location.pathname;
};
$("loading-back").onclick = () => (game ? toMenu() : show("main"));
$("quit").onclick = toMenu;

// ---- game data ----
// Downloads and builds the world while the menu shows, so Play is instant.
const playButtons = [$<HTMLButtonElement>("create-room"), ...document.querySelectorAll<HTMLButtonElement>("#join-room button[type=submit], #create-form button[type=submit]")];
const dataStatus = $("data-status");
let engineReady: Promise<Engine>;
/** Startup timings (ms since navigation start), for the perf overlay and the measurements in docs/DEVELOPMENT.md. */
const timings: Record<string, number> = {};

async function prepare(): Promise<Engine> {
  const [wasm, paks] = await Promise.all([
    init().then((w) => ((timings.wasm = performance.now()), w)),
    assets.load((f) => (dataStatus.textContent = `Loading game data… ${Math.round(f * 100)}%`)).then((p) => ((timings.data = performance.now()), p)),
  ]);
  wasmMemory = wasm.memory;
  dataStatus.textContent = "Building world…";
  fitCanvas();
  // ?renderer=webgl2 also forces the fallback (used to test it).
  const allowWebGpu = settings.renderer !== "webgl2" && params.get("renderer") !== "webgl2";
  const engine = await Engine.create(canvas, paks.map, paks.common, weaponsJson, allowWebGpu);
  timings.engine = performance.now();
  console.info("startup ms", JSON.stringify(timings), "engine phases ms", engine.load_timings());
  dataStatus.textContent = servers.length ? `Ready · ${engine.backend()}` : "No game server is configured.";
  for (const b of playButtons) b.disabled = false;
  return engine;
}

// ---- name ----
const nameInput = $<HTMLInputElement>("name");
nameInput.value = settings.name;
nameInput.onchange = () => {
  settings.name = nameInput.value.trim().slice(0, 24) || settings.name;
  nameInput.value = settings.name;
  config.save(settings);
  game?.engine.net_rename(settings.name);
};

// ---- servers and rooms ----
/** Game servers from /api/servers; the first is the default. Rooms live on one server. */
let servers: ServerEntry[] = [];
const region = $<HTMLSelectElement>("region");

async function loadServers() {
  try {
    const res = await fetch("/api/servers");
    if (res.ok) servers = (await res.json()) as ServerEntry[];
  } catch {
    /* no API (e.g. static preview): no servers */
  }
  region.replaceChildren(...servers.map((s, i) => new Option(s.name, String(i))));
  $("region-field").hidden = servers.length < 2;
}
const chosenServer = () => servers[Number(region.value) || 0]?.url;

/** The link that joins `room` on `server` (the server is named only when it isn't the default). */
function inviteLink(server: string, room: string) {
  const u = new URL(location.pathname, location.origin);
  u.searchParams.set("room", room);
  if (server !== servers[0]?.url) u.searchParams.set("server", server);
  return u.href;
}

/** A typed code, or a pasted invite link: returns [code, server or undefined], or null. */
function parseRoom(text: string): [string, string | undefined] | null {
  let code = text.trim();
  let server: string | undefined;
  if (code.includes("room=")) {
    try {
      const u = new URL(code);
      code = u.searchParams.get("room") ?? "";
      server = u.searchParams.get("server") ?? undefined;
    } catch {
      return null;
    }
  }
  code = code.toUpperCase();
  return /^[A-Z0-9]{1,8}$/.test(code) ? [code, server] : null;
}

interface RoomInfo { code: string; name: string; map: string; players: number; max: number; phase: number; addons: number }
interface RoomList { maps: string[]; rooms: RoomInfo[] }
/** A new room's settings (the server checks them). */
interface RoomSettings { name: string; public: boolean; maxPlayers: number; startMoney: number; map: string; addons: number }
/** sim::player::addons bits. */
const ADDON_JUMP_PARACHUTE = 1;
const ADDON_BUNNYHOP = 4;
const ADDON_SPEEDOMETER = 8;
const ADDON_SOUNDS = 32;
const ADDON_ROUND_MUSIC = 64;
const PHASE_NAMES = ["Warmup", "Freeze time", "Live", "Bomb planted", "Round over", "Match over"];

/** Ask `server` for its maps and public rooms: a short-lived connection (`ListRooms`). */
async function fetchRooms(server: string): Promise<RoomList> {
  await engineReady; // the wasm module encodes the request
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(server);
    ws.binaryType = "arraybuffer";
    const timer = setTimeout(() => (ws.close(), reject(new Error("The server did not answer."))), 5000);
    const done = () => (clearTimeout(timer), ws.close());
    ws.onopen = () => ws.send(new Uint8Array(rooms_request())); // a copy typed as ArrayBuffer-backed
    ws.onmessage = (e) => {
      done();
      const r = JSON.parse(decode_rooms(new Uint8Array(e.data as ArrayBuffer))) as RoomList & { error?: string };
      if (r.error) reject(new Error(`Server rejected: ${r.error}`));
      else resolve(r);
    };
    ws.onerror = () => (done(), reject(new Error(`Cannot reach ${server}.`)));
  });
}

const roomList = $("room-list");
const roomsStatus = $("rooms-status");
async function refreshRooms() {
  const server = chosenServer();
  if (!server) return;
  roomsStatus.textContent = "Loading rooms…";
  roomList.replaceChildren();
  let list: RoomList;
  try {
    list = await fetchRooms(server);
  } catch (e) {
    roomsStatus.textContent = e instanceof Error ? e.message : String(e);
    return;
  }
  roomsStatus.textContent = list.rooms.length ? "" : "No public rooms. Create one, or enter a code.";
  roomList.replaceChildren(
    ...list.rooms.map((r) => {
      const tr = document.createElement("tr");
      for (const v of [r.name, r.map, `${r.players}/${r.max}`, PHASE_NAMES[r.phase] ?? ""]) tr.insertCell().textContent = v;
      if (r.players >= r.max) tr.className = "full";
      else {
        tr.tabIndex = 0;
        tr.onclick = () => startGame(server, r.code, undefined, r.map);
        tr.onkeydown = (e) => e.key === "Enter" && startGame(server, r.code, undefined, r.map);
      }
      return tr;
    }),
  );
}
$("rooms-refresh").onclick = refreshRooms;

const createWindow = $("create-window");
const createStatus = $("create-status");
const createHint = createStatus.textContent;
const createMap = $<HTMLSelectElement>("create-map");
const closeCreate = () => {
  createWindow.hidden = true;
  $("create-room").focus();
};
$("create-room").onclick = async () => {
  const server = chosenServer();
  if (!server) return;
  $<HTMLInputElement>("create-name").value = `${settings.name}'s room`;
  createWindow.hidden = false;
  $("create-name").focus();
  createMap.replaceChildren();
  createStatus.textContent = createHint;
  try {
    createMap.replaceChildren(...(await fetchRooms(server)).maps.map((m) => new Option(m, m)));
  } catch (e) {
    createStatus.textContent = e instanceof Error ? e.message : String(e);
  }
};
$<HTMLFormElement>("create-form").onsubmit = (e) => {
  e.preventDefault();
  const server = chosenServer();
  if (!server) return;
  const num = (id: string) => Number($<HTMLInputElement>(id).value);
  const on = (id: string) => $<HTMLInputElement>(id).checked;
  startGame(server, "", {
    name: $<HTMLInputElement>("create-name").value.trim(),
    public: $<HTMLInputElement>("create-public").checked,
    maxPlayers: num("create-max"),
    startMoney: num("create-money"),
    map: createMap.value,
    addons: (on("create-addon-jump") ? ADDON_JUMP_PARACHUTE : 0) | (on("create-addon-bhop") ? ADDON_BUNNYHOP : 0) | (on("create-addon-speed") ? ADDON_SPEEDOMETER : 0) | (on("create-addon-sounds") ? ADDON_SOUNDS : 0) | (on("create-addon-music") ? ADDON_ROUND_MUSIC : 0),
  });
};
$("create-cancel").onclick = closeCreate;
createWindow.onkeydown = (e) => e.key === "Escape" && closeCreate();
$<HTMLFormElement>("join-room").onsubmit = (e) => {
  e.preventDefault();
  const input = $<HTMLInputElement>("room-code");
  const parsed = parseRoom(input.value);
  if (!parsed) {
    input.setCustomValidity("Enter a room code like K7QX2, or paste an invite link");
    input.reportValidity();
    return;
  }
  const server = parsed[1] ?? chosenServer();
  if (server) startGame(server, parsed[0]);
};
$("room-code").oninput = (e) => (e.target as HTMLInputElement).setCustomValidity("");

// CS 1.6 / AMXX HUD text menus (H hand menu, /rtv map vote): digits pick while one is open.
const textMenu = $<HTMLDivElement>("textmenu");
let shownMenu: { id: string; pick: (n: number) => void } | null = null;
let menuTimer = 0;
/** `items`: [label, greyed out]. `onPick` gets 1..n, or 0 when `exit` adds "0. Exit"; other
 * digits are ignored. `seconds` > 0 closes it by itself. */
function openMenu(id: string, title: string, items: [string, boolean][], onPick: (n: number) => void, exit: boolean, seconds = 0) {
  const line = (n: number, label: string, off: boolean) => {
    const el = document.createElement("div");
    el.textContent = `${n}. ${label}`;
    if (off) el.className = "off";
    return el;
  };
  const head = document.createElement("b");
  head.textContent = title;
  textMenu.replaceChildren(head, ...items.map(([label, off], i) => line(i + 1, label, off)), ...(exit ? [document.createElement("br"), line(0, "Exit", false)] : []));
  textMenu.setAttribute("aria-label", title);
  textMenu.hidden = false;
  clearTimeout(menuTimer);
  if (seconds > 0) menuTimer = setTimeout(closeMenu, seconds * 1000);
  shownMenu = {
    id,
    pick: (n) => {
      if (n === 0 ? !exit : n > items.length) return;
      closeMenu();
      onPick(n);
    },
  };
}
function closeMenu() {
  textMenu.hidden = true;
  shownMenu = null;
  clearTimeout(menuTimer);
}
/** H: the hand menu (CS cl_righthand). */
function toggleHandMenu() {
  if (shownMenu?.id === "hand") return closeMenu();
  const pick = (n: number) => {
    if (n === 0) return;
    settings.leftHand = n === 2;
    config.save(settings);
    applySettings();
  };
  openMenu("hand", "Choose your hand", [["Right hand", !settings.leftHand], ["Left hand", settings.leftHand]], pick, true);
}

/** The room we're playing in (kept after the server closes us, for a map change). */
let joinedRoom = "";
/** Show the room code and invite buttons once the server has welcomed us. */
function showInvite(server: string, room: string) {
  joinedRoom = room;
  for (const el of document.querySelectorAll<HTMLElement>(".room-code")) el.textContent = room;
  for (const el of document.querySelectorAll<HTMLElement>(".invite")) el.hidden = false;
  $("scoreboard-room").textContent = `Room ${room}`;
  for (const b of document.querySelectorAll<HTMLButtonElement>(".copy-invite")) {
    b.onclick = async () => {
      try {
        await navigator.clipboard.writeText(inviteLink(server, room));
        b.textContent = "Copied!";
      } catch {
        b.textContent = inviteLink(server, room); // clipboard denied: show it to copy by hand
      }
      setTimeout(() => (b.textContent = "Copy invite link"), 2000);
    };
  }
}

// ---- settings ----
const forms = [$<HTMLFormElement>("settings"), $<HTMLFormElement>("xh-form")];
const xhPreview = $<HTMLDivElement>("xh-preview");
function applySettings() {
  input.sensitivity = settings.sensitivity;
  input.invertY = settings.invertY;
  input.binds = config.bindBits(settings.binds);
  hud.fps.hidden = !settings.showFps;
  styleCrosshair(xhPreview, settings.xhGap, devicePixelRatio);
  hud.root.style.setProperty("--hud", settings.hudColor);
  hudReady.then((h) => h.setColor(settings.hudColor)).catch(() => {}); // a failed load is reported by startGame
  if (game) {
    game.engine.set_fov(settings.fov);
    game.engine.set_volume(settings.vol);
    game.engine.set_lighting(settings.brightness, 1);
    game.engine.set_left_hand(settings.leftHand);
  }
}
function fillSettings() {
  for (const el of forms.flatMap((f) => [...f.elements]) as HTMLInputElement[]) {
    const v = settings[el.name as keyof config.Settings];
    if (el.type === "checkbox") el.checked = v as boolean;
    else if (el.name) el.value = String(v);
    const out = el.nextElementSibling;
    if (out instanceof HTMLOutputElement) out.value = el.value;
  }
  drawBinds();
}
const onSettingsInput = (e: Event) => {
  const el = e.target as HTMLInputElement;
  const s = settings as unknown as Record<string, unknown>;
  if (el.type === "checkbox") s[el.name] = el.checked;
  else if (el.type === "number" || el.type === "range") {
    if (el.value === "" || !Number.isFinite(el.valueAsNumber)) return;
    s[el.name] = el.valueAsNumber;
  } else s[el.name] = el.value;
  const out = el.nextElementSibling;
  if (out instanceof HTMLOutputElement) out.value = el.value;
  if (el.name === "renderer") $("renderer-note").hidden = false;
  settings = { ...config.load(), ...settings };
  config.save(settings);
  settings = config.load(); // re-validated
  applySettings();
};
for (const f of forms) f.oninput = onSettingsInput;

const ACTION_LABELS: Record<config.Action, string> = {
  FORWARD: "Forward", BACK: "Back", LEFT: "Strafe left", RIGHT: "Strafe right",
  JUMP: "Jump", DUCK: "Crouch", WALK: "Walk", RELOAD: "Reload", USE: "Use (defuse)",
};
/** Key codes reserved by the game UI. */
const RESERVED = new Set(["Escape", "Tab", "Backquote", "KeyV", "KeyP", "KeyB", "KeyG", "KeyN", "KeyY", "KeyU", "KeyQ", "KeyM", "Comma", "Period", ...[0, 1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => `Digit${n}`)]);
const keyName = (code: string) => code.replace(/^Key|^Digit/, "").replace(/(Left|Right)$/, " $1");

function drawBinds() {
  const body = $("binds").querySelector("tbody")!;
  body.replaceChildren(
    ...config.ACTIONS.map((a) => {
      const tr = document.createElement("tr");
      const label = document.createElement("td");
      label.textContent = ACTION_LABELS[a];
      const td = document.createElement("td");
      const b = document.createElement("button");
      b.type = "button";
      b.className = "secondary key";
      const codes = Object.entries(settings.binds).filter(([, x]) => x === a).map(([c]) => keyName(c));
      b.textContent = codes.join(" / ") || "unbound";
      b.onclick = () => {
        b.textContent = "press a key… (Esc cancels)";
        const onKey = (e: KeyboardEvent) => {
          e.preventDefault();
          e.stopPropagation();
          removeEventListener("keydown", onKey, true);
          if (e.code !== "Escape" && !RESERVED.has(e.code)) {
            for (const [c, x] of Object.entries(settings.binds)) if (x === a || c === e.code) delete settings.binds[c];
            settings.binds[e.code] = a;
            config.save(settings);
            applySettings();
          }
          drawBinds();
        };
        addEventListener("keydown", onKey, true);
      };
      td.append(b);
      tr.append(label, td);
      return tr;
    }),
  );
}
const openSettings = (from: Screen) => () => {
  backTo = from;
  fillSettings();
  show("settings");
};
$("open-settings").onclick = openSettings("main");
const joinWindow = $("join-window");
const closeJoin = () => {
  joinWindow.hidden = true;
  $("menu-join").focus();
};
menuSounds(overlay, () => settings.vol ** 2); // the same loudness curve as the game
$("menu-join").onclick = () => {
  joinWindow.hidden = false;
  $("room-code").focus();
  refreshRooms();
};
$("join-cancel").onclick = closeJoin;
joinWindow.onkeydown = (e) => e.key === "Escape" && closeJoin();
$("pause-settings").onclick = openSettings("pause");
$("reset-settings").onclick = () => {
  settings = { ...config.defaults(), name: settings.name };
  config.save(settings);
  fillSettings();
  applySettings();
};
const toggleFullscreen = () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()).catch(() => {});
$("fullscreen").onclick = toggleFullscreen;

const SPEC_RGB = "rgb(200 200 200)";
/** Always listed under the scoreboard's spectators. */
const CREDITS = ["datwalkerv.app - walkerv", "Special thanks: harapalb. & maximus157767"];
interface ScoreRow { id: number; team: number; name: string; kills: number; deaths: number; ping: number; me: boolean; alive: boolean; bomb: boolean }

/** `score`: rounds won by T and CT (shown in the team rows, as in CS 1.6). */
function drawScoreboard(json: string, score: ArrayLike<number> = [0, 0]) {
  const rows = JSON.parse(json) as ScoreRow[];
  const body = hud.scoreboard.querySelector("tbody")!;
  const cells = (tr: HTMLTableRowElement, values: (string | number)[]) => {
    for (const v of values) {
      const td = document.createElement("td");
      td.textContent = String(v);
      tr.append(td);
    }
    return tr;
  };
  // Terrorists, then counter-terrorists, then spectators (always shown: they carry the credits).
  body.replaceChildren(
    ...[0, 1, SPEC].flatMap((team) => {
      const members = rows.filter((r) => r.team === team);
      const spec = team === SPEC;
      if (!members.length && !spec) return [];
      const color = TEAM_RGB[team] ?? SPEC_RGB;
      const title = spec ? "Spectators" : team === 1 ? "Counter-Terrorists" : "Terrorists";
      const count = `${members.length} player${members.length === 1 ? "" : "s"}`;
      const head = cells(document.createElement("tr"), [`${title}  ·  ${count}`, spec ? "" : score[team], "", ""]);
      head.className = "team";
      head.style.color = color;
      const row = (values: (string | number)[]) => {
        const tr = cells(document.createElement("tr"), values);
        tr.style.color = color;
        return tr;
      };
      return [
        head,
        ...members.map((r) => {
          const tr = row([spec ? r.name : !r.alive ? `${r.name}  · Dead` : r.bomb ? `${r.name}  · Bomb` : r.name, r.kills, r.deaths, r.ping]);
          if (!r.alive && !spec) tr.classList.add("dead");
          if (r.me) tr.classList.add("me");
          return tr;
        }),
        ...(spec ? CREDITS.map((c) => row([c, "", "", ""])) : []),
      ];
    }),
  );
}

/** Build `map`'s world, unless it is already built or the site doesn't ship it. */
async function useMap(engine: Engine, map: string | undefined) {
  if (!map || map === currentMap || !assets.MAPS.includes(map)) return;
  loading(`Loading ${map}…`, 0);
  engine.load_map(await assets.loadMap(map, (f) => loading(`Loading ${map}…`, f)));
  currentMap = map;
}

/** Join `url`. The page owns the socket; the engine encodes/decodes the protocol. `answered`
 * settles at the server's first message, or when the socket closes. */
function connect(engine: Engine, url: string, name: string, room: string, create: RoomSettings | undefined, onStatus: (s: string) => void): { ws: WebSocket; answered: Promise<void> } {
  const ws = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  let answer = () => {};
  const answered = new Promise<void>((resolve) => (answer = resolve));
  let opened = false;
  ws.onopen = () => {
    opened = true;
    const c = create ?? { name: "", public: true, maxPlayers: 16, startMoney: 800, map: "", addons: 0 };
    engine.net_connect(name, room, c.name, c.public, c.maxPlayers, c.startMoney, c.map, c.addons);
    // Send the hello now: a background tab gets no animation frames to flush it.
    for (const m of engine.net_take()) ws.send(m);
  };
  ws.onmessage = (e) => {
    answer();
    try {
      engine.net_receive(new Uint8Array(e.data as ArrayBuffer));
    } catch (err) {
      console.error("bad server message", err);
      ws.close();
    }
  };
  ws.onclose = () => {
    answer();
    const s = engine.net_status();
    if (!opened) onStatus(`Cannot reach ${url}.` + (import.meta.env.DEV ? " Is the server running? (cargo run -p server --release)" : " The server may be down; try again later."));
    else onStatus(s.startsWith("rejected") ? `Server ${s}` : `Disconnected from ${url}`);
  };
  return { ws, answered };
}

/** Write text only when it changed (avoids needless DOM work every frame). */
function setText(el: HTMLElement, text: string) {
  if (el.textContent !== text) el.textContent = text;
}

/** Style a crosshair (`.xh`) from the settings, `gap` and `len` in CSS px; every size snaps to whole device pixels. */
function styleCrosshair(el: HTMLElement, gap: number, dpr: number, len = settings.xhSize, alpha = 1) {
  const t = Math.max(1, Math.round(settings.xhThick * dpr));
  const g = Math.round(gap * dpr);
  const px = (v: number) => `${v / dpr}px`;
  if (el.style.opacity !== String(alpha)) el.style.opacity = String(alpha);
  const vars: [string, string][] = [
    ["--t", px(t)], ["--o", px(Math.floor(t / 2))], ["--len", px(Math.max(1, Math.round(len * dpr)))],
    ["--gap", px(g)], ["--gap2", px(g + (t % 2))], ["--color", settings.xhColor],
  ];
  for (const [k, v] of vars) if (el.style.getPropertyValue(k) !== v) el.style.setProperty(k, v);
  el.classList.toggle("dot", settings.xhDot);
}

// CS 1.6's client crosshair (ammo.cpp): a per-weapon distance that each shot pushes open and that
// shrinks back every frame, widened by a fixed factor in the air, running or ducked. It ignores the
// real spread, so running only adds x1.5. Distances are CS screen px; xhGap/4 and xhSize/5 scale them.
const AIR = 1, SPEED = 2, DUCK = 4;
const XH: Record<string, { dist: number; delta: number; flags: number }> = {
  ak47: { dist: 4, delta: 4, flags: AIR | SPEED },
  m4a1: { dist: 4, delta: 3, flags: AIR | SPEED },
  glock18: { dist: 8, delta: 3, flags: AIR | SPEED | DUCK },
  knife: { dist: 7, delta: 3, flags: 0 },
};
const xh = { dist: 0, alpha: 255, last: 0, clip: -1, weapon: "" };

/** Advance the CS crosshair by `dt` seconds; returns [gap, bar length, alpha 0..1] in CS px. */
function csCrosshair(weapon: string, clip: number, alt: number, speed: number, onGround: boolean, ducked: boolean, dt: number) {
  const w = XH[weapon] ?? { dist: 4, delta: 3, flags: AIR | SPEED };
  let base = w.dist;
  if (w.flags & AIR && !onGround) base *= 2;
  else if (w.flags & DUCK && ducked) base *= 0.5;
  else if (w.flags & SPEED && speed > 140) base *= 1.5;
  if (weapon === "m4a1" && !alt) base *= 1.4; // unsilenced
  const shot = weapon === xh.weapon && clip >= 0 && clip < xh.clip;
  xh.weapon = weapon;
  xh.clip = clip;
  const steps = dt * 100; // CS ran this per frame at ~100 fps
  if (shot) {
    xh.dist += w.delta;
    xh.alpha = Math.max(120, xh.alpha - 40);
  } else {
    xh.dist -= (xh.dist * 0.013 + 0.1) * steps;
    xh.alpha = Math.min(255, xh.alpha + 2 * steps);
  }
  xh.dist = Math.min(15, Math.max(base, xh.dist));
  return [xh.dist, (xh.dist - base) * 0.5 + 5, xh.alpha / 255];
}

/** Update the HUD from `Engine::hud()`: see crates/client/src/web/mod.rs for the layout. */
/** `round`: `Engine::round_state()` when online, else null (offline practice has no rounds). */
function drawHud(view: Hud, h: Float32Array | number[], weapon: string, now: number, spectating: boolean, round: Float32Array | null, watching: string) {
  const [health, alive, clip, reserve, , , , , hit, respawnIn, alt, speed, onGround, ducked, zoomFov, sniper, armor, helmet, defuser, flash, progress, c4, nvg, shieldUp, dealt, dealtFade, speedometer] = h;
  hud.flash.style.opacity = String(flash);
  hud.nvg.hidden = !(nvg > 0);
  // CS BarTime: planting or defusing.
  hud.bartime.hidden = !(alive > 0 && progress >= 0);
  hud.bartime.style.setProperty("--done", String(Math.max(0, progress)));
  // Sniper scope (fov below 90 on a scoped rifle): the overlay replaces viewmodel and crosshair.
  const scoped = alive > 0 && zoomFov < 90 && sniper > 0;
  hud.scope.hidden = !scoped;
  const phase = round?.[0] ?? PHASE_WARMUP;
  const timed = phase === PHASE_FREEZE || phase === PHASE_LIVE;
  view.draw(
    { health, alive: alive > 0, clip, reserve, weapon, money: round ? round[4] : null, timer: timed ? round![1] : null, score: round ? [round[2], round[3]] : null, speed: speedometer > 0 ? speed : null, armor, helmet: helmet > 0, buyzone: !!round?.[6], defuser: defuser > 0, c4 },
    now,
  );
  hud.dead.hidden = alive > 0;
  if (!alive)
    setText(
      hud.dead,
      spectating
        ? "Spectating · press M to join a team"
        : phase === PHASE_WARMUP
          ? `You died · respawning in ${Math.ceil(respawnIn)}`
          : watching
            ? `Spectating ${watching} · click for the next teammate`
            : "You died · wait for the next round",
    );
  // CS 1.6 snipers (AWP, Scout, G3SG1, SG550) have no crosshair, scoped or not; the shield hides it (UpdateShieldCrosshair).
  hud.crosshair.hidden = !alive || sniper > 0 || shieldUp > 0;
  const dpr = canvas.width / canvas.clientWidth;
  const dt = Math.min(0.1, Math.max(0, (now - xh.last) / 1000));
  xh.last = now;
  const [d, bar, a] = csCrosshair(weapon, clip, alt, speed, onGround > 0, ducked > 0, dt);
  if (settings.xhDynamic) styleCrosshair(hud.crosshair, (d * settings.xhGap) / 4, dpr, (bar * settings.xhSize) / 5, a);
  else styleCrosshair(hud.crosshair, settings.xhGap, dpr);
  hud.hit.style.opacity = String(hit);
  hud.dealt.style.opacity = String(dealtFade);
  if (dealtFade > 0) setText(hud.dealt, String(Math.round(dealt)));
}

/** Match the backing store to the CSS size (capped at 2x DPR). Returns true if it changed. */
function fitCanvas(): boolean {
  const dpr = Math.min(devicePixelRatio, 2);
  const w = Math.max(1, Math.round(canvas.clientWidth * dpr));
  const h = Math.max(1, Math.round(canvas.clientHeight * dpr));
  if (canvas.width === w && canvas.height === h) return false;
  canvas.width = w;
  canvas.height = h;
  return true;
}

/** Join `room` on `server` (`room` empty: create one with `create`), on `map` if known (the room
 * list says it). `server` null: offline (dev only, `?play`). */
async function startGame(server: string | null, room = "", create?: RoomSettings, map?: string) {
  joinWindow.hidden = createWindow.hidden = true;
  backTo = "main";
  show("loading");
  $("loading-back").hidden = true;
  play.hidden = true;
  if (server) {
    let url: URL;
    try {
      url = new URL(server);
    } catch {
      return fail(`“${server}” is not a server address (expected wss://host:port).`);
    }
    if (url.protocol !== "ws:" && url.protocol !== "wss:") return fail(`${server}: the address must start with wss:// (or ws:// for a local server).`);
    if (location.protocol === "https:" && url.protocol === "ws:" && !["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      return fail(`Browsers block unencrypted ws:// servers from an https page. Use wss://${url.host}.`);
    }
  }
  loading("Loading…", null);
  let engine: Engine;
  try {
    engine = await engineReady;
  } catch (e) {
    return fail(`Could not start: ${e instanceof Error ? e.message : e}`);
  }
  if (params.has("showcase")) engine.add_showcase();
  if (import.meta.env.DEV) Object.assign(window, { engine }); // console access for render checks
  let hudView: Hud;
  try {
    hudView = await hudReady;
  } catch (e) {
    return fail(`Could not load the HUD: ${e instanceof Error ? e.message : e}`);
  }
  if (import.meta.env.DEV) Object.assign(window, { hudView });
  game = { engine, ws: null };
  applySettings();
  if (server) {
    localStorage.setItem("datstrike.name", settings.name);
    const join = () => {
      let retired = false;
      const c = connect(engine, server, settings.name, room, create, (msg) => {
        if (retired) return;
        // The room moved to another map after its match: reload into it (the join loads the map).
        if (game?.ws && joinedRoom && engine.net_reject_map()) {
          quitting = true;
          location.href = inviteLink(server, joinedRoom);
          return;
        }
        if (input.locked) document.exitPointerLock();
        fail(msg);
      });
      return { ...c, retire: () => (retired = true) };
    };
    try {
      await useMap(engine, map ?? create?.map);
      let c = join();
      await c.answered;
      // Joined by code: the server names the room's map if it isn't ours; build it and join again.
      const want = engine.net_reject_map();
      if (want && want !== currentMap && assets.MAPS.includes(want)) {
        c.retire();
        await useMap(engine, want);
        c = join();
      }
      game.ws = c.ws;
    } catch (e) {
      return fail(`Could not load the map: ${e instanceof Error ? e.message : e}`);
    }
  }
  run(engine, server, hudView);
}

function run(engine: Engine, server: string | null, hudView: Hud) {
  const wasm = { memory: wasmMemory! };
  const ws = game!.ws;
  const weaponNames = engine.weapon_names();
  const perf = new Perf();
  let roomShown = false;
  let pvs = true;
  $("loading-title").textContent = "Ready";
  loading(`${currentMap} · ${engine.backend()}`, null);
  play.hidden = false;
  play.focus();
  const start = () => {
    engine.resume_audio();
    const from = current;
    input.lock(() => current === from).catch(() => {}); // stop retrying if another screen opened
  };

  // Team and class menus (online), laid out like CS 1.6's VGUI: numbered buttons on the left, the
  // hovered choice's picture and blurb on the right. Picking a class sends JoinTeam and resumes.
  const teamList = $("team-list");
  const teamPicture = $("team-picture");
  const teamDesc = $("team-desc");
  const teamNote = $("team-note");
  const spectating = () => !!server && engine.net_team() === SPEC;
  $("team-logo").replaceChildren(vgui("CS_logo", "#ffb400"));
  /** `stats`: a table under the picture instead of `desc` (buy menu); `dim`: greyed (can't afford). */
  type Item = { key: number; label: string; picture?: string; desc?: string; stats?: [string, string][]; dim?: boolean; act: () => void } | "gap";
  const preview = (picture?: string, desc = "", stats?: [string, string][]) => {
    teamPicture.replaceChildren(...(picture ? [vgui(picture)] : []));
    teamPicture.hidden = !picture;
    teamDesc.textContent = desc;
    if (stats) {
      const table = document.createElement("table");
      table.className = "vgui-stats";
      for (const [k, v] of stats) table.insertRow().append(Object.assign(document.createElement("th"), { textContent: k }), Object.assign(document.createElement("td"), { textContent: `: ${v}` }));
      teamDesc.replaceChildren(table);
    }
  };
  /** `cancelKey`: number the Cancel button (the buy menu's "0 Cancel"). */
  const menu = (title: string, items: Item[], cancelKey = false) => {
    $("team-title").textContent = title;
    // The buy menu: mixed case, a wide picture box (weapon pictures are 256×128 or 256×64).
    $("team-title").closest("section")!.classList.toggle("buy", cancelKey);
    const buttons = items.map((it) => {
      if (it === "gap") return Object.assign(document.createElement("div"), { className: "gap" });
      const b = document.createElement("button");
      b.type = "button";
      b.dataset.key = String(it.key);
      b.textContent = `${it.key} ${it.label}`;
      b.classList.toggle("dim", !!it.dim);
      b.onclick = it.act;
      b.onmouseenter = b.onfocus = () => preview(it.picture, it.desc, it.stats);
      return b;
    });
    if (!spectating()) {
      const cancel = Object.assign(document.createElement("button"), { type: "button", className: "cancel", textContent: cancelKey ? "0 Cancel" : "Cancel" });
      if (cancelKey) cancel.dataset.key = "0";
      cancel.onclick = start;
      buttons.push(cancel);
    }
    teamList.replaceChildren(...buttons);
    const first = items.find((it) => it !== "gap");
    preview(first?.picture, first?.desc, first?.stats);
    teamList.querySelector("button")?.focus();
  };
  const randomSkin = () => Math.floor(Math.random() * CLASSES[0].length);
  const choose = (team: number, skin: number) => {
    engine.net_join_team(team, skin);
    start();
  };
  const pickTeam = (team: number) => {
    if (team === AUTO) return choose(AUTO, randomSkin());
    // CS numbers the CT auto-select 6 (5 is the VIP on as_ maps).
    const auto = team ? 6 : 5;
    menu("Choose a class", [
      ...CLASSES[team].map(([picture, label, desc], i) => ({ key: i + 1, label, picture, desc, act: () => choose(team, i) })),
      "gap",
      { key: auto, label: "Auto-select", picture: team ? "ct_random" : "t_random", desc: "Pick a random class.", act: () => choose(team, randomSkin()) },
    ]);
  };
  const openTeamMenu = (note = "") => {
    menu("Select your team", [
      { key: 1, label: "Terrorist Forces", picture: "terror", desc: "Plant the bomb at a bomb site, or eliminate the Counter-Terrorists.", act: () => pickTeam(0) },
      { key: 2, label: "CT Forces", picture: "urban", desc: "Stop the bomb from being planted, defuse it, or eliminate the Terrorists.", act: () => pickTeam(1) },
      "gap",
      { key: 5, label: "Auto-select", picture: "t_random", desc: "Join the team with fewer players.", act: () => pickTeam(AUTO) },
    ]);
    teamNote.hidden = !note;
    teamNote.textContent = note;
    show("team"); // before releasing the mouse, so the pause menu doesn't open
    if (input.locked) document.exitPointerLock();
  };
  const resume = () => (spectating() ? openTeamMenu() : start());

  // Buy menu (B, CS 1.6's VGUI): the categories, then the items our team may buy in 1.6 order,
  // the hovered one's picture and stats on the right. Buying closes it; the server checks
  // zone, time and money and answers refusals with a centre message.
  const buyItem = (code: number | undefined) => {
    if (code !== undefined) engine.buy(code);
    start();
  };
  const buyable = (id: string, team: number) => {
    const d = weaponDefs.find((w) => w.id === id);
    if (d) return !!d.buy && (!d.buy.team || d.buy.team === (team ? "ct" : "t"));
    return !["defuser", "shield"].includes(id) || team === 1; // CT-only equipment
  };
  const buyCategory = (m: (typeof BUY.menus)[number]) => {
    const [team, money] = [engine.net_team(), engine.round_state()[4]];
    menu(
      m.title,
      m.items.filter((id) => buyable(id, team)).map((id, i) => {
        const it = BUY.items[id];
        const code = weaponIds.includes(id) ? weaponIds.indexOf(id) : BUY_CODE[id];
        const price = Number(it.stats[0][1].replace(/\D/g, ""));
        return { key: i + 1, label: it.label, picture: it.picture, stats: it.stats, dim: code === undefined || price > money, act: () => buyItem(code) };
      }),
      true,
    );
  };
  const openBuyMenu = () => {
    menu(BUY.title, BUY.menus.map((m, i) => ({ key: i + 1, label: m.label, act: () => (m.items.length ? buyCategory(m) : buyItem(BUY_CODE[m.id])) })), true);
    show("team");
    if (input.locked) document.exitPointerLock();
  };
  if (import.meta.env.DEV) Object.assign(window, { openBuyMenu }); // menu checks without pointer lock

  play.onclick = () => (server ? (engine.resume_audio(), openTeamMenu()) : start());
  $("resume").onclick = resume;
  canvas.onclick = resume;
  // Keys the browser keeps for itself outside fullscreen (Ctrl+W) ask before leaving a game.
  addEventListener("beforeunload", (e) => quitting || e.preventDefault());
  let pausedAt = 0;
  // Chat message mode (CS messagemode / messagemode2): the text box keeps the keyboard, so its keys
  // never reach the game's handlers; the mouse still looks and fires.
  chat.input.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Tab") e.preventDefault();
    if (e.key === "Enter") {
      const text = chat.input.value.trim();
      if (text) engine.say(chat.team === true, text);
      chat.close();
    }
    if (e.key === "Escape") chat.close();
  });
  chat.input.addEventListener("keyup", (e) => e.stopPropagation());
  // A click while the mouse is locked would otherwise take the focus away from the text box.
  chat.input.addEventListener("blur", () => chat.team !== null && input.locked && setTimeout(() => chat.input.focus()));
  document.addEventListener("pointerlockchange", () => {
    if (!input.locked) chat.close();
    if (!input.locked && shownMenu?.id === "hand") closeMenu(); // a vote stays open through the pause
    if (input.locked) show(null);
    else if (current === "game") (show("pause"), (pausedAt = performance.now()));
  });
  addEventListener("keydown", (e) => {
    if (e.code === "KeyP" && input.locked) engine.set_pvs((pvs = !pvs));
    if (e.code === "KeyV" && input.locked) engine.set_noclip(!engine.noclip());
    const slot = /^Digit([0-9])$/.exec(e.code);
    if (e.code === "KeyH" && input.locked && !e.repeat) toggleHandMenu();
    if (slot && input.locked && shownMenu) shownMenu.pick(Number(slot[1]));
    else if (slot && input.locked && Number(slot[1]) >= 1 && Number(slot[1]) <= 5) engine.select_slot(Number(slot[1]));
    if (e.code === "KeyB" && input.locked && server && engine.round_state()[6]) openBuyMenu();
    if (e.code === "KeyG" && input.locked) engine.drop_weapon();
    if (e.code === "KeyN" && input.locked && !e.repeat) engine.night_vision();
    if ((e.code === "KeyY" || e.code === "KeyU") && input.locked && server && !e.repeat) {
      e.preventDefault(); // the key that opens the box isn't typed into it
      input.release();
      chat.open(e.code === "KeyU");
    }
    if (e.code === "Comma" && input.locked) engine.buy(AMMO_PACK.primary);
    if (e.code === "Period" && input.locked) engine.buy(AMMO_PACK.secondary);
    if (e.code === "KeyQ" && input.locked) engine.select_last();
    if (slot && current === "team") teamList.querySelector<HTMLButtonElement>(`button[data-key="${slot[1]}"]`)?.click();
    // Esc in the pause menu goes back in. In fullscreen the page itself released the mouse, so
    // Chrome re-locks without a click; outside it the browser took Esc and only a click re-locks.
    if (e.code === "Escape" && current === "pause" && !e.repeat && performance.now() - pausedAt > 300) resume(); // not the Esc that paused
    // Alt+Enter (Option+Enter on a Mac), the classic game toggle: a lone key was too easy to hit.
    if (e.code === "Enter" && e.altKey && !e.repeat && (input.locked || current === "pause")) (e.preventDefault(), toggleFullscreen());
    if (e.code === "Escape" && current === "team") teamList.querySelector<HTMLButtonElement>("button.cancel")?.click();
    if (e.code === "KeyM" && input.locked && server) openTeamMenu();
    if (e.code === "Backquote") hud.fps.style.visibility = (perfEl.hidden = !perfEl.hidden) ? "" : "hidden";
    // Also in the team menu, so a joining player sees the teams before picking one.
    if (e.code === "Tab" && (input.locked || (current === "team" && server))) {
      e.preventDefault();
      if (!e.repeat) drawScoreboard(engine.scores_json(), engine.round_state().subarray(2, 4));
      hud.scoreboard.hidden = false;
    }
  });
  // Mouse wheel: next/previous weapon (CS invnext/invprev).
  canvas.addEventListener("wheel", (e) => {
    if (input.locked && e.deltaY) engine.select_next(e.deltaY > 0 ? 1 : -1);
  }, { passive: true });
  addEventListener("keyup", (e) => {
    if (e.code === "Tab") hud.scoreboard.hidden = true;
  });
  hud.root.hidden = false;

  let last = performance.now();
  let nextOverlay = 0;
  let centerUntil = 0;
  const frame = (now: number) => {
    const dt = (now - last) / 1000;
    last = now;
    if (fitCanvas()) engine.resize(canvas.width, canvas.height);
    const [yaw, pitch] = input.takeLook();
    const t0 = performance.now();
    engine.frame(dt, input.takeButtons(), yaw, pitch);
    perf.record(dt * 1000, performance.now() - t0);
    const round = server ? engine.round_state() : null;
    drawHud(hudView, engine.hud(), weaponIds[engine.current_weapon()] ?? "", now, spectating(), round, engine.spectating_name());
    for (const c of engine.take_center()) {
      setText(hud.center, c);
      centerUntil = now + 5000;
    }
    if (centerUntil && now >= centerUntil) {
      setText(hud.center, "");
      centerUntil = 0;
    }
    if (engine.net_take_team_refused()) openTeamMenu("That team is full: pick the other one or Auto-Select.");
    for (const k of engine.take_feed()) hudView.pushKill(JSON.parse(k) as KillEntry);
    for (const c of engine.take_chat()) chat.push(JSON.parse(c) as ChatLine, now);
    const vote = engine.net_take_vote();
    if (vote) {
      const { maps, seconds } = JSON.parse(vote) as { maps: string[]; seconds: number };
      openMenu("vote", "Choose the next map", maps.map((m): [string, boolean] => [m, false]), (n) => engine.vote(n - 1), false, seconds);
    }
    chat.update(now);
    if (ws?.readyState === WebSocket.OPEN) for (const m of engine.net_take()) ws.send(m);
    if (!roomShown && server && engine.net_room()) {
      roomShown = true;
      showInvite(server, engine.net_room());
      if (current === "loading") loading(`${currentMap} · ${engine.backend()} · room ${engine.net_room()}`, null);
    }
    if (now >= nextOverlay) {
      nextOverlay = now + 250;
      const s = perf.summary();
      setText(hud.fps, `${s.fps.toFixed(0)} fps`);
      const st = engine.stats();
      const heap = jsHeapMB();
      if (!hud.scoreboard.hidden) drawScoreboard(engine.scores_json(), engine.round_state().subarray(2, 4));
      const net = st[14]
        ? `\nnet ping ${st[15].toFixed(0)} ms  snapshots ${st[16]}  gaps ${st[17]}  pred err ${st[18].toFixed(2)}`
        : server
          ? `\nnet ${engine.net_status()}`
          : "";
      perfEl.textContent =
        `${engine.backend()}  ${canvas.width}x${canvas.height}\n` +
        `fps ${s.fps.toFixed(0)}  frame p50 ${s.p50.toFixed(2)} p99 ${s.p99.toFixed(2)} ms\n` +
        `cpu (engine.frame) p50 ${s.cpu50.toFixed(2)} p99 ${s.cpu99.toFixed(2)} ms\n` +
        `leaves ${st[0]}  faces ${st[1]}  draws ${st[2]}  tris ${st[3] / 3}  pvs ${pvs ? "on" : "OFF"}\n` +
        `eye ${st[4].toFixed(0)} ${st[5].toFixed(0)} ${st[6].toFixed(0)}  yaw ${st[7].toFixed(0)}  speed ${st[8].toFixed(0)}` +
        `${engine.noclip() ? "  NOCLIP" : st[9] ? "  ground" : "  air"}${st[10] ? " duck" : ""}  ticks ${st[11]}\n` +
        `weapon ${weaponNames[engine.current_weapon()]}  models ${st[12]}  sounds decoded ${st[13]}\n` +
        `wasm mem ${(wasm.memory.buffer.byteLength / 1048576).toFixed(1)} MB` +
        (heap !== null ? `  js heap ${heap.toFixed(1)} MB` : "") +
        net;
    }
    requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);
}

let wasmMemory: WebAssembly.Memory | null = null;

async function boot() {
  show("main");
  for (const b of playButtons) b.disabled = true;
  applySettings();
  engineReady = prepare();
  engineReady.catch((e) => {
    dataStatus.textContent = `Could not load the game: ${e instanceof Error ? e.message : e}`;
    dataStatus.classList.add("error");
  });
  // Live star count; stays hidden if GitHub's API fails or rate-limits (60/h per IP).
  fetch("https://api.github.com/repos/datwalkerv/datstrike")
    .then((r) => r.json())
    .then((j) => {
      if (typeof j.stargazers_count !== "number") return;
      const el = $("gh-stars");
      el.textContent = String(j.stargazers_count);
      el.hidden = false;
    })
    .catch(() => {});
  await loadServers();
  if (!servers.length) {
    for (const b of playButtons) b.hidden = true;
    dataStatus.textContent = "No game server is configured.";
  }
  // Invite link: ?room=CODE[&server=wss://…] joins directly; ?name= sets the player name.
  const name = params.get("name");
  if (name) {
    settings.name = name.slice(0, 24);
    nameInput.value = settings.name;
    config.save(settings);
  }
  const room = parseRoom(params.get("room") ?? "");
  const server = params.get("server") ?? servers[0]?.url;
  if (room && server) await startGame(server, room[0]);
  else if (import.meta.env.DEV && params.has("play")) await startGame(null); // offline sandbox for engine checks
}

boot().catch((e) => fail(String(e instanceof Error ? e.message : e)));
