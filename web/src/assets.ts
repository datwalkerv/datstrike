// Game data: the baked map and common paks, shipped with the site (zstd-compressed, content-hashed,
// cached by the browser forever) or served from assets/baked in dev. See vite.config.ts.
import { mapUrls, commonUrl, defaultMap } from "virtual:game-data";

export interface Paks { map: Uint8Array; common: Uint8Array }

async function fetchBytes(url: string, onBytes: (n: number, total: number) => void): Promise<Uint8Array> {
  const res = await fetch(url);
  if (!res.ok || !res.body) throw new Error(`${url}: HTTP ${res.status}. In dev, bake the assets first (docs/DEVELOPMENT.md "Commands").`);
  const total = Number(res.headers.get("Content-Length")) || 0;
  const chunks: Uint8Array[] = [];
  let got = 0;
  const reader = res.body.getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
    got += value.length;
    onBytes(got, total);
  }
  const out = new Uint8Array(got);
  let o = 0;
  for (const c of chunks) {
    out.set(c, o);
    o += c.length;
  }
  return out;
}

/** Download both paks in parallel; `progress` gets the overall fraction (0..1, when sizes are known). */
export async function load(progress: (fraction: number) => void): Promise<Paks> {
  const got = [0, 0];
  const total = [0, 0];
  const report = (i: number) => (n: number, t: number) => {
    got[i] = n;
    total[i] = t;
    if (total[0] && total[1]) progress((got[0] + got[1]) / (total[0] + total[1]));
  };
  const [map, common] = await Promise.all([fetchBytes(mapUrls[defaultMap], report(0)), fetchBytes(commonUrl, report(1))]);
  return { map, common };
}

/** The maps the site ships. */
export const MAPS = Object.keys(mapUrls);

/** Download another map's pak (a room on that map); `progress` gets the fraction (0..1). */
export function loadMap(name: string, progress: (fraction: number) => void): Promise<Uint8Array> {
  return fetchBytes(mapUrls[name], (n, t) => t && progress(n / t));
}
