(() => {
  "use strict";

  const TAU = window.__TAURI__;
  const core = TAU ? TAU.core : null;
  const appWindow = TAU && TAU.window ? TAU.window.getCurrentWindow() : null;

  const N = 60;
  const UNITS = ["B", "KB", "MB", "GB", "TB", "PB"];
  const FONT = '10px "Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI", sans-serif';
  const SKINS = ["liquid", "frosted", "clear", "solid"];
  const COLOR = /^#[0-9a-f]{6}$/i;

  const DEFAULTS = Object.freeze({
    skin: "liquid",
    text: "#ffffff",
    bg: "#1a1c21",
    alpha: 0.58,
  });

  const $ = (id) => document.getElementById(id);
  const clamp = (v, a, b) => Math.min(b, Math.max(a, v));
  const setText = (el, s) => {
    if (el.textContent !== s) el.textContent = s;
  };
  const push = (arr, v) => {
    arr.push(v);
    if (arr.length > N) arr.shift();
  };

  /* ---------------- appearance ---------------- */

  function channels(hex) {
    const value = parseInt(hex.slice(1), 16);
    return `${(value >> 16) & 255} ${(value >> 8) & 255} ${value & 255}`;
  }

  function normalize(raw) {
    const s = Object.assign({}, DEFAULTS, raw && typeof raw === "object" ? raw : {});
    return {
      skin: SKINS.includes(s.skin) ? s.skin : DEFAULTS.skin,
      text: COLOR.test(s.text) ? s.text.toLowerCase() : DEFAULTS.text,
      bg: COLOR.test(s.bg) ? s.bg.toLowerCase() : DEFAULTS.bg,
      alpha: clamp(Number(s.alpha) || DEFAULTS.alpha, 0.15, 0.96),
    };
  }

  let settings = normalize(window.__WIGIT_SETTINGS__);

  function apply() {
    const root = document.documentElement;
    root.dataset.skin = settings.skin;
    root.style.setProperty("--ink-rgb", channels(settings.text));
    root.style.setProperty("--tint-rgb", channels(settings.bg));
    root.style.setProperty("--alpha", settings.alpha.toFixed(3));

    for (const button of document.querySelectorAll(".skin")) {
      button.toggleAttribute("data-active", button.dataset.skin === settings.skin);
    }
    for (const [picker, color] of [
      [$("text-picker"), settings.text],
      [$("bg-picker"), settings.bg],
    ]) {
      if (!picker) continue;
      for (const chip of picker.querySelectorAll(".chip[data-color]")) {
        chip.toggleAttribute("data-active", chip.dataset.color.toLowerCase() === color);
      }
    }
    $("text-color").value = settings.text;
    $("bg-color").value = settings.bg;
    $("alpha").value = String(Math.round(settings.alpha * 100));
    setText($("alpha-value"), `${Math.round(settings.alpha * 100)}%`);
  }

  let saveTimer = 0;
  function persist() {
    if (!core) return;
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => {
      core.invoke("save_settings", { settings }).catch((error) => console.error(error));
    }, 220);
  }

  function update(patch) {
    settings = normalize(Object.assign({}, settings, patch));
    apply();
    persist();
  }

  function openSettings() {
    $("settings").hidden = false;
  }

  function closeSettings() {
    $("settings").hidden = true;
  }

  function wireSettings() {
    for (const button of document.querySelectorAll(".skin")) {
      button.addEventListener("click", () => update({ skin: button.dataset.skin }));
    }

    $("text-picker").addEventListener("click", (event) => {
      const chip = event.target.closest(".chip[data-color]");
      if (chip) update({ text: chip.dataset.color });
    });
    $("bg-picker").addEventListener("click", (event) => {
      const chip = event.target.closest(".chip[data-color]");
      if (chip) update({ bg: chip.dataset.color });
    });

    $("text-color").addEventListener("input", (event) => update({ text: event.target.value }));
    $("bg-color").addEventListener("input", (event) => update({ bg: event.target.value }));
    $("alpha").addEventListener("input", (event) => update({ alpha: Number(event.target.value) / 100 }));

    $("settings-reset").addEventListener("click", () => update(DEFAULTS));
    $("settings-done").addEventListener("click", closeSettings);

    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape" && !$("settings").hidden) closeSettings();
    });
  }

  /* ---------------- liquid glass ---------------- */

  // Builds the displacement map the SVG filter bends the glass with: a rounded
  // rectangle whose rim pushes samples inward, encoded in R (x) and B (y) and
  // an edge mask in G. Same channel layout as rdev/liquid-glass-react.
  function buildWarpMap() {
    const map = $("liquid-map");
    if (!map) return;
    const w = Math.max(1, Math.round(window.innerWidth));
    const h = Math.max(1, Math.round(window.innerHeight));
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const image = ctx.createImageData(w, h);
    const data = image.data;
    const radius = 18;
    const edge = Math.max(20, Math.min(w, h) * 0.07);
    const strength = 96;
    const cx = w / 2;
    const cy = h / 2;
    const innerW = w / 2 - radius;
    const innerH = h / 2 - radius;

    for (let y = 0; y < h; y++) {
      for (let x = 0; x < w; x++) {
        const dx = Math.max(Math.abs(x + 0.5 - cx) - innerW, 0);
        const dy = Math.max(Math.abs(y + 0.5 - cy) - innerH, 0);
        const len = Math.hypot(dx, dy);
        let e = 1 - (radius - len) / edge;
        e = e < 0 ? 0 : e > 1 ? 1 : e;
        e = e * e * (3 - 2 * e);
        const nx = len > 0.001 ? dx / len : 0;
        const ny = len > 0.001 ? dy / len : 0;
        const i = (y * w + x) * 4;
        data[i] = 128 - nx * strength * e;
        data[i + 1] = Math.round(e * 255);
        data[i + 2] = 128 - ny * strength * e;
        data[i + 3] = 255;
      }
    }

    ctx.putImageData(image, 0, 0);
    map.setAttribute("href", canvas.toDataURL("image/png"));
    map.setAttribute("x", "0");
    map.setAttribute("y", "0");
    map.setAttribute("width", String(w));
    map.setAttribute("height", String(h));

    const filter = $("liquid-warp");
    if (filter) {
      filter.setAttribute("x", "-24");
      filter.setAttribute("y", "-24");
      filter.setAttribute("width", String(w + 48));
      filter.setAttribute("height", String(h + 48));
    }
  }

  function wireSheen() {
    const sheen = $("sheen");
    if (!sheen) return;
    let frame = 0;
    let last = null;
    const flush = () => {
      frame = 0;
      if (!last) return;
      const x = (last.clientX / window.innerWidth - 0.5) * 14;
      const y = (last.clientY / window.innerHeight - 0.5) * 10;
      sheen.style.transform = `translate3d(${x.toFixed(2)}px, ${y.toFixed(2)}px, 0)`;
    };
    window.addEventListener(
      "pointermove",
      (event) => {
        last = event;
        if (!frame) frame = requestAnimationFrame(flush);
      },
      { passive: true }
    );
  }

  /* ---------------- charts ---------------- */

  const ink = () => getComputedStyle(document.documentElement).getPropertyValue("--ink-rgb").trim() || "255 255 255";

  class Chart {
    constructor(id) {
      this.el = $(id);
      this.ctx = this.el.getContext("2d");
      const dpr = window.devicePixelRatio || 1;
      this.w = this.el.clientWidth;
      this.h = this.el.clientHeight;
      this.el.width = Math.round(this.w * dpr);
      this.el.height = Math.round(this.h * dpr);
      this.ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      this.ctx.lineJoin = "round";
      this.ctx.lineCap = "round";
    }

    draw(series, { mid = false, label = "" } = {}) {
      const { ctx, w, h } = this;
      const tint = ink();
      const top = 5;
      const base = h - 0.5;
      ctx.clearRect(0, 0, w, h);

      ctx.lineWidth = 1;
      ctx.strokeStyle = `rgb(${tint} / 0.1)`;
      ctx.beginPath();
      ctx.moveTo(0, base);
      ctx.lineTo(w, base);
      ctx.stroke();

      if (mid) {
        ctx.setLineDash([2, 4]);
        ctx.strokeStyle = `rgb(${tint} / 0.08)`;
        ctx.beginPath();
        ctx.moveTo(0, Math.round((top + base) / 2) + 0.5);
        ctx.lineTo(w, Math.round((top + base) / 2) + 0.5);
        ctx.stroke();
        ctx.setLineDash([]);
      }

      if (label) {
        ctx.font = FONT;
        ctx.fillStyle = `rgb(${tint} / 0.34)`;
        ctx.textAlign = "right";
        ctx.textBaseline = "top";
        ctx.fillText(label, w, 0);
      }

      for (const s of series) this.plot(s, top, base, tint);
    }

    plot({ values, max, fill, alpha = 1, width = 1.5 }, top, base, tint) {
      if (values.length < 2) return;
      const { ctx, w } = this;
      const n = values.length;
      const pts = values.map((v, i) => [
        3 + ((w - 6) * (i + N - n)) / (N - 1),
        base - (base - top) * clamp(v / max, 0, 1),
      ]);
      const first = pts[0];
      const last = pts[pts.length - 1];

      ctx.beginPath();
      ctx.moveTo(first[0], first[1]);
      for (let i = 1; i < pts.length - 1; i++) {
        const xc = (pts[i][0] + pts[i + 1][0]) / 2;
        const yc = (pts[i][1] + pts[i + 1][1]) / 2;
        ctx.quadraticCurveTo(pts[i][0], pts[i][1], xc, yc);
      }
      ctx.lineTo(last[0], last[1]);

      ctx.lineWidth = width;
      ctx.strokeStyle = `rgb(${tint} / ${0.92 * alpha})`;
      ctx.stroke();

      if (fill) {
        const g = ctx.createLinearGradient(0, top, 0, base);
        g.addColorStop(0, `rgb(${tint} / ${0.24 * alpha})`);
        g.addColorStop(1, `rgb(${tint} / 0.02)`);
        ctx.fillStyle = g;
        ctx.lineTo(last[0], base);
        ctx.lineTo(first[0], base);
        ctx.closePath();
        ctx.fill();
      }

      if (fill) {
        ctx.fillStyle = `rgb(${tint} / 0.2)`;
        ctx.beginPath();
        ctx.arc(last[0], last[1], 5, 0, Math.PI * 2);
        ctx.fill();
        ctx.fillStyle = `rgb(${tint} / 1)`;
        ctx.beginPath();
        ctx.arc(last[0], last[1], 2.25, 0, Math.PI * 2);
        ctx.fill();
      }
    }
  }

  /* ---------------- data ---------------- */

  function splitBytes(bytes, rate) {
    const b = Number.isFinite(bytes) ? Math.max(0, bytes) : 0;
    if (b < 1) return ["0", "B"];
    const i = Math.min(UNITS.length - 1, Math.floor(Math.log(b) / Math.log(1024)));
    const v = b / 1024 ** i;
    const digits = v >= 100 ? 0 : rate && v < 10 ? 2 : 1;
    return [rate ? v.toFixed(digits) : v.toFixed(digits).replace(/\.0$/, ""), UNITS[i]];
  }

  function fmtBytes(bytes, rate) {
    const [v, u] = splitBytes(bytes, rate);
    return rate ? `${v} ${u}/s` : `${v} ${u}`;
  }

  function setLevel(el, pct) {
    const level = pct >= 97 ? "hot" : pct >= 85 ? "warn" : "";
    if (el.dataset.level !== level) el.dataset.level = level;
  }

  const hist = { cpu: [], gpu: [], down: [], up: [] };
  const charts = {
    cpu: new Chart("cpu-chart"),
    gpu: new Chart("gpu-chart"),
    net: new Chart("net-chart"),
  };
  let coreEls = [];
  let netScale = 1024 * 1024;

  function syncCores(count) {
    if (coreEls.length === count) return;
    const box = $("cpu-cores");
    box.replaceChildren();
    coreEls = Array.from({ length: count }, () => {
      const el = document.createElement("i");
      el.className = "core";
      box.appendChild(el);
      return el;
    });
  }

  function niceCeil(v) {
    if (!(v > 0)) return 1024;
    const e = 10 ** Math.floor(Math.log10(v));
    for (const m of [1, 2, 5, 10]) {
      if (m * e >= v) return m * e;
    }
    return 10 * e;
  }

  function render(p) {
    const cpu = p.cpu.total;
    push(hist.cpu, cpu);
    setText($("cpu-val"), String(Math.round(cpu)));
    setLevel($("cpu-val"), cpu);
    setText($("cpu-sub"), `${p.cpu.name} · ${p.cpu.cores.length} 线程`);
    syncCores(p.cpu.cores.length);
    for (let i = 0; i < coreEls.length; i++) {
      const v = clamp(p.cpu.cores[i] / 100, 0, 1);
      coreEls[i].style.transform = `scaleY(${Math.max(0.05, v).toFixed(3)})`;
      coreEls[i].style.opacity = (0.16 + 0.74 * v).toFixed(3);
    }
    charts.cpu.draw([{ values: hist.cpu, max: 100, fill: true }], { mid: true });

    const g = p.gpu;
    if (g) {
      push(hist.gpu, g.util);
      setText($("gpu-val"), String(Math.round(g.util)));
      setLevel($("gpu-val"), g.util);
      setText($("gpu-sub"), g.name);
      setText($("gpu-mem"), `${splitBytes(g.mem_used)[0]} / ${splitBytes(g.mem_total)[0]} GB`);
      setText($("gpu-temp"), g.temp == null ? "--" : `${Math.round(g.temp)}°`);
      setText($("gpu-power"), g.power == null ? "--" : `${Math.round(g.power)} W`);
    } else {
      setText($("gpu-val"), "--");
      setText($("gpu-sub"), "未检测到 NVIDIA 显卡");
      setText($("gpu-mem"), "--");
      setText($("gpu-temp"), "--");
      setText($("gpu-power"), "--");
    }
    charts.gpu.draw([{ values: hist.gpu, max: 100, fill: true }], { mid: true });

    const m = p.mem;
    const usedPct = clamp(m.used / m.total, 0, 1);
    const [memVal, memUnit] = splitBytes(m.used);
    setText($("mem-val"), memVal);
    setText($("mem-unit"), memUnit);
    setLevel($("mem-val"), usedPct * 100);
    setText($("mem-sub"), `共 ${fmtBytes(m.total)}`);
    $("mem-fill").style.transform = `scaleX(${usedPct.toFixed(4)})`;
    setText($("mem-used"), `${Math.round(usedPct * 100)}%`);
    setText($("mem-free"), fmtBytes(m.available));
    setText($("mem-swap"), fmtBytes(m.swap_used));

    const net = p.net;
    push(hist.down, net.down);
    push(hist.up, net.up);
    setText($("net-down"), fmtBytes(net.down, true));
    setText($("net-up"), fmtBytes(net.up, true));
    setText($("net-sub"), net.iface);
    setText($("net-rx"), fmtBytes(net.rx_total));
    setText($("net-tx"), fmtBytes(net.tx_total));

    let peak = 0;
    for (let i = 0; i < N; i++) {
      if (hist.down[i] > peak) peak = hist.down[i];
      if (hist.up[i] > peak) peak = hist.up[i];
    }
    const target = niceCeil(peak * 1.1);
    netScale += (target - netScale) * (target > netScale ? 0.6 : 0.15);
    charts.net.draw(
      [
        { values: hist.up, max: netScale, alpha: 0.55, width: 1.25 },
        { values: hist.down, max: netScale, fill: true },
      ],
      { label: fmtBytes(Math.round(netScale)) }
    );
  }

  function tickClock() {
    const d = new Date();
    setText($("clock"), `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`);
  }

  /* ---------------- mock mode (browser preview only) ---------------- */

  function startMock() {
    const walk = (v, target, step) => v + (target - v) * 0.08 + (Math.random() - 0.5) * step;
    const busy = location.hash.includes("busy");
    const aim = busy
      ? { cpu: 62, gpu: 96, down: 6e6, up: 9e5 }
      : { cpu: 16, gpu: 2, down: 1.8e6, up: 2.4e5 };
    document.documentElement.style.background = "linear-gradient(135deg,#2b4a6f,#7a4b6e 55%,#1f3d3a)";

    let cpu = aim.cpu;
    let gpu = aim.gpu;
    let down = aim.down;
    let up = aim.up;
    setInterval(() => {
      cpu = clamp(walk(cpu, aim.cpu, 16), 0, 100);
      gpu = clamp(walk(gpu, aim.gpu, 8), 0, 100);
      down = Math.max(0, walk(down, aim.down, 1.6e6));
      up = Math.max(0, walk(up, aim.up, 3e5));
      render({
        cpu: {
          total: cpu,
          name: "i7-12700",
          cores: Array.from({ length: 20 }, () => clamp(cpu + (Math.random() - 0.5) * 70, 0, 100)),
        },
        gpu: { name: "RTX 4090", util: gpu, mem_used: 2.7 * 1024 ** 3, mem_total: 24 * 1024 ** 3, temp: 37, power: 66 },
        mem: { used: 18.4 * 1024 ** 3, total: 31.7 * 1024 ** 3, available: 13.3 * 1024 ** 3, swap_used: 0 },
        net: { down, up, rx_total: 1.2 * 1024 ** 4, tx_total: 3.4 * 1024 ** 3, iface: "WLAN" },
      });
    }, 1000);
  }

  /* ---------------- window interaction ---------------- */

  function wireDrag() {
    if (!appWindow) return;
    const widget = $("widget");

    widget.addEventListener("mousedown", (event) => {
      if (event.button !== 0) return;
      const target = event.target;
      if (target instanceof Element && target.closest("#settings")) return;
      event.preventDefault();
      appWindow.startDragging().catch(() => {});
    });
  }

  /* ---------------- boot ---------------- */

  const hashSkin = new URLSearchParams(location.hash.slice(1)).get("skin");
  if (!window.__WIGIT_SETTINGS__) settings = normalize(Object.assign({}, settings, hashSkin ? { skin: hashSkin } : {}));

  apply();
  buildWarpMap();
  wireSettings();
  wireDrag();
  wireSheen();
  tickClock();
  setInterval(tickClock, 5000);

  if (TAU) {
    TAU.event.listen("metrics", (event) => render(event.payload)).catch(console.error);
    TAU.event.listen("open_settings", () => openSettings()).catch(console.error);
    document.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      core.invoke("open_menu").catch(console.error);
    });
    if (!window.__WIGIT_SETTINGS__) {
      core
        .invoke("get_settings")
        .then((saved) => {
          settings = normalize(Object.assign({}, saved, hashSkin ? { skin: hashSkin } : {}));
          apply();
        })
        .catch(console.error);
    }
  } else {
    startMock();
  }
})();
