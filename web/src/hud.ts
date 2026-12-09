// The CS 1.6 HUD drawn from the game's own sprite sheets (640hud*.spr), the way GoldSrc does it:
// additive, tinted, numbers brightening when they change and fading back.
// Rects come from cstrike/sprites/hud.txt and weapon_*.txt (the 640 layout); positions and fades
// follow the HL SDK's health.cpp, ammo.cpp and deathmsg.cpp.
import hud1Url from "@ui/sprites/640hud1.spr";
import hud7Url from "@ui/sprites/640hud7.spr";
import hud2Url from "@ui/sprites/640hud2.spr";
import hud16Url from "@ui/sprites/640hud16.spr";

type Rect = readonly [x: number, y: number, w: number, h: number];
type Rgb = readonly [number, number, number];

const DIGIT_X = [0, 23, 47, 70, 95, 119, 144, 169, 192, 216];
const DIGIT_W = 20;
const FONT_H = 25;
const CROSS: Rect = [48, 25, 24, 24];
const DOLLAR: Rect = [192, 25, 18, 25];
const PLUS: Rect = [223, 25, 17, 23];
const MINUS: Rect = [210, 25, 13, 23];
const STOPWATCH: Rect = [144, 72, 24, 24];
const SUIT_EMPTY: Rect = [24, 25, 24, 24];
const SUIT_FULL: Rect = [0, 25, 24, 24];
const SUITHELMET_EMPTY: Rect = [24, 124, 24, 24];
const SUITHELMET_FULL: Rect = [0, 124, 24, 24];
const BUYZONE: Rect = [96, 148, 32, 32];
const DEFUSER: Rect = [32, 148, 32, 32];
const C4: Rect = [0, 148, 32, 32];
/** Ammo icons from each weapon_*.txt `ammo` line (640hud7). */
const AMMO_ICON: Record<string, Rect> = {
  ak47: [72, 72, 24, 24], aug: [0, 96, 24, 24], awp: [24, 96, 24, 24], deagle: [24, 72, 24, 24], elite: [48, 72, 24, 24],
  famas: [0, 96, 24, 24], fiveseven: [120, 96, 24, 24], g3sg1: [72, 72, 24, 24], galil: [0, 96, 24, 24], glock18: [48, 72, 24, 24],
  m249: [0, 96, 24, 24], m3: [0, 72, 24, 24], m4a1: [0, 96, 24, 24], mac10: [96, 72, 24, 24], mp5navy: [48, 72, 24, 24],
  p228: [120, 72, 24, 24], p90: [120, 96, 24, 24], scout: [72, 72, 24, 24], sg550: [0, 96, 24, 24], sg552: [0, 96, 24, 24],
  tmp: [48, 72, 24, 24], ump45: [96, 72, 24, 24], usp: [96, 72, 24, 24], xm1014: [0, 72, 24, 24],
  flashbang: [48, 96, 24, 24], hegrenade: [72, 96, 24, 24], smokegrenade: [144, 96, 24, 24],
};
/** Kill feed icons: hud.txt `d_<weapon>` (640 layout), by sheet (1, 2 or 16 = 640hudN.spr). */
const KILL_ICON: Record<string, readonly [sheet: 1 | 2 | 16, ...Rect]> = {
  knife: [1, 192, 0, 48, 16], ak47: [1, 192, 80, 48, 16], awp: [1, 192, 128, 48, 16], deagle: [1, 224, 16, 32, 16],
  famas: [2, 192, 144, 48, 16], fiveseven: [16, 192, 0, 32, 16], flashbang: [1, 192, 192, 48, 16], g3sg1: [1, 192, 144, 48, 16],
  galil: [2, 192, 160, 48, 16], glock18: [1, 192, 16, 32, 16], hegrenade: [1, 224, 192, 32, 16], m249: [1, 192, 160, 48, 16],
  m3: [1, 192, 48, 48, 16], m4a1: [1, 192, 96, 48, 16], mp5navy: [1, 192, 64, 32, 16], p228: [1, 224, 32, 32, 16],
  p90: [1, 192, 176, 48, 16], scout: [1, 192, 208, 48, 16], sg550: [16, 192, 48, 48, 16], sg552: [1, 192, 112, 48, 16],
  ump45: [16, 192, 80, 48, 16], usp: [1, 192, 32, 32, 16], tmp: [1, 224, 64, 32, 16], xm1014: [1, 192, 224, 48, 16],
  aug: [1, 148, 240, 44, 16], mac10: [1, 109, 240, 34, 16], elite: [1, 52, 240, 57, 16],
};
const HEADSHOT: Rect = [0, 240, 36, 16];
const SKULL: Rect = [72, 25, 12, 12];

const YELLOWISH: Rgb = [255, 160, 0];
const REDISH: Rgb = [250, 0, 0];
const GREENISH: Rgb = [0, 250, 0];
const KILL_ICON_RGB: Rgb = [255, 80, 0];
const MIN_ALPHA = 100;
/** CS team colours: 0 terrorists, 1 counter-terrorists. */
export const TEAM_RGB: Record<number, string> = { 0: "rgb(255 64 64)", 1: "rgb(153 204 255)" };

/**
 * Decode a GoldSrc sprite (IDSP v2, first frame) tinted by `tint`, as RGBA whose premultiplied
 * colour equals the additive colour: black becomes transparent.
 */
export function decodeSpr(buf: ArrayBuffer, tint: Rgb): ImageData {
  const v = new DataView(buf);
  if (buf.byteLength < 42 || v.getUint32(0, true) !== 0x50534449 || v.getInt32(4, true) !== 2) throw new Error("not a GoldSrc v2 sprite");
  const palCount = v.getInt16(40, true);
  const o = 42 + palCount * 3;
  if (palCount <= 0 || buf.byteLength < o + 20) throw new Error("truncated sprite");
  const pal = new Uint8Array(buf, 42, palCount * 3);
  const w = v.getInt32(o + 12, true);
  const h = v.getInt32(o + 16, true);
  if (w <= 0 || h <= 0 || buf.byteLength < o + 20 + w * h) throw new Error("truncated sprite");
  const px = new Uint8Array(buf, o + 20, w * h);
  const img = new ImageData(w, h);
  for (let i = 0; i < px.length; i++) {
    const p = Math.min(px[i], palCount - 1) * 3;
    const r = (pal[p] * tint[0]) / 255, g = (pal[p + 1] * tint[1]) / 255, b = (pal[p + 2] * tint[2]) / 255;
    const a = Math.max(r, g, b);
    if (a === 0) continue;
    img.data.set([(r * 255) / a, (g * 255) / a, (b * 255) / a, a], i * 4);
  }
  return img;
}

function toCanvas(img: ImageData): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = img.width;
  c.height = img.height;
  c.getContext("2d")!.putImageData(img, 0, 0);
  return c;
}

function crop(sheet: HTMLCanvasElement, [x, y, w, h]: Rect): string {
  const c = document.createElement("canvas");
  c.width = w;
  c.height = h;
  c.getContext("2d")!.drawImage(sheet, x, y, w, h, 0, 0, w, h);
  return c.toDataURL();
}

export interface HudState {
  health: number;
  alive: boolean;
  /** -1 for weapons without ammo (the knife). */
  clip: number;
  reserve: number;
  weapon: string;
  /** Null hides it (offline, spectating). */
  money: number | null;
  /** Round clock in seconds; null hides it (warmup, bomb planted, round over). */
  timer: number | null;
  /** Rounds won [T, CT]; null hides it (offline). */
  score: readonly [number, number] | null;
  /** Horizontal speed (units/s) for the speed counter addon; null hides it. */
  speed: number | null;
  armor: number;
  helmet: boolean;
  /** Status icons: in a buy zone with buy time left; carrying a defuse kit. */
  buyzone: boolean;
  defuser: boolean;
  /** The C4: 0 not carried, 1 carried, 2 carried in a bomb site (the icon flashes). */
  c4: number;
}

export interface KillEntry {
  killer: { name: string; team: number | null } | null;
  victim: { name: string; team: number | null };
  weapon: string | null;
  headshot: boolean;
}

export class Hud {
  private ctx: CanvasRenderingContext2D;
  private healthFade = 0;
  private armorFade = 0;
  private ammoFade = 0;
  private last = { health: -1, armor: -1, clip: -2, reserve: -1, weapon: "" };
  private lastMoney: number | null = null;
  /** The last money change and its remaining display time (cl_dll money.cpp shows it for ~2 s). */
  private moneyDelta = 0;
  private moneyFade = 0;
  private lastTime = 0;

  private constructor(
    private canvas: HTMLCanvasElement,
    private feed: HTMLElement,
    private sheets: { yellow: HTMLCanvasElement; red: HTMLCanvasElement; green: HTMLCanvasElement },
    private killIcons: Record<string, string>,
    private hud7: ArrayBuffer,
  ) {
    this.ctx = canvas.getContext("2d")!;
  }

  static async load(canvas: HTMLCanvasElement, feed: HTMLElement): Promise<Hud> {
    const [hud1, hud7, hud2, hud16] = await Promise.all(
      [hud1Url, hud7Url, hud2Url, hud16Url].map(async (u) => {
        const r = await fetch(u);
        if (!r.ok) throw new Error(`${u}: HTTP ${r.status}`);
        return r.arrayBuffer();
      }),
    );
    const icons = { 1: toCanvas(decodeSpr(hud1, KILL_ICON_RGB)), 2: toCanvas(decodeSpr(hud2, KILL_ICON_RGB)), 16: toCanvas(decodeSpr(hud16, KILL_ICON_RGB)) };
    const killIcons: Record<string, string> = { headshot: crop(icons[1], HEADSHOT), skull: crop(toCanvas(decodeSpr(hud7, KILL_ICON_RGB)), SKULL) };
    for (const [id, [n, ...r]] of Object.entries(KILL_ICON)) killIcons[id] = crop(icons[n], r as unknown as Rect);
    const sheet = (rgb: Rgb) => toCanvas(decodeSpr(hud7, rgb));
    return new Hud(canvas, feed, { yellow: sheet(YELLOWISH), red: sheet(REDISH), green: sheet(GREENISH) }, killIcons, hud7);
  }

  /** The colour of the normal (yellow) HUD, `#rrggbb`; low health and money changes keep red/green. */
  private tint: Rgb = YELLOWISH;
  setColor(hex: string) {
    const rgb = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as unknown as Rgb;
    if (rgb.some((c) => !Number.isFinite(c)) || rgb.join() === this.tint.join()) return;
    this.tint = rgb;
    this.sheets.yellow = toCanvas(decodeSpr(this.hud7, rgb));
  }

  /** CS draws the 640 sprites 1:1 at 1024×768; scale with the window height. */
  private scale() {
    return Math.max(0.75, this.canvas.clientHeight / 768);
  }

  draw(s: HudState, now: number) {
    const dt = this.lastTime ? Math.min(0.25, (now - this.lastTime) / 1000) : 0;
    this.lastTime = now;
    const dpr = Math.min(devicePixelRatio, 2);
    const cw = Math.round(this.canvas.clientWidth * dpr), ch = Math.round(this.canvas.clientHeight * dpr);
    if (this.canvas.width !== cw || this.canvas.height !== ch) {
      this.canvas.width = cw;
      this.canvas.height = ch;
    }
    const k = this.scale();
    const ctx = this.ctx;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, cw, ch);
    ctx.setTransform(dpr * k, 0, 0, dpr * k, 0, 0);
    const W = this.canvas.clientWidth / k, H = this.canvas.clientHeight / k;
    const y = H - FONT_H - FONT_H / 2;
    // The round clock shows for the dead too (they watch the round).
    if (s.timer !== null) this.timer(W / 2, y, s.timer);
    if (s.score) this.score(W / 2, FONT_H / 2, s.score);
    if (!s.alive) {
      ctx.globalAlpha = 1;
      return;
    }
    if (s.money !== null) this.money(W, y - FONT_H * 2, s.money, dt);
    if (s.speed !== null) this.speed(W / 2, y - FONT_H - 4, s.speed);

    // Health (health.cpp): brightens on change, fades at 20/s; red and full bright when low.
    const health = Math.max(0, Math.ceil(s.health));
    if (health !== this.last.health) this.healthFade = 100;
    this.healthFade = Math.max(0, this.healthFade - dt * 20);
    const low = health <= 25;
    let a = health <= 15 ? 255 : MIN_ALPHA + (this.healthFade / 100) * 128;
    const healthSheet = low ? this.sheets.red : this.sheets.yellow;
    ctx.globalAlpha = a / 255;
    this.sprite(healthSheet, CROSS, CROSS[2] / 2, y);
    this.number(healthSheet, CROSS[2] + DIGIT_W / 2, y, health);

    // Armor (battery.cpp, at a fifth of the width): the empty suit with the full one filled from
    // the bottom by the armor left, then the number; brightens on change like health.
    const armor = Math.max(0, Math.floor(s.armor));
    if (armor !== this.last.armor) this.armorFade = 100;
    this.armorFade = Math.max(0, this.armorFade - dt * 20);
    ctx.globalAlpha = (MIN_ALPHA + (this.armorFade / 100) * 128) / 255;
    const [empty, full] = s.helmet ? [SUITHELMET_EMPTY, SUITHELMET_FULL] : [SUIT_EMPTY, SUIT_FULL];
    const ax = W / 5;
    this.sprite(this.sheets.yellow, empty, ax, y);
    const cut = Math.round(full[3] * (1 - Math.min(100, armor) / 100));
    if (cut < full[3]) this.sprite(this.sheets.yellow, [full[0], full[1] + cut, full[2], full[3] - cut], ax, y + cut);
    this.number(this.sheets.yellow, ax + full[2] + DIGIT_W / 2, y, armor);

    // Status icons (status_icons.cpp): left edge, from mid-height down.
    let iy = H / 2;
    ctx.globalAlpha = 1;
    // shortcut: the in-site flash is a 2 Hz blink; CS's exact flash pattern isn't matched.
    const c4 = s.c4 === 1 || (s.c4 === 2 && Math.floor(now / 250) % 2 === 0);
    for (const [on, icon] of [[s.buyzone, BUYZONE], [s.defuser, DEFUSER], [c4, C4]] as const) {
      if (!on) continue;
      this.sprite(this.sheets.green, icon, 5, iy);
      iy += icon[3] + 4;
    }

    // Ammo (ammo.cpp): clip | reserve and the ammo icon; grenades just the count; nothing for the knife.
    if (s.clip !== this.last.clip || s.reserve !== this.last.reserve || s.weapon !== this.last.weapon) this.ammoFade = 200;
    this.ammoFade = Math.max(0, this.ammoFade - dt * 20);
    const icon = AMMO_ICON[s.weapon];
    if (icon && (s.clip >= 0 || s.reserve > 0)) {
      a = Math.max(MIN_ALPHA, this.ammoFade);
      ctx.globalAlpha = a / 255;
      let x = W - 8 * DIGIT_W - icon[2];
      if (s.clip >= 0) {
        x = this.number(this.sheets.yellow, x, y, s.clip);
        const bar = DIGIT_W / 10;
        x += DIGIT_W / 2;
        ctx.fillStyle = `rgb(${this.tint.join(" ")})`;
        ctx.fillRect(x, y, bar, FONT_H);
        x += bar + DIGIT_W / 2;
      } else x = W - 4 * DIGIT_W - icon[2];
      x = this.number(this.sheets.yellow, x, y, s.reserve);
      this.sprite(this.sheets.yellow, icon, x, y - icon[3] / 8);
    }
    ctx.globalAlpha = 1;
    this.last = { health, armor, clip: s.clip, reserve: s.reserve, weapon: s.weapon };
  }

  /** Round timer (CS 1.6, bottom centre): stopwatch, minutes, a colon, two-digit seconds. */
  private timer(cx: number, y: number, seconds: number) {
    const t = Math.max(0, Math.ceil(seconds));
    const [m, sec] = [Math.floor(t / 60), t % 60];
    const sheet = this.sheets.yellow;
    this.ctx.globalAlpha = MIN_ALPHA / 255 + 0.25;
    let x = cx - (STOPWATCH[2] + DIGIT_W * 4) / 2;
    this.sprite(sheet, STOPWATCH, x, y);
    x += STOPWATCH[2] + DIGIT_W / 2;
    this.digit(sheet, x, y, m % 10);
    x += DIGIT_W;
    this.colon(x, y);
    x += DIGIT_W / 2;
    this.digit(sheet, x, y, Math.floor(sec / 10));
    this.digit(sheet, x + DIGIT_W, y, sec % 10);
  }

  /** The timer's colon: two dots in the HUD colour. */
  private colon(x: number, y: number) {
    this.ctx.fillStyle = `rgb(${this.tint.join(" ")})`;
    for (const dy of [0.3, 0.65]) this.ctx.fillRect(x + 2, y + FONT_H * dy, 3, 3);
  }

  /** Rounds won, top centre: T's on the left of the colon, CT's on the right, in the timer's style. */
  private score(cx: number, y: number, [t, ct]: readonly [number, number]) {
    const sheet = this.sheets.yellow;
    const [a, b] = [String(Math.max(0, Math.floor(t))), String(Math.max(0, Math.floor(ct)))];
    this.ctx.globalAlpha = MIN_ALPHA / 255 + 0.25;
    let x = cx - DIGIT_W / 4 - a.length * DIGIT_W;
    for (const d of a) {
      this.digit(sheet, x, y, Number(d));
      x += DIGIT_W;
    }
    this.colon(cx - 3.5, y); // its dots (at x + 2, 3 wide) centred on cx
    x = cx + DIGIT_W / 4;
    for (const d of b) {
      this.digit(sheet, x, y, Number(d));
      x += DIGIT_W;
    }
  }

  /** Speed counter, centred above the round clock, in the score's style. */
  private speed(cx: number, y: number, speed: number) {
    const digits = String(Math.max(0, Math.round(speed)));
    this.ctx.globalAlpha = MIN_ALPHA / 255 + 0.25;
    let x = cx - (digits.length * DIGIT_W) / 2;
    for (const d of digits) {
      this.digit(this.sheets.yellow, x, y, Number(d));
      x += DIGIT_W;
    }
  }

  /** Money (CS 1.6, right, above the ammo): flashes green when it grows and red when spent,
   * with the change shown under it for a moment. */
  private money(W: number, y: number, money: number, dt: number) {
    if (this.lastMoney !== null && money !== this.lastMoney) {
      this.moneyDelta = money - this.lastMoney;
      this.moneyFade = 2;
    }
    this.lastMoney = money;
    this.moneyFade = Math.max(0, this.moneyFade - dt);
    const flash = this.moneyFade > 0 ? (this.moneyDelta > 0 ? this.sheets.green : this.sheets.red) : this.sheets.yellow;
    const digits = String(Math.max(0, Math.floor(money)));
    let x = W - DIGIT_W * (digits.length + 1) - DOLLAR[2] - DIGIT_W / 2;
    this.ctx.globalAlpha = this.moneyFade > 0 ? 1 : MIN_ALPHA / 255 + 0.25;
    this.sprite(flash, DOLLAR, x, y);
    x += DOLLAR[2];
    for (const d of digits) {
      this.digit(flash, x, y, Number(d));
      x += DIGIT_W;
    }
    if (this.moneyFade > 0) {
      const sheet = this.moneyDelta > 0 ? this.sheets.green : this.sheets.red;
      const delta = String(Math.abs(this.moneyDelta));
      let dx = W - DIGIT_W * (delta.length + 1) - PLUS[2] - DIGIT_W / 2;
      this.ctx.globalAlpha = Math.min(1, this.moneyFade);
      this.sprite(sheet, this.moneyDelta > 0 ? PLUS : MINUS, dx, y + FONT_H + 2);
      dx += PLUS[2];
      for (const d of delta) {
        this.digit(sheet, dx, y + FONT_H + 2, Number(d));
        dx += DIGIT_W;
      }
    }
  }

  private digit(sheet: HTMLCanvasElement, x: number, y: number, d: number) {
    this.sprite(sheet, [DIGIT_X[d], 0, DIGIT_W, FONT_H], x, y);
  }

  private sprite(sheet: HTMLCanvasElement, [sx, sy, w, h]: Rect, x: number, y: number) {
    this.ctx.drawImage(sheet, sx, sy, w, h, x, y, w, h);
  }

  /** DrawHudNumber with DHN_3DIGITS | DHN_DRAWZERO; returns the x after the number. */
  private number(sheet: HTMLCanvasElement, x: number, y: number, n: number): number {
    n = Math.max(0, Math.floor(n));
    const digit = (d: number) => this.sprite(sheet, [DIGIT_X[d], 0, DIGIT_W, FONT_H], x, y);
    if (n >= 100) digit(Math.floor(n / 100) % 10);
    x += DIGIT_W;
    if (n >= 10) digit(Math.floor(n / 10) % 10);
    x += DIGIT_W;
    digit(n % 10);
    return x + DIGIT_W;
  }

  /** Death notice (deathmsg.cpp): killer, weapon icon, headshot, victim; right-aligned, 6 s. */
  pushKill(e: KillEntry) {
    const li = document.createElement("li");
    const k = this.scale();
    const name = (p: { name: string; team: number | null }) => {
      const span = document.createElement("span");
      span.textContent = p.name;
      span.style.color = TEAM_RGB[p.team ?? -1] ?? "#fff";
      return span;
    };
    const img = (key: string) => {
      const i = new Image();
      i.src = this.killIcons[key];
      i.alt = key;
      i.style.height = `${(key === "skull" ? 12 : 16) * k}px`;
      return i;
    };
    if (e.killer) li.append(name(e.killer));
    li.append(img(e.weapon && this.killIcons[e.weapon] ? e.weapon : "skull"));
    if (e.headshot) li.append(img("headshot"));
    li.append(name(e.victim));
    this.feed.append(li);
    setTimeout(() => li.remove(), 6000);
    while (this.feed.children.length > 4) this.feed.firstElementChild?.remove();
  }
}
