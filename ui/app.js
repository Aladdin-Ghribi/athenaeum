// Athenaeum — front end. Plain JS, no build step; talks to Rust via Tauri IPC.
"use strict";

const T = window.__TAURI__;
const invoke = T.core.invoke;
const fileSrc = (p) => T.core.convertFileSrc(p);
const listen = T.event.listen;

// ---------------------------------------------------------------- state

const SUBJECTS = [
  ["", "All subjects"],
  ["fiction", "Fiction"],
  ["fantasy", "Fantasy"],
  ["science fiction", "Science Fiction"],
  ["detective and mystery stories", "Mystery & Detective"],
  ["adventure stories", "Adventure"],
  ["love stories", "Romance"],
  ["horror tales", "Horror"],
  ["short stories", "Short Stories"],
  ["poetry", "Poetry"],
  ["drama", "Drama"],
  ["juvenile fiction", "Children's"],
  ["history", "History"],
  ["biography", "Biography"],
  ["philosophy", "Philosophy"],
  ["religion", "Religion"],
  ["science", "Science"],
  ["mathematics", "Mathematics"],
  ["economics", "Economics"],
  ["political science", "Politics"],
  ["psychology", "Psychology"],
  ["art", "Art"],
  ["music", "Music"],
  ["voyages and travels", "Travel"],
  ["cookery", "Cookery"],
];

const COLLECTIONS = [
  ["public", "Public domain", "Free PDFs to keep"],
  ["openstax", "Open textbooks", "CC-licensed, by OpenStax"],
  ["lending", "Lending library", "Borrow & read online"],
];

const OPENSTAX_SUBJECTS = [
  ["", "All textbooks"],
  ["math", "Math"],
  ["science", "Science"],
  ["social sciences", "Social Sciences"],
  ["humanities", "Humanities"],
  ["business", "Business"],
  ["computer science", "Computer Science"],
  ["college success", "College Success"],
];

const SHELF_SORTS = [
  ["added", "Recently added"],
  ["read", "Recently read"],
  ["title", "Title"],
  ["author", "Author"],
];

const STACK_SORTS = [
  ["", "Relevance"],
  ["editions", "Most editions"],
  ["rating", "Highest rated"],
  ["old", "Oldest first"],
  ["new", "Newest first"],
];

const state = {
  view: "shelves",
  books: [],
  shelf: { filter: "all", tag: null, sort: "added" },
  query: { shelves: "", stacks: "" },
  stacks: { collection: "public", subject: "fantasy", sort: "", page: 1, total: 0, items: [], restricted: null, loading: false, error: null, seq: 0 },
  downloads: new Map(), // work key -> { stage, received, total }
};

// ---------------------------------------------------------------- helpers

const $ = (sel, el = document) => el.querySelector(sel);

function h(s) {
  return String(s ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

const CLOTHS = ["#5a2420", "#24483a", "#2b3553", "#6b4a1f", "#3b3631", "#4a2a45", "#1f4747", "#6a2f1c"];
function clothFor(title) {
  let n = 0;
  for (const c of title) n = (n * 31 + c.charCodeAt(0)) >>> 0;
  return CLOTHS[n % CLOTHS.length];
}

function clothHTML(title, authors) {
  return `<span class="cloth" style="--cloth:${clothFor(title)}">
    <span class="c-title">${h(title)}</span>
    <span class="c-rule"></span>
    <span class="c-author">${h((authors || [])[0] || "")}</span>
  </span>`;
}

/** Cover markup: an image that falls back to a cloth binding if it fails. */
function coverHTML(src, title, authors) {
  if (!src) return clothHTML(title, authors);
  return `<img src="${h(src)}" alt="" loading="lazy" decoding="async" class="is-loading"
    data-title="${h(title)}" data-author="${h((authors || [])[0] || "")}">`;
}

// Image load/error don't bubble, so listen in the capture phase. (Inline
// onload= handlers are deliberately not used: the CSP forbids inline script.)
document.addEventListener("load", (e) => {
  if (e.target.tagName === "IMG") e.target.classList.remove("is-loading");
}, true);
document.addEventListener("error", (e) => {
  const img = e.target;
  if (img.tagName === "IMG" && img.dataset.title !== undefined) {
    img.outerHTML = clothHTML(img.dataset.title, [img.dataset.author]);
  }
}, true);

const olCover = (id, size = "M") => (id ? `https://covers.openlibrary.org/b/id/${id}-${size}.jpg?default=false` : null);
const bookCover = (b) => (b.coverPath ? fileSrc(b.coverPath) : null);
const itemCover = (it, size = "M") => olCover(it.coverId, size) || it.coverUrl || null;

function fmtBytes(n) {
  if (!n) return "—";
  const u = ["B", "KB", "MB", "GB"];
  let i = 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return `${n.toFixed(i > 1 ? 1 : 0)} ${u[i]}`;
}

function fmtDate(secs) {
  if (!secs) return "—";
  return new Date(secs * 1000).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

const authorLine = (a) => (a && a.length ? a.slice(0, 2).join(", ") + (a.length > 2 ? " et al." : "") : "Unknown author");

function starsHTML(rating, count) {
  if (!rating || !count) return `<span class="muted">No ratings yet</span>`;
  const pct = Math.max(0, Math.min(100, (rating / 5) * 100));
  return `<span class="stars"><span class="glyphs">★★★★★<b style="width:${pct}%">★★★★★</b></span>
    ${rating.toFixed(2)} · ${count.toLocaleString()} rating${count === 1 ? "" : "s"}</span>`;
}

function toast(msg, kind = "") {
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.textContent = msg;
  $("#toasts").append(el);
  setTimeout(() => { el.classList.add("out"); setTimeout(() => el.remove(), 300); }, kind === "error" ? 6500 : 3800);
}

function debounce(fn, ms) {
  let t;
  return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); };
}

const ICON = {
  download: `<svg viewBox="0 0 20 20"><path d="M10 3v10M5.5 8.5L10 13l4.5-4.5M4 16.5h12"/></svg>`,
  plus: `<svg viewBox="0 0 20 20"><path d="M10 4v12M4 10h12"/></svg>`,
  folder: `<svg viewBox="0 0 20 20"><path d="M3 6.5V15a1 1 0 001 1h12a1 1 0 001-1V8a1 1 0 00-1-1h-6L8.5 5H4a1 1 0 00-1 1.5z"/></svg>`,
  read: `<svg viewBox="0 0 20 20"><path d="M10 5.5C8.5 4.3 6 4 3 4.5v11c3-.5 5.5-.2 7 1 1.5-1.2 4-1.5 7-1v-11c-3-.5-5.5-.2-7 1zM10 5.5v11"/></svg>`,
};

// ---------------------------------------------------------------- shelves

function shelfBooks() {
  const { filter, tag, sort } = state.shelf;
  const q = state.query.shelves.trim().toLowerCase();
  const week = Date.now() / 1000 - 60 * 60 * 24 * 30;
  let list = state.books.filter((b) => {
    if (filter === "fav" && !b.favorite) return false;
    if (filter === "recent" && !(b.lastOpened && b.lastOpened > week)) return false;
    if (filter === "import" && b.source !== "import") return false;
    if (filter === "download" && b.source === "import") return false;
    if (filter === "tag" && !b.tags.some((t) => t.toLowerCase() === tag.toLowerCase())) return false;
    if (!q) return true;
    return [b.title, ...b.authors, ...b.tags].some((s) => s.toLowerCase().includes(q));
  });
  const by = {
    added: (a, b) => b.addedAt - a.addedAt,
    read: (a, b) => (b.lastOpened || 0) - (a.lastOpened || 0),
    title: (a, b) => a.title.localeCompare(b.title),
    author: (a, b) => (a.authors[0] || "~").localeCompare(b.authors[0] || "~"),
  }[sort];
  return list.sort(by);
}

function tagCounts() {
  const m = new Map();
  for (const b of state.books) for (const t of b.tags) {
    const k = t.toLowerCase();
    const cur = m.get(k) || { name: t, n: 0 };
    cur.n++;
    m.set(k, cur);
  }
  return [...m.values()].sort((a, b) => b.n - a.n || a.name.localeCompare(b.name)).slice(0, 30);
}

function renderShelvesSidebar() {
  const c = (f) => state.books.filter(f).length;
  const month = Date.now() / 1000 - 60 * 60 * 24 * 30;
  const items = [
    ["all", "All books", state.books.length],
    ["fav", "Favourites", c((b) => b.favorite)],
    ["recent", "Read this month", c((b) => b.lastOpened && b.lastOpened > month)],
    ["download", "From the stacks", c((b) => b.source !== "import")],
    ["import", "Added by hand", c((b) => b.source === "import")],
  ];
  const { filter, tag } = state.shelf;
  const tags = tagCounts();
  $("#sidebar").innerHTML = `
    <div class="side-group">
      <p class="side-label">Collections</p>
      <ul class="side-list">${items.map(([k, label, n]) => `
        <li><button class="side-item ${filter === k ? "is-active" : ""}" data-filter="${k}">
          <span>${label}</span><span class="count">${n}</span></button></li>`).join("")}
      </ul>
    </div>
    ${tags.length ? `<div class="side-group">
      <p class="side-label">Tags</p>
      <ul class="side-list">${tags.map((t) => `
        <li><button class="side-item ${filter === "tag" && tag.toLowerCase() === t.name.toLowerCase() ? "is-active" : ""}" data-tag="${h(t.name)}">
          <span>${h(t.name)}</span><span class="count">${t.n}</span></button></li>`).join("")}
      </ul>
    </div>` : ""}
    <div class="side-group side-actions">
      <button class="btn" data-action="import">${ICON.plus} Add PDFs</button>
      <button class="btn ghost" data-action="folder">${ICON.folder} Library folder</button>
    </div>`;
}

function renderShelvesMain() {
  const { filter, tag, sort } = state.shelf;
  const label = filter === "tag" ? tag : {
    all: "All books", fav: "Favourites", recent: "Read this month", download: "From the stacks", import: "Added by hand",
  }[filter];
  const list = shelfBooks();
  $("#eyebrow").textContent = filter === "tag" ? "Tagged" : "Collection";
  $("#heading").innerHTML = `${h(label)} <small>${list.length} volume${list.length === 1 ? "" : "s"}</small>`;
  $("#tools").innerHTML = `<select class="select" id="shelf-sort" aria-label="Sort">${SHELF_SORTS.map(([v, l]) =>
    `<option value="${v}" ${v === sort ? "selected" : ""}>${l}</option>`).join("")}</select>`;

  const content = $("#content");
  if (!state.books.length) {
    content.innerHTML = `<div class="empty">
      <div class="plank"></div>
      <h3>Your shelves are bare.</h3>
      <p>Bring in PDFs from this computer — drop them anywhere on the window — or borrow
      a public-domain classic from the stacks with a single click.</p>
      <div class="row">
        <button class="btn" data-action="import">${ICON.plus} Add PDFs</button>
        <button class="btn ghost" data-action="to-stacks">Browse the stacks</button>
      </div></div>`;
    return;
  }
  if (!list.length) {
    content.innerHTML = `<div class="empty"><h3>Nothing here.</h3><p>No book on your shelves matches this filter${
      state.query.shelves ? ` and “${h(state.query.shelves)}”` : ""}.</p></div>`;
    return;
  }
  content.innerHTML = `<div class="shelf ${list.length < 5 ? "is-sparse" : ""}">${list.map(localCard).join("")}</div>`;
}

function localCard(b, i) {
  return `<div class="book" data-id="${h(b.id)}" style="animation-delay:${Math.min(i, 24) * 18}ms">
    <button class="cover" data-open-local="${h(b.id)}" aria-label="${h(b.title)}">
      ${b.favorite ? `<span class="ribbon"></span>` : ""}
      ${coverHTML(bookCover(b), b.title, b.authors)}
      ${b.lastPage && b.pageCount ? `<span class="readbar" title="Page ${b.lastPage} of ${b.pageCount}"><i style="width:${Math.min(100, (b.lastPage / b.pageCount) * 100)}%"></i></span>` : ""}
    </button>
    <div class="caption" data-open-local="${h(b.id)}">
      <p class="t">${h(b.title)}</p>
      <p class="a">${h(authorLine(b.authors))}</p>
    </div>
  </div>`;
}

async function importPaths(paths) {
  paths = (paths || []).filter((p) => /\.pdf$/i.test(p));
  if (!paths.length) return;
  try {
    const [added, skipped] = await invoke("import_books", { paths });
    state.books.push(...added);
    if (added.length) toast(added.length === 1 ? `“${added[0].title}” shelved. Looking up its details…` : `${added.length} books shelved. Looking up their details…`);
    for (const s of skipped) toast(s, "error");
    if (state.view === "shelves") render();
    // Fill in cover, description and rating in the background, one at a time.
    let found = 0;
    for (const b of added) if (await lookupDetails(b.id, { quiet: true })) found++;
    if (added.length) {
      toast(found === added.length
        ? `Details found for ${found === 1 ? "the book" : `all ${found} books`}.`
        : `Details found for ${found} of ${added.length}. Edit a title or author, then use “Look up details”.`, found ? "" : "error");
    }
  } catch (e) {
    toast(String(e), "error");
  }
}

const looking = new Set();
async function lookupDetails(id, { quiet = false } = {}) {
  if (looking.has(id)) return false;
  looking.add(id);
  if (detailBook?.id === id) refreshLookupButton();
  try {
    const updated = await invoke("lookup_details", { id });
    const i = state.books.findIndex((x) => x.id === id);
    if (i >= 0) state.books[i] = updated;
    if (state.view === "shelves") renderShelvesMain(), renderShelvesSidebar();
    if (detailBook?.id === id) showLocalDetail(id);
    if (!quiet) toast(`Details found for “${updated.title}”.`);
    return true;
  } catch (e) {
    if (!quiet) toast(String(e), "error");
    return false;
  } finally {
    looking.delete(id);
    if (detailBook?.id === id) refreshLookupButton();
  }
}

function refreshLookupButton() {
  const btn = document.querySelector('[data-action="lookup"]');
  if (!btn || !detailBook) return;
  const busy = looking.has(detailBook.id);
  btn.disabled = busy;
  btn.textContent = busy ? "Looking up…" : "Look up details";
}

async function pickAndImport() {
  const picked = await T.dialog.open({
    multiple: true,
    title: "Add PDF books",
    filters: [{ name: "PDF books", extensions: ["pdf"] }],
  });
  if (!picked) return;
  await importPaths(Array.isArray(picked) ? picked : [picked]);
}

// ---------------------------------------------------------------- stacks

function renderStacksSidebar() {
  const s = state.stacks;
  const subjects = s.collection === "openstax" ? OPENSTAX_SUBJECTS : SUBJECTS;
  $("#sidebar").innerHTML = `
    <div class="side-group">
      <p class="side-label">Collections</p>
      <ul class="side-list">${COLLECTIONS.map(([k, label, hint]) => `
        <li><button class="side-item ${s.collection === k ? "is-active" : ""}" data-collection="${k}" title="${h(hint)}">
          <span>${label}</span></button></li>`).join("")}
      </ul>
    </div>
    <div class="side-group">
      <p class="side-label">Card catalogue</p>
      <div class="drawers">${subjects.map(([v, l]) =>
        `<button class="drawer ${s.subject === v && !state.query.stacks.trim() ? "is-active" : ""}" data-subject="${h(v)}">${h(l)}</button>`).join("")}
      </div>
    </div>`;
}

function subjectLabel(v) {
  const list = state.stacks.collection === "openstax" ? OPENSTAX_SUBJECTS : SUBJECTS;
  const hit = list.find(([k]) => k === v);
  return hit ? hit[1] : v.replace(/\b\w/g, (c) => c.toUpperCase());
}

function renderStacksMain() {
  const s = state.stacks;
  const q = state.query.stacks.trim();
  const coll = COLLECTIONS.find(([k]) => k === s.collection);
  $("#eyebrow").textContent = q ? `Searching · ${coll[1]}` : `${coll[1]} · ${coll[2]}`;
  const title = q ? `“${q}”` : subjectLabel(s.subject);
  $("#heading").innerHTML = `${h(title)} ${s.total ? `<small>${s.total.toLocaleString()} volumes</small>` : ""}`;
  $("#tools").innerHTML = s.collection === "openstax" ? "" : `<select class="select" id="stack-sort" aria-label="Sort">${STACK_SORTS.map(([v, l]) =>
    `<option value="${v}" ${v === s.sort ? "selected" : ""}>${l}</option>`).join("")}</select>`;

  const content = $("#content");
  const note = window.__ATHENAEUM_PREVIEW__
    ? `<p class="preview-note">Browser preview: downloads are simulated. Run the desktop app for real PDFs.</p>` : "";

  if (s.error && !s.items.length) {
    content.innerHTML = `${note}<div class="empty"><h3>The stacks are out of reach.</h3>
      <p>${h(s.error)}</p><div class="row"><button class="btn" data-action="retry">Try again</button></div></div>`;
    return;
  }
  if (!s.loading && !s.items.length && s.restricted) {
    const r = s.restricted;
    content.innerHTML = `${note}<div class="empty"><div class="plank"></div>
      <h3>Still under copyright.</h3>
      <p><em>${h(r.title)}</em>${r.authors.length ? ` by ${h(authorLine(r.authors))}` : ""} is in the
      catalogue, but it is not in the public domain, so there is no free PDF to download.
      ${r.borrowable ? "The lending library has a copy you can borrow and read online with a free Open Library account." : "The stacks only hold books that are free and legal to keep."}</p>
      <div class="row">
        ${r.borrowable ? `<button class="btn" data-action="to-lending">Borrow &amp; read online</button>` : ""}
        <button class="btn ghost" data-url="https://openlibrary.org${h(r.key)}">View on Open Library</button></div></div>`;
    return;
  }
  if (!s.loading && !s.items.length) {
    content.innerHTML = `${note}<div class="empty"><h3>No volumes found.</h3>
      <p>No free book matches “${h(q)}”. Check the spelling or try fewer words, such as just the title or the author's surname.</p></div>`;
    return;
  }
  const ghosts = s.loading ? Array.from({ length: s.items.length ? 6 : 18 }, ghostCard).join("") : "";
  const more = !s.loading && s.items.length < s.total
    ? `<div class="load-more"><button class="btn ghost" data-action="more">Pull more from the stacks</button></div>` : "";
  content.innerHTML = `${note}<div class="shelf">${s.items.map(stackCard).join("")}${ghosts}</div>${more}`;
}

const ghostCard = () => `<div class="book ghost"><span class="cover"></span><div class="caption"><p class="t"></p><p class="a"></p></div></div>`;

function stackCard(it, i) {
  const dl = state.downloads.get(it.key);
  return `<div class="book" data-key="${h(it.key)}" style="animation-delay:${Math.min(i % 36, 24) * 18}ms">
    <div class="cover" data-open-stack="${h(it.key)}" role="button" tabindex="0" aria-label="${h(it.title)}">
      ${coverHTML(itemCover(it), it.title, it.authors)}
      ${cardOverlay(it, dl)}
    </div>
    <div class="caption" data-open-stack="${h(it.key)}">
      <p class="t">${h(it.title)}</p>
      <p class="a">${h(authorLine(it.authors))}${it.year ? ` · ${it.year}` : ""}</p>
    </div>
  </div>`;
}

function progressText(dl) {
  if (dl.stage === "searching") return "Finding a PDF edition…";
  if (dl.total) return `Downloading ${Math.floor((dl.received / dl.total) * 100)}%`;
  return `Downloading ${fmtBytes(dl.received)}`;
}

function cardOverlay(it, dl) {
  if (dl) {
    const pct = dl.total ? Math.min(100, (dl.received / dl.total) * 100) : 0;
    return `<span class="progress"><span class="p-text">${progressText(dl)}</span>
      <span class="bar ${dl.total ? "" : "is-indeterminate"}"><i style="width:${dl.total ? pct : 35}%"></i></span></span>`;
  }
  if (it.owned) return `<span class="ribbon brass"></span><span class="owned-tag">On your shelves</span>`;
  if (it.collection === "lending") return `<span class="owned-tag lend">Borrow online</span>`;
  return `<button class="quick" data-quick="${h(it.key)}" title="Download to my shelves" aria-label="Download ${h(it.title)}">${ICON.download}</button>`;
}

function refreshStackCard(key) {
  const card = document.querySelector(`.book[data-key="${CSS.escape(key)}"] .cover`);
  const it = state.stacks.items.find((x) => x.key === key);
  if (!card || !it) return;
  card.querySelectorAll(".progress,.ribbon,.owned-tag,.quick").forEach((n) => n.remove());
  card.insertAdjacentHTML("beforeend", cardOverlay(it, state.downloads.get(key)));
}

async function loadStacks({ append = false } = {}) {
  const s = state.stacks;
  const seq = ++s.seq;
  if (!append) { s.items = []; s.page = 1; s.total = 0; s.restricted = null; }
  s.loading = true;
  s.error = null;
  if (state.view === "stacks") renderStacksMain();
  try {
    const res = await invoke("catalog_search", {
      collection: s.collection,
      subject: s.subject || null,
      query: state.query.stacks.trim() || null,
      sort: s.sort || null,
      page: s.page,
    });
    if (seq !== s.seq) return; // a newer search has started
    const seen = new Set(s.items.map((x) => x.key));
    s.items.push(...res.items.filter((x) => !seen.has(x.key)));
    s.total = res.total;
    s.restricted = res.restricted || null;
  } catch (e) {
    if (seq !== s.seq) return;
    s.error = String(e);
    if (append) toast(s.error, "error");
  } finally {
    if (seq === s.seq) {
      s.loading = false;
      if (state.view === "stacks") renderStacksMain();
    }
  }
}

async function startDownload(key) {
  const it = state.stacks.items.find((x) => x.key === key) || detailItem;
  if (!it || it.owned || it.collection === "lending" || state.downloads.has(key)) return;
  state.downloads.set(key, { stage: "searching", received: 0, total: null });
  refreshStackCard(key);
  refreshDetailIfShowing(key);
  try {
    const book = await invoke("download_book", { item: it });
    state.books.push(book);
    it.owned = true;
    toast(`“${book.title}” is on your shelves.`);
  } catch (e) {
    toast(String(e), "error");
  } finally {
    state.downloads.delete(key);
    refreshStackCard(key);
    refreshDetailIfShowing(key);
  }
}

listen("download-progress", ({ payload: p }) => {
  if (!state.downloads.has(p.key) || p.stage === "done" || p.stage === "failed") return;
  state.downloads.set(p.key, { stage: p.stage, received: p.received, total: p.total });
  const card = document.querySelector(`.book[data-key="${CSS.escape(p.key)}"] .progress`);
  if (card) {
    const dl = state.downloads.get(p.key);
    $(".p-text", card).textContent = progressText(dl);
    const bar = $(".bar", card);
    bar.classList.toggle("is-indeterminate", !dl.total);
    $("i", bar).style.width = dl.total ? `${Math.min(100, (dl.received / dl.total) * 100)}%` : "35%";
  } else {
    refreshStackCard(p.key);
  }
  refreshDetailIfShowing(p.key);
});

// ---------------------------------------------------------------- details

let detailItem = null; // catalogue item being shown
let detailBook = null; // local book being shown

function openDetail() {
  $("#detail").hidden = false;
  $("#d-edit").hidden = true;
  $(".detail").scrollTop = 0;
  $(".detail .close").focus({ preventScroll: true });
}

function closeDetail() {
  $("#detail").hidden = true;
  detailItem = detailBook = null;
}

function factsHTML(rows) {
  return rows.filter(([, v]) => v).map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("");
}

function descHTML(text) {
  if (!text) return `<p class="muted">No description has been catalogued for this book.</p>`;
  // Open Library descriptions use light Markdown: *italics* and [text](url).
  const inline = (s) => h(s.replace(/\[([^\]]+)\]\([^)]*\)/g, "$1"))
    .replace(/\*\*([^*\n]+)\*\*/g, "<strong>$1</strong>")
    .replace(/\*([^*\n]+)\*/g, "<em>$1</em>");
  return text.split(/\r?\n\s*\r?\n/).map((p) => `<p>${inline(p.replace(/\s*\n\s*/g, " "))}</p>`).join("");
}

function setDesc(text) {
  const el = $("#d-desc");
  el.innerHTML = descHTML(text);
  el.classList.remove("is-clamped");
  if (text && text.length > 700) {
    el.classList.add("is-clamped");
    el.insertAdjacentHTML("afterend", `<button class="linkish" id="d-more">Read the full description</button>`);
  }
}

function clearDetail() {
  $("#d-more")?.remove();
}

function showStackDetail(key) {
  const it = state.stacks.items.find((x) => x.key === key);
  if (!it) return;
  clearDetail();
  detailItem = it;
  detailBook = null;
  $("#d-cover").innerHTML = `<div class="cover">${coverHTML(itemCover(it, "L"), it.title, it.authors)}</div>`;
  $("#d-callno").textContent = callNo(it.key, it.collection);
  $("#d-title").textContent = it.title;
  $("#d-authors").textContent = authorLine(it.authors);
  $("#d-facts").innerHTML = factsHTML([
    ["First published", it.year],
    ["Global rating", it.collection === "openstax" ? null : starsHTML(it.rating, it.ratingCount)],
    ["Access", {
      public: "Public domain · free PDF",
      openstax: `${h(it.license || "Creative Commons")} · free PDF`,
      lending: "Lending library · borrow &amp; read online",
    }[it.collection]],
  ]);
  renderStamps(it.subjects, "subject");
  $("#d-desc").innerHTML = `<p class="muted">Fetching the catalogue notes…</p>`;
  renderStackActions(it);
  openDetail();

  invoke("catalog_details", { key: it.key })
    .then((d) => {
      if (detailItem !== it) return;
      setDesc(d.description || (d.firstSentence ? `“${d.firstSentence}”` : ""));
      const more = d.subjects.filter((s) => !it.subjects.some((x) => x.toLowerCase() === s.toLowerCase()));
      renderStamps([...it.subjects, ...more].slice(0, 16), "subject");
    })
    .catch(() => { if (detailItem === it) setDesc(""); });
}

function renderStackActions(it) {
  const dl = state.downloads.get(it.key);
  const owned = it.owned && state.books.find((b) => b.workKey === it.key);
  let main;
  if (it.collection === "lending") {
    $("#d-actions").innerHTML = `
      <button class="btn ink" data-url="https://openlibrary.org${h(it.key)}">Borrow &amp; read online</button>
      <p class="d-note">Opens Open Library in your browser. Borrowing is free with an Open Library account;
      the book is read online and returned automatically, so it is not added to your shelves.</p>`;
    return;
  }
  if (dl) main = `<button class="btn ink" disabled>${progressText(dl)}</button>`;
  else if (owned) main = `<button class="btn ink" data-read="${h(owned.id)}">${ICON.read} Read now</button>`;
  else main = `<button class="btn ink" data-quick="${h(it.key)}">${ICON.download} Download to my shelves</button>`;
  $("#d-actions").innerHTML = `${main}${sourceLink(it.key)}`;
}

function callNo(key, collection) {
  if (key.startsWith("openstax:")) return `OPENSTAX · ${key.slice(9).toUpperCase()}`;
  const id = key.replace("/works/", "");
  return collection === "lending" ? `LENDING LIBRARY · ${id}` : `OPEN LIBRARY · ${id}`;
}

function sourceLink(key) {
  if (!key) return "";
  if (key.startsWith("openstax:"))
    return `<button class="btn ink-ghost" data-url="https://openstax.org/details/books/${h(key.slice(9))}">View on OpenStax</button>`;
  return `<button class="btn ink-ghost" data-url="https://openlibrary.org${h(key)}">View on Open Library</button>`;
}

function refreshDetailIfShowing(key) {
  if (detailItem && detailItem.key === key && !$("#detail").hidden) renderStackActions(detailItem);
}

function renderStamps(list, kind) {
  $("#d-tags").innerHTML = (list || []).map((t) =>
    `<button class="stamp" data-stamp-${kind}="${h(t)}">${h(t)}</button>`).join("");
}

function showLocalDetail(id) {
  const b = state.books.find((x) => x.id === id);
  if (!b) return;
  clearDetail();
  detailBook = b;
  detailItem = null;
  $("#d-cover").innerHTML = `<div class="cover">${coverHTML(bookCover(b), b.title, b.authors)}</div>`;
  $("#d-callno").textContent = b.workKey
    ? callNo(b.workKey, "public")
    : `PRIVATE COPY · ${b.id.replace("local-", "").slice(-8).toUpperCase()}`;
  $("#d-title").textContent = b.title;
  $("#d-authors").textContent = b.authors.length ? b.authors.join(", ") : "Author not recorded";
  $("#d-facts").innerHTML = factsHTML([
    ["First published", b.year],
    ["Global rating", b.source === "openlibrary" ? starsHTML(b.rating, b.ratingCount) : null],
    ["Licence", b.license ? h(b.license) : null],
    ["Shelved", fmtDate(b.addedAt)],
    ["Last opened", b.lastOpened ? fmtDate(b.lastOpened) : "Not yet"],
    ["Progress", b.lastPage && b.pageCount ? `Page ${b.lastPage} of ${b.pageCount} · ${Math.round((b.lastPage / b.pageCount) * 100)}%` : null],
    ["File", `PDF · ${fmtBytes(b.size)}`],
  ]);
  renderStamps(b.tags, "tag");
  setDesc(b.description);
  $("#d-actions").innerHTML = `
    <button class="btn ink" data-read="${h(b.id)}">${ICON.read} ${b.lastPage > 1 ? `Continue · p. ${b.lastPage}` : "Read"}</button>
    <button class="btn ink-ghost" data-action="fav">${b.favorite ? "Unmark favourite" : "Mark favourite"}</button>
    <button class="btn ink-ghost" data-action="edit">Edit details</button>
    <button class="btn ink-ghost" data-action="reveal">Show file</button>
    ${b.source === "import" ? `<button class="btn ink-ghost" data-action="lookup">Look up details</button>` : ""}
    <button class="btn ink-ghost danger" data-action="remove">Remove</button>`;
  openDetail();
}

function showEditForm() {
  const b = detailBook;
  const f = $("#d-edit");
  f.innerHTML = `
    <label>Title<input name="title" value="${h(b.title)}" required></label>
    <label>Authors — separated by commas<input name="authors" value="${h(b.authors.join(", "))}"></label>
    <label>Tags — separated by commas<input name="tags" value="${h(b.tags.join(", "))}" placeholder="e.g. Philosophy, To read, Course notes"></label>
    <label>Description<textarea name="description">${h(b.description || "")}</textarea></label>
    <div class="row"><button class="btn ink" type="submit">Save card</button>
      <button class="btn ink-ghost" type="button" data-action="cancel-edit">Cancel</button></div>`;
  f.hidden = false;
  f.querySelector("input").focus();
  f.scrollIntoView({ block: "nearest", behavior: "smooth" });
}

async function saveEdit(form) {
  const fd = new FormData(form);
  const split = (s) => String(s || "").split(",").map((x) => x.trim()).filter(Boolean);
  await patchBook(detailBook.id, {
    title: fd.get("title"),
    authors: split(fd.get("authors")),
    tags: split(fd.get("tags")),
    description: fd.get("description"),
  });
  toast("Catalogue card updated.");
}

async function patchBook(id, patch) {
  try {
    const updated = await invoke("update_book", { id, patch });
    const i = state.books.findIndex((x) => x.id === id);
    state.books[i] = updated;
    if (state.view === "shelves") render();
    if (detailBook && detailBook.id === id) showLocalDetail(id);
  } catch (e) {
    toast(String(e), "error");
  }
}

async function removeBook(b) {
  const ok = await T.dialog.ask(`Remove “${b.title}” from your library? The stored PDF will be deleted.`, {
    title: "Remove book", kind: "warning", okLabel: "Remove", cancelLabel: "Keep",
  });
  if (!ok) return;
  try {
    await invoke("delete_book", { id: b.id });
    state.books = state.books.filter((x) => x.id !== b.id);
    const it = b.workKey && state.stacks.items.find((x) => x.key === b.workKey);
    if (it) it.owned = false;
    closeDetail();
    render();
    toast(`“${b.title}” removed.`);
  } catch (e) {
    toast(String(e), "error");
  }
}

// ---------------------------------------------------------------- reader

function openReader(id) {
  const b = state.books.find((x) => x.id === id);
  if (!b || !window.AthReader) return;
  closeDetail();
  b.lastOpened = Math.floor(Date.now() / 1000);
  invoke("mark_opened", { id }).catch(() => {});
  window.AthReader.open(b, fileSrc(b.filePath), {
    // Saved quietly while reading, so the shelf can show progress and the
    // book reopens where you stopped.
    onProgress(lastPage, pageCount) {
      if (!lastPage || !pageCount) return;
      if (b.lastPage === lastPage && b.pageCount === pageCount) return;
      b.lastPage = lastPage;
      b.pageCount = pageCount;
      invoke("update_book", { id: b.id, patch: { lastPage, pageCount } }).catch(() => {});
    },
    onClose() {
      if (state.view === "shelves") render();
    },
  });
}

function closeReader() {
  window.AthReader?.close();
}

// ---------------------------------------------------------------- render + events

function render() {
  const shelves = state.view === "shelves";
  document.querySelectorAll(".tab").forEach((t) => {
    const on = t.dataset.view === state.view;
    t.classList.toggle("is-active", on);
    t.setAttribute("aria-selected", on);
  });
  const input = $("#search");
  input.placeholder = shelves ? "Search your shelves" : "Search free books: title, author…";
  input.value = state.query[state.view];
  if (shelves) { renderShelvesSidebar(); renderShelvesMain(); }
  else { renderStacksSidebar(); renderStacksMain(); }
}

function switchView(v) {
  if (state.view === v) return;
  state.view = v;
  $("#main").scrollTop = 0;
  render();
  if (v === "stacks" && !state.stacks.items.length && !state.stacks.loading) loadStacks();
}

document.querySelector(".tabs").addEventListener("click", (e) => {
  const t = e.target.closest(".tab");
  if (t) switchView(t.dataset.view);
});

const searchStacks = debounce(() => { $("#main").scrollTop = 0; loadStacks(); }, 450);
$("#search").addEventListener("input", (e) => {
  state.query[state.view] = e.target.value;
  if (state.view === "shelves") renderShelvesMain();
  else { renderStacksSidebar(); searchStacks(); }
});

$("#sidebar").addEventListener("click", (e) => {
  const el = e.target.closest("button");
  if (!el) return;
  if (el.dataset.filter) { state.shelf = { ...state.shelf, filter: el.dataset.filter, tag: null }; render(); }
  else if (el.dataset.tag) { state.shelf = { ...state.shelf, filter: "tag", tag: el.dataset.tag }; render(); }
  else if (el.dataset.collection) {
    const s = state.stacks;
    if (s.collection === el.dataset.collection) return;
    s.collection = el.dataset.collection;
    s.subject = s.collection === "openstax" ? "" : (s.subject && SUBJECTS.some(([k]) => k === s.subject) ? s.subject : "fantasy");
    renderStacksSidebar();
    $("#main").scrollTop = 0;
    loadStacks();
  }
  else if (el.dataset.subject !== undefined) {
    state.stacks.subject = el.dataset.subject;
    state.query.stacks = ""; // browsing a drawer replaces a typed search
    $("#search").value = "";
    renderStacksSidebar();
    $("#main").scrollTop = 0;
    loadStacks();
  } else handleAction(el.dataset.action);
});

$("#main").addEventListener("change", (e) => {
  if (e.target.id === "shelf-sort") { state.shelf.sort = e.target.value; renderShelvesMain(); }
  if (e.target.id === "stack-sort") { state.stacks.sort = e.target.value; loadStacks(); }
});

$("#content").addEventListener("click", (e) => {
  const q = e.target.closest("[data-quick]");
  if (q) { e.stopPropagation(); startDownload(q.dataset.quick); return; }
  const s = e.target.closest("[data-open-stack]");
  if (s) return showStackDetail(s.dataset.openStack);
  const l = e.target.closest("[data-open-local]");
  if (l) return showLocalDetail(l.dataset.openLocal);
  const u = e.target.closest("[data-url]");
  if (u) return T.opener.openUrl(u.dataset.url);
  const a = e.target.closest("[data-action]");
  if (a) handleAction(a.dataset.action);
});

$("#content").addEventListener("keydown", (e) => {
  if ((e.key === "Enter" || e.key === " ") && e.target.matches("[data-open-stack]")) {
    e.preventDefault();
    showStackDetail(e.target.dataset.openStack);
  }
});

$("#detail").addEventListener("click", (e) => {
  if (e.target === e.currentTarget || e.target.closest("[data-close]")) return closeDetail();
  const el = e.target.closest("button");
  if (!el) return;
  if (el.id === "d-more") { $("#d-desc").classList.remove("is-clamped"); el.remove(); return; }
  if (el.dataset.quick) return startDownload(el.dataset.quick);
  if (el.dataset.read) return openReader(el.dataset.read);
  if (el.dataset.url) return T.opener.openUrl(el.dataset.url);
  if (el.dataset.stampSubject) {
    closeDetail();
    state.query.stacks = "";
    state.stacks.subject = el.dataset.stampSubject.toLowerCase();
    state.view = "stacks";
    render();
    loadStacks();
    return;
  }
  if (el.dataset.stampTag) {
    closeDetail();
    state.view = "shelves";
    state.shelf = { ...state.shelf, filter: "tag", tag: el.dataset.stampTag };
    render();
    return;
  }
  const b = detailBook;
  switch (el.dataset.action) {
    case "fav": return patchBook(b.id, { favorite: !b.favorite });
    case "edit": return showEditForm();
    case "cancel-edit": $("#d-edit").hidden = true; return;
    case "reveal": return T.opener.revealItemInDir(b.filePath).catch((err) => toast(String(err), "error"));
    case "lookup": return lookupDetails(b.id);
    case "remove": return removeBook(b);
  }
});

$("#d-edit").addEventListener("submit", (e) => { e.preventDefault(); saveEdit(e.target); });

$("#reader").addEventListener("click", (e) => {
  if (e.target.closest("[data-close-reader]")) closeReader();
});
$("#r-external").addEventListener("click", () => {
  const b = window.AthReader?.book;
  if (b) T.opener.openPath(b.filePath).catch((err) => toast(String(err), "error"));
});

async function handleAction(a) {
  switch (a) {
    case "import": return pickAndImport();
    case "folder": return T.opener.openPath(await invoke("library_folder")).catch((err) => toast(String(err), "error"));
    case "to-stacks": return switchView("stacks");
    case "retry": return loadStacks();
    case "to-lending":
      state.stacks.collection = "lending";
      renderStacksSidebar();
      return loadStacks();
    case "more": state.stacks.page++; return loadStacks({ append: true });
  }
}

document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    if (!$("#reader").hidden) {
      // Close the innermost thing first: contents, then settings, then the book.
      if (!$("#r-toc").hidden) $("#r-toc").hidden = true;
      else if (!$("#r-panel").hidden) $("#r-panel").hidden = true;
      else closeReader();
    }
    else if (!$("#detail").hidden) closeDetail();
    return;
  }
  const typing = e.target.closest("input, textarea, select");
  if (e.key === "/" && !typing && $("#detail").hidden && $("#reader").hidden) {
    e.preventDefault();
    $("#search").focus();
  }
});

// PDFs dropped onto the window are copied into the library.
listen("tauri://drag-drop", ({ payload }) => importPaths(payload?.paths));

// ---------------------------------------------------------------- boot

(async function boot() {
  try {
    state.books = await invoke("list_books");
  } catch (e) {
    toast(`Could not open the library: ${e}`, "error");
  }
  render();
  // Warm the stacks so the first switch is instant.
  loadStacks();
})();
