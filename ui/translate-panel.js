// Select any words in the reader and a small panel appears beside them with
// the Arabic translation (plus other senses for single words).
//
// Only the selected text is sent, through the Rust `translate_text` command.
// All text is inserted with textContent, never as HTML.

(() => {
  const $ = (id) => document.getElementById(id);
  const reader = $("reader");
  const spread = $("r-spread");
  const panel = $("r-xlate");
  const srcEl = $("x-src");
  const outEl = $("x-out");
  const altsEl = $("x-alts");
  const errEl = $("x-err");
  const copyBtn = $("x-copy");
  if (!reader || !panel) return;

  const invoke = (cmd, args) => window.__TAURI__.core.invoke(cmd, args);

  let seq = 0; // newest request wins
  let shownText = "";
  let arabic = "";
  let pointerDown = false;
  let timer;

  const normalise = (s) => s.replace(/-\s*\n\s*/g, "").replace(/\s+/g, " ").trim();

  function selectionInfo() {
    if (reader.hidden) return null;
    const sel = getSelection();
    if (!sel || sel.rangeCount === 0 || sel.isCollapsed) return null;
    const range = sel.getRangeAt(0);
    const node = range.commonAncestorContainer;
    const host = node.nodeType === 1 ? node : node.parentElement;
    if (!host || !spread.contains(host)) return null;
    const text = normalise(sel.toString());
    if (!text) return null;
    const rect = range.getBoundingClientRect();
    if (!rect.width && !rect.height) return null;
    return { text, rect };
  }

  function hide() {
    seq++;
    shownText = "";
    panel.hidden = true;
  }

  // Place the panel just below the selection, or above it when there is no room,
  // and keep it fully inside the window.
  function position(rect) {
    const margin = 12;
    const gap = 10;
    panel.style.visibility = "hidden";
    panel.hidden = false;
    const w = panel.offsetWidth;
    const h = panel.offsetHeight;
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    let left = rect.left + rect.width / 2 - w / 2;
    left = Math.max(margin, Math.min(left, vw - w - margin));
    let top = rect.bottom + gap;
    if (top + h > vh - margin) top = rect.top - gap - h;
    top = Math.max(margin + 44, Math.min(top, vh - h - margin)); // 44 = reader toolbar
    panel.style.left = `${left}px`;
    panel.style.top = `${top}px`;
    panel.style.visibility = "";
  }

  function clip(s, n) {
    return s.length > n ? `${s.slice(0, n - 1)}…` : s;
  }

  function showLoading(text, rect) {
    srcEl.textContent = clip(text, 160);
    outEl.textContent = "";
    outEl.classList.add("is-loading");
    altsEl.replaceChildren();
    errEl.hidden = true;
    copyBtn.disabled = true;
    arabic = "";
    position(rect);
  }

  async function lookup(text, rect) {
    const mine = ++seq;
    shownText = text;
    showLoading(text, rect);
    try {
      const t = await invoke("translate_text", { text });
      if (mine !== seq) return;
      outEl.classList.remove("is-loading");
      outEl.textContent = t.text;
      arabic = t.text;
      altsEl.replaceChildren(
        ...(t.alternatives || []).map((a) => {
          const li = document.createElement("li");
          li.textContent = a;
          return li;
        }),
      );
      copyBtn.disabled = false;
    } catch (e) {
      if (mine !== seq) return;
      outEl.classList.remove("is-loading");
      outEl.textContent = "";
      errEl.textContent = String(e);
      errEl.hidden = false;
    }
    position(rect); // content changed the panel's height
  }

  function check() {
    const info = selectionInfo();
    if (!info) return hide();
    if (info.text === shownText && !panel.hidden) return position(info.rect);
    lookup(info.text, info.rect);
  }

  // A drag is finished on mouse-up; keyboard and touch selections settle after a pause.
  document.addEventListener("pointerdown", (e) => {
    if (!panel.contains(e.target)) pointerDown = true;
  }, true);
  document.addEventListener("pointerup", () => {
    if (!pointerDown) return;
    pointerDown = false;
    clearTimeout(timer);
    timer = setTimeout(check, 30);
  }, true);
  document.addEventListener("selectionchange", () => {
    clearTimeout(timer);
    if (pointerDown) return; // wait for the drag to end
    timer = setTimeout(check, 350);
  });

  reader.addEventListener("ath:move", hide);
  window.addEventListener("resize", hide);

  // Buttons in the panel must not steal the selection.
  panel.addEventListener("mousedown", (e) => e.preventDefault());
  $("x-close").addEventListener("click", () => {
    getSelection()?.removeAllRanges();
    hide();
  });
  copyBtn.addEventListener("click", async () => {
    if (!arabic) return;
    try {
      await navigator.clipboard.writeText(arabic);
      copyBtn.textContent = "Copied";
      setTimeout(() => (copyBtn.textContent = "Copy Arabic"), 1200);
    } catch {
      copyBtn.textContent = "Select and copy by hand";
    }
  });

  // Esc closes the panel first, before the contents drawer or the book.
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !panel.hidden) {
      e.stopImmediatePropagation();
      getSelection()?.removeAllRanges();
      hide();
    }
  }, true);
})();
