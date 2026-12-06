// Vite client types for src/ only (api/ is bundled by Vercel, which cannot resolve them).
/// <reference types="vite/client" />

declare module "virtual:game-data" {
  export const mapUrl: string;
  export const commonUrl: string;
}

declare module "*.wav" {
  const url: string;
  export default url;
}

declare module "*.spr" {
  const url: string;
  export default url;
}
