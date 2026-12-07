// Keyboard/mouse state folded into the per-frame numbers Engine.frame() takes.
// Bits must match crates/client/src/player.rs `buttons`.
export const Buttons = { FORWARD: 1, BACK: 2, LEFT: 4, RIGHT: 8, JUMP: 16, DUCK: 32, WALK: 64, ATTACK: 128, RELOAD: 256, ATTACK2: 512, USE: 1024 } as const;

/** GoldSrc `m_yaw`/`m_pitch`: degrees per mouse count at sensitivity 1. */
const M_YAW = 0.022;

/** Modifier keys and the event flag that says whether one is down. */
const MODIFIER: Record<string, "ctrlKey" | "shiftKey" | "altKey" | "metaKey"> = {
  ControlLeft: "ctrlKey", ControlRight: "ctrlKey", ShiftLeft: "shiftKey", ShiftRight: "shiftKey",
  AltLeft: "altKey", AltRight: "altKey", MetaLeft: "metaKey", MetaRight: "metaKey",
};

export class Input {
  /** Mouse buttons held, and keyboard codes held (bits come from `binds`, so Ctrl and C can share one). */
  private mouse = 0;
  private keys = new Set<string>();
  /** Keys pressed since the last frame, so a tap shorter than one frame still registers. */
  private tapped = 0;
  private dx = 0;
  private dy = 0;
  sensitivity = 3;
  invertY = false;
  /** KeyboardEvent.code -> button bit (see settings.ts). */
  binds: Record<string, number> = {};

  constructor(private canvas: HTMLCanvasElement) {
    addEventListener("keydown", (e) => this.key(e, true));
    addEventListener("keyup", (e) => this.key(e, false));
    addEventListener("blur", () => this.release());
    // Esc drops the lock before the user lets go of the keys: drop everything they held with it.
    document.addEventListener("pointerlockchange", () => this.locked || this.release());
    // Fullscreen (Chromium): capture the keys the browser reserves too (Ctrl+W, Ctrl+T, Ctrl+N...).
    const kb = (navigator as Navigator & { keyboard?: { lock(): Promise<void>; unlock(): void } }).keyboard;
    document.addEventListener("fullscreenchange", () => {
      if (document.fullscreenElement) kb?.lock().catch(() => {});
      else kb?.unlock();
    });
    const mouse = (e: MouseEvent) => (e.button === 0 ? Buttons.ATTACK : e.button === 2 ? Buttons.ATTACK2 : 0);
    addEventListener("mousedown", (e) => (this.syncModifiers(e), mouse(e) && this.setMouse(mouse(e), true)));
    addEventListener("mouseup", (e) => mouse(e) && this.setMouse(mouse(e), false));
    // Right click is the secondary attack, never the browser's menu.
    addEventListener("contextmenu", (e) => e.preventDefault());
    addEventListener("mousemove", (e) => {
      if (document.pointerLockElement !== this.canvas) return;
      this.syncModifiers(e);
      this.dx += e.movementX;
      this.dy += e.movementY;
    });
  }

  get locked() {
    return document.pointerLockElement === this.canvas;
  }

  /** Lock the mouse. Chrome refuses a new lock for about a second after Esc released one, so keep
   *  asking for a while (a click's activation lasts 5 s) while `wanted()` still holds. */
  async lock(wanted: () => boolean = () => true) {
    for (let tries = 0; ; tries++) {
      try {
        return await this.request();
      } catch (e) {
        if (this.locked || tries >= 8 || !wanted()) throw e;
        await new Promise((r) => setTimeout(r, 200));
      }
    }
  }

  /** Raw (unaccelerated) mouse input where the browser supports it. */
  private async request() {
    try {
      await this.canvas.requestPointerLock({ unadjustedMovement: true });
    } catch {
      await this.canvas.requestPointerLock();
    }
  }

  /** Buttons for this frame: held keys plus any tapped since the last call. */
  takeButtons(): number {
    let b = this.mouse | this.tapped;
    for (const code of this.keys) b |= this.binds[code] ?? 0;
    this.tapped = 0;
    return b;
  }

  /** Look deltas in degrees since the last call: [yaw, pitch]. */
  takeLook(): [number, number] {
    const s = this.sensitivity * M_YAW;
    const r: [number, number] = [-this.dx * s, (this.invertY ? -this.dy : this.dy) * s];
    this.dx = this.dy = 0;
    return r;
  }

  private key(e: KeyboardEvent, down: boolean) {
    if (this.locked) {
      // With the keyboard locked, Esc reaches the page instead of the browser: release the mouse ourselves.
      if (down && e.code === "Escape") document.exitPointerLock();
      // In game no key does its browser action (Ctrl+S, Ctrl+D, Ctrl+F...); F-keys stay (fullscreen, devtools).
      else if (!/^F\d+$/.test(e.code)) e.preventDefault();
    }
    this.syncModifiers(e);
    const bit = this.binds[e.code];
    if (bit === undefined) return;
    if (!down) return void this.keys.delete(e.code);
    if (!this.locked) return;
    this.keys.add(e.code);
    this.tapped |= bit;
  }

  /** macOS Chrome can swallow a modifier's keyup (Ctrl+Space, and Ctrl stays crouched): every
   *  event carries the real modifier state, so drop a held modifier its flag says is up. */
  private syncModifiers(e: KeyboardEvent | MouseEvent) {
    for (const code of this.keys) if (MODIFIER[code] && !e[MODIFIER[code]] && code !== (e as KeyboardEvent).code) this.keys.delete(code);
  }

  /** Let go of every key, button and pending mouse movement. */
  release() {
    this.mouse = this.tapped = this.dx = this.dy = 0;
    this.keys.clear();
  }

  /** Presses count only while locked; releases always do. */
  private setMouse(bit: number, down: boolean) {
    if (down && !this.locked) return;
    if (down) {
      this.mouse |= bit;
      this.tapped |= bit;
    } else {
      this.mouse &= ~bit;
    }
  }
}
