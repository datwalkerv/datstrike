// Truevision TGA (the CS 1.6 VGUI menu pictures in gfx/vgui): uncompressed or RLE true-colour,
// 24 or 32 bits, either row order.

/** Decode a TGA into RGBA pixels. Throws on formats the menu art doesn't use. */
export function decodeTga(buf: ArrayBuffer): ImageData {
  const b = new Uint8Array(buf);
  const v = new DataView(buf);
  if (b.length < 18) throw new Error("not a TGA");
  const [idLen, colorMap, type] = b;
  const w = v.getUint16(12, true);
  const h = v.getUint16(14, true);
  const bpp = b[16];
  const topDown = (b[17] & 0x20) !== 0;
  if (colorMap !== 0 || (type !== 2 && type !== 10) || (bpp !== 24 && bpp !== 32) || !w || !h) throw new Error(`unsupported TGA (type ${type}, ${bpp} bpp)`);
  const px = bpp / 8;
  const out = new Uint8ClampedArray(w * h * 4);
  let o = 18 + idLen;
  const read = (i: number) => {
    if (o + px > b.length) throw new Error("truncated TGA");
    // Stored BGR(A); rows bottom-up unless the descriptor says otherwise.
    const x = i % w;
    const y = topDown ? Math.floor(i / w) : h - 1 - Math.floor(i / w);
    const d = (y * w + x) * 4;
    out[d] = b[o + 2];
    out[d + 1] = b[o + 1];
    out[d + 2] = b[o];
    out[d + 3] = px === 4 ? b[o + 3] : 255;
  };
  for (let i = 0; i < w * h; ) {
    if (type === 2) {
      read(i++);
      o += px;
      continue;
    }
    const header = b[o++];
    const n = (header & 0x7f) + 1;
    if (header & 0x80) {
      for (let k = 0; k < n && i < w * h; k++) read(i++);
      o += px;
    } else {
      for (let k = 0; k < n && i < w * h; k++, o += px) read(i++);
    }
  }
  return new ImageData(out, w, h);
}

/** A canvas showing the TGA at `url`. */
export async function tgaCanvas(url: string): Promise<HTMLCanvasElement> {
  const img = decodeTga(await (await fetch(url)).arrayBuffer());
  const c = document.createElement("canvas");
  c.width = img.width;
  c.height = img.height;
  c.getContext("2d")!.putImageData(img, 0, 0);
  return c;
}
