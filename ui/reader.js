// Athenaeum reader: a book-like, page-turning PDF reader on top of pdf.js.
//
//  - Two-page spreads (cover alone on the right, like a printed book) when the
//    window is landscape; a single page when portrait (or by choice).
//  - Turn pages with ← → / PgUp PgDn / Space, by clicking either side, with the
//    mouse wheel, or by swiping. Pages flip over the spine.
//  - Contents drawer from the PDF outline, a page scrubber, paper / sepia /
//    night themes, zoom, full screen, and it remembers where you stopped.
//
// Security: pdf.js runs in its worker with eval disabled; PDF JavaScript, XFA
// forms and annotation links are never executed or activated.

import * as pdfjs from "./vendor/pdfjs/pdf.min.mjs";

const VENDOR = new URL("vendor/pdfjs/", location.href).href;
pdfjs.GlobalWorkerOptions.workerSrc = VENDOR + "pdf.worker.min.mjs";

const PREFS_KEY = "athenaeum-reader-prefs";
const prefs = Object.assign({ layout: "auto", theme: "paper" }, JSON.parse(localStorage.getItem(PREFS_KEY) || "{}"));
const savePrefs = () => localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");

const $ = (s, el = document) => el.querySelector(s);
const el = {
  root: $("#reader"),
  title: $("#r-title"),
  desk: $("#r-desk"),
  spread: $("#r-spread"),
  left: $("#r-left"),
  right: $("#r-right"),
  scrub: $("#r-scrub"),
  pos: $("#r-pos"),
  toc: $("#r-toc"),
  tocList: $("#r-toc-list"),
  status: $("#r-status"),
  zoom: $("#r-zoom-level"),
};

let doc = null; // pdf.js document
let book = null; // Athenaeum book record
let opts = {}; // { onProgress(page, count), onClose() }
let page = 1; // first page of the current view
let count = 0;
let zoom = 1;
let base = { w: 612, h: 792 }; // page 1 size at scale 1, for layout
let busy = false; // a turn animation is running
let queued = 0; // a turn requested during an animation (-1, 0 or 1)
let loadToken = 0;
const cache = new Map(); // `${page}@${w}x${h}` -> canvas
const CACHE_LIMIT = 14;

// ------------------------------------------------------------------ layout

function isSpread() {
  if (zoom > 1) return false;
  if (prefs.layout === "single") return false;
  if (prefs.layout === "spread") return true;
  const r = el.desk.getBoundingClientRect();
  return r.width / r.height > (base.w / base.h) * 1.45;
}

/** First page of the view containing page p. Page 1 sits alone (the cover). */
function viewStart(p) {
  if (!isSpread() || p <= 1) return Math.max(1, p);
  return p % 2 === 0 ? p : p - 1;
}

function viewPages(start) {
  if (!isSpread()) return [null, start];
  if (start === 1) return [null, 1];
  return [start, start + 1 <= count ? start + 1 : null];
}

function stepFrom(start, dir) {
  if (!isSpread()) return start + dir;
  if (dir > 0) return start === 1 ? 2 : start + 2;
  return start <= 2 ? 1 : start - 2;
}

/** CSS size of one page so the whole view fits the desk. */
function pageBox() {
  const r = el.desk.getBoundingClientRect();
  const pad = r.width < 600 ? 12 : 36;
  const cols = isSpread() ? 2 : 1;
  const availW = (r.width - pad * 2) / cols;
  const availH = r.height - pad * 2;
  const s = Math.min(availW / base.w, availH / base.h) * zoom;
  return { w: Math.floor(base.w * s), h: Math.floor(base.h * s) };
}

// ------------------------------------------------------------------ rendering

async function renderPage(n, box, token) {
  const key = `${n}@${box.w}x${box.h}`;
  if (cache.has(key)) {
    const c = cache.get(key);
    cache.delete(key);
    cache.set(key, c); // LRU bump
    return c;
  }
  const p = await doc.getPage(n);
  if (token !== loadToken) return null;
  const vp1 = p.getViewport({ scale: 1 });
  // Fit this page into the box (pages of a book can differ slightly in size).
  const s = Math.min(box.w / vp1.width, box.h / vp1.height);
  const dpr = Math.min(window.devicePixelRatio || 1, 2.5);
  const vp = p.getViewport({ scale: s * dpr });
  const canvas = document.createElement("canvas");
  canvas.width = Math.floor(vp.width);
  canvas.height = Math.floor(vp.height);
  canvas.style.width = `${Math.floor(vp.width / dpr)}px`;
  canvas.style.height = `${Math.floor(vp.height / dpr)}px`;
  await p.render({ canvas, canvasContext: canvas.getContext("2d", { alpha: false }), viewport: vp, annotationMode: pdfjs.AnnotationMode.DISABLE }).promise;
  if (token !== loadToken) return null;

  // The page = the picture + an invisible text layer on top, so words can be
  // selected (and looked up) like in any PDF viewer.
  const wrap = document.createElement("div");
  wrap.className = "pgbox";
  wrap.style.width = canvas.style.width;
  wrap.style.height = canvas.style.height;
  wrap.style.setProperty("--total-scale-factor", String(s));
  wrap.style.setProperty("--scale-round-x", "1px");
  wrap.style.setProperty("--scale-round-y", "1px");
  wrap.append(canvas);
  await addTextLayer(p, wrap, s);
  if (token !== loadToken) return null;
  cache.set(key, wrap);
  while (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value);
  return wrap;
}

async function addTextLayer(p, wrap, scale) {
  try {
    const container = document.createElement("div");
    container.className = "textLayer";
    wrap.append(container);
    await new pdfjs.TextLayer({
      textContentSource: p.streamTextContent(),
      container,
      viewport: p.getViewport({ scale }),
    }).render();
  } catch {
    // A page without readable text (e.g. a scan with no OCR) still shows fine.
  }
}

function place(slot, canvas, box) {
  slot.replaceChildren();
  // Size the frame to the rendered page so no paper shows around it.
  slot.style.width = canvas ? canvas.style.width : `${box.w}px`;
  slot.style.height = canvas ? canvas.style.height : `${box.h}px`;
  slot.classList.toggle("is-blank", !canvas);
  if (canvas) slot.append(canvas);
}

/** Draws the view starting at `start`, without animation. */
async function show(start) {
  page = start; // set first, so a relayout during rendering keeps this target
  const token = loadToken;
  const box = pageBox();
  const [l, r] = viewPages(start);
  el.spread.classList.toggle("is-spread", isSpread());
  const [lc, rc] = await Promise.all([l ? renderPage(l, box, token) : null, r ? renderPage(r, box, token) : null]);
  if (token !== loadToken) return;
  place(el.left, lc, box);
  place(el.right, rc, box);
  el.left.hidden = !isSpread();
  page = start;
  afterMove();
}

function prefetch() {
  const token = loadToken;
  const box = pageBox();
  for (const dir of [1, -1]) {
    const s = stepFrom(page, dir);
    if (s < 1 || s > count) continue;
    for (const n of viewPages(s)) if (n) renderPage(n, box, token).catch(() => {});
  }
}

let saveTimer;
function afterMove() {
  el.root.dispatchEvent(new Event("ath:move")); // lets the translation panel close
  const [l, r] = viewPages(page);
  const shown = [l, r].filter(Boolean);
  el.pos.textContent = shown.length > 1 ? `${shown[0]}–${shown[1]} of ${count}` : `${shown[0]} of ${count}`;
  el.scrub.value = String(page);
  el.scrub.style.setProperty("--fill", `${count > 1 ? ((page - 1) / (count - 1)) * 100 : 100}%`);
  markToc();
  prefetch();
  clearTimeout(saveTimer);
  const last = shown[shown.length - 1];
  saveTimer = setTimeout(() => opts.onProgress?.(last, count), 700);
}

// ------------------------------------------------------------------ turning

async function turn(dir) {
  if (!doc) return;
  if (busy) {
    queued = dir; // remember the latest press; run it when this turn ends
    return;
  }
  const next = stepFrom(page, dir);
  if (next < 1 || next > count) return nudge(dir);
  const token = loadToken;
  const box = pageBox();
  const [nl, nr] = viewPages(next);
  busy = true;
  try {
    const [lc, rc] = await Promise.all([nl ? renderPage(nl, box, token) : null, nr ? renderPage(nr, box, token) : null]);
    if (token !== loadToken) return;
    if (reducedMotion.matches || zoom > 1) {
      place(el.left, lc, box);
      place(el.right, rc, box);
    } else if (isSpread()) {
      await flip(dir, lc, rc, box);
    } else {
      await slide(dir, rc, box);
    }
    page = next;
    afterMove();
  } finally {
    busy = false;
    if (queued) {
      const d = queued;
      queued = 0;
      turn(d);
    }
  }
}

function snapshot(slot) {
  return copyCanvas(slot.querySelector("canvas"));
}

function copyCanvas(src) {
  if (!src) return null;
  const c = document.createElement("canvas");
  c.width = src.width;
  c.height = src.height;
  c.style.width = src.style.width;
  c.style.height = src.style.height;
  c.getContext("2d").drawImage(src, 0, 0);
  return c;
}

/** A leaf turns over the spine: the old page on its front, the new on its back. */
function flip(dir, newLeft, newRight, box) {
  const forward = dir > 0;
  const fromSlot = forward ? el.right : el.left;
  const front = snapshot(fromSlot);
  const back = forward ? newLeft : newRight;

  const leaf = document.createElement("div");
  leaf.className = `leaf ${forward ? "fwd" : "back"}`;
  leaf.style.width = `${box.w}px`;
  leaf.style.height = `${box.h}px`;
  const f = document.createElement("div");
  f.className = "face front";
  if (front) f.append(front);
  const b = document.createElement("div");
  b.className = "face rear";
  const backCopy = copyCanvas(back?.querySelector("canvas"));
  if (backCopy) b.append(backCopy);
  leaf.append(f, b);

  // Underneath, the page being uncovered appears straight away.
  if (forward) place(el.right, newRight, box);
  else place(el.left, newLeft, box);
  el.spread.append(leaf);

  return new Promise((done) => {
    const anim = leaf.animate(
      [{ transform: "rotateY(0deg)" }, { transform: `rotateY(${forward ? -180 : 180}deg)` }],
      { duration: 520, easing: "cubic-bezier(.45,.05,.35,1)" },
    );
    anim.onfinish = anim.oncancel = () => {
      if (forward) place(el.left, newLeft, box);
      else place(el.right, newRight, box);
      leaf.remove();
      done();
    };
  });
}

/** Single-page view: the page slides away like a sheet pulled off a pad. */
function slide(dir, canvas, box) {
  const old = snapshot(el.right);
  place(el.right, canvas, box);
  if (!old) return Promise.resolve();
  const ghost = document.createElement("div");
  ghost.className = "ghost-page";
  ghost.style.width = `${box.w}px`;
  ghost.style.height = `${box.h}px`;
  ghost.append(old);
  el.right.append(ghost);
  return new Promise((done) => {
    const a = ghost.animate(
      [{ transform: "none", opacity: 1 }, { transform: `translateX(${dir > 0 ? -45 : 45}%) rotate(${dir > 0 ? -3 : 3}deg)`, opacity: 0 }],
      { duration: 320, easing: "cubic-bezier(.4,0,.6,1)" },
    );
    a.onfinish = a.oncancel = () => { ghost.remove(); done(); };
  });
}

function nudge(dir) {
  if (reducedMotion.matches) return;
  el.spread.animate([{ transform: "none" }, { transform: `translateX(${dir * -8}px)` }, { transform: "none" }], { duration: 220 });
}

async function goTo(p) {
  if (!doc) return;
  p = Math.min(Math.max(1, p), count);
  await show(viewStart(p));
}

// ------------------------------------------------------------------ contents

let tocEntries = []; // { page, el }

async function buildToc() {
  tocEntries = [];
  el.tocList.replaceChildren();
  let outline = null;
  try { outline = await doc.getOutline(); } catch {}
  if (!outline || !outline.length) {
    el.tocList.innerHTML = `<p class="toc-empty">This book has no table of contents. Use the page slider to move around.</p>`;
    return;
  }
  const add = async (items, depth) => {
    for (const it of items.slice(0, 400)) {
      let target = null;
      try {
        const dest = typeof it.dest === "string" ? await doc.getDestination(it.dest) : it.dest;
        if (dest && dest[0]) target = (await doc.getPageIndex(dest[0])) + 1;
      } catch {}
      const b = document.createElement("button");
      b.className = "toc-item";
      b.style.paddingLeft = `${14 + depth * 16}px`;
      b.disabled = !target;
      b.innerHTML = `<span></span><em>${target ?? ""}</em>`;
      b.firstChild.textContent = it.title || "Untitled";
      b.addEventListener("click", () => { goTo(target); toggleToc(false); });
      el.tocList.append(b);
      if (target) tocEntries.push({ page: target, el: b });
      if (it.items?.length && depth < 3) await add(it.items, depth + 1);
    }
  };
  await add(outline, 0);
  markToc();
}

function markToc() {
  let current = null;
  for (const t of tocEntries) if (t.page <= page + (isSpread() ? 1 : 0)) current = t;
  for (const t of tocEntries) t.el.classList.toggle("is-current", t === current);
}

function toggleToc(force) {
  const open = force ?? el.toc.hidden;
  el.toc.hidden = !open;
  if (open) el.toc.querySelector(".is-current")?.scrollIntoView({ block: "center" });
}

// ------------------------------------------------------------------ settings

function applyTheme() {
  el.root.dataset.theme = prefs.theme;
  el.root.querySelectorAll("[data-theme-choice]").forEach((b) =>
    b.classList.toggle("is-active", b.dataset.themeChoice === prefs.theme));
  el.root.querySelectorAll("[data-layout-choice]").forEach((b) =>
    b.classList.toggle("is-active", b.dataset.layoutChoice === prefs.layout));
}

function setZoom(z) {
  const anchor = viewPages(page).find(Boolean) || page;
  zoom = Math.min(3, Math.max(1, Math.round(z * 4) / 4));
  el.zoom.textContent = `${Math.round(zoom * 100)}%`;
  el.desk.classList.toggle("is-zoomed", zoom > 1);
  relayout(anchor);
}

function relayout(anchor = viewPages(page).find(Boolean) || page) {
  if (!doc) return;
  loadToken++; // drop in-flight renders at the old size
  cache.clear();
  show(viewStart(anchor));
}

async function toggleFullscreen() {
  try {
    const w = window.__TAURI__?.window?.getCurrentWindow?.();
    if (w) await w.setFullscreen(!(await w.isFullscreen()));
    else if (document.fullscreenElement) await document.exitFullscreen();
    else await el.root.requestFullscreen();
  } catch {}
}

// ------------------------------------------------------------------ input

const hasSelection = () => !getSelection()?.isCollapsed;
let downWithSelection = false;
el.desk.addEventListener("mousedown", () => { downWithSelection = hasSelection(); }, true);
el.desk.addEventListener("click", (e) => {
  // Finishing a text selection, or clicking away from one, is not a page turn.
  if (downWithSelection || hasSelection()) { downWithSelection = false; return; }
  if (zoom > 1 || e.target.closest("button")) return;
  const r = el.desk.getBoundingClientRect();
  const x = (e.clientX - r.left) / r.width;
  if (x > 0.6) turn(1);
  else if (x < 0.4) turn(-1);
});
$("#r-prev").addEventListener("click", () => turn(-1));
$("#r-next").addEventListener("click", () => turn(1));

let wheelAcc = 0;
let wheelLock = 0;
el.desk.addEventListener("wheel", (e) => {
  if (zoom > 1 || e.ctrlKey) return; // zoomed: scroll the page normally
  e.preventDefault();
  if (Date.now() < wheelLock) return;
  wheelAcc += Math.abs(e.deltaY) > Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  if (Math.abs(wheelAcc) > 60) {
    turn(wheelAcc > 0 ? 1 : -1);
    wheelAcc = 0;
    wheelLock = Date.now() + 380;
  }
}, { passive: false });

let swipe = null;
el.desk.addEventListener("pointerdown", (e) => { if (e.pointerType !== "mouse") swipe = { x: e.clientX, y: e.clientY }; });
el.desk.addEventListener("pointerup", (e) => {
  if (!swipe || zoom > 1 || hasSelection()) return (swipe = null);
  const dx = e.clientX - swipe.x;
  const dy = e.clientY - swipe.y;
  swipe = null;
  if (Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy) * 1.5) turn(dx < 0 ? 1 : -1);
});

el.scrub.addEventListener("input", () => {
  const v = +el.scrub.value;
  el.pos.textContent = `Go to ${v} of ${count}`;
  el.scrub.style.setProperty("--fill", `${count > 1 ? ((v - 1) / (count - 1)) * 100 : 100}%`);
});
el.scrub.addEventListener("change", () => goTo(+el.scrub.value));

el.root.addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  if (b.dataset.themeChoice) { prefs.theme = b.dataset.themeChoice; savePrefs(); applyTheme(); }
  else if (b.dataset.layoutChoice) { prefs.layout = b.dataset.layoutChoice; savePrefs(); applyTheme(); relayout(); }
  else if (b.id === "r-toc-btn") toggleToc();
  else if (b.id === "r-toc-close") toggleToc(false);
  else if (b.id === "r-zoom-in") setZoom(zoom + 0.25);
  else if (b.id === "r-zoom-out") setZoom(zoom - 0.25);
  else if (b.id === "r-full") toggleFullscreen();
  else if (b.id === "r-settings") $("#r-panel").hidden = !$("#r-panel").hidden;
});

document.addEventListener("keydown", (e) => {
  if (el.root.hidden || e.target.closest("input:not([type=range]), textarea")) return;
  const k = e.key;
  if (k === "ArrowRight" || k === "PageDown" || (k === " " && !e.shiftKey)) turn(1);
  else if (k === "ArrowLeft" || k === "PageUp" || (k === " " && e.shiftKey)) turn(-1);
  else if (k === "Home") goTo(1);
  else if (k === "End") goTo(count);
  else if (k === "+" || k === "=") setZoom(zoom + 0.25);
  else if (k === "-") setZoom(zoom - 0.25);
  else if (k === "f" || k === "F") toggleFullscreen();
  else if (k === "t" || k === "T") toggleToc();
  else return;
  e.preventDefault();
});

let resizeTimer;
new ResizeObserver(() => {
  if (el.root.hidden || !doc) return;
  clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => relayout(), 120);
}).observe(el.desk);

// ------------------------------------------------------------------ open/close

async function open(b, src, options = {}) {
  await close(true);
  queued = 0;
  book = b;
  opts = options;
  zoom = 1;
  el.zoom.textContent = "100%";
  el.desk.classList.remove("is-zoomed");
  const token = ++loadToken;
  el.title.textContent = `${b.title}${b.authors?.[0] ? ` — ${b.authors[0]}` : ""}`;
  el.root.hidden = false;
  el.toc.hidden = true;
  $("#r-panel").hidden = true;
  el.status.hidden = false;
  el.status.textContent = "Opening the book…";
  el.left.replaceChildren();
  el.right.replaceChildren();
  applyTheme();
  try {
    const task = pdfjs.getDocument({
      url: src,
      isEvalSupported: false,
      enableXfa: false,
      wasmUrl: VENDOR + "wasm/",
      standardFontDataUrl: VENDOR + "standard_fonts/",
      cMapUrl: VENDOR + "cmaps/",
      iccUrl: VENDOR + "iccs/",
    });
    const d = await task.promise;
    if (token !== loadToken) return d.destroy();
    doc = d;
    count = d.numPages;
    const first = await d.getPage(1);
    const vp = first.getViewport({ scale: 1 });
    base = { w: vp.width, h: vp.height };
    el.scrub.max = String(count);
    el.status.hidden = true;
    await show(viewStart(Math.min(Math.max(1, b.lastPage || 1), count)));
    buildToc();
  } catch (err) {
    if (token !== loadToken) return;
    el.status.textContent = `This PDF could not be opened (${err?.message || err}). Try “Open in system viewer”.`;
  }
}

async function close(silent) {
  loadToken++;
  clearTimeout(saveTimer);
  if (doc && !silent) {
    const [l, r] = viewPages(page);
    opts.onProgress?.(r || l || page, count);
  }
  cache.clear();
  const d = doc;
  doc = null;
  // Free the document in the background; never let teardown block the UI.
  if (d) Promise.resolve().then(() => d.destroy()).catch(() => {});
  if (!silent) {
    el.root.hidden = true;
    el.left.replaceChildren();
    el.right.replaceChildren();
    try {
      const w = window.__TAURI__?.window?.getCurrentWindow?.();
      if (w && (await w.isFullscreen())) await w.setFullscreen(false);
    } catch {}
    opts.onClose?.();
  }
}

window.AthReader = { open, close: () => close(false), get book() { return book; } };
