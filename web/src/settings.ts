// Player settings, kept in localStorage. Applied to the engine/input when a game starts and live
// from the settings screen (renderer: on the next start).
import { Buttons } from "./input";

export type Action = Exclude<keyof typeof Buttons, "ATTACK" | "ATTACK2">;
export const ACTIONS: Action[] = ["FORWARD", "BACK", "LEFT", "RIGHT", "JUMP", "DUCK", "WALK", "RELOAD", "USE"];

export interface Settings {
  name: string;
  sensitivity: number;
  invertY: boolean;
  fov: number;
  /** 0–1 slider; loudness follows its square (`Engine::set_volume`). Renamed from `volume`, so
   * a saved value from when the default was full loudness falls back to the new default. */
  vol: number;
  brightness: number;
  renderer: "auto" | "webgl2";
  showFps: boolean;
  /** HUD sprite tint (#rrggbb), CS 1.6 yellow by default. */
  hudColor: string;
  /** Crosshair: colour (#rrggbb), arm length, thickness, minimum gap (CSS px), widen with spread, centre dot. */
  xhColor: string;
  xhSize: number;
  xhThick: number;
  xhGap: number;
  xhDynamic: boolean;
  xhDot: boolean;
  /** The first-person weapon in the left hand (the H menu; CS `cl_righthand 0`). */
  leftHand: boolean;
  /** KeyboardEvent.code -> action. Attack stays on the left mouse button. */
  binds: Record<string, Action>;
}

export const DEFAULT_BINDS: Record<string, Action> = {
  KeyW: "FORWARD", KeyS: "BACK", KeyA: "LEFT", KeyD: "RIGHT",
  Space: "JUMP", ControlLeft: "DUCK", KeyC: "DUCK", ShiftLeft: "WALK", KeyR: "RELOAD", KeyE: "USE",
};

const KEY = "datstrike.settings";

export const defaults = (): Settings => ({
  name: localStorage.getItem("datstrike.name") ?? `player${Math.floor(Math.random() * 1000)}`,
  sensitivity: 3,
  invertY: false,
  fov: 90,
  vol: 0.5,
  // GoldSrc-style overbright (the engine's default).
  brightness: 2,
  renderer: "auto",
  showFps: true,
  hudColor: "#ffa000",
  xhColor: "#32fa32",
  xhSize: 7,
  xhThick: 1,
  xhGap: 4,
  xhDynamic: true,
  xhDot: false,
  leftHand: false,
  binds: { ...DEFAULT_BINDS },
});

const clamp = (v: unknown, lo: number, hi: number, d: number) => (typeof v === "number" && Number.isFinite(v) ? Math.min(hi, Math.max(lo, v)) : d);

/** Stored settings, each value validated (storage is user-editable). */
export function load(): Settings {
  const d = defaults();
  let s: Partial<Settings> = {};
  try {
    s = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Settings>;
  } catch {
    /* corrupt: defaults */
  }
  const binds: Record<string, Action> = {};
  for (const [code, a] of Object.entries(s.binds ?? {})) if (ACTIONS.includes(a)) binds[code] = a;
  // Actions added since the binds were saved (E for use) get their default key if it is free.
  for (const [code, a] of Object.entries(DEFAULT_BINDS)) if (Object.keys(binds).length && !Object.values(binds).includes(a) && !(code in binds)) binds[code] = a;
  const bool = (v: unknown, d: boolean) => (typeof v === "boolean" ? v : d);
  const hex = (v: unknown, d: string) => (typeof v === "string" && /^#[0-9a-f]{6}$/i.test(v) ? v : d);
  return {
    name: typeof s.name === "string" && s.name.trim() ? s.name.slice(0, 24) : d.name,
    sensitivity: clamp(s.sensitivity, 0.1, 20, d.sensitivity),
    invertY: bool(s.invertY, d.invertY),
    fov: clamp(s.fov, 70, 110, d.fov),
    vol: clamp(s.vol, 0, 1, d.vol),
    brightness: clamp(s.brightness, 1, 3, d.brightness),
    renderer: s.renderer === "webgl2" ? "webgl2" : "auto",
    showFps: bool(s.showFps, d.showFps),
    hudColor: hex(s.hudColor, d.hudColor),
    xhColor: hex(s.xhColor, d.xhColor),
    xhSize: clamp(s.xhSize, 1, 30, d.xhSize),
    xhThick: clamp(s.xhThick, 1, 6, d.xhThick),
    xhGap: clamp(s.xhGap, 0, 20, d.xhGap),
    xhDynamic: bool(s.xhDynamic, d.xhDynamic),
    xhDot: bool(s.xhDot, d.xhDot),
    leftHand: bool(s.leftHand, d.leftHand),
    binds: Object.keys(binds).length ? binds : d.binds,
  };
}

export function save(s: Settings) {
  localStorage.setItem(KEY, JSON.stringify(s));
}

/** Input's bind table (code -> button bit). */
export const bindBits = (binds: Record<string, Action>) => Object.fromEntries(Object.entries(binds).map(([c, a]) => [c, Buttons[a]]));
