declare module "virtual:game-data" {
  export const mapUrl: string;
  export const commonUrl: string;
}

declare module "*.wav" {
  const url: string;
  export default url;
}
