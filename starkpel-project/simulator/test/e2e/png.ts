// Minimal PNG decoder for the end-to-end tests (8-bit RGB or RGBA, non-interlaced), enough for
// screenshots and canvas.toDataURL() output. Returns RGBA pixels.

import { inflateSync } from 'node:zlib';

export interface Rgba {
  width: number;
  height: number;
  data: Uint8Array;
}

export function decodePng(buf: Uint8Array): Rgba {
  const sig = [137, 80, 78, 71, 13, 10, 26, 10];
  for (let i = 0; i < 8; i++) if (buf[i] !== sig[i]) throw new Error('not a PNG');
  const view = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  let off = 8;
  let width = 0;
  let height = 0;
  let colorType = -1;
  const idat: Uint8Array[] = [];
  while (off < buf.length) {
    const len = view.getUint32(off);
    const type = String.fromCharCode(...buf.subarray(off + 4, off + 8));
    const body = buf.subarray(off + 8, off + 8 + len);
    if (type === 'IHDR') {
      width = view.getUint32(off + 8);
      height = view.getUint32(off + 12);
      const depth = body[8];
      colorType = body[9] as number;
      if (depth !== 8 || (colorType !== 2 && colorType !== 6) || body[12] !== 0) throw new Error('unsupported PNG variant');
    } else if (type === 'IDAT') {
      idat.push(body);
    } else if (type === 'IEND') {
      break;
    }
    off += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const bpp = colorType === 6 ? 4 : 3;
  const stride = width * bpp;
  const out = new Uint8Array(width * height * 4);
  const prev = new Uint8Array(stride);
  const cur = new Uint8Array(stride);
  for (let y = 0; y < height; y++) {
    const base = y * (stride + 1);
    const filter = raw[base];
    for (let x = 0; x < stride; x++) {
      const v = raw[base + 1 + x] as number;
      const a = x >= bpp ? (cur[x - bpp] as number) : 0;
      const b = prev[x] as number;
      const c = x >= bpp ? (prev[x - bpp] as number) : 0;
      let r: number;
      switch (filter) {
        case 0: r = v; break;
        case 1: r = v + a; break;
        case 2: r = v + b; break;
        case 3: r = v + ((a + b) >> 1); break;
        case 4: {
          const p = a + b - c;
          const pa = Math.abs(p - a);
          const pb = Math.abs(p - b);
          const pc = Math.abs(p - c);
          r = v + (pa <= pb && pa <= pc ? a : pb <= pc ? b : c);
          break;
        }
        default: throw new Error(`bad PNG filter ${filter}`);
      }
      cur[x] = r & 0xff;
    }
    for (let x = 0; x < width; x++) {
      out[4 * (y * width + x)] = cur[x * bpp] as number;
      out[4 * (y * width + x) + 1] = cur[x * bpp + 1] as number;
      out[4 * (y * width + x) + 2] = cur[x * bpp + 2] as number;
      out[4 * (y * width + x) + 3] = bpp === 4 ? (cur[x * bpp + 3] as number) : 255;
    }
    prev.set(cur);
  }
  return { width, height, data: out };
}

/** Number of distinct colours (quantized to 5 bits per channel) and luminance standard deviation. */
export function imageStats(img: Rgba, rect?: { x: number; y: number; width: number; height: number }): { colors: number; lumaStd: number; mean: [number, number, number] } {
  const r = rect ?? { x: 0, y: 0, width: img.width, height: img.height };
  const seen = new Set<number>();
  let n = 0;
  let s = 0;
  let s2 = 0;
  const mean: [number, number, number] = [0, 0, 0];
  for (let y = r.y; y < r.y + r.height; y++) {
    for (let x = r.x; x < r.x + r.width; x++) {
      const i = 4 * (y * img.width + x);
      const R = img.data[i] as number;
      const G = img.data[i + 1] as number;
      const B = img.data[i + 2] as number;
      seen.add(((R >> 3) << 10) | ((G >> 3) << 5) | (B >> 3));
      const l = 0.2126 * R + 0.7152 * G + 0.0722 * B;
      s += l;
      s2 += l * l;
      mean[0] += R;
      mean[1] += G;
      mean[2] += B;
      n += 1;
    }
  }
  const m = s / n;
  return { colors: seen.size, lumaStd: Math.sqrt(Math.max(0, s2 / n - m * m)), mean: [mean[0] / n, mean[1] / n, mean[2] / n] };
}

/** Mean absolute per-channel difference between two equally sized rectangles of an image. */
export function rectDifference(img: Rgba, a: { x: number; y: number; width: number; height: number }, b: { x: number; y: number }): number {
  let d = 0;
  for (let y = 0; y < a.height; y++) {
    for (let x = 0; x < a.width; x++) {
      const i = 4 * ((a.y + y) * img.width + a.x + x);
      const j = 4 * ((b.y + y) * img.width + b.x + x);
      for (let k = 0; k < 3; k++) d += Math.abs((img.data[i + k] as number) - (img.data[j + k] as number));
    }
  }
  return d / (a.width * a.height * 3);
}

/**
 * Fraction (0..1) of the pixels of `rect` that differ between two images of the same size by
 * more than `threshold` in some channel.
 */
export function changedFraction(a: Rgba, b: Rgba, rect: { x: number; y: number; width: number; height: number }, threshold = 24): number {
  if (a.width !== b.width || a.height !== b.height) throw new Error('images of different size');
  let changed = 0;
  let n = 0;
  for (let y = rect.y; y < rect.y + rect.height; y++) {
    for (let x = rect.x; x < rect.x + rect.width; x++) {
      const i = 4 * (y * a.width + x);
      n += 1;
      for (let k = 0; k < 3; k++) {
        if (Math.abs((a.data[i + k] as number) - (b.data[i + k] as number)) > threshold) {
          changed += 1;
          break;
        }
      }
    }
  }
  return n === 0 ? 0 : changed / n;
}
