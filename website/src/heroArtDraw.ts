// Hero band drawing, generated once at build (scripts/hero-art.ts injects it into index.html).
// Pure string output, no DOM: an architectural document-library minimap where a search trace
// hops across indexed files and locks onto one oxblood-highlighted cited passage ([S2] lines 6–20).
// src/heroArt.ts animates the trace in the browser; colours come from style.css (.mm-*).

export const VIEW_W = 1600;
export const VIEW_H = 176;

const COLS = 15;
const COL_W = 108;
const CARD_W = 94;
const START_X = -10;
const HIT_COL = 9;
const HOP_COLS = new Set([2, 5, 7]);
const HIT_LABEL = "[S2] lines 6–20";

type Pt = [number, number];
type Attrs = Record<string, string | number>;

function seeded(seed: number): () => number {
  let s = seed;
  return () => {
    s = (s * 16807) % 2147483647;
    return (s - 1) / 2147483646;
  };
}

const esc = (v: string | number) =>
  String(v).replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;");

function tag(name: string, attrs: Attrs, inner = ""): string {
  const a = Object.entries(attrs)
    .map(([k, v]) => ` ${k}="${esc(v)}"`)
    .join("");
  return inner === "" && name !== "text" ? `<${name}${a}/>` : `<${name}${a}>${inner}</${name}>`;
}

function hitCard(x: number, y: number, h: number): string {
  const base =
    tag("rect", { x, y, width: CARD_W, height: h, rx: 6, class: "mm-card mm-card-hit" })
    + tag("rect", { x: x + 10, y: y + 12, width: 44, height: 3.5, rx: 1.5, class: "mm-line-head" })
    + tag("rect", { x: x + 10, y: y + 22, width: 66, height: 2.5, rx: 1, class: "mm-line" })
    + tag("rect", { x: x + 10, y: y + 30, width: 54, height: 2.5, rx: 1, class: "mm-line" })
    + tag("rect", { x: x + 10, y: y + 84, width: 68, height: 2.5, rx: 1, class: "mm-line" })
    + tag("rect", { x: x + 10, y: y + 92, width: 48, height: 2.5, rx: 1, class: "mm-line" })
    + tag("rect", { x: x + 10, y: y + 100, width: 58, height: 2.5, rx: 1, class: "mm-line" });

  // Cited passage highlight block (lines 6–20)
  const span = tag(
    "g",
    { class: "mm-span" },
    tag("rect", { x: x + 6, y: y + 40, width: CARD_W - 12, height: 34, rx: 4, class: "mm-span-bg" })
      + tag("rect", { x: x + 6, y: y + 40, width: 2.5, height: 34, rx: 1, class: "mm-span-bar" })
      + tag("rect", { x: x + 14, y: y + 48, width: 64, height: 3, rx: 1.5, class: "mm-line-cite" })
      + tag("rect", { x: x + 14, y: y + 56, width: 58, height: 3, rx: 1.5, class: "mm-line-cite" })
      + tag("rect", { x: x + 14, y: y + 64, width: 42, height: 3, rx: 1.5, class: "mm-line-cite" }),
  );
  return base + span;
}

function docCard(x: number, y: number, h: number, isHop: boolean, rnd: () => number): string {
  let out = tag("rect", {
    x,
    y,
    width: CARD_W,
    height: h,
    rx: 6,
    class: isHop ? "mm-card mm-card-hop" : "mm-card",
  });
  const lines = Math.floor((h - 22) / 9);
  for (let l = 0; l < lines; l++) {
    const lw = l === 0 ? 36 + Math.round(rnd() * 24) : 28 + Math.round(rnd() * 44);
    out += tag("rect", {
      x: x + 10,
      y: y + 12 + l * 9,
      width: lw,
      height: l === 0 ? 3 : 2.2,
      rx: 1,
      class: l === 0 ? "mm-line-head" : "mm-line",
    });
  }
  return out;
}

/** The band's inner SVG markup (deterministic: same output on every build). */
export function neuronSvg(): string {
  const rnd = seeded(42);
  const hitX = START_X + HIT_COL * COL_W;
  const hitY = 26;
  const hitH = 114;

  let cards = "";
  for (let c = 0; c < COLS; c++) {
    const x = START_X + c * COL_W;
    if (c === HIT_COL) {
      cards += hitCard(x, hitY, hitH);
    } else {
      const y = 16 + Math.round(rnd() * 34);
      const h = 88 + Math.round(rnd() * 44);
      cards += docCard(x, y, h, HOP_COLS.has(c), rnd);
    }
  }

  const hops: Pt[] = [
    [START_X + 2 * COL_W + 46, 68],
    [START_X + 5 * COL_W + 46, 98],
    [START_X + 7 * COL_W + 46, 56],
    [hitX + 8, hitY + 56],
  ];

  let trace = "";
  for (let i = 1; i < hops.length; i++) {
    const [x1, y1] = hops[i - 1];
    const [x2, y2] = hops[i];
    const mx = Math.round((x1 + x2) / 2);
    trace += tag("path", {
      d: `M${x1} ${y1} C${mx} ${y1} ${mx} ${y2} ${x2} ${y2}`,
      class: "mm-trace",
    });
  }
  const traceGroup =
    tag("defs", {}, tag("clipPath", { id: "mm-trace-clip" }, tag("rect", { class: "mm-clip-rect", x: 0, y: 0, width: VIEW_W, height: VIEW_H })))
    + tag("g", { "clip-path": "url(#mm-trace-clip)" }, trace);
  let dots = "";
  for (let i = 0; i < hops.length - 1; i++) {
    const [x, y] = hops[i];
    dots += tag("circle", { cx: x, cy: y, r: 3.5, class: "mm-dot" });
  }

  const pillX = hitX + CARD_W + 10;
  const pillY = hitY + 45;
  const pill = tag(
    "g",
    { class: "mm-pill" },
    tag("line", { x1: hitX + CARD_W, y1: hitY + 57, x2: pillX, y2: hitY + 57, class: "mm-call" })
      + tag("rect", { x: pillX, y: pillY, width: 118, height: 24, rx: 5, class: "mm-pill-bg" })
      + tag("text", { x: pillX + 10, y: pillY + 15.5, class: "mm-pill-txt" }, esc(HIT_LABEL)),
  );

  return cards + traceGroup + dots + pill;
}
