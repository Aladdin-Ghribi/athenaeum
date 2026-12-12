//! The user's own shelves: a JSON index plus a folder of PDFs and covers.
//!
//! Layout inside the app data directory:
//!   library.json      index of every book
//!   books/<id>.pdf    the stored PDF (imports are copied here)
//!   covers/<id>.jpg   cached cover art (open-market books only)

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub rating: Option<f32>,
    #[serde(default)]
    pub rating_count: Option<u32>,
    #[serde(default)]
    pub year: Option<i32>,
    /// File name inside `covers/`.
    #[serde(default)]
    pub cover: Option<String>,
    /// File name inside `books/`.
    pub file: String,
    #[serde(default)]
    pub size: u64,
    /// "import" or "openlibrary".
    pub source: String,
    #[serde(default)]
    pub work_key: Option<String>,
    /// "Public domain", "CC BY", … for downloaded books.
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    /// True while the title is still the one guessed at import; an online
    /// lookup may then replace it with the catalogue's proper title.
    /// Books saved before this field existed count as guessed.
    #[serde(default = "yes")]
    pub auto_title: bool,
    /// Reading position (1-based) and length, saved by the reader.
    #[serde(default)]
    pub last_page: Option<u32>,
    #[serde(default)]
    pub page_count: Option<u32>,
    pub added_at: i64,
    #[serde(default)]
    pub last_opened: Option<i64>,

    // Absolute paths, filled in when the list is sent to the UI; never stored.
    #[serde(default, skip_deserializing)]
    pub file_path: String,
    #[serde(default, skip_deserializing)]
    pub cover_path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookPatch {
    pub title: Option<String>,
    pub authors: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub favorite: Option<bool>,
    pub last_page: Option<u32>,
    pub page_count: Option<u32>,
}

/// Details found online for an imported book. Only empty fields are filled,
/// so nothing the user typed is ever overwritten.
#[derive(Debug, Default)]
pub struct Enrichment {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub tags: Vec<String>,
    pub description: Option<String>,
    pub rating: Option<f32>,
    pub rating_count: Option<u32>,
    pub year: Option<i32>,
    pub cover: Option<String>,
    pub work_key: Option<String>,
}

pub struct Library {
    root: PathBuf,
    books: Mutex<Vec<Book>>,
}

fn yes() -> bool {
    true
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn unique_suffix() -> String {
    let n = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", n)
}

impl Library {
    pub fn open(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join("books"))?;
        std::fs::create_dir_all(root.join("covers"))?;
        let index = root.join("library.json");
        let books = if index.exists() {
            let raw = std::fs::read_to_string(&index)?;
            serde_json::from_str(&raw).unwrap_or_else(|e| {
                // Keep the damaged file instead of silently overwriting it.
                let _ = std::fs::copy(&index, root.join("library.broken.json"));
                eprintln!("library.json unreadable ({e}); starting empty");
                Vec::new()
            })
        } else {
            Vec::new()
        };
        Ok(Self { root, books: Mutex::new(books) })
    }

    pub fn books_dir(&self) -> PathBuf {
        self.root.join("books")
    }

    pub fn covers_dir(&self) -> PathBuf {
        self.root.join("covers")
    }

    fn with_paths(&self, mut b: Book) -> Book {
        b.file_path = self.books_dir().join(&b.file).to_string_lossy().into_owned();
        b.cover_path = b
            .cover
            .as_ref()
            .map(|c| self.covers_dir().join(c).to_string_lossy().into_owned());
        b
    }

    /// Writes the index to a temp file, then renames it over the old one.
    fn save(&self, books: &[Book]) -> Result<()> {
        let tmp = self.root.join("library.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(books)?)?;
        std::fs::rename(&tmp, self.root.join("library.json"))?;
        Ok(())
    }

    pub fn list(&self) -> Vec<Book> {
        let books = self.books.lock().unwrap();
        books.iter().cloned().map(|b| self.with_paths(b)).collect()
    }

    pub fn has_work(&self, work_key: &str) -> bool {
        self.books
            .lock()
            .unwrap()
            .iter()
            .any(|b| b.work_key.as_deref() == Some(work_key))
    }

    pub fn owned_work_keys(&self) -> Vec<String> {
        self.books
            .lock()
            .unwrap()
            .iter()
            .filter_map(|b| b.work_key.clone())
            .collect()
    }

    pub fn insert(&self, book: Book) -> Result<Book> {
        let mut books = self.books.lock().unwrap();
        books.push(book.clone());
        self.save(&books)?;
        Ok(self.with_paths(book))
    }

    /// Copies a PDF from anywhere on disk into the library folder.
    pub fn import(&self, src: &Path) -> Result<Book> {
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if ext.as_deref() != Some("pdf") {
            return Err(Error::msg(format!("{} is not a PDF", src.display())));
        }
        let mut head = [0u8; 5];
        {
            use std::io::Read;
            let mut f = std::fs::File::open(src)?;
            let n = f.read(&mut head)?;
            if n < 5 || &head != b"%PDF-" {
                return Err(Error::msg(format!("{} does not look like a PDF", src.display())));
            }
        }
        let id = format!("local-{}", unique_suffix());
        let file = format!("{id}.pdf");
        let size = std::fs::copy(src, self.books_dir().join(&file))?;
        // Prefer the title/author stored inside the PDF; fall back to the file name.
        let meta = crate::pdfmeta::read(&self.books_dir().join(&file));
        let title = meta.title.unwrap_or_else(|| {
            src.file_stem()
                .and_then(|s| s.to_str())
                .map(tidy_title)
                .unwrap_or_else(|| "Untitled".into())
        });
        let authors = meta
            .author
            .map(|a| clean_list(a.split([';', '&']).map(String::from).collect()))
            .unwrap_or_default();
        let book = Book {
            id,
            title,
            authors,
            tags: vec![],
            description: None,
            rating: None,
            rating_count: None,
            year: None,
            cover: None,
            file,
            size,
            source: "import".into(),
            work_key: None,
            license: None,
            favorite: false,
            auto_title: true,
            last_page: None,
            page_count: None,
            added_at: now(),
            last_opened: None,
            file_path: String::new(),
            cover_path: None,
        };
        self.insert(book)
    }

    pub fn update(&self, id: &str, patch: BookPatch) -> Result<Book> {
        let mut books = self.books.lock().unwrap();
        let b = books
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| Error::msg("book not found"))?;
        if let Some(t) = patch.title {
            let t = t.trim();
            if !t.is_empty() && t != b.title {
                b.title = t.to_string();
                b.auto_title = false;
            }
        }
        if let Some(n) = patch.page_count.filter(|&n| n > 0) {
            b.page_count = Some(n);
        }
        if let Some(p) = patch.last_page.filter(|&p| p > 0) {
            b.last_page = Some(b.page_count.map_or(p, |n| p.min(n)));
        }
        if let Some(a) = patch.authors {
            b.authors = clean_list(a);
        }
        if let Some(t) = patch.tags {
            b.tags = clean_list(t);
        }
        if let Some(d) = patch.description {
            let d = d.trim();
            b.description = (!d.is_empty()).then(|| d.to_string());
        }
        if let Some(f) = patch.favorite {
            b.favorite = f;
        }
        let out = b.clone();
        self.save(&books)?;
        Ok(self.with_paths(out))
    }

    pub fn get(&self, id: &str) -> Option<Book> {
        self.books.lock().unwrap().iter().find(|b| b.id == id).cloned()
    }

    pub fn enrich(&self, id: &str, e: Enrichment) -> Result<Book> {
        let mut books = self.books.lock().unwrap();
        let b = books
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or_else(|| Error::msg("book not found"))?;
        if let Some(t) = e.title.filter(|_| b.auto_title) {
            b.title = t;
        }
        if b.authors.is_empty() {
            b.authors = e.authors;
        }
        if b.tags.is_empty() {
            b.tags = e.tags;
        }
        if b.description.is_none() {
            b.description = e.description;
        }
        if b.rating.is_none() {
            b.rating = e.rating;
            b.rating_count = e.rating_count;
        }
        if b.year.is_none() {
            b.year = e.year;
        }
        if b.cover.is_none() {
            b.cover = e.cover;
        }
        if b.work_key.is_none() {
            b.work_key = e.work_key;
        }
        let out = b.clone();
        self.save(&books)?;
        Ok(self.with_paths(out))
    }

    pub fn touch(&self, id: &str) -> Result<()> {
        let mut books = self.books.lock().unwrap();
        if let Some(b) = books.iter_mut().find(|b| b.id == id) {
            b.last_opened = Some(now());
            self.save(&books)?;
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let mut books = self.books.lock().unwrap();
        let pos = books
            .iter()
            .position(|b| b.id == id)
            .ok_or_else(|| Error::msg("book not found"))?;
        let b = books.remove(pos);
        self.save(&books)?;
        let _ = std::fs::remove_file(self.books_dir().join(&b.file));
        if let Some(c) = b.cover {
            let _ = std::fs::remove_file(self.covers_dir().join(c));
        }
        Ok(())
    }
}

fn clean_list(v: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v {
        let s = s.trim().to_string();
        if !s.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    }
    out
}

/// "the_great-gatsby_(z-lib.org)_ocr" -> "The Great Gatsby";
/// "01_11_2020_203418Zero To One" -> "Zero To One"
pub(crate) fn tidy_title(stem: &str) -> String {
    let mut spaced = String::with_capacity(stem.len() + 8);
    let mut prev: Option<char> = None;
    for c in stem.chars() {
        let c = if matches!(c, '_' | '-' | '.' | '(' | ')' | '[' | ']' | '{' | '}') { ' ' } else { c };
        // Split a number glued to a word: "203418Zero" -> "203418 Zero".
        if prev.is_some_and(|p| p.is_ascii_digit()) && c.is_alphabetic() {
            spaced.push(' ');
        }
        spaced.push(c);
        prev = Some(c);
    }
    let spaced = drop_leading_numbers(&spaced);
    const NOISE: [&str; 14] = [
        "ocr", "pdf", "ebook", "epub", "scan", "scanned", "retail", "final", "copy", "www", "com", "org", "lib", "z",
    ];
    let words: Vec<String> = spaced
        .split_whitespace()
        .filter(|w| !NOISE.contains(&w.to_lowercase().as_str()))
        .filter(|w| !(w.len() == 4 && w.starts_with(['1', '2']) && w.bytes().all(|b| b.is_ascii_digit())))
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect();
    if !words.is_empty() {
        return words.join(" ");
    }
    // Everything looked like noise (e.g. "1984.pdf"): keep the raw words.
    let raw: Vec<&str> = spaced.split_whitespace().collect();
    if raw.is_empty() { "Untitled".into() } else { raw.join(" ") }
}

/// Drops a run of numbers at the start (dates, timestamps, scan ids) when real
/// words follow: "01 11 2020 203418 Zero To One" -> "Zero To One".
fn drop_leading_numbers(s: &str) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    let first_word = words.iter().position(|w| !w.bytes().all(|b| b.is_ascii_digit()));
    match first_word {
        Some(i) if i > 0 && words.len() - i >= 1 && words[..i].iter().map(|w| w.len()).sum::<usize>() >= 4 => {
            words[i..].join(" ")
        }
        _ => words.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_from_file_names() {
        assert_eq!(tidy_title("01_11_2020_203418Zero To One"), "Zero To One");
        assert_eq!(tidy_title("1984"), "1984");
        assert_eq!(tidy_title("12 Rules for Life"), "12 Rules For Life");
        assert_eq!(tidy_title("the_great-gatsby"), "The Great Gatsby");
        assert_eq!(tidy_title("Clean.Code_2008_ocr"), "Clean Code");
        assert_eq!(tidy_title("__"), "Untitled");
        assert_eq!(tidy_title("1984"), "1984");
    }
}
