// Player settings, kept in localStorage. Applied to the engine/input when a game starts and live
// from the settings screen (renderer: on the next start).
import { Buttons } from "./input";

export type Action = Exclude<keyof typeof Buttons, "ATTACK" | "ATTACK2">;
export const ACTIONS: Action[] = ["FORWARD", "BACK", "LEFT", "RIGHT", "JUMP", "DUCK", "WALK", "RELOAD"];

export interface Settings {
  name: string;
  sensitivity: number;
  invertY: boolean;
  fov: number;
  volume: number;
  brightness: number;
  renderer: "auto" | "webgl2";
  /** KeyboardEvent.code -> action. Attack stays on the left mouse button. */
  binds: Record<string, Action>;
}

export const DEFAULT_BINDS: Record<string, Action> = {
  KeyW: "FORWARD", KeyS: "BACK", KeyA: "LEFT", KeyD: "RIGHT",
  Space: "JUMP", ControlLeft: "DUCK", KeyC: "DUCK", ShiftLeft: "WALK", KeyR: "RELOAD",
};

const KEY = "datstrike.settings";

export const defaults = (): Settings => ({
  name: localStorage.getItem("datstrike.name") ?? `player${Math.floor(Math.random() * 1000)}`,
  sensitivity: 3,
  invertY: false,
  fov: 90,
  volume: 0.8,
  // GoldSrc-style overbright (the engine's default).
  brightness: 2,
  renderer: "auto",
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
  return {
    name: typeof s.name === "string" && s.name.trim() ? s.name.slice(0, 24) : d.name,
    sensitivity: clamp(s.sensitivity, 0.1, 20, d.sensitivity),
    invertY: typeof s.invertY === "boolean" ? s.invertY : d.invertY,
    fov: clamp(s.fov, 70, 110, d.fov),
    volume: clamp(s.volume, 0, 1, d.volume),
    brightness: clamp(s.brightness, 1, 3, d.brightness),
    renderer: s.renderer === "webgl2" ? "webgl2" : "auto",
    binds: Object.keys(binds).length ? binds : d.binds,
  };
}

export function save(s: Settings) {
  localStorage.setItem(KEY, JSON.stringify(s));
}

/** Input's bind table (code -> button bit). */
export const bindBits = (binds: Record<string, Action>) => Object.fromEntries(Object.entries(binds).map(([c, a]) => [c, Buttons[a]]));
