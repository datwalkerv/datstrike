import init, { Engine } from "./wasm/client.js";
import { Input } from "./input";
import { Perf, jsHeapMB } from "./perf";
import * as assets from "./assets";
import * as config from "./settings";
import type { ServerEntry } from "../api/servers";
import weaponsJson from "../../data/weapons.json?raw";

const MAP = "de_dust2"; // the pak URLs come from virtual:game-data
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
  hit: $<HTMLDivElement>("hitmarker"),
  health: $<HTMLDivElement>("health"),
  ammo: $<HTMLDivElement>("ammo"),
  score: $<HTMLDivElement>("score"),
  dead: $<HTMLDivElement>("dead"),
  feed: $<HTMLOListElement>("feed"),
  scoreboard: $<HTMLDivElement>("scoreboard"),
};
const FEED_SECONDS = 5;

let settings = config.load();
const input = new Input(canvas);
/** The running game, once started (one per page load; quitting reloads the page). */
let game: { engine: Engine; ws: WebSocket | null } | null = null;

// ---- screens ----
type Screen = "main" | "servers" | "settings" | "loading" | "pause";
/** "game" while the overlay is hidden and the player is in control. */
let current: Screen | "game" = "main";
/** Where Settings/Servers' Back returns to. */
let backTo: Screen = "main";
function show(screen: Screen | null) {
  overlay.hidden = screen === null;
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
  status.textContent = msg;
  status.classList.add("error");
  progress.hidden = play.hidden = true;
  $("loading-back").hidden = false;
}
// Back to the menu reloads: the engine and socket are per page.
// shortcut: reload instead of tearing the engine down; fine while startup takes ~1 s from cache.
const toMenu = () => (location.href = location.pathname);
$("loading-back").onclick = () => (game ? toMenu() : show("main"));
$("quit").onclick = toMenu;

// ---- game data ----
// Downloads and builds the world while the menu shows, so Play is instant.
const playButtons = [$<HTMLButtonElement>("play-offline"), $<HTMLButtonElement>("open-servers")];
const dataStatus = $("data-status");
let engineReady: Promise<Engine>;
/** Startup timings (ms since navigation start), for the perf overlay and README measurements. */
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
  dataStatus.textContent = `Ready · ${engine.backend()}`;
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
};

// ---- servers ----
$("open-servers").onclick = async () => {
  backTo = "main";
  show("servers");
  const body = $("server-list").querySelector("tbody")!;
  body.replaceChildren();
  let list: ServerEntry[] = [];
  try {
    const res = await fetch("/api/servers");
    if (res.ok) list = (await res.json()) as ServerEntry[];
  } catch {
    /* offline or no API: empty list */
  }
  // shortcut: no player counts or ping in the list; that needs a status query in the protocol.
  body.replaceChildren(
    ...list.map((s) => {
      const tr = document.createElement("tr");
      const name = document.createElement("td");
      name.textContent = s.name;
      const url = document.createElement("td");
      url.textContent = s.url;
      url.className = "muted";
      const td = document.createElement("td");
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = "Join";
      b.onclick = () => startGame(s.url);
      td.append(b);
      tr.append(name, url, td);
      return tr;
    }),
  );
  $("servers-empty").hidden = list.length > 0;
};
$<HTMLFormElement>("direct").onsubmit = (e) => {
  e.preventDefault();
  startGame($<HTMLInputElement>("direct-url").value.trim());
};
$("play-offline").onclick = () => startGame(null);

// ---- settings ----
const form = $<HTMLFormElement>("settings");
function applySettings() {
  input.sensitivity = settings.sensitivity;
  input.invertY = settings.invertY;
  input.binds = config.bindBits(settings.binds);
  if (game) {
    game.engine.set_fov(settings.fov);
    game.engine.set_volume(settings.volume);
    game.engine.set_lighting(settings.brightness, 1);
  }
}
function fillSettings() {
  for (const el of form.elements as unknown as Iterable<HTMLInputElement>) {
    const v = settings[el.name as keyof config.Settings];
    if (el.type === "checkbox") el.checked = v as boolean;
    else if (el.name) el.value = String(v);
    const out = el.nextElementSibling;
    if (out instanceof HTMLOutputElement) out.value = el.value;
  }
  drawBinds();
}
form.oninput = (e) => {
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

const ACTION_LABELS: Record<config.Action, string> = {
  FORWARD: "Forward", BACK: "Back", LEFT: "Strafe left", RIGHT: "Strafe right",
  JUMP: "Jump", DUCK: "Crouch", WALK: "Walk", RELOAD: "Reload",
};
/** Key codes reserved by the game UI. */
const RESERVED = new Set(["Escape", "Tab", "Backquote", "KeyV", "KeyP", ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => `Digit${n}`)]);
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
$("pause-settings").onclick = openSettings("pause");
$("reset-settings").onclick = () => {
  settings = { ...config.defaults(), name: settings.name };
  config.save(settings);
  fillSettings();
  applySettings();
};
$("fullscreen").onclick = () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()).catch(() => {});

/** Append kill-feed lines; each disappears after a few seconds. */
function pushFeed(lines: string[]) {
  for (const line of lines) {
    const li = document.createElement("li");
    li.textContent = line;
    hud.feed.append(li);
    setTimeout(() => li.remove(), FEED_SECONDS * 1000);
    while (hud.feed.children.length > 6) hud.feed.firstElementChild?.remove();
  }
}

interface ScoreRow { id: number; team: number; name: string; kills: number; deaths: number; ping: number; me: boolean }

function drawScoreboard(json: string) {
  const rows = JSON.parse(json) as ScoreRow[];
  const body = hud.scoreboard.querySelector("tbody")!;
  body.replaceChildren(
    ...rows.map((r) => {
      const tr = document.createElement("tr");
      tr.className = `${r.team === 0 ? "t" : "ct"}${r.me ? " me" : ""}`;
      for (const v of [r.name, r.kills, r.deaths, r.ping]) {
        const td = document.createElement("td");
        td.textContent = String(v);
        tr.append(td);
      }
      return tr;
    }),
  );
}

/** Join `url`. The page owns the socket; the engine encodes/decodes the protocol. */
function connect(engine: Engine, url: string, name: string, onStatus: (s: string) => void): WebSocket {
  const ws = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  let opened = false;
  ws.onopen = () => {
    opened = true;
    engine.net_connect(name);
    // Send the hello now: a background tab gets no animation frames to flush it.
    for (const m of engine.net_take()) ws.send(m);
  };
  ws.onmessage = (e) => {
    try {
      engine.net_receive(new Uint8Array(e.data as ArrayBuffer));
    } catch (err) {
      console.error("bad server message", err);
      ws.close();
    }
  };
  ws.onclose = () => {
    const s = engine.net_status();
    if (!opened) onStatus(`Cannot reach ${url}.` + (import.meta.env.DEV ? " Is the server running? (cargo run -p server --release)" : " The server may be down; try again later."));
    else onStatus(s.startsWith("rejected") ? `Server ${s}` : `Disconnected from ${url}`);
  };
  return ws;
}

/** Write text only when it changed (avoids needless DOM work every frame). */
function setText(el: HTMLElement, text: string) {
  if (el.textContent !== text) el.textContent = text;
}

/** Update the HUD from `Engine::hud()`: see crates/client/src/web/mod.rs for the layout. */
function drawHud(h: Float32Array | number[], weapon: string) {
  const [health, alive, clip, reserve, reloading, gapPx, kills, headshots, hit, respawnIn] = h;
  setText(hud.health, `+ ${health}`);
  setText(hud.ammo, clip < 0 ? weapon : `${reloading ? "reloading" : clip} / ${reserve}  ${weapon}`);
  setText(hud.score, `kills ${kills}  (${headshots} hs)`);
  hud.health.classList.toggle("low", health <= 25);
  hud.dead.hidden = alive > 0;
  if (!alive) setText(hud.dead, `You died · respawning in ${Math.ceil(respawnIn)}`);
  hud.crosshair.hidden = !alive;
  // Gap in CSS px: engine gives canvas px; keep a minimum so the centre stays readable.
  const gap = `${Math.max(3, gapPx / (canvas.width / canvas.clientWidth)).toFixed(1)}px`;
  if (hud.crosshair.style.getPropertyValue("--gap") !== gap) hud.crosshair.style.setProperty("--gap", gap);
  hud.hit.style.opacity = String(hit);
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

async function startGame(server: string | null) {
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
  game = { engine, ws: null };
  applySettings();
  if (server) {
    localStorage.setItem("datstrike.name", settings.name);
    game.ws = connect(engine, server, settings.name, (msg) => {
      if (input.locked) document.exitPointerLock();
      fail(msg);
    });
  }
  run(engine, server);
}

function run(engine: Engine, server: string | null) {
  const wasm = { memory: wasmMemory! };
  const ws = game!.ws;
  const weaponNames = engine.weapon_names();
  const perf = new Perf();
  let pvs = true;
  $("loading-title").textContent = "Ready";
  loading(`${MAP} · ${engine.backend()}`, null);
  play.hidden = false;
  play.focus();
  const start = () => {
    engine.resume_audio();
    input.lock().catch(() => {});
  };
  play.onclick = start;
  $("resume").onclick = start;
  canvas.onclick = start;
  document.addEventListener("pointerlockchange", () => {
    if (input.locked) show(null);
    else if (current === "game") show("pause");
  });
  addEventListener("keydown", (e) => {
    if (e.code === "KeyP" && input.locked) engine.set_pvs((pvs = !pvs));
    if (e.code === "KeyV" && input.locked) engine.set_noclip(!engine.noclip());
    const slot = /^Digit([1-9])$/.exec(e.code);
    if (slot && input.locked) engine.select_weapon(Number(slot[1]) - 1);
    if (e.code === "Backquote") perfEl.hidden = !perfEl.hidden;
    if (e.code === "Tab" && input.locked) {
      e.preventDefault();
      if (!e.repeat) drawScoreboard(engine.scores_json());
      hud.scoreboard.hidden = false;
    }
  });
  addEventListener("keyup", (e) => {
    if (e.code === "Tab") hud.scoreboard.hidden = true;
  });
  hud.root.hidden = false;

  let last = performance.now();
  let nextOverlay = 0;
  const frame = (now: number) => {
    const dt = (now - last) / 1000;
    last = now;
    if (fitCanvas()) engine.resize(canvas.width, canvas.height);
    const [yaw, pitch] = input.takeLook();
    const t0 = performance.now();
    engine.frame(dt, input.takeButtons(), yaw, pitch);
    perf.record(dt * 1000, performance.now() - t0);
    drawHud(engine.hud(), weaponNames[engine.current_weapon()]);
    pushFeed(engine.take_feed());
    if (ws?.readyState === WebSocket.OPEN) for (const m of engine.net_take()) ws.send(m);
    if (now >= nextOverlay) {
      nextOverlay = now + 250;
      const s = perf.summary();
      const st = engine.stats();
      const heap = jsHeapMB();
      if (!hud.scoreboard.hidden) drawScoreboard(engine.scores_json());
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
  // Deep link: ?server=wss://… joins directly; ?name= sets the player name.
  const name = params.get("name");
  if (name) {
    settings.name = name.slice(0, 24);
    nameInput.value = settings.name;
    config.save(settings);
  }
  const server = params.get("server");
  if (server) await startGame(server);
  else if (params.has("play")) await startGame(null);
}

boot().catch((e) => fail(String(e instanceof Error ? e.message : e)));
