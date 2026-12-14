// The CS 1.6 chat (client.so CHudSayText): five lines at the bottom left, the top one scrolling away
// every hud_saytext_time (5 s), names in their team colour and the rest in con_color, plus the
// engine's message-mode line ("say: " / "say_team: ") under them while typing.
import { TEAM_RGB } from "./hud";

/** cstrike_english.txt `Cstrike_Chat_*`, indexed by sim::protocol::chat. \x01 default colour,
 *  \x03 team colour, \x04 green, a leading \x02 colours just the name. */
const FORMATS = [
  "\x02%s1 :  %s2",
  "\x01*DEAD* \x03%s1\x01 :  %s2",
  "\x01*SPEC* \x03%s1\x01 :  %s2",
  "\x01(Counter-Terrorist) \x03%s1\x01 :  %s2",
  "\x01(Terrorist) \x03%s1\x01 :  %s2",
  "\x01*DEAD*(Counter-Terrorist) \x03%s1\x01 :  %s2",
  "\x01*DEAD*(Terrorist) \x03%s1\x01 :  %s2",
  "\x01(Spectator) \x03%s1\x01 :  %s2",
  "\x02%s1 (RADIO): %s2", // Game_radio
  "%s2", // a plain server line (sim::protocol::chat::SERVER, unused)
  "\x04[Információ] \x01%s2", // a server advert (chat::ADVERT; AMXX "!g[Információ]")
];
/** GoldSrc con_color default "255 180 30". */
const DEFAULT = "rgb(255 180 30)";
const SPEC = "rgb(204 204 204)";
/** AMXX `!g` (SayText colour 4). */
const GREEN = "rgb(0 255 0)";
const MAX_LINES = 5;
const LINE_TIME = 5000;
/** HUD digit height in the 640 sprites (hud.ts FONT_H): GetTextPrintY's gHUD.m_iFontHeight. */
const HUD_FONT_H = 25;
/** Line height (VGUI "tall") at 768 lines: the cstrike scheme's Verdana 600 band for 768–1023. */
const TALL = 14;

export interface ChatLine { format: number; team: number; name: string; text: string }
type Seg = [text: string, color: string];

export class Chat {
  private lines: Seg[][] = [];
  private scrollAt = 0;
  private list = document.createElement("div");
  private prompt = document.createElement("span");
  readonly input = document.createElement("input");
  private entry = document.createElement("label");
  private measure = document.createElement("canvas").getContext("2d")!;
  /** Set while typing: `team` is say_team. */
  team: boolean | null = null;

  constructor(private root: HTMLElement) {
    this.input.maxLength = 127; // the CS message-mode buffer (sim::protocol::MAX_SAY)
    this.input.autocomplete = "off";
    this.input.spellcheck = false;
    this.entry.append(this.prompt, this.input);
    this.entry.hidden = true;
    this.list.setAttribute("aria-live", "polite");
    root.append(this.list, this.entry);
  }

  /** k = the HUD scale (window height / 768). */
  private layout() {
    const k = Math.max(0.75, innerHeight / 768);
    const lh = Math.round(TALL * k);
    // CHudSayText::GetTextPrintY: above the health/money numbers.
    const top = innerHeight - Math.trunc(HUD_FONT_H * k * 2.75) - MAX_LINES * lh - Math.trunc(lh * 0.5);
    // VGUI "tall" is the cell height; Verdana's cell is 1.215 em.
    const font = `600 ${(lh / 1.215).toFixed(2)}px Verdana, Tahoma, sans-serif`;
    Object.assign(this.root.style, { left: `${Math.round(10 * k)}px`, top: `${top}px`, font, lineHeight: `${lh}px` });
    this.list.style.height = `${MAX_LINES * lh}px`; // lines fill from the top; the entry sits below all five
    return { font, width: innerWidth - 40 - Math.round(10 * k) };
  }

  push(l: ChatLine, now: number) {
    const team = TEAM_RGB[l.team] ?? SPEC;
    const fmt = FORMATS[l.format] ?? FORMATS[0];
    const segs: Seg[] = [];
    let color = DEFAULT;
    let nameOnly = false;
    for (const part of fmt.split(/(\x01|\x02|\x03|\x04|%s1|%s2)/)) {
      if (part === "\x01") color = DEFAULT;
      else if (part === "\x04") color = GREEN;
      else if (part === "\x02") nameOnly = true;
      else if (part === "\x03") color = team;
      else if (part === "%s1") segs.push([l.name, nameOnly ? team : color]);
      else if (part === "%s2") segs.push([l.text, color]);
      else if (part) segs.push([part, color]);
    }
    const { font, width } = this.layout();
    this.measure.font = font;
    for (const line of this.wrap(segs, width)) {
      if (!this.lines.length) this.scrollAt = now + LINE_TIME;
      if (this.lines.length === MAX_LINES) this.lines.shift();
      this.lines.push(line);
    }
    this.render();
  }

  /** EnsureTextFitsInOneLineAndWrapIfHaveTo: break at the last space that fits; the rest starts
   *  the next line with that space. */
  private wrap(segs: Seg[], width: number): Seg[][] {
    const text = segs.map((s) => s[0]).join("");
    if (this.measure.measureText(text).width <= width) return [segs];
    let cut = text.length;
    while (cut > 1 && this.measure.measureText(text.slice(0, cut)).width > width) cut--;
    const space = text.lastIndexOf(" ", cut);
    if (space > 0) cut = space;
    const head: Seg[] = [], tail: Seg[] = [];
    let at = 0;
    for (const [t, c] of segs) {
      const a = Math.max(0, Math.min(t.length, cut - at));
      if (a) head.push([t.slice(0, a), c]);
      if (a < t.length) tail.push([t.slice(a), c]);
      at += t.length;
    }
    return [head, ...this.wrap(tail, width)];
  }

  /** Per frame: drop the top line when its time is up (CHudSayText::Draw). */
  update(now: number) {
    if (!this.lines.length || now < this.scrollAt) return;
    this.lines.shift();
    this.scrollAt = now + LINE_TIME;
    this.render();
  }

  private render() {
    this.layout();
    this.list.replaceChildren(
      ...this.lines.map((segs) => {
        const div = document.createElement("div");
        for (const [t, c] of segs) {
          const span = document.createElement("span");
          span.textContent = t;
          span.style.color = c;
          div.append(span);
        }
        return div;
      }),
    );
  }

  /** Message mode: `team` false is `say` (Y), true `say_team` (U). */
  open(team: boolean) {
    this.team = team;
    this.layout();
    this.prompt.textContent = team ? "say_team: " : "say: ";
    this.input.value = "";
    this.entry.hidden = false;
    this.input.focus();
  }

  close() {
    this.team = null;
    this.entry.hidden = true;
    this.input.blur();
  }
}
