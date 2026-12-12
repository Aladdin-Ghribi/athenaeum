# Athenaeum

A small, fast personal library for PDF books, written in Rust with [Tauri 2](https://tauri.app).

- **My Shelves**: your own books. Add PDFs (button or drag-and-drop) and Athenaeum copies them into its library folder. Each book gets a catalogue card where you can edit the title, authors, tags and description, and mark favourites.
- **Automatic details for your own PDFs**: on import, Athenaeum reads the title and author stored inside the PDF (or cleans up the file name, dropping timestamps and junk like `_ocr`). It then finds the book on Open Library and fills in the cover, description, subjects, first-published year and rating. It only fills fields that are empty, so your own edits are never overwritten. If the guess was wrong, fix the title or author and press **Look up details**.
- **A reader that feels like a book**: pages turn instead of scroll. It shows two-page spreads with the cover alone on the right, like a printed book, or a single page on narrow screens. A leaf flips over the spine when you turn. Turn pages with ← → / Space / PgUp PgDn, by clicking either side, with the mouse wheel, or by swiping on touch screens. There is a contents drawer built from the PDF's outline (T), a page slider, white / sepia / night paper, zoom and full screen (F). **Select any word or phrase** and a small panel appears beside it with the Arabic translation, plus other senses for single words and a Copy button (Esc closes it). Selecting never turns the page. Athenaeum remembers where you stopped: shelf covers show a progress line and the card offers **Continue · p. N**.
- **The Stacks**: an open-market catalogue in three collections, all legal:
  - **Public domain**: about 2 million books from [Open Library](https://openlibrary.org) marked `ebook_access:public` (including 400,000+ first published after 1930), sorted into subject drawers. One click on the brass button downloads the PDF from the [Internet Archive](https://archive.org) straight onto your shelves.
  - **Open textbooks**: the 84 current peer-reviewed textbooks from [OpenStax](https://openstax.org), published under Creative Commons licences. Each book's licence is shown on its card.
  - **Lending library**: modern, in-copyright books (for example *Rich Dad Poor Dad*). Open Library lends these for free; **Borrow & read online** opens them in your browser with a free Open Library account. They are never downloaded.

  Click any cover to see its description, subjects, licence and global rating. If you search for a book that is still under copyright, Athenaeum says so and, when it can, offers the lending-library copy.

No API keys are needed. An account is only needed for borrowing, and that happens on openlibrary.org, not in the app.

> **Why not the Internet Archive's "Creative Commons" texts?** The licence on those items is whatever the uploader typed and is not checked. A sample of the most-downloaded ones included obviously pirated books and comics. Athenaeum only uses sources where the licence comes from the publisher or the catalogue itself.

## Stack

| Part | Choice | Why |
| --- | --- | --- |
| Core | Rust + Tauri 2 | Native binary of a few MB using the OS webview, low RAM, and the same code targets Windows, macOS, Linux and iPadOS |
| HTTP | `reqwest` (native TLS) + `tokio` | Streams downloads to disk with progress events |
| Storage | `library.json` + plain files | Easy to back up; the index is written atomically |
| UI | Vanilla HTML/CSS/JS in `ui/` | No bundler and no framework; it loads instantly |
| PDF rendering | [pdf.js](https://mozilla.github.io/pdf.js/) 6.5, vendored in `ui/vendor/pdfjs/` | Renders pages to canvas for the page-turning reader; works offline |

```
src-tauri/src/
  lib.rs       Tauri commands and app setup
  library.rs   local shelves: index, import, edit, delete
  catalog.rs   search across collections, work details, Internet Archive PDF lookup, downloads
  openstax.rs  OpenStax textbook catalogue (fetched once, cached)
  pdfmeta.rs   reads title/author from a PDF's Info dictionary and XMP
  translate.rs English -> Arabic lookup for selected text (MyMemory API, cached)
  error.rs     error type returned to the UI
ui/
  index.html, styles.css, app.js
  reader.js    the page-turning reader (pdf.js), with an invisible text layer for selection
  translate-panel.js  the floating Arabic translation panel
  vendor/pdfjs pdf.js build (Apache-2.0); its scripting engine is left out on purpose
  dev-mock.js  stands in for the Rust side when the UI is opened in a plain browser
```

Your library lives in the app data folder: `%APPDATA%\app.athenaeum.library` on Windows and `~/Library/Application Support/app.athenaeum.library` on macOS. It holds `library.json`, `books/` and `covers/`. The **Library folder** button opens it.

## Running it

Prerequisites: [Rust](https://rustup.rs) and Node.js (Node is only used to run the Tauri CLI).
On Windows you also need the **Visual Studio C++ Build Tools** with the Windows SDK (the "Desktop development with C++" workload). WebView2 already ships with Windows 11.

```sh
npx @tauri-apps/cli@2 dev      # run in development
npx @tauri-apps/cli@2 build    # optimised build and installer in src-tauri/target/release/bundle
```

Or, from `src-tauri/`, run `cargo run` (debug) or `cargo run --release`.

### Working on the UI without compiling

Serve `ui/` on localhost only, for example `python -m http.server 5179 --bind 127.0.0.1 --directory ui`, and open it in a browser. `dev-mock.js` replaces the Rust commands: the catalogue is fetched live from Open Library and downloads are simulated.

## iPad

Tauri 2 supports iOS, and the UI is already responsive and touch-aware (brass download buttons stay visible without hover; the sidebar becomes a scrolling strip). Building for iPad **requires a Mac with Xcode**:

```sh
npx @tauri-apps/cli@2 ios init
npx @tauri-apps/cli@2 ios dev        # simulator or a connected iPad
```

PDFs open in the system webview's PDF viewer on every platform. A paginated, book-style reader (for example built on pdf.js) is the natural next step for iPad.

## Security

Athenaeum treats everything from the internet as untrusted, including Open Library and the Internet Archive.

- **No open ports.** The app runs no web server and listens on no network port. The window talks to Rust through Tauri's in-process IPC, so there is nothing on your network to attack. (The optional UI preview server in "Working on the UI" binds to `127.0.0.1` only.)
- **No accounts or secrets.** Athenaeum never signs in to any service and stores no passwords or tokens, so a data breach at a source site exposes nothing of yours.
- **HTTPS only, trusted hosts only.** Plain HTTP is refused. Redirects are followed only to `openlibrary.org`, `archive.org` and `openstax.org` hosts (5 at most). A redirect anywhere else aborts the request.
- **Strict input validation.** Work keys must match `/works/OL<digits>W`, OpenStax slugs `[a-z0-9-]`, and archive ids may only contain `[A-Za-z0-9._-]`. Download URLs are never taken from the UI; they are looked up again on the Rust side. Every file name is derived from these, so a hostile response cannot write outside the library folder (no `../` tricks). Unit tests cover these rules (`cargo test`).
- **Finding a PDF.** Open Library lists the Internet Archive editions of a work, but often only lending-locked scans. If none of those has a free PDF, Athenaeum searches the Archive by title and author and accepts only close matches (every word of the title, no long extra titles, and the creator must be one of the book's authors). Only unrestricted items are used, and the identifier is validated like any other before a URL is built from it.
- **Files are checked, never executed.** A download must start with `%PDF` or it is discarded. Covers must be real JPEG/PNG images. PDFs are capped at 600 MB and covers at 8 MB, and partial files are deleted on failure.
- **Mark of the Web.** On Windows, downloaded PDFs get the same `Zone.Identifier` tag a browser adds, so Windows Defender and SmartScreen treat them as internet files.
- **Translation privacy.** Selecting text sends *only those words* to `api.mymemory.translated.net` over HTTPS, made by the Rust side (the UI cannot reach the network). No book title, file name, e-mail or identifier is sent, redirects are refused, selections are capped at 500 characters and answers are size-limited. Nothing is sent until you select something, and repeated words come from an in-memory cache. The free anonymous quota is about 5,000 characters a day; when it runs out the panel says so. It is a machine/crowd-sourced translation, so treat archaic words (*anon*, *wot*) as hints, not gospel.
- **Inert PDFs.** The reader renders pages with pdf.js in a web worker, with `eval` disabled. JavaScript inside PDFs never runs (the QuickJS scripting engine is not shipped), XFA forms are off, and links inside pages are not clickable. pdf.js is bundled with the app, so nothing is loaded from a CDN. Reading a PDF's title and author on import is a bounded byte scan in Rust (first and last 2 MB) with no PDF parser. All titles and descriptions are HTML-escaped before display.
- **Lending books are never downloaded.** Borrowing opens openlibrary.org in your browser, so sign-in never happens inside the app. The backend also refuses to download any access-restricted (lending) item.
- **Strict Content Security Policy.** No inline or remote scripts, no plugins and no form submissions. The only relaxation is `wasm-unsafe-eval`, which lets pdf.js run its own bundled WebAssembly image decoders. Images are allowed only from the library folder, Open Library / Internet Archive and OpenStax.
- **Least-privilege permissions.** The window can only read the library's `books/` and `covers/` folders and open `openlibrary.org` / `openstax.org` links. Its only window permission is toggling full screen. Nothing else on disk is reachable from the UI.

Keep Windows Defender (or your antivirus) on. It scans each PDF as it is written to disk.

## Credits

Catalogue data and covers come from [Open Library](https://openlibrary.org/developers/api) and PDFs from the [Internet Archive](https://archive.org). Imported books are matched against Open Library's search API. PDF rendering uses [pdf.js](https://github.com/mozilla/pdf.js) (Apache License 2.0, see `ui/vendor/pdfjs/LICENSE`). Open textbooks come from [OpenStax](https://openstax.org). Arabic translations come from [MyMemory](https://mymemory.translated.net). Please respect their [usage guidelines](https://openlibrary.org/developers/api): Athenaeum sends an identifying User-Agent and only requests what you browse or download.

## License

MIT
