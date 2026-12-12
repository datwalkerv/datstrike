// Vite client types for src/ only (api/ is bundled by Vercel, which cannot resolve them).
/// <reference types="vite/client" />

declare module "virtual:game-data" {
  export const commonUrl: string;
  /** Baked map pak URLs by map name. */
  export const mapUrls: Record<string, string>;
  /** The map loaded behind the menu. */
  export const defaultMap: string;
}

declare module "*.wav" {
  const url: string;
  export default url;
}

declare module "*.spr" {
  const url: string;
  export default url;
}
