// A playable copy of Viby's graphic equalizer. Band centres, filter types, Q
// values and the response maths mirror src-tauri/src/audio/eq.rs.
(() => {
  const root = document.getElementById("eq");
  if (!root) return;

  const FREQS = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
  const LABELS = [
    "32",
    "64",
    "125",
    "250",
    "500",
    "1k",
    "2k",
    "4k",
    "8k",
    "16k",
  ];
  const LIMIT = 12;
  const PRESETS = {
    Flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    "Deep end": [7, 6.5, 4, 1, -1, -1.5, -0.5, 0, 1, 1.5],
    Voices: [-6, -4, -1.5, 0, 1.5, 3.5, 4, 2.5, 0, -1.5],
    "Late night": [-3, -1, 1.5, 2.5, 1.5, 0, -2, -4, -5.5, -7],
    Sparkle: [1, 0.5, 0, -1.5, -2, -0.5, 2, 4.5, 6, 7],
  };
  const RATE = 48000;
  const calm = matchMedia("(prefers-reduced-motion: reduce)");

  const gains = FREQS.map(() => 0);
  const goal = [...PRESETS["Deep end"]];

  const kind = (i) =>
    i === 0 ? "lowshelf" : i === 9 ? "highshelf" : "peaking";

  function bandDb(i, gain, f) {
    if (Math.abs(gain) < 0.005) return 0;
    const type = kind(i);
    const Q = type === "peaking" ? Math.SQRT2 : Math.SQRT1_2;
    const A = 10 ** (gain / 40);
    const w = (2 * Math.PI * FREQS[i]) / RATE;
    const c = Math.cos(w);
    const alpha = Math.sin(w) / (2 * Q);
    let b;
    let a;
    if (type === "peaking") {
      b = [1 + alpha * A, -2 * c, 1 - alpha * A];
      a = [1 + alpha / A, -2 * c, 1 - alpha / A];
    } else {
      const s = type === "lowshelf" ? 1 : -1;
      const t = 2 * Math.sqrt(A) * alpha;
      b = [
        A * (A + 1 - s * (A - 1) * c + t),
        s * 2 * A * (A - 1 - s * (A + 1) * c),
        A * (A + 1 - s * (A - 1) * c - t),
      ];
      a = [
        A + 1 + s * (A - 1) * c + t,
        -s * 2 * (A - 1 + s * (A + 1) * c),
        A + 1 + s * (A - 1) * c - t,
      ];
    }
    const W = (2 * Math.PI * f) / RATE;
    const power = (k) =>
      (k[0] + k[1] * Math.cos(W) + k[2] * Math.cos(2 * W)) ** 2 +
      (k[1] * Math.sin(W) + k[2] * Math.sin(2 * W)) ** 2;
    return 10 * Math.log10(power(b) / power(a));
  }
  const responseAt = (f) =>
    gains.reduce((sum, g, i) => sum + bandDb(i, g, f), 0);

  // Drawing -----------------------------------------------------------------
  const svg = root.querySelector(".eq-curve");
  const line = root.querySelector(".eq-line");
  const fill = root.querySelector(".eq-fill");
  const grid = root.querySelector(".eq-grid");
  const holder = root.querySelector(".eq-handles");
  const spectrum = root.querySelector(".eq-spectrum");
  const ctx = spectrum.getContext("2d");
  const preampOut = document.getElementById("eq-preamp");
  let W = 0;
  let H = 0;

  const LOW = Math.log10(22);
  const SPAN = Math.log10(23000) - LOW;
  const xOf = (f) => ((Math.log10(f) - LOW) / SPAN) * W;
  const fOf = (x) => 10 ** ((x / W) * SPAN + LOW);
  const yOf = (db) => H / 2 - (db / (LIMIT + 3)) * (H / 2);

  const handles = FREQS.map((f, i) => {
    const h = document.createElement("div");
    h.className = "eq-handle";
    h.tabIndex = 0;
    h.setAttribute("role", "slider");
    h.setAttribute("aria-orientation", "vertical");
    h.setAttribute("aria-label", `${f} hertz`);
    h.setAttribute("aria-valuemin", String(-LIMIT));
    h.setAttribute("aria-valuemax", String(LIMIT));
    h.innerHTML = `<i></i><b></b><span>${LABELS[i]}</span>`;
    holder.append(h);

    h.addEventListener("pointerdown", (event) => {
      event.preventDefault();
      h.focus({ preventScroll: true });
      h.setPointerCapture(event.pointerId);
      h.classList.add("is-held");
      root.classList.add("is-touched");
    });
    h.addEventListener("pointermove", (event) => {
      if (!h.hasPointerCapture(event.pointerId)) return;
      const box = root.getBoundingClientRect();
      const db = ((H / 2 - (event.clientY - box.top)) / (H / 2)) * (LIMIT + 3);
      set(i, Math.abs(db) < 0.35 ? 0 : db);
    });
    const drop = () => h.classList.remove("is-held");
    h.addEventListener("pointerup", drop);
    h.addEventListener("pointercancel", drop);
    h.addEventListener("dblclick", () => set(i, 0));
    h.addEventListener("keydown", (event) => {
      const step = {
        ArrowUp: 0.5,
        ArrowRight: 0.5,
        ArrowDown: -0.5,
        ArrowLeft: -0.5,
        PageUp: 3,
        PageDown: -3,
      }[event.key];
      if (step) set(i, goal[i] + step);
      else if (event.key === "Home") set(i, -LIMIT);
      else if (event.key === "End") set(i, LIMIT);
      else return;
      event.preventDefault();
      root.classList.add("is-touched");
    });
    return h;
  });

  function set(i, db) {
    goal[i] = Math.round(Math.max(-LIMIT, Math.min(LIMIT, db)) * 10) / 10;
    markPreset(null);
    wake();
  }

  const presetBox = document.querySelector(".presets");
  const presetButtons = Object.entries(PRESETS).map(([name, values]) => {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = name;
    b.addEventListener("click", () => {
      values.forEach((v, i) => {
        goal[i] = v;
      });
      markPreset(name);
      root.classList.add("is-touched");
      wake();
    });
    presetBox.append(b);
    return b;
  });
  function markPreset(name) {
    for (const b of presetButtons)
      b.setAttribute("aria-pressed", String(b.textContent === name));
  }
  markPreset("Deep end");

  function measure() {
    W = root.clientWidth;
    H = root.clientHeight;
    svg.setAttribute("viewBox", `0 0 ${W} ${H}`);
    const ratio = Math.min(devicePixelRatio || 1, 2);
    spectrum.width = W * ratio;
    spectrum.height = H * ratio;
    ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    grid.innerHTML = [-12, -6, 0, 6, 12]
      .map(
        (db) =>
          `<line class="${db ? "" : "zero"}" x1="0" x2="${W}" y1="${yOf(db)}" y2="${yOf(db)}"/><text x="${W - 16}" y="${yOf(db) - 7}" text-anchor="end">${db > 0 ? "+" : ""}${db} dB</text>`,
      )
      .join("");
    render();
  }

  function render() {
    let d = "";
    let peak = 0;
    const steps = Math.max(90, Math.round(W / 6));
    for (let s = 0; s <= steps; s++) {
      const x = (s / steps) * W;
      const db = responseAt(fOf(x));
      peak = Math.max(peak, db);
      d += `${s ? "L" : "M"}${x.toFixed(1)} ${yOf(db).toFixed(2)}`;
    }
    line.setAttribute("d", d);
    fill.setAttribute("d", `${d}L${W} ${H / 2}L0 ${H / 2}Z`);
    handles.forEach((h, i) => {
      const y = yOf(gains[i]);
      h.style.transform = `translate3d(${xOf(FREQS[i])}px, ${y}px, 0)`;
      h.firstChild.style.transform = `scaleY(${H / 2 - y})`;
      h.setAttribute("aria-valuenow", String(goal[i]));
      h.setAttribute("aria-valuetext", `${goal[i]} decibels`);
    });
    const preamp = -Math.max(0, peak);
    preampOut.textContent = `Preamp ${preamp.toFixed(1).replace("-0.0", "0.0").replace("-", "−")} dB`;
    if (audio) {
      const now = audio.ctx.currentTime;
      gains.forEach((g, i) => {
        audio.bands[i].gain.setTargetAtTime(g, now, 0.015);
      });
      audio.preamp.gain.setTargetAtTime(10 ** (preamp / 20), now, 0.03);
    }
  }

  // Sound -------------------------------------------------------------------
  let audio = null;
  let playing = false;

  // Four slow bars of electric piano, bass and brushed drums, written here so
  // the page ships no audio file and nobody's recording.
  async function renderLoop() {
    const beat = 60 / 76;
    const length = beat * 16;
    const o = new OfflineAudioContext(2, Math.ceil(length * 2 * 44100), 44100);
    const out = o.createGain();
    out.gain.value = 0.5;
    out.connect(o.destination);
    const hz = (n) => 440 * 2 ** ((n - 69) / 12);
    const noise = o.createBuffer(1, 44100, 44100);
    const data = noise.getChannelData(0);
    for (let i = 0; i < data.length; i++) data[i] = Math.random() * 2 - 1;

    const tone = (t, note, time, level, type, pan = 0, decay = time) => {
      const osc = o.createOscillator();
      const g = o.createGain();
      const p = o.createStereoPanner();
      osc.type = type;
      osc.frequency.value = hz(note);
      p.pan.value = pan;
      g.gain.setValueAtTime(0, t);
      g.gain.linearRampToValueAtTime(level, t + 0.008);
      g.gain.exponentialRampToValueAtTime(0.0008, t + decay);
      osc.connect(g).connect(p).connect(out);
      osc.start(t);
      osc.stop(t + decay + 0.05);
    };
    const hiss = (t, type, freq, level, decay) => {
      const src = o.createBufferSource();
      const f = o.createBiquadFilter();
      const g = o.createGain();
      src.buffer = noise;
      src.loop = true;
      f.type = type;
      f.frequency.value = freq;
      g.gain.setValueAtTime(level, t);
      g.gain.exponentialRampToValueAtTime(0.0008, t + decay);
      src.connect(f).connect(g).connect(out);
      src.start(t, (t * 7.3) % 0.9);
      src.stop(t + decay + 0.02);
    };
    const kick = (t) => {
      const osc = o.createOscillator();
      const g = o.createGain();
      osc.frequency.setValueAtTime(130, t);
      osc.frequency.exponentialRampToValueAtTime(44, t + 0.11);
      g.gain.setValueAtTime(0.75, t);
      g.gain.exponentialRampToValueAtTime(0.001, t + 0.34);
      osc.connect(g).connect(out);
      osc.start(t);
      osc.stop(t + 0.36);
    };

    const chords = [
      [41, 57, 60, 64, 67],
      [40, 55, 59, 62, 66],
      [45, 55, 60, 64, 71],
      [38, 53, 57, 60, 64],
    ];
    const tune = [
      76,
      null,
      74,
      71,
      null,
      72,
      67,
      null,
      69,
      71,
      null,
      74,
      72,
      null,
      69,
      null,
    ];
    for (let pass = 0; pass < 2; pass++) {
      for (let bar = 0; bar < 4; bar++) {
        const t0 = (pass * 16 + bar * 4) * beat;
        const [bass, ...notes] = chords[bar];
        for (const [when, level] of [
          [0, 1],
          [1.66, 0.6],
          [2.5, 0.75],
        ])
          notes.forEach((n, k) => {
            const t = t0 + when * beat + k * 0.012;
            tone(t, n, 1, 0.085 * level, "sine", k * 0.3 - 0.45, 2.1);
            tone(t, n + 12, 1, 0.022 * level, "triangle", 0.45 - k * 0.3, 0.9);
            tone(t, n + 36, 1, 0.012 * level, "sine", 0, 0.16);
          });
        for (const [when, note] of [
          [0, bass],
          [1.5, bass],
          [2.5, bass + 7],
          [3.5, bass + 12],
        ]) {
          tone(t0 + when * beat, note - 12, 1, 0.34, "sine", 0, 0.75);
          tone(t0 + when * beat, note, 1, 0.07, "triangle", 0, 0.4);
        }
        kick(t0);
        kick(t0 + 1.66 * beat);
        kick(t0 + 2.5 * beat);
        for (const b of [1, 3]) {
          hiss(t0 + b * beat, "bandpass", 1900, 0.4, 0.17);
          tone(t0 + b * beat, 55, 1, 0.12, "triangle", 0, 0.1);
        }
        for (let e = 0; e < 8; e++)
          hiss(
            t0 + (e / 2 + (e % 2 ? 0.08 : 0)) * beat,
            "highpass",
            7800,
            e % 2 ? 0.05 : 0.1,
            e % 4 === 3 ? 0.16 : 0.05,
          );
        for (let k = 0; k < 4; k++) {
          const n = tune[bar * 4 + k];
          if (n) {
            tone(t0 + k * beat, n + 12, 1, 0.045, "sine", 0.3, 1.3);
            tone(t0 + (k + 0.75) * beat, n + 12, 1, 0.014, "sine", -0.5, 1);
          }
        }
      }
    }
    const full = await o.startRendering();
    // Keep the second pass: its head already contains the first pass's tail.
    const frames = Math.round(length * 44100);
    const loop = new AudioBuffer({
      numberOfChannels: 2,
      length: frames,
      sampleRate: 44100,
    });
    for (let ch = 0; ch < 2; ch++)
      loop.copyToChannel(
        full.getChannelData(ch).subarray(frames, frames * 2),
        ch,
      );
    return loop;
  }

  async function start() {
    if (!audio) {
      const ac = new AudioContext();
      const preamp = ac.createGain();
      const master = ac.createGain();
      const analyser = ac.createAnalyser();
      analyser.fftSize = 4096;
      analyser.smoothingTimeConstant = 0.82;
      master.gain.value = 0;
      let node = preamp;
      const bands = FREQS.map((f, i) => {
        const b = ac.createBiquadFilter();
        b.type = kind(i);
        b.frequency.value = f;
        b.Q.value = Math.SQRT2;
        node.connect(b);
        node = b;
        return b;
      });
      node.connect(analyser).connect(master).connect(ac.destination);
      audio = {
        ctx: ac,
        preamp,
        bands,
        analyser,
        master,
        bins: new Uint8Array(analyser.frequencyBinCount),
      };
      render();
      const src = ac.createBufferSource();
      src.buffer = await renderLoop();
      src.loop = true;
      src.connect(preamp);
      src.start();
    }
    await audio.ctx.resume();
    audio.master.gain.setTargetAtTime(
      playing ? 0.9 : 0,
      audio.ctx.currentTime,
      0.08,
    );
  }

  const button = document.getElementById("eq-play");
  function toggle(next = !playing) {
    playing = next;
    button.setAttribute("aria-pressed", String(playing));
    button.lastElementChild.textContent = playing ? "Pause" : "Play the loop";
    root.classList.toggle("is-playing", playing);
    if (playing) {
      start().catch(() => toggle(false));
      wake();
    } else if (audio) {
      audio.master.gain.setTargetAtTime(0, audio.ctx.currentTime, 0.05);
      setTimeout(() => !playing && audio.ctx.suspend(), 400);
    }
  }
  button.addEventListener("click", () => toggle());
  document.addEventListener(
    "visibilitychange",
    () => document.hidden && playing && toggle(false),
  );

  const levels = new Float32Array(72);
  function drawSpectrum() {
    ctx.clearRect(0, 0, W, H);
    let alive = false;
    if (audio && playing) audio.analyser.getByteFrequencyData(audio.bins);
    const n = levels.length;
    const step = W / n;
    ctx.fillStyle = "#0e0f11";
    for (let i = 0; i < n; i++) {
      let v = 0;
      if (audio && playing) {
        const size = audio.ctx.sampleRate / 4096;
        const a = Math.floor(fOf(i * step) / size);
        const b = Math.max(a + 1, Math.ceil(fOf((i + 1) * step) / size));
        for (let k = a; k < b; k++) v = Math.max(v, audio.bins[k] || 0);
        v = (v / 255) ** 1.7;
      }
      levels[i] += (v - levels[i]) * (v > levels[i] ? 0.5 : 0.14);
      if (levels[i] > 0.002) alive = true;
      const h = levels[i] * H * 0.86;
      ctx.globalAlpha = 0.13;
      ctx.beginPath();
      ctx.roundRect(i * step + step * 0.18, H - h, step * 0.64, h + 8, 4);
      ctx.fill();
    }
    ctx.globalAlpha = 1;
    return alive;
  }

  // One loop, asleep whenever nothing on the graph is moving.
  let frame = 0;
  function tick() {
    frame = 0;
    let moving = false;
    for (let i = 0; i < gains.length; i++) {
      const gap = goal[i] - gains[i];
      if (Math.abs(gap) < 0.01 || calm.matches) {
        if (gap) moving = true;
        gains[i] = goal[i];
      } else {
        const held = handles[i].classList.contains("is-held");
        gains[i] += gap * (held ? 0.55 : 0.14);
        moving = true;
      }
    }
    if (moving) render();
    const ringing = drawSpectrum();
    if (moving || ringing || playing) wake();
  }
  function wake() {
    if (!frame) frame = requestAnimationFrame(tick);
  }

  new ResizeObserver(measure).observe(root);
  measure();
  // The curve rises out of flat the first time it is seen.
  const seen = new IntersectionObserver(
    ([entry]) => {
      if (!entry.isIntersecting) return;
      seen.disconnect();
      wake();
    },
    { threshold: 0.35 },
  );
  seen.observe(root);
})();
