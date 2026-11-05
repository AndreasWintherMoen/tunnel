(() => {
  "use strict";
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const scheduleGaze = initGaze();
  initCreatureVisit(scheduleGaze);
  initGuideArrows();
  initSectionLinks();

  function initGaze() {
    const gazeGroups = [...document.querySelectorAll("svg[data-gaze]")].map(
      (svg) => ({
        svg,
        pupils: [...svg.querySelectorAll(".pupils ellipse")],
      }),
    );
    const pupils = gazeGroups.flatMap((group) => group.pupils);
    let pointer = null;
    let gazeFrame = 0;

    function updateGaze() {
      gazeFrame = 0;
      if (!pointer || reduced.matches) return;
      gazeGroups.forEach(({ svg, pupils }) => {
        const matrix = svg.getScreenCTM();
        if (!matrix) return;
        const target = new DOMPoint(pointer.x, pointer.y).matrixTransform(
          matrix.inverse(),
        );
        pupils.forEach((pupil) => {
          const dx = target.x - pupil.cx.baseVal.value;
          const dy = target.y - pupil.cy.baseVal.value;
          const distance = Math.hypot(dx, dy);
          const reach = Math.min(distance / 65, 1);
          const x = distance ? (dx / distance) * 3.6 * reach : 0;
          const y = distance ? (dy / distance) * 4 * reach : 0;
          pupil.setAttribute("transform", `translate(${x} ${y})`);
        });
      });
    }

    function scheduleGaze() {
      if (!gazeFrame && pointer) gazeFrame = requestAnimationFrame(updateGaze);
    }

    function resetGaze() {
      pointer = null;
      cancelAnimationFrame(gazeFrame);
      gazeFrame = 0;
      pupils.forEach((pupil) => pupil.removeAttribute("transform"));
    }

    document.addEventListener("pointermove", (e) => {
      if (reduced.matches || e.pointerType === "touch") return;
      pointer = { x: e.clientX, y: e.clientY };
      scheduleGaze();
    });
    document.documentElement.addEventListener("pointerleave", resetGaze);
    window.addEventListener("blur", resetGaze);
    window.addEventListener("resize", scheduleGaze);
    window.addEventListener("scroll", scheduleGaze, {
      capture: true,
      passive: true,
    });
    reduced.addEventListener("change", () => {
      if (reduced.matches) resetGaze();
    });

    return scheduleGaze;
  }

  function initCreatureVisit(scheduleGaze) {
    const entrance = document.querySelector(".entrance");
    const logo = document.querySelector(".logo");
    const visitor = logo.querySelector(".visitor-head");
    const announcement = document.querySelector('[role="status"]');
    const departureDelay = 350;
    const visitDuration = 4250;
    const returnDelay = 1000;
    const wait = (milliseconds) =>
      new Promise((resolve) => setTimeout(resolve, milliseconds));

    function setState(state, message) {
      entrance.dataset.trip = state;
      entrance.setAttribute("aria-disabled", String(state !== "home"));
      if (message) announcement.textContent = message;
    }

    entrance.addEventListener("click", async () => {
      if (entrance.dataset.trip !== "home") return;
      setState("departing", "the little resident ducks into the tunnel.");
      try {
        await wait(departureDelay);
        logo.classList.add("has-visitor");
        setState(
          "visiting",
          "the little resident is peeking out above the logo.",
        );
        await wait(visitDuration);
        logo.classList.remove("has-visitor");
        setState("returning");
        // Start the one-second absence after the visitor has fully faded out.
        const fades = visitor
          .getAnimations()
          .filter((animation) => animation.transitionProperty === "opacity");
        await Promise.allSettled(fades.map((animation) => animation.finished));
        setState("away");
        await wait(returnDelay);
      } finally {
        logo.classList.remove("has-visitor");
        setState("home", "the little resident is back in the tunnel.");
        scheduleGaze();
      }
    });
  }

  function initGuideArrows() {
    const sketch = document.querySelector(".how-sketch");
    const sketchArrows = document.querySelector(".sketch-arrows");
    const sketchSteps = [...document.querySelectorAll(".setup-step")];
    let sketchFrame = 0;
    const mobile = matchMedia("(max-width:720px)");
    const arrowOne = sketchArrows.querySelector(".arrow-one");
    const arrowTwo = sketchArrows.querySelector(".arrow-two");

    function arrowOutline(start, control1, control2, end) {
      const pointAt = (t) => {
        const u = 1 - t;
        return {
          x:
            u * u * u * start.x +
            3 * u * u * t * control1.x +
            3 * u * t * t * control2.x +
            t * t * t * end.x,
          y:
            u * u * u * start.y +
            3 * u * u * t * control1.y +
            3 * u * t * t * control2.y +
            t * t * t * end.y,
        };
      };
      const normalAt = (t) => {
        const u = 1 - t;
        const dx =
          3 * u * u * (control1.x - start.x) +
          6 * u * t * (control2.x - control1.x) +
          3 * t * t * (end.x - control2.x);
        const dy =
          3 * u * u * (control1.y - start.y) +
          6 * u * t * (control2.y - control1.y) +
          3 * t * t * (end.y - control2.y);
        const length = Math.hypot(dx, dy) || 1;
        return { x: -dy / length, y: dx / length };
      };
      const offset = (point, normal, width) => ({
        x: point.x + normal.x * width,
        y: point.y + normal.y * width,
      });
      const coords = (point) => `${point.x.toFixed(2)} ${point.y.toFixed(2)}`;

      // Keep the broad arrowhead proportional to the space between the drawings.
      const samples = [{ t: 0, point: start, length: 0 }];
      for (let i = 1; i <= 100; i++) {
        const point = pointAt(i / 100);
        const previous = samples[i - 1];
        samples.push({
          t: i / 100,
          point,
          length:
            previous.length +
            Math.hypot(point.x - previous.point.x, point.y - previous.point.y),
        });
      }
      const length = samples.at(-1).length;
      if (length < 1) return "";
      const scale = Math.min(1, length / 150);
      const neckDistance = length - 36 * scale;
      const neckIndex = samples.findIndex(
        (sample) => sample.length >= neckDistance,
      );
      const before = samples[neckIndex - 1];
      const after = samples[neckIndex];
      const neckT =
        before.t +
        ((after.t - before.t) * (neckDistance - before.length)) /
          (after.length - before.length);
      const neck = pointAt(neckT);
      const headLength = Math.hypot(end.x - neck.x, end.y - neck.y);
      const headNormal = {
        x: -(end.y - neck.y) / headLength,
        y: (end.x - neck.x) / headLength,
      };
      const sides = [[], []];
      for (let i = 0; i <= 32; i++) {
        const progress = i / 32;
        const t = neckT * progress;
        const point = pointAt(t);
        const normal = normalAt(t);
        const width =
          (9 +
            4 * Math.sin(progress * Math.PI * 0.85) +
            0.5 * Math.sin(progress * 11)) *
          scale;
        sides[0].push(offset(point, normal, width));
        sides[1].push(offset(point, normal, -width));
      }
      const outline = [
        ...sides[0],
        offset(neck, headNormal, 31 * scale),
        end,
        offset(neck, headNormal, -29 * scale),
        ...sides[1].reverse(),
      ];
      return `M${outline.map(coords).join(" L")} Z`;
    }

    function setSketchArrow(arrow, start, control1, control2, end) {
      const outline = arrowOutline(start, control1, control2, end);
      arrow
        .querySelectorAll("path")
        .forEach((path) => path.setAttribute("d", outline));
    }

    function setSingleCurveArrow(arrow, start, control, end) {
      // Express one quadratic arc using the cubic outline renderer.
      setSketchArrow(
        arrow,
        start,
        {
          x: start.x + ((control.x - start.x) * 2) / 3,
          y: start.y + ((control.y - start.y) * 2) / 3,
        },
        {
          x: end.x + ((control.x - end.x) * 2) / 3,
          y: end.y + ((control.y - end.y) * 2) / 3,
        },
        end,
      );
    }

    function drawSketchArrows() {
      sketchFrame = 0;
      if (mobile.matches) return;
      const bounds = sketch.getBoundingClientRect();
      if (!bounds.width || !bounds.height) return;
      sketchArrows.setAttribute(
        "viewBox",
        `0 0 ${bounds.width} ${bounds.height}`,
      );
      const boxFor = (element) => {
        const r = element.getBoundingClientRect();
        return {
          left: r.left - bounds.left,
          right: r.right - bounds.left,
          top: r.top - bounds.top,
          bottom: r.bottom - bounds.top,
          width: r.width,
          height: r.height,
        };
      };
      const two = boxFor(sketchSteps[1]);
      const laptop = boxFor(sketchSteps[0].querySelector(".laptop-sketch"));
      const terminal = boxFor(sketchSteps[1].querySelector(".terminal-art"));
      const secondNumber = boxFor(sketchSteps[1].querySelector(".step-number"));
      const browser = boxFor(sketchSteps[2].querySelector(".browser-art"));
      if (!terminal.width || !browser.width) return;
      const firstStart = {
        x: laptop.right + 12,
        y: laptop.top + laptop.height * 0.2,
      };
      const firstEnd = {
        x: Math.min(
          terminal.left + terminal.width * 0.075,
          secondNumber.left - 28,
        ),
        y: terminal.top - 12,
      };
      const gap = firstEnd.x - firstStart.x;
      setSingleCurveArrow(
        arrowOne,
        firstStart,
        { x: firstStart.x + gap * 0.65, y: firstStart.y - gap * 0.21 },
        firstEnd,
      );
      const secondStart = {
        x: two.left + two.width * 0.34,
        y: two.bottom + 12,
      };
      const secondEnd = {
        x: browser.right + 18,
        y: browser.top + browser.height * 0.55,
      };
      setSketchArrow(
        arrowTwo,
        secondStart,
        { x: secondStart.x + 18, y: secondEnd.y + 22 },
        { x: secondEnd.x + 80, y: secondEnd.y + 36 },
        secondEnd,
      );
    }

    function scheduleSketchArrows() {
      if (!sketchFrame) sketchFrame = requestAnimationFrame(drawSketchArrows);
    }

    new ResizeObserver(scheduleSketchArrows).observe(sketch);
    mobile.addEventListener("change", scheduleSketchArrows);
    document.fonts.ready.then(scheduleSketchArrows);
    // External SVG fragments can finish loading after their containers are laid out.
    window.addEventListener("load", scheduleSketchArrows, { once: true });
    scheduleSketchArrows();
  }

  function initSectionLinks() {
    document.querySelectorAll(".section-link").forEach((link) => {
      link.addEventListener("click", (event) => {
        if (
          event.defaultPrevented ||
          event.button !== 0 ||
          event.metaKey ||
          event.ctrlKey ||
          event.shiftKey ||
          event.altKey
        )
          return;
        const heading = document
          .getElementById(link.hash.slice(1))
          .querySelector("h1,h2");
        // Keep native fragment/history behavior, then move keyboard focus without a second scroll.
        setTimeout(() => heading.focus({ preventScroll: true }), 0);
      });
    });
  }
})();
