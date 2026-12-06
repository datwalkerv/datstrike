// Frame-time instrumentation: rolling window of frame intervals and wasm CPU time.
const WINDOW = 240;

export class Perf {
  private frames = new Float64Array(WINDOW);
  private cpu = new Float64Array(WINDOW);
  private n = 0;

  record(frameMs: number, cpuMs: number) {
    this.frames[this.n % WINDOW] = frameMs;
    this.cpu[this.n % WINDOW] = cpuMs;
    this.n++;
  }

  summary() {
    const count = Math.min(this.n, WINDOW);
    const f = Array.from(this.frames.subarray(0, count)).sort((a, b) => a - b);
    const c = Array.from(this.cpu.subarray(0, count)).sort((a, b) => a - b);
    const pct = (a: number[], p: number) => a[Math.min(a.length - 1, Math.floor(a.length * p))] ?? 0;
    const mean = f.reduce((s, x) => s + x, 0) / Math.max(1, count);
    return { fps: mean > 0 ? 1000 / mean : 0, p50: pct(f, 0.5), p99: pct(f, 0.99), cpu50: pct(c, 0.5), cpu99: pct(c, 0.99) };
  }
}

/** JS heap in MB where the browser exposes it (Chromium only), else null. */
export function jsHeapMB(): number | null {
  const m = (performance as Performance & { memory?: { usedJSHeapSize: number } }).memory;
  return m ? m.usedJSHeapSize / 1048576 : null;
}
