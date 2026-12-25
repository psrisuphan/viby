// Scroll scenes, theme picker and page motion. Native scrolling throughout:
// the page reads the scroll position, it never takes it over.
(() => {
  const $ = (s, el = document) => el.querySelector(s);
  const $$ = (s, el = document) => [...el.querySelectorAll(s)];
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
  const lerp = (a, b, t) => a + (b - a) * t;
  const span = (v, a, b) => clamp((v - a) / (b - a));
  const soft = (t) => t * t * (3 - 2 * t);
  const out = (t) => 1 - (1 - t) ** 4;

  // Text splitting ----------------------------------------------------------
  let index = 0;
  for (const line of $$("h1 .line")) {
    const text = line.textContent;
    line.textContent = "";
    for (const c of text) {
      const s = document.createElement("span");
      s.className = "char";
      s.textContent = c;
      s.style.setProperty("--i", String(index++));
      line.append(s);
    }
  }
  const chars = $$(".char");

  for (const h of $$("h2[data-reveal], h3[data-reveal]")) {
    const words = h.textContent.trim().split(/\s+/);
    h.setAttribute("aria-label", words.join(" "));
    h.textContent = "";
    words.forEach((w, n) => {
      const outer = document.createElement("span");
      const inner = document.createElement("span");
      outer.className = "word";
      outer.setAttribute("aria-hidden", "true");
      inner.textContent = w;
      inner.style.setProperty("--n", String(n));
      outer.append(inner);
      h.append(outer, " ");
    });
  }
  const reveal = new IntersectionObserver(
    (entries) => {
      entries
        .filter((e) => e.isIntersecting)
        .forEach((e, n) => {
          e.target.style.setProperty("--d", String(n));
          e.target.classList.add("is-in");
          reveal.unobserve(e.target);
        });
    },
    { rootMargin: "0px 0px -12% 0px" },
  );
  for (const el of $$("[data-reveal]")) reveal.observe(el);

  // Album wall --------------------------------------------------------------
  const wall = $(".wall");
  const columns = innerWidth > 640 ? 6 : 4;
  for (let c = 0; c < columns; c++) {
    const column = document.createElement("div");
    for (let r = 0; r < 9; r++) {
      const img = new Image();
      img.loading = "lazy";
      img.width = 560;
      img.height = 560;
      img.alt = "";
      img.src = `img/covers/${((c * 4 + r * 2 + (r > 4 ? 1 : 0)) % 9) + 1}.webp`;
      column.append(img);
    }
    wall.append(column);
  }
  const wallColumns = $$("div", wall);

  // Themes: names and colours come from src/features/settings/themeStore.ts --
  const THEMES = [
    ["viby", "Viby", "#0e0f11", "#79ec83"],
    ["rose-pine-dawn", "Rosé Pine Dawn", "#faf4ed", "#765d91", 1],
    ["dracula", "Dracula", "#282a36", "#bd93f9"],
    ["nord", "Nord", "#2e3440", "#88c0d0"],
    ["gruvbox-light", "Gruvbox Light", "#fbf1c7", "#b77800", 1],
    ["night-owl", "Night Owl", "#011627", "#7fdbca"],
    ["ayu-mirage", "Ayu Mirage", "#242936", "#ffcc66"],
    ["tokyo-night-day", "Tokyo Night Day", "#e6e7ed", "#2959aa", 1],
    ["kanagawa", "Kanagawa Wave", "#1f1f28", "#7e9cd8"],
    ["everforest", "Everforest", "#2d353b", "#a7c080"],
    ["catppuccin-latte", "Catppuccin Latte", "#eff1f5", "#8839ef", 1],
    ["gruvbox", "Gruvbox Dark", "#1d2021", "#fabd2f"],
    ["material-ocean", "Material Deep Ocean", "#0f111a", "#84ffff"],
    ["everforest-light", "Everforest Light", "#fdf6e3", "#788900", 1],
    ["rose-pine", "Rosé Pine", "#191724", "#c4a7e7"],
    ["one-dark-pro", "One Dark Pro", "#282c34", "#61afef"],
    ["ayu-light", "Ayu Light", "#fcfcfc", "#c56f00", 1],
    ["catppuccin-mocha", "Catppuccin Mocha", "#1e1e2e", "#cba6f7"],
    ["monokai-pro", "Monokai Pro", "#2d2a2e", "#a9dc76"],
    ["github-light", "GitHub Light", "#ffffff", "#0969da", 1],
    ["tokyo-night", "Tokyo Night", "#1a1b26", "#7aa2f7"],
    ["ayu-dark", "Ayu Dark", "#10141c", "#e6b450"],
    ["catppuccin-frappe", "Catppuccin Frappé", "#303446", "#ca9ee6"],
    ["iceberg", "Iceberg", "#161821", "#84a0c6"],
    ["catppuccin-macchiato", "Catppuccin Macchiato", "#24273a", "#c6a0f6"],
    ["github-dark", "GitHub Dark", "#0d1117", "#2f81f7"],
  ];
  const themes = $(".themes");
  const themeWindow = $("#theme-window");
  const themeName = $(".theme-name");
  const swatchBox = $(".swatches");
  let current = 0;
  let request = 0;

  const swatches = THEMES.map(([, name, bg, accent], i) => {
    const b = document.createElement("button");
    b.type = "button";
    b.setAttribute("role", "radio");
    b.setAttribute("aria-checked", String(i === 0));
    b.setAttribute("aria-label", name);
    b.title = name;
    b.tabIndex = i ? -1 : 0;
    b.innerHTML = `<i style="--a:${accent};--b:${bg}"></i>`;
    b.addEventListener("click", () => {
      stopTour();
      wear(i);
    });
    swatchBox.append(b);
    return b;
  });
  swatchBox.addEventListener("keydown", (event) => {
    const step = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[
      event.key
    ];
    if (!step) return;
    event.preventDefault();
    stopTour();
    const next = (current + step + THEMES.length) % THEMES.length;
    swatches[next].focus();
    wear(next);
  });

  async function wear(i) {
    if (i === current) return;
    current = i;
    const mine = ++request;
    const [id, name, bg, accent, light] = THEMES[i];
    swatches.forEach((b, n) => {
      b.setAttribute("aria-checked", String(n === i));
      b.tabIndex = n === i ? 0 : -1;
    });
    const img = new Image();
    img.width = 1600;
    img.height = 1000;
    img.alt = `Viby’s album grid in the ${name} theme`;
    img.src = `img/themes/${id}.webp`;
    try {
      await img.decode();
    } catch {
      return;
    }
    if (mine !== request) return;
    themes.style.setProperty("--bg", bg);
    themes.style.setProperty("--accent", accent);
    themes.style.setProperty("--ink", light ? "#17181b" : "#eef1ea");
    themes.dataset.ink = light ? "dark" : "light";
    themeName.textContent = name;
    const frame = themeWindow.getBoundingClientRect();
    const from = swatches[i].getBoundingClientRect();
    const x = from.left + from.width / 2 - frame.left;
    const y = from.top + from.height / 2 - frame.top;
    const reach = Math.hypot(
      Math.max(x, frame.width - x),
      Math.max(y, frame.height - y),
    );
    themeWindow.append(img);
    if (!calm.matches) {
      await img
        .animate(
          [
            { clipPath: `circle(0px at ${x}px ${y}px)` },
            { clipPath: `circle(${reach}px at ${x}px ${y}px)` },
          ],
          { duration: 1100, easing: "cubic-bezier(.5,0,.1,1)" },
        )
        .finished.catch(() => {});
    }
    while (themeWindow.firstElementChild !== img)
      themeWindow.firstElementChild.remove();
  }

  // A short tour until the visitor takes over.
  let tour = 0;
  let toured = calm.matches;
  function stopTour() {
    toured = true;
    clearInterval(tour);
  }
  new IntersectionObserver(
    ([entry]) => {
      clearInterval(tour);
      if (entry.isIntersecting && !toured)
        tour = setInterval(() => {
          if (current >= 7) stopTour();
          else wear(current + 1);
        }, 2600);
    },
    { threshold: 0.5 },
  ).observe(themeWindow);

  // Geometry ----------------------------------------------------------------
  const hero = $(".hero");
  const stage = $(".stage");
  const stageWindow = $("#stage-window");
  const shots = $$("img", stageWindow);
  const rooms = $$(".room i");
  const captions = $$(".captions h2");
  const home = $(".home");
  const homeFrame = $(".home-frame");
  const homePhoto = $(".home-photo");
  const homeCopy = $(".home-copy");
  const autoShot = $(".auto-shot");
  const library = $(".library");
  const search = $(".float-search");
  const mini = $(".float-mini");
  const formats = $(".formats");
  const drifts = $$("[data-drift]");
  const get = $(".get");
  const nav = $(".nav");
  const inked = $$("main > [data-ink]");
  let vw = 0;
  let vh = 0;
  let box = new Map();

  function measure() {
    vw = innerWidth;
    vh = innerHeight;
    box = new Map(
      [hero, stage, home, library, formats, get, ...inked].map((el) => {
        const r = el.getBoundingClientRect();
        return [el, { top: r.top + scrollY, height: r.height }];
      }),
    );
    // offsetTop walks through untransformed layout, so the tilt cannot skew it.
    const tune = $(".tune");
    box.set(autoShot, {
      top: tune.getBoundingClientRect().top + scrollY + $(".auto").offsetTop,
      height: autoShot.offsetHeight,
    });
  }
  addEventListener("resize", measure);
  new ResizeObserver(measure).observe(document.body);
  measure();

  // Records -----------------------------------------------------------------
  const heroRecord = window.createRecord?.($("#hero-record"));
  const endRecord = window.createRecord?.($("#end-record"));
  document.fonts?.ready.then(() => {
    heroRecord?.refreshLabel();
    endRecord?.refreshLabel();
    measure();
  });

  const pointer = { x: 0, y: 0, sx: 0, sy: 0, px: -1e4, py: -1e4 };
  let spin = -0.5;
  let speed = 9;
  let dragging = false;
  let lastAngle = 0;

  addEventListener(
    "pointermove",
    (event) => {
      if (event.pointerType === "touch") return;
      pointer.x = (event.clientX / vw) * 2 - 1;
      pointer.y = (event.clientY / vh) * 2 - 1;
      pointer.px = event.clientX;
      pointer.py = event.clientY;
    },
    { passive: true },
  );
  const heroCanvas = $("#hero-record");
  const angleAt = (event) => {
    const pose = heroPose(0);
    const r = heroCanvas.getBoundingClientRect();
    const cx = r.left + r.width / 2 + (pose.x * r.height) / 2;
    const cy = r.top + r.height / 2 - (pose.y * r.height) / 2;
    return Math.atan2((event.clientY - cy) * 1.6, event.clientX - cx);
  };
  heroCanvas.addEventListener("pointerdown", (event) => {
    dragging = true;
    lastAngle = angleAt(event);
    heroCanvas.setPointerCapture(event.pointerId);
  });
  heroCanvas.addEventListener("pointermove", (event) => {
    if (!dragging) return;
    const a = angleAt(event);
    let d = a - lastAngle;
    if (d > Math.PI) d -= Math.PI * 2;
    if (d < -Math.PI) d += Math.PI * 2;
    lastAngle = a;
    spin += d;
    speed = lerp(speed, d * 60, 0.35);
  });
  const letGo = () => {
    dragging = false;
  };
  heroCanvas.addEventListener("pointerup", letGo);
  heroCanvas.addEventListener("pointercancel", letGo);

  function heroPose(leaving) {
    const aspect = vw / (box.get(hero).height * 1.18);
    const wide = aspect > 0.95;
    return {
      x: wide ? aspect * 0.5 : aspect * 0.36,
      y: (wide ? 0.27 : 0.42) + leaving * 0.25,
      radius: wide ? Math.min(1, aspect * 0.64) : Math.min(0.62, aspect * 0.98),
    };
  }

  // Scenes ------------------------------------------------------------------
  const visible = (b, y) => b.top < y + vh && b.top + b.height > y;

  function drawHero(y, time, intro) {
    const b = box.get(hero);
    if (!heroRecord || y > b.top + b.height * 1.2) return;
    const leaving = clamp(y / b.height);
    const pose = heroPose(leaving);
    const open = out(intro);
    heroRecord.draw({
      ...pose,
      radius: pose.radius * lerp(0.62, 1, open),
      pitch: lerp(-1.52, -0.82, open) - leaving * 0.55 + pointer.sy * 0.09,
      yaw: lerp(1.1, -0.34, open) + pointer.sx * 0.16 + leaving * 0.3,
      spin,
      light:
        Math.sin(time * 0.35) * 0.35 + pointer.sx * 0.5 + (1 - open) * -1.4,
    });
  }

  function drawStage(y) {
    const b = box.get(stage);
    if (!visible(b, y)) return;
    // Without motion the scenes cut from one to the next, never halfway.
    const cut = (v, a, z) =>
      calm.matches ? Number(v > (a + z) / 2) : span(v, a, z);
    const arrive = calm.matches
      ? 1
      : soft(span(y, b.top - vh * 0.72, b.top + vh * 0.06));
    const p = span(y, b.top, b.top + b.height - vh);
    const t1 = soft(cut(p, 0.13, 0.32));
    const t2 = soft(cut(p, 0.42, 0.56));
    const t3 = soft(cut(p, 0.67, 0.81));

    const grow = 1 + 0.035 * t1;
    stageWindow.style.transform = `translate3d(0,${lerp(-6, 0, arrive)}vh,0) rotateX(${lerp(46, 0, arrive)}deg) scale(${lerp(0.88, 1, arrive) * grow})`;

    // Theater mode opens out of the cover in the player bar.
    const narrow = vw <= 640;
    const [top, right, bottom, left] = narrow
      ? [90, 74, 2, 8]
      : [90.9, 75.2, 2.5, 20.6];
    const k = 1 - t1;
    shots[1].style.visibility = t1 > 0 ? "visible" : "hidden";
    shots[1].style.clipPath =
      t1 < 1
        ? `inset(${top * k}% ${right * k}% ${bottom * k}% ${left * k}% round ${10 * k}px)`
        : "none";
    shots[1].style.transform = `scale(${lerp(1.14, 1, t1)})`;
    for (const [shot, t] of [
      [shots[2], t2],
      [shots[3], t3],
    ]) {
      shot.style.visibility = t > 0 ? "visible" : "hidden";
      shot.style.clipPath =
        t < 1 ? `circle(${t * 100}% at ${narrow ? 50 : 35}% 32%)` : "none";
      shot.style.transform = `scale(${lerp(1.12, 1, t)})`;
    }

    const fade = 1 - soft(span(p, 0.93, 1));
    rooms[1].style.opacity = String(t1 * fade);
    rooms[2].style.opacity = String(t2 * fade);
    rooms[3].style.opacity = String(t3 * fade);

    const marks = calm.matches
      ? [0, 0.225, 0.49, 0.74, 9]
      : [0, 0.21, 0.47, 0.72, 1.2];
    captions.forEach((c, i) => {
      const inn = i
        ? cut(p, marks[i], marks[i] + (calm.matches ? 0 : 0.055))
        : calm.matches
          ? Number(y > b.top - vh * 0.1)
          : span(arrive, 0.72, 1);
      const gone = calm.matches
        ? Number(p > marks[i + 1])
        : span(p, marks[i + 1] - 0.06, marks[i + 1] - 0.005);
      c.style.opacity = String(soft(inn) * (1 - soft(gone)));
      c.style.transform = `translate3d(0,${(1 - out(inn)) * 46 - soft(gone) * 40}px,0)`;
      c.style.fontVariationSettings = `"wght" ${Math.round(lerp(420, 760, soft(inn)))}, "wdth" 112`;
    });
  }

  function drawHome(y) {
    const b = box.get(home);
    if (!visible(b, y)) return;
    const open = soft(span(y, b.top - vh * 0.85, b.top + vh * 0.02));
    const k = 1 - open;
    homeFrame.style.clipPath =
      k > 0.001
        ? `inset(${9 * k}% ${15 * k}% ${4 * k}% round ${34 * k}px)`
        : "none";
    homeCopy.style.opacity = String(span(open, 0.72, 0.98));
    const travel = span(y, b.top - vh, b.top + b.height);
    homePhoto.style.transform = `translate3d(0,${lerp(-4.5, 4.5, travel)}%,0) scale(${lerp(1.16, 1, open)})`;
  }

  function drawRest(y, time) {
    const shot = box.get(autoShot);
    if (visible({ top: shot.top - vh * 0.2, height: shot.height * 1.4 }, y)) {
      const t = soft(
        span(y, shot.top - vh, shot.top + shot.height * 0.5 - vh * 0.45),
      );
      autoShot.style.transform = `translate3d(${lerp(-9, 0, t)}%,0,0) rotateY(${lerp(34, 7, t)}deg) rotateX(${lerp(9, 2, t)}deg)`;
    }

    const lib = box.get(library);
    if (visible(lib, y)) {
      const t = (y - lib.top) / vh;
      wallColumns.forEach((c, i) => {
        const way = i % 2 ? 1 : -1;
        c.style.transform = `translate3d(0,${way * t * 17 - (i % 2 ? 24 : 4)}vh,0)`;
      });
      if (vw > 900) {
        search.style.transform = `translate3d(0,${(0.55 - t) * 13}vh,0)`;
        mini.style.transform = `translate3d(0,${(0.75 - t) * 34}vh,0) rotate(${(0.75 - t) * -3}deg)`;
      }
    }

    const form = box.get(formats);
    if (visible(form, y)) {
      for (const d of drifts) {
        const way = Number(d.dataset.drift);
        const half = d.scrollWidth / 2;
        const travel = ((y - form.top) * 0.55 + time * 38) % half;
        const x =
          way < 0
            ? -(((travel % half) + half) % half)
            : -half + (((travel % half) + half) % half);
        d.style.transform = `translate3d(${x}px,0,0)`;
      }
    }

    const last = box.get(get);
    if (endRecord && visible(last, y)) {
      const t = out(span(y, last.top - vh * 0.7, last.top + last.height - vh));
      const aspect = vw / last.height;
      endRecord.draw({
        x: pointer.sx * 0.02,
        y: lerp(-1.12, -0.74, t),
        radius: Math.max(0.98, Math.min(1.35, aspect * 0.8)),
        pitch: lerp(-1.42, -1.02, t) + pointer.sy * 0.03,
        yaw: pointer.sx * 0.05,
        spin,
        light: lerp(-0.9, 0.25, t) + Math.sin(time * 0.3) * 0.25,
      });
    }
  }

  // Headline letters lean away from the pointer like meters in a needle's wake.
  let near = false;
  function drawLetters(y) {
    if (y > vh || performance.now() < 2600) return;
    const active = pointer.py > 0 && pointer.py < vh;
    if (!active && !near) return;
    near = false;
    const spots = chars.map((c) => {
      const r = c.getBoundingClientRect();
      return Math.hypot(
        pointer.px - r.left - r.width / 2,
        (pointer.py - r.top - r.height / 2) * 0.8,
      );
    });
    chars.forEach((c, i) => {
      const goal = 800 - 520 * soft(clamp(1 - spots[i] / (vw * 0.13)));
      const w = lerp(c.w ?? 800, goal, 0.13);
      if (Math.abs(w - 800) > 1) near = true;
      if (Math.abs(w - (c.w ?? 800)) > 0.3)
        c.style.setProperty("--w", w.toFixed(0));
      c.w = w;
    });
  }

  let lastY = scrollY;
  function drawNav(y) {
    const under = inked.findLast((el) => box.get(el).top <= y + 40);
    if (under && nav.dataset.ink !== under.dataset.ink)
      nav.dataset.ink = under.dataset.ink;
    if (Math.abs(y - lastY) > 6) {
      nav.classList.toggle("is-away", y > lastY && y > 60);
      lastY = y;
    }
  }

  // Decode the big captures while nothing is moving, so no scene has to wait.
  addEventListener("load", () => {
    const later = window.requestIdleCallback ?? ((run) => setTimeout(run, 600));
    later(async () => {
      for (const img of [...shots, homePhoto]) {
        img.loading = "eager";
        await img.decode().catch(() => {});
      }
    });
  });

  // The still version: every scene drawn once per scroll at its natural pose.
  if (calm.matches) {
    const still = () => {
      drawStage(scrollY);
      drawHero(0, 0, 1);
      drawRest(scrollY, 0);
      drawNav(scrollY);
    };
    addEventListener("scroll", still, { passive: true });
    addEventListener("resize", () => requestAnimationFrame(still));
    document.fonts?.ready.then(still);
    still();
    return;
  }

  // One clock for everything. The eased position gives the scenes some weight
  // while the page itself still moves exactly with the finger.
  let eased = scrollY;
  let before = performance.now();
  const began = before;
  function frame(now) {
    requestAnimationFrame(frame);
    const dt = Math.min(0.05, (now - before) / 1000);
    before = now;
    const time = (now - began) / 1000;
    const follow = 1 - Math.exp(-dt * 13);
    eased =
      Math.abs(scrollY - eased) > vh * 3
        ? scrollY
        : lerp(eased, scrollY, follow);
    if (Math.abs(scrollY - eased) < 0.2) eased = scrollY;
    pointer.sx = lerp(pointer.sx, pointer.x, 1 - Math.exp(-dt * 4));
    pointer.sy = lerp(pointer.sy, pointer.y, 1 - Math.exp(-dt * 4));
    if (!dragging) {
      speed = lerp(speed, 1.1, 1 - Math.exp(-dt * 1.3));
      spin += speed * dt;
    }
    drawHero(eased, time, clamp((time - 0.1) / 2.2));
    drawLetters(scrollY);
    drawStage(eased);
    drawHome(eased);
    drawRest(eased, time);
    drawNav(scrollY);
  }
  requestAnimationFrame(frame);
})();
