// GoldSrc VGUI button sounds: rollover on hover, click on press, release on let go.
import rolloverUrl from "@ui/sound/buttonrollover.wav";
import clickUrl from "@ui/sound/buttonclick.wav";
import releaseUrl from "@ui/sound/buttonclickrelease.wav";

const sounds = { rollover: new Audio(rolloverUrl), click: new Audio(clickUrl), release: new Audio(releaseUrl) };

/** Play the menu sounds for every enabled button inside `root`, at `volume()` (0–1). */
export function menuSounds(root: HTMLElement, volume: () => number) {
  const play = (s: HTMLAudioElement) => {
    const a = s.cloneNode() as HTMLAudioElement; // a fresh element so quick repeats overlap
    a.volume = Math.min(1, Math.max(0, volume()));
    a.play().catch(() => {}); // blocked until the first user gesture: stay silent
  };
  const button = (e: Event) => {
    const b = (e.target as Element).closest?.("button, a");
    return b && !(b as HTMLButtonElement).disabled ? b : null;
  };
  let hovered: Element | null = null;
  root.addEventListener("pointerover", (e) => {
    const b = button(e);
    if (b && b !== hovered) play(sounds.rollover);
    hovered = b;
  });
  root.addEventListener("pointerdown", (e) => e.button === 0 && button(e) && play(sounds.click));
  root.addEventListener("pointerup", (e) => e.button === 0 && button(e) && play(sounds.release));
}
