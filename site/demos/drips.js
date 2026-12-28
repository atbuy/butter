// The melting edge below the home page's slab of butter. It runs down once
// when the page opens. A drip can be pulled with the mouse, and springs back.

window.Demos ??= {};

Demos.drips = (() => {
  // Where each drip hangs, as a part of the width; half the width of its neck
  // and the radius of its tip, in pixels; how far it runs, as a part of the
  // longest; and how deep the butter webs to the next one.
  const DRIPS = [
    { at: 0.052, neck: 15, tip: 21, run: 0.55, web: 16 },
    { at: 0.098, neck: 9, tip: 13, run: 0.24, web: 5 },
    { at: 0.292, neck: 12, tip: 16, run: 0.34, web: 13 },
    { at: 0.337, neck: 21, tip: 29, run: 0.9, web: 22 },
    { at: 0.391, neck: 11, tip: 16, run: 0.5, web: 7 },
    { at: 0.622, neck: 13, tip: 17, run: 0.28, web: 4 },
    { at: 0.792, neck: 10, tip: 15, run: 0.42, web: 15 },
    { at: 0.839, neck: 24, tip: 32, run: 1, web: 20 },
    { at: 0.897, neck: 14, tip: 20, run: 0.6, web: 6 },
  ];
  const ON_NARROW = [0, 3, 5, 7];
  const NARROW = 700;
  const EDGE = 8; // How far the slab itself hangs into the drawing.

  /** The outline of the butter, from the left edge to the right. */
  function outline(drips, width) {
    const scale = width < NARROW ? 0.72 : 1;
    const parts = [`M0 0V${EDGE}`];
    const curve = (...points) => parts.push(`C${points.map(n => n.toFixed(1)).join(' ')}`);
    let x = 0;
    let top = EDGE;
    drips.forEach((drip, i) => {
      const next = drips[i + 1];
      const center = drip.at * width;
      const pull = Math.max(drip.pull, -drip.length * 0.6);
      const length = Math.max(drip.length * drip.melted + pull, drip.tip * scale * 1.6 + drip.web * scale);
      // Pulled butter gets thinner.
      const thin = 1 / (1 + Math.max(pull, 0) / 150);
      const neck = drip.neck * scale * (0.72 + 0.28 * thin);
      const radius = drip.tip * scale * (0.9 + 0.1 * thin) + Math.min(Math.max(-pull, 0) * 0.05, 3);
      const tipX = center + drip.lean;
      const tipY = EDGE + length;
      const left = center - neck;
      const right = center + neck;
      const room = (next ? next.at * width - next.neck * scale : width) - right;
      const shoulderLeft = Math.min(46 * scale, (left - x) / 2);
      const shoulderRight = Math.min(46 * scale, room / 2);
      const nextTop = EDGE + (next && room < 110 * scale ? drip.web * scale * Math.min(1, drip.melted * 1.2) : 0);

      const belly = tipY - radius * 1.5;
      const neckEnd = from => Math.min(from + 30, from + (belly - from) * 0.45);
      const waist = Math.max(belly - radius * 1.6, EDGE + length * 0.3);
      const downLeft = neckEnd(top);
      const upRight = neckEnd(nextTop);

      parts.push(`L${(left - shoulderLeft).toFixed(1)} ${top.toFixed(1)}`);
      curve(left - shoulderLeft * 0.35, top, left, Math.min(top + 4, downLeft), left, downLeft);
      curve(left, Math.max(waist, downLeft), tipX - radius, tipY - radius * 0.9, tipX - radius, tipY);
      parts.push(`A${radius.toFixed(1)} ${(radius * 1.06).toFixed(1)} 0 0 0 ${(tipX + radius).toFixed(1)} ${tipY.toFixed(1)}`);
      curve(tipX + radius, tipY - radius * 0.9, right, Math.max(waist, upRight), right, upRight);
      curve(right, Math.min(nextTop + 4, upRight), right + shoulderRight * 0.35, nextTop, right + shoulderRight, nextTop);

      drip.grab = [center - radius - 12, tipX + radius + 12];
      x = right;
      top = nextTop;
    });
    parts.push(`L${width} ${top.toFixed(1)}V0Z`);
    return parts.join('');
  }

  return svg => {
    const still = matchMedia('(prefers-reduced-motion: reduce)');
    svg.innerHTML = '<path/>';
    const path = svg.firstChild;
    const opened = performance.now();
    let drips = [];
    let width = 0;
    let frame = 0;
    let last = 0;

    const draw = () => path.setAttribute('d', outline(drips, width));

    function resize() {
      width = svg.clientWidth;
      const set = width < NARROW ? DRIPS.filter((_, i) => ON_NARROW.includes(i)) : DRIPS;
      if (drips.length !== set.length) {
        const melted = still.matches || drips.length ? 1 : 0.05;
        drips = set.map((drip, i) => ({ ...drip, pull: 0, pullSpeed: 0, lean: 0, leanSpeed: 0, held: false, melted, wait: (i * 137) % 420 }));
      }
      for (const drip of drips) drip.length = 26 + (svg.clientHeight - 74) * drip.run;
      draw();
    }

    function animate() {
      if (frame) return;
      last = performance.now();
      frame = requestAnimationFrame(step);
    }

    function step(now) {
      const seconds = Math.min((now - last) / 1000, 0.032);
      let moving = false;
      last = now;
      frame = 0;
      for (const drip of drips) {
        if (drip.melted < 1) {
          const part = Math.min(Math.max(now - opened - drip.wait, 0) / (900 + drip.run * 1100), 1);
          drip.melted = Math.max(drip.melted, 0.05 + 0.95 * (1 - (1 - part) ** 2.4));
          moving = true;
        }
        if (drip.held) continue;
        if (still.matches) {
          drip.pull = drip.lean = 0;
          continue;
        }
        drip.pullSpeed += (-190 * drip.pull - 9 * drip.pullSpeed) * seconds;
        drip.pull += drip.pullSpeed * seconds;
        drip.leanSpeed += (-150 * drip.lean - 8 * drip.leanSpeed) * seconds;
        drip.lean += drip.leanSpeed * seconds;
        if (Math.abs(drip.pull) + Math.abs(drip.pullSpeed) / 12 + Math.abs(drip.lean) > 0.3) moving = true;
        else drip.pull = drip.pullSpeed = drip.lean = drip.leanSpeed = 0;
      }
      draw();
      if (moving) animate();
    }

    // Pulls get harder the further they go.
    const resist = (distance, limit) => (limit * distance) / (limit + Math.abs(distance));

    path.addEventListener('pointerdown', event => {
      const at = event.clientX - svg.getBoundingClientRect().left;
      const index = drips.findIndex(({ grab: [from, to] }) => at > from && at < to);
      const drip = drips[index];
      if (!drip || event.button) return;
      // A finger is there to scroll, so it only makes the drip wobble.
      if (event.pointerType === 'touch') {
        drip.pullSpeed = 260;
        animate();
        return;
      }
      event.preventDefault();
      path.setPointerCapture(event.pointerId);
      svg.classList.add('held');
      drip.held = true;
      drip.melted = 1;
      const move = ({ clientX, clientY }) => {
        const down = clientY - event.clientY;
        drip.pull = resist(down, down > 0 ? 190 : 40);
        drip.lean = resist(clientX - event.clientX, 34);
        draw();
      };
      const release = () => {
        path.removeEventListener('pointermove', move);
        svg.classList.remove('held');
        drip.held = false;
        drip.pullSpeed = drip.leanSpeed = 0;
        for (const near of [drips[index - 1], drips[index + 1]]) {
          if (near && Math.abs(near.at - drip.at) < 0.08) near.pullSpeed += drip.pull * 1.6;
        }
        animate();
      };
      path.addEventListener('pointermove', move);
      path.addEventListener('lostpointercapture', release, { once: true });
    });

    new ResizeObserver(resize).observe(svg);
    resize();
    if (!still.matches) animate();
  };
})();
