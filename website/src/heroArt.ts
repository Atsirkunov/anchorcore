// Hero band runtime. The drawing itself is static markup generated at build (src/heroArtDraw.ts
// via scripts/hero-art.ts); this fits the viewport and sweeps the dashed citation trace once (~1.3 s).
// Without JS or under prefers-reduced-motion the finished picture shows immediately.

import { VIEW_H, VIEW_W } from "./heroArtDraw";

/** Phones crop around the final hops, target document card, and [S2] pill. */
function fitView(svg: SVGSVGElement): void {
  const narrow = matchMedia("(max-width: 640px)");
  const fit = (): void => {
    const vb = narrow.matches ? [520, 0, 740, VIEW_H] : [0, 0, VIEW_W, VIEW_H];
    svg.setAttribute("viewBox", vb.join(" "));
  };
  fit();
  narrow.addEventListener("change", fit);
  addEventListener("resize", fit);
}

function play(svg: SVGSVGElement, reduced: boolean): void {
  const dots = [...svg.querySelectorAll<SVGCircleElement>(".mm-dot")];
  const clipRect = svg.querySelector<SVGRectElement>(".mm-clip-rect");
  const A = (e: Element | null, k: Keyframe[], o: KeyframeAnimationOptions) =>
    e?.animate(k, { fill: "both", easing: "ease-out", ...o, ...(reduced ? { delay: 0, duration: 0 } : {}) });

  if (reduced) {
    dots.forEach((d) => d.classList.add("on"));
    clipRect?.setAttribute("width", String(VIEW_W));
    A(svg.querySelector(".mm-span"), [{ opacity: 1 }, { opacity: 1 }], { duration: 0 });
    A(svg.querySelector(".mm-pill"), [{ opacity: 1 }, { opacity: 1 }], { duration: 0 });
    return;
  }

  // Sweep the dashed trace cleanly from the first hop (x≈250) to the target document (x≈980).
  const start = 160;
  const sweepMs = 950;
  dots[0]?.classList.add("on");
  if (clipRect) {
    clipRect.setAttribute("width", "252");
    const t0 = performance.now() + start;
    const step = (now: number): void => {
      if (now < t0) { requestAnimationFrame(step); return; }
      const p = Math.min(1, (now - t0) / sweepMs);
      const ease = 1 - (1 - p) ** 2;
      const w = 252 + ease * (VIEW_W - 252);
      clipRect.setAttribute("width", w.toFixed(1));
      if (p > 0.36) dots[1]?.classList.add("on");
      if (p > 0.68) dots[2]?.classList.add("on");
      if (p < 1) requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }

  const end = start + sweepMs;
  A(svg.querySelector(".mm-span"), [{ opacity: 0 }, { opacity: 1 }], { delay: end - 80, duration: 280 });
  A(
    svg.querySelector(".mm-pill"),
    [
      { opacity: 0, transform: "translateX(-6px)" },
      { opacity: 1, transform: "translateX(0)" },
    ],
    { delay: end + 80, duration: 280 },
  );
}

export function initHeroArt(id: string): void {
  const svg = document.getElementById(id);
  if (!(svg instanceof SVGSVGElement)) return;
  fitView(svg);
  play(svg, matchMedia("(prefers-reduced-motion: reduce)").matches);
}
