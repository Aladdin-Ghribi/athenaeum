// Browser-preview shim. Inside the desktop app Tauri provides window.__TAURI__
// and this file does nothing. Opened in a plain browser, it stands in for the
// Rust side so the interface can be designed and tested without a build:
// the catalogue is fetched live from Open Library, downloads are simulated.
(function () {
  if (window.__TAURI__) return;
  window.__ATHENAEUM_PREVIEW__ = true;

  const KEY = "athenaeum-preview-books";
  const load = () => JSON.parse(localStorage.getItem(KEY) || "[]");
  const save = (b) => localStorage.setItem(KEY, JSON.stringify(b));
  const handlers = {};
  const emit = (ev, payload) => (handlers[ev] || []).forEach((f) => f({ payload }));
  const now = () => Math.floor(Date.now() / 1000);

  const strList = (v) => (Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);
  const tidy = (list, n) => {
    const out = [];
    for (const s of list) {
      const l = s.toLowerCase();
      if (s.length < 3 || s.length > 32 || s.includes("--") || s.includes("(") || s.split(",").length > 2) continue;
      if (/^(accessible book|protected daisy|in library|lending library|open library|internet archive|long now|nyt:)/.test(l)) continue;
      if (!out.some((o) => o.toLowerCase() === l)) out.push(s);
      if (out.length >= n) break;
    }
    return out;
  };

  const commands = {
    list_books: () => load(),
    library_folder: () => "(preview)",
    mark_opened: ({ id }) => save(load().map((b) => (b.id === id ? { ...b, lastOpened: now() } : b))),
    update_book: ({ id, patch }) => {
      const books = load();
      const b = books.find((x) => x.id === id);
      for (const [k, v] of Object.entries(patch)) if (v !== undefined && v !== null) b[k] = v;
      save(books);
      return b;
    },
    delete_book: ({ id }) => save(load().filter((b) => b.id !== id)),
    import_books: () => [[], ["Importing files needs the desktop app."]],
    translate_text: async ({ text }) => {
      const t = String(text).replace(/\s+/g, " ").trim();
      if (!/[a-z]/i.test(t)) throw "Select some words to translate.";
      if (t.length > 500) throw "Select up to 500 characters at a time.";
      const r = await fetch("https://api.mymemory.translated.net/get?langpair=en%7Car&q=" + encodeURIComponent(t));
      const d = await r.json();
      const main = d.responseData?.translatedText;
      if (String(d.responseStatus) !== "200" || !main) throw "No translation was found for that text.";
      const alts = t.split(" ").length <= 3
        ? [...new Set((d.matches || []).map((m) => m.translation))].map((x) => String(x || "").trim().replace(/[.\u060c\s]+$/, "")).filter((x) => x && x !== main && /[\u0600-\u06FF]/.test(x)).slice(0, 3)
        : [];
      return { text: main, alternatives: alts };
    },
    lookup_details: () => { throw "Looking up details needs the desktop app."; },

    async catalog_search({ collection, subject, query, sort, page }) {
      if (collection === "openstax") return osSearch(query, subject);
      const clean = (t) => (t || "").replace(/[^\p{L}\p{N}'\-.,&]+/gu, " ").trim();
      const text = clean(query);
      const lending = collection === "lending";
      let q = `${text} ebook_access:${lending ? "borrowable" : "public"}`.trim();
      if (!text && subject) q += ` subject:"${clean(subject)}"`;
      const p = new URLSearchParams({
        q, page: page || 1, limit: 36,
        fields: "key,title,author_name,cover_i,ratings_average,ratings_count,first_publish_year,subject,ia,lending_identifier_s",
      });
      if (sort) p.set("sort", sort);
      const r = await fetch(`https://openlibrary.org/search.json?${p}`);
      if (!r.ok) throw `Open Library answered ${r.status}`;
      const body = await r.json();
      const owned = load().map((b) => b.workKey);
      let restricted = null;
      if (!body.numFound && text && !lending) {
        const r2 = await fetch(`https://openlibrary.org/search.json?${new URLSearchParams({ q: text, limit: 1, fields: "key,title,author_name,ebook_access" })}`);
        const d = (await r2.json()).docs?.[0];
        if (d) restricted = { key: d.key, title: d.title, authors: strList(d.author_name), borrowable: d.ebook_access === "borrowable" };
      }
      return {
        restricted,
        total: body.numFound,
        page: page || 1,
        pageSize: 36,
        items: body.docs.map((d) => ({
          key: d.key,
          title: d.title || "Untitled",
          authors: strList(d.author_name),
          coverId: d.cover_i > 0 ? d.cover_i : null,
          rating: d.ratings_count > 0 ? d.ratings_average : null,
          ratingCount: d.ratings_count ?? null,
          year: d.first_publish_year ?? null,
          subjects: tidy(strList(d.subject), 8),
          ia: strList(d.ia),
          lendingId: d.lending_identifier_s ?? null,
          owned: owned.includes(d.key),
          collection: lending ? "lending" : "public",
          license: lending ? null : "Public domain",
          coverUrl: null,
        })),
      };
    },

    async catalog_details({ key }) {
      if (key.startsWith("openstax:")) {
        const b = (await osBooks()).find((x) => `openstax:${x.meta.slug}` === key);
        const div = document.createElement("div");
        div.innerHTML = b?.description || "";
        return { description: div.textContent.trim() || null, subjects: (b?.book_subjects || []).map((x) => x.subject_name), firstSentence: null };
      }
      const r = await fetch(`https://openlibrary.org${key}.json`);
      const v = await r.json();
      const text = (x) => (typeof x === "string" ? x : x && x.value) || null;
      let desc = text(v.description);
      if (desc) desc = desc.split(/\n----|\(\[source\]/)[0].trim();
      return { description: desc, subjects: tidy(strList(v.subjects), 16), firstSentence: text(v.first_sentence) };
    },

    async download_book({ item }) {
      const total = 4_200_000;
      emit("download-progress", { key: item.key, stage: "searching", received: 0, total: null });
      await new Promise((r) => setTimeout(r, 700));
      for (let got = 0; got <= total; got += 420_000) {
        emit("download-progress", { key: item.key, stage: "downloading", received: got, total });
        await new Promise((r) => setTimeout(r, 120));
      }
      const book = {
        id: "ol-" + item.key.replace("/works/", ""),
        title: item.title, authors: item.authors, tags: item.subjects,
        description: (await commands.catalog_details({ key: item.key }).catch(() => ({}))).description || null,
        rating: item.rating, ratingCount: item.ratingCount, year: item.year,
        cover: null, file: "preview.pdf", size: total, source: "openlibrary", workKey: item.key,
        favorite: false, addedAt: now(), lastOpened: null,
        filePath: "about:blank",
        coverPath: item.coverId ? `https://covers.openlibrary.org/b/id/${item.coverId}-M.jpg` : (item.coverUrl || null), license: item.license || null,
      };
      save([...load(), book]);
      return book;
    },
  };

  let osCache = null;
  async function osBooks() {
    if (!osCache) {
      const r = await fetch("https://openstax.org/apps/cms/api/v2/pages/?type=books.Book&fields=title,book_state,cover_url,high_resolution_pdf_url,description,book_subjects,authors,publish_date,license_name&limit=250");
      osCache = (await r.json()).items.filter((i) => i.book_state === "live" && i.high_resolution_pdf_url);
      osCache.sort((a, b) => a.title.localeCompare(b.title));
    }
    return osCache;
  }
  const shortLicense = (n) => !/creative commons/i.test(n || "") ? (n || "") :
    ["CC BY", /noncommercial/i.test(n) && "NC", /sharealike/i.test(n) && "SA", /noderivatives/i.test(n) && "ND"].filter(Boolean).join("-");
  async function osSearch(query, subject) {
    const words = (query || "").toLowerCase().split(/\s+/).filter(Boolean);
    const owned = load().map((b) => b.workKey);
    const items = (await osBooks()).filter((b) => {
      const subs = (b.book_subjects || []).map((x) => x.subject_name);
      const hay = `${b.title} ${(b.authors || []).map((a) => a.value.name).join(" ")} ${subs.join(" ")}`.toLowerCase();
      return words.every((w) => hay.includes(w)) && (words.length || !subject || subs.some((x) => x.toLowerCase().includes(subject)));
    }).map((b) => ({
      key: `openstax:${b.meta.slug}`, title: b.title, authors: (b.authors || []).map((a) => a.value.name),
      coverId: null, coverUrl: b.cover_url, rating: null, ratingCount: null, year: +String(b.publish_date || "").slice(0, 4) || null,
      subjects: (b.book_subjects || []).map((x) => x.subject_name), ia: [], lendingId: null,
      owned: owned.includes(`openstax:${b.meta.slug}`), collection: "openstax", license: shortLicense(b.license_name),
    }));
    return { total: items.length, page: 1, pageSize: items.length, items, restricted: null };
  }

  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args) => {
        if (!commands[cmd]) throw `preview: no command ${cmd}`;
        return commands[cmd](args || {});
      },
      convertFileSrc: (p) => p,
    },
    event: {
      listen: async (ev, f) => { (handlers[ev] = handlers[ev] || []).push(f); return () => {}; },
    },
    dialog: {
      open: async () => { alert("Importing PDFs needs the desktop app."); return null; },
      ask: async (msg) => confirm(msg),
    },
    opener: {
      openUrl: async (u) => window.open(u, "_blank"),
      openPath: async () => alert("Opening files needs the desktop app."),
      revealItemInDir: async () => alert("Showing files needs the desktop app."),
    },
  };
})();
