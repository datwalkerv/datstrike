import { defineConfig, type Plugin } from "vite";
import { createReadStream, existsSync, readFileSync, statSync } from "node:fs";
import { constants, zstdCompressSync } from "node:zlib";
import { resolve, normalize, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { GET } from "./api/servers";

const BAKED = fileURLToPath(new URL("../assets/baked", import.meta.url));
/** The maps the site ships; the first is loaded behind the menu, the others when a room needs them. */
const MAPS = ["de_dust2", "fy_snow", "de_dust2_snow", "de_dust2_crancy", "de_dust2_magyar", "de_dust2_press"] as const;

// `virtual:game-data` exports the pak URLs (`commonUrl`, and `mapUrls` by map name). Dev: the plain paks from assets/baked via /dev-assets.
// Build: zstd-compressed copies with content-hashed names (cached forever; see vercel.json).
function gameData(): Plugin {
  const id = "\0virtual:game-data";
  let build = false;
  return {
    name: "datstrike-game-data",
    configResolved(c) {
      build = c.command === "build";
    },
    resolveId: (s) => (s === "virtual:game-data" ? id : null),
    load(i) {
      if (i !== id) return null;
      const url = (file: string) => {
        if (!build) return `"/dev-assets/${file}"`;
        const path = resolve(BAKED, file);
        if (!existsSync(path)) this.error(`${path} is missing: bake the assets first (docs/DEVELOPMENT.md "Commands")`);
        const source = zstdCompressSync(readFileSync(path), { params: { [constants.ZSTD_c_compressionLevel]: 19 } });
        const ref = this.emitFile({ type: "asset", name: `${file}.zst`, source });
        return `import.meta.ROLLUP_FILE_URL_${ref}`;
      };
      const maps = MAPS.map((m) => `${JSON.stringify(m)}: ${url(`${m}.pak`)}`).join(", ");
      return `export const commonUrl = ${url("common.pak")};\nexport const mapUrls = { ${maps} };\nexport const defaultMap = ${JSON.stringify(MAPS[0])};`;
    },
  };
}

// Serves assets/baked at /dev-assets/* during `vite dev`.
function devAssets(): Plugin {
  const root = BAKED;
  return {
    name: "datstrike-dev-assets",
    apply: "serve",
    configureServer(server) {
      server.middlewares.use("/dev-assets", (req, res, next) => {
        const file = normalize(resolve(root, "." + decodeURIComponent((req.url ?? "/").split("?")[0])));
        if (!file.startsWith(root + sep) || !existsSync(file) || !statSync(file).isFile()) return next();
        res.setHeader("Content-Type", "application/octet-stream");
        res.setHeader("Content-Length", String(statSync(file).size));
        createReadStream(file).pipe(res);
      });
    },
  };
}

// /api/servers in dev: the same handler Vercel runs. Without DATSTRIKE_SERVERS it lists the local server.
function devApi(): Plugin {
  return {
    name: "datstrike-dev-api",
    apply: "serve",
    configureServer(server) {
      process.env.DATSTRIKE_SERVERS ??= JSON.stringify([{ name: "Local server", url: "ws://localhost:27015" }]);
      server.middlewares.use("/api/servers", async (_req, res) => {
        const r = GET();
        res.setHeader("Content-Type", "application/json");
        res.end(await r.text());
      });
    },
  };
}

export default defineConfig({
  plugins: [gameData(), devAssets(), devApi()],
  // Menu art (gitignored like the other assets; the build fails if it is missing).
  resolve: { alias: { "@ui": fileURLToPath(new URL("../assets/ui", import.meta.url)) } },
  build: { target: "es2022" },
  assetsInclude: ["**/*.spr"], // GoldSrc HUD sprites, decoded by src/hud.ts
  // weapons.json lives in /data (shared with the server). Allow only that folder and the menu art,
  // not the repo root: raw game assets are served only as baked paks.
  server: { fs: { allow: [".", "../data", "../assets/ui"] } },
});
