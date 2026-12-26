// Rounded squares that fall, stack, slide and can be thrown: the landing page's heap
// (website/index.html), for setup's apps. A small rigid body solver: contacts by separating
// axes, solved with impulses that carry over from step to step. Lengths are pixels, y down.

const GRAVITY = 2600;
const FRICTION = 0.45;
const PASSES = 14;

const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));

export interface Body {
  id: number;
  x: number;
  y: number;
  /** Angle, in radians. */
  a: number;
  vx: number;
  vy: number;
  w: number;
  /** Half the side of a tile. */
  half: number;
  /** In the heap; one that isn't waits for its turn to drop. */
  on: boolean;
  asleep: boolean;
  /** One over the mass and the inertia, both 0 while it can't be moved. */
  im: number;
  ii: number;
  /** The same while awake. */
  awakeIm: number;
  awakeIi: number;
  /** How far its corners reach. */
  reach: number;
  halfW: number;
  halfH: number;
  local: [number, number][];
  px: number[];
  py: number[];
  nx: number[];
  ny: number[];
  cos: number;
  sin: number;
  /** Something lies under it. */
  carried: boolean;
  /** Since when, and from where, it has barely moved. */
  since: number;
  sx: number;
  sy: number;
  sa: number;
}

interface Contact {
  A: Body;
  B: Body;
  x: number;
  y: number;
  nx: number;
  ny: number;
  depth: number;
  key: string;
  /** Impulses so far, along the normal and across it. */
  n: number;
  t: number;
  ax: number;
  ay: number;
  bx: number;
  by: number;
  massN: number;
  massT: number;
  /** The speed it should part with. */
  part: number;
}

/** A pointer's hold on a tile: where on the tile, and where it's being pulled. */
export interface Grab {
  body: Body;
  x: number;
  y: number;
  tx: number;
  ty: number;
}

let ids = 0;

function place(b: Body): void {
  const c = (b.cos = Math.cos(b.a));
  const s = (b.sin = Math.sin(b.a));
  const n = b.local.length;
  b.local.forEach(([x, y], k) => {
    b.px[k] = b.x + x * c - y * s;
    b.py[k] = b.y + x * s + y * c;
  });
  for (let k = 0; k < n; k++) {
    const j = (k + 1) % n;
    const dx = b.px[j] - b.px[k];
    const dy = b.py[j] - b.py[k];
    const len = Math.hypot(dx, dy);
    b.nx[k] = dy / len;
    b.ny[k] = -dx / len;
  }
}

/** A rectangle with its corners cut off where `radius` rounds them. */
function outline(hw: number, hh: number, radius: number): [number, number][] {
  const c = radius * (2 - Math.SQRT2);
  if (c < 0.5) return [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]];
  return [
    [-hw + c, -hh], [hw - c, -hh], [hw, -hh + c], [hw, hh - c],
    [hw - c, hh], [-hw + c, hh], [-hw, hh - c], [-hw, -hh + c]
  ];
}

function body(x: number, y: number, w: number, h: number, radius: number, fixed: boolean): Body {
  const im = fixed ? 0 : 1 / (w * h);
  const ii = fixed ? 0 : 12 / (w * h * (w * w + h * h));
  const b: Body = {
    id: ++ids, x, y, a: 0, vx: 0, vy: 0, w: 0, half: w / 2, on: fixed, asleep: false,
    im, ii, awakeIm: im, awakeIi: ii, reach: Math.hypot(w, h) / 2, halfW: w / 2, halfH: h / 2,
    local: outline(w / 2, h / 2, radius), px: [], py: [], nx: [], ny: [], cos: 1, sin: 0,
    carried: false, since: 0, sx: x, sy: y, sa: 0
  };
  place(b);
  return b;
}

/** The face of A that B is furthest outside of, and by how much (negative: they overlap). */
function apart(A: Body, B: Body): [number, number] {
  let best = -Infinity;
  let face = 0;
  for (let i = 0; i < A.px.length; i++) {
    let d = Infinity;
    for (let k = 0; k < B.px.length; k++) {
      d = Math.min(d, (B.px[k] - A.px[i]) * A.nx[i] + (B.py[k] - A.py[i]) * A.ny[i]);
    }
    if (d > best) {
      best = d;
      face = i;
    }
  }
  return [best, face];
}

function touch(A: Body, B: Body, out: Contact[]): void {
  const [sa, fa] = apart(A, B);
  if (sa > 0) return;
  const [sb, fb] = apart(B, A);
  if (sb > 0) return;
  const flip = sb > sa + 0.5;
  const R = flip ? B : A;
  const I = flip ? A : B;
  const i = flip ? fb : fa;
  const nx = R.nx[i];
  const ny = R.ny[i];
  // The other's face that looks at this one most, cut to this one's length.
  let j = 0;
  let low = Infinity;
  for (let k = 0; k < I.nx.length; k++) {
    const d = I.nx[k] * nx + I.ny[k] * ny;
    if (d < low) {
      low = d;
      j = k;
    }
  }
  const i2 = (i + 1) % R.px.length;
  const j2 = (j + 1) % I.px.length;
  const x0 = R.px[i];
  const y0 = R.py[i];
  const len = Math.hypot(R.px[i2] - x0, R.py[i2] - y0);
  const p = [[I.px[j], I.py[j]], [I.px[j2], I.py[j2]]];
  const d = p.map(([x, y]) => (x - x0) * -ny + (y - y0) * nx);
  const span = d[1] - d[0] || 1e-6;
  for (let k = 0; k < 2; k++) {
    const t = (clamp(d[k], 0, len) - d[0]) / span;
    if (t < -0.001 || t > 1.001) continue;
    const x = p[0][0] + (p[1][0] - p[0][0]) * t;
    const y = p[0][1] + (p[1][1] - p[0][1]) * t;
    const gap = (x - x0) * nx + (y - y0) * ny;
    if (gap > 0) continue;
    const m = flip ? -1 : 1;
    out.push({
      A, B, x, y, nx: nx * m, ny: ny * m, depth: -gap, key: `${A.id}.${B.id}.${m}.${i}.${j}.${k}`,
      n: 0, t: 0, ax: 0, ay: 0, bx: 0, by: 0, massN: 0, massT: 0, part: 0
    });
  }
}

function push(b: Body, x: number, y: number, rx: number, ry: number, s: number): void {
  b.vx += x * b.im * s;
  b.vy += y * b.im * s;
  b.w += (rx * y - ry * x) * b.ii * s;
}

export class Heap {
  tiles: Body[] = [];
  private walls: Body[] = [];
  private kept = new Map<string, Contact>();
  private grab: Grab | null = null;
  /** Seconds since anyone touched it. The longer, the sleepier, so it always comes to rest. */
  private quiet = 0;

  get held(): Grab | null {
    return this.grab;
  }

  hold(grab: Grab | null): void {
    const b = grab?.body ?? this.grab?.body;
    this.grab = grab;
    if (b) this.wake(b);
  }

  /** Room to fall into: a floor and two walls, open at the top. */
  room(width: number, height: number): void {
    this.walls = [
      body(width / 2, height + 200, width + 800, 400, 0, true),
      body(-200, height / 2, 400, height * 20, 0, true),
      body(width + 200, height / 2, 400, height * 20, 0, true)
    ];
    this.wakeAll();
  }

  add(size: number, radius: number): Body {
    const b = body(0, -size, size, size, radius, false);
    this.tiles.push(b);
    return b;
  }

  resize(b: Body, size: number, radius: number): void {
    const n = body(b.x, b.y, size, size, radius, false);
    b.half = b.halfW = b.halfH = n.half;
    b.awakeIm = n.im;
    b.awakeIi = n.ii;
    b.reach = n.reach;
    b.local = n.local;
    place(b);
    this.stir(b);
  }

  wake(b: Body): void {
    this.quiet = 0;
    this.stir(b);
  }

  wakeAll(): void {
    this.tiles.forEach((b) => this.wake(b));
  }

  private stir(b: Body): void {
    b.im = b.awakeIm;
    b.ii = b.awakeIi;
    b.asleep = false;
    b.since = 0;
    b.sx = b.x;
    b.sy = b.y;
    b.sa = b.a;
  }

  /** One that hasn't gone anywhere for half a second falls asleep: it holds still and holds up
   * what lies on it, until something fast hits it or whatever carried it is gone. */
  private doze(b: Body, h: number): void {
    b.since += h;
    if (b.since < 0.5) return;
    const lazy = Math.max(0, this.quiet - 1);
    const still =
      Math.hypot(b.x - b.sx, b.y - b.sy) < 3 + 4 * lazy &&
      Math.abs(b.a - b.sa) < 0.04 + 0.05 * lazy &&
      Math.hypot(b.vx, b.vy) < 140 + 40 * lazy;
    if (!b.carried || !still || this.grab?.body === b) return this.stir(b);
    b.asleep = true;
    b.im = b.ii = b.vx = b.vy = b.w = 0;
  }

  /** Move everything on by `h` seconds; how many tiles are still awake. */
  step(h: number): number {
    this.quiet = this.grab ? 0 : this.quiet + h;
    const live = this.tiles.filter((b) => b.on);
    for (const b of live) {
      if (b.asleep) continue;
      const v = Math.hypot(b.vx, b.vy);
      const slow = v < 26 && Math.abs(b.w) < 0.5 ? 0.95 : 1; // what barely moves soon lies still
      b.vx *= 0.9995 * slow;
      b.vy = b.vy * slow + GRAVITY * h;
      // What flies turns the right way up.
      b.w = b.w * 0.998 * slow - Math.sin(b.a) * 45 * h * Math.min(1, v / 160);
    }

    let contacts: Contact[] = [];
    for (let i = 0; i < live.length; i++) {
      const A = live[i];
      for (const W of this.walls) {
        if (Math.abs(A.x - W.x) < A.reach + W.halfW && Math.abs(A.y - W.y) < A.reach + W.halfH) touch(A, W, contacts);
      }
      for (let j = i + 1; j < live.length; j++) {
        const B = live[j];
        if ((A.x - B.x) ** 2 + (A.y - B.y) ** 2 < (A.reach + B.reach) ** 2) touch(A, B, contacts);
      }
    }

    for (const b of live) b.carried = false;
    const busy = (b: Body) =>
      b.im > 0 && (b === this.grab?.body || Math.hypot(b.vx, b.vy) > 110 + 50 * Math.max(0, this.quiet - 1));
    for (const c of contacts) {
      if (c.ny < -0.3) c.B.carried = true;
      if (c.ny > 0.3) c.A.carried = true;
      if (c.A.asleep && busy(c.B)) this.stir(c.A);
      if (c.B.asleep && busy(c.A)) this.stir(c.B);
    }
    for (const b of live) if (b.asleep && !b.carried) this.stir(b);

    contacts = contacts.filter((c) => c.A.im || c.B.im);
    for (const c of contacts) {
      const { A, B, nx, ny } = c;
      c.ax = c.x - A.x;
      c.ay = c.y - A.y;
      c.bx = c.x - B.x;
      c.by = c.y - B.y;
      const an = c.ax * ny - c.ay * nx;
      const bn = c.bx * ny - c.by * nx;
      const at = c.ax * nx + c.ay * ny;
      const bt = c.bx * nx + c.by * ny;
      c.massN = 1 / (A.im + B.im + an * an * A.ii + bn * bn * B.ii);
      c.massT = 1 / (A.im + B.im + at * at * A.ii + bt * bt * B.ii);
      const v = (B.vx - B.w * c.by - A.vx + A.w * c.ay) * nx + (B.vy + B.w * c.bx - A.vy - A.w * c.ax) * ny;
      c.part = Math.max(Math.min(260, (0.12 / h) * Math.max(0, c.depth - 0.8)), v < -240 ? -v * 0.22 : 0);
      const old = this.kept.get(c.key);
      if (old) {
        c.n = old.n;
        c.t = old.t;
        this.apply(c, c.n, c.t);
      }
    }
    for (let k = 0; k < PASSES; k++) {
      if (this.grab) this.pull(this.grab, h);
      for (const c of contacts) {
        const { A, B, nx, ny } = c;
        const speed = () => [B.vx - B.w * c.by - A.vx + A.w * c.ay, B.vy + B.w * c.bx - A.vy - A.w * c.ax];
        let [dx, dy] = speed();
        const n = Math.max(0, c.n + c.massN * (c.part - dx * nx - dy * ny));
        this.apply(c, n - c.n, 0);
        c.n = n;
        [dx, dy] = speed();
        const t = clamp(c.t - c.massT * (dy * nx - dx * ny), -FRICTION * c.n, FRICTION * c.n);
        this.apply(c, 0, t - c.t);
        c.t = t;
      }
    }
    this.kept = new Map(contacts.map((c) => [c.key, c]));

    let awake = 0;
    for (const b of live) {
      if (b.asleep) continue;
      awake++;
      const v = Math.hypot(b.vx, b.vy);
      if (v > 3200) {
        b.vx *= 3200 / v;
        b.vy *= 3200 / v;
      }
      b.w = clamp(b.w, -14, 14);
      b.x += b.vx * h;
      b.y += b.vy * h;
      b.a += b.w * h;
      place(b);
      this.doze(b, h);
    }
    return awake;
  }

  private apply(c: Contact, n: number, t: number): void {
    const x = c.nx * n - c.ny * t;
    const y = c.ny * n + c.nx * t;
    push(c.A, x, y, c.ax, c.ay, -1);
    push(c.B, x, y, c.bx, c.by, 1);
  }

  /** A soft pull at the point you took hold of. */
  private pull(g: Grab, h: number): void {
    const b = g.body;
    const rx = g.x * b.cos - g.y * b.sin;
    const ry = g.x * b.sin + g.y * b.cos;
    const m = 1 / (b.im + (rx * rx + ry * ry) * b.ii);
    const top = (5200 / b.im) * h;
    const x = clamp(((g.tx - b.x - rx) * 22 - (b.vx - b.w * ry)) * m * 0.5, -top, top);
    const y = clamp(((g.ty - b.y - ry) * 22 - (b.vy + b.w * rx)) * m * 0.5, -top, top);
    push(b, x, y, rx, ry, 1);
    b.w *= 0.985;
  }
}
