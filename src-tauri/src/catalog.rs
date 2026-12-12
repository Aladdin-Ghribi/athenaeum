//! The open market. Three collections, all legal:
//!   public   Open Library titles marked `ebook_access:public`; the PDF comes
//!            from the Internet Archive
//!   lending  Open Library's lending library (borrow and read online only;
//!            never downloaded)
//!   openstax CC-licensed textbooks published by OpenStax (see openstax.rs)

use std::time::Duration;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::error::{Error, Result};
use crate::library::{now, Book, Enrichment, Library};
use crate::openstax;

const SEARCH_URL: &str = "https://openlibrary.org/search.json";
const PAGE_SIZE: u32 = 36;
const MAX_CANDIDATES: usize = 6;
/// Refuse PDFs larger than this; protects the disk from a hostile or broken server.
const MAX_PDF_BYTES: u64 = 600 * 1024 * 1024;
const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

// ---- Security: everything below treats network data as untrusted. ---------

/// The only hosts the app will ever talk to, including after redirects.
fn trusted_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else { return false };
    let host = host.to_ascii_lowercase();
    ["openlibrary.org", "archive.org", "openstax.org"]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Open Library work keys look like `/works/OL12345W`. Anything else is rejected,
/// which also guarantees the file names derived from them cannot escape the
/// library folder (no `..`, slashes or drive letters).
pub fn valid_work_key(key: &str) -> bool {
    key.strip_prefix("/works/OL")
        .and_then(|r| r.strip_suffix('W'))
        .map(|digits| !digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(false)
}

/// Internet Archive identifiers: letters, digits, `.`, `-`, `_` only.
fn valid_ia_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 100
        && !id.starts_with('.')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("Athenaeum/", env!("CARGO_PKG_VERSION"), " (desktop library app)"))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !trusted_host(attempt.url()) {
                attempt.error("redirect to an untrusted host was blocked")
            } else {
                attempt.follow()
            }
        }))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .expect("http client")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub key: String,
    pub title: String,
    pub authors: Vec<String>,
    pub cover_id: Option<u64>,
    pub rating: Option<f32>,
    pub rating_count: Option<u32>,
    pub year: Option<i32>,
    pub subjects: Vec<String>,
    pub ia: Vec<String>,
    pub lending_id: Option<String>,
    #[serde(default)]
    pub owned: bool,
    /// "public" | "lending" | "openstax"
    #[serde(default)]
    pub collection: String,
    #[serde(default)]
    pub license: Option<String>,
    /// Display-only cover for sources without Open Library cover ids.
    #[serde(default)]
    pub cover_url: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogPage {
    pub total: u64,
    pub page: u32,
    pub page_size: u32,
    pub items: Vec<CatalogItem>,
    /// Set when nothing free matched but the title exists under copyright.
    pub restricted: Option<RestrictedHit>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedHit {
    pub key: String,
    pub title: String,
    pub authors: Vec<String>,
    /// The lending library has a copy that can be borrowed and read online.
    pub borrowable: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkDetails {
    pub description: Option<String>,
    pub subjects: Vec<String>,
    pub first_sentence: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub key: String,
    /// "searching" | "downloading" | "done" | "failed"
    pub stage: &'static str,
    pub received: u64,
    pub total: Option<u64>,
    pub message: Option<String>,
}

fn str_list(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// Open Library text fields are either a string or `{ "value": "..." }`.
fn text_field(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("value").and_then(|x| x.as_str()).map(String::from),
        _ => None,
    }
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

/// Subjects are noisy ("Fiction, fantasy, general"); keep short, distinct ones.
fn tidy_subjects(raw: Vec<String>, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in raw {
        let s = s.trim();
        if s.len() < 3 || s.len() > 32 || s.contains("--") || s.contains('(') {
            continue;
        }
        if s.split(',').count() > 2 {
            continue;
        }
        let lower = s.to_lowercase();
        if lower.starts_with("accessible book")
            || lower.starts_with("protected daisy")
            || lower.starts_with("in library")
            || lower.starts_with("lending library")
            || lower.starts_with("open library")
            || lower.starts_with("internet archive")
            || lower.starts_with("long now")
            || lower.starts_with("nyt:")
        {
            continue;
        }
        if !out.iter().any(|o| o.eq_ignore_ascii_case(s)) {
            out.push(s.to_string());
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

pub async fn search(
    http: &reqwest::Client,
    lib: &Library,
    os_cache: &openstax::Cache,
    collection: Option<String>,
    subject: Option<String>,
    query: Option<String>,
    sort: Option<String>,
    page: u32,
) -> Result<CatalogPage> {
    // Search words MUST come first: Open Library's parser drops free text that
    // follows a `field:value` filter when no other filter is present.
    let text = query.as_deref().map(clean_query).unwrap_or_default();
    let collection = match collection.as_deref() {
        Some("lending") => "lending",
        Some("openstax") => return openstax_search(http, lib, os_cache, &text, subject).await,
        _ => "public",
    };
    let access = if collection == "lending" { "borrowable" } else { "public" };
    let mut q = text.clone();
    q.push_str(&format!(" ebook_access:{access}"));
    // A typed search covers every subject; the drawers only browse.
    if text.is_empty() {
        if let Some(s) = subject.as_deref().map(clean_query).filter(|s| !s.is_empty()) {
            q.push_str(&format!(" subject:\"{s}\""));
        }
    }
    let q = q.trim().to_string();
    let page = page.max(1);
    let mut params: Vec<(&str, String)> = vec![
        ("q", q),
        ("page", page.to_string()),
        ("limit", PAGE_SIZE.to_string()),
        (
            "fields",
            "key,title,author_name,cover_i,ratings_average,ratings_count,first_publish_year,subject,ia,lending_identifier_s".into(),
        ),
    ];
    if let Some(s) = sort.filter(|s| matches!(s.as_str(), "rating" | "new" | "old" | "editions")) {
        params.push(("sort", s));
    }

    let body: Value = http
        .get(SEARCH_URL)
        .query(&params)
        .timeout(Duration::from_secs(25))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let owned = lib.owned_work_keys();
    let items = body["docs"]
        .as_array()
        .map(|docs| {
            docs.iter()
                .filter_map(|d| {
                    let key = d["key"].as_str().filter(|k| valid_work_key(k))?.to_string();
                    let count = d["ratings_count"].as_u64().map(|n| n as u32);
                    Some(CatalogItem {
                        owned: owned.contains(&key),
                        title: d["title"].as_str().unwrap_or("Untitled").to_string(),
                        authors: str_list(&d["author_name"]),
                        cover_id: d["cover_i"].as_u64().filter(|&c| c > 0),
                        rating: d["ratings_average"]
                            .as_f64()
                            .map(|r| r as f32)
                            .filter(|_| count.unwrap_or(0) > 0),
                        rating_count: count,
                        year: d["first_publish_year"].as_i64().map(|y| y as i32),
                        subjects: tidy_subjects(str_list(&d["subject"]), 8),
                        ia: str_list(&d["ia"]).into_iter().filter(|i| valid_ia_id(i)).collect(),
                        lending_id: d["lending_identifier_s"].as_str().filter(|i| valid_ia_id(i)).map(String::from),
                        collection: collection.to_string(),
                        license: (collection == "public").then(|| "Public domain".to_string()),
                        cover_url: None,
                        key,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let total = body["numFound"].as_u64().unwrap_or(0);

    // Nothing free matched: find out whether the book exists but is still
    // under copyright, so the UI can say so instead of "not found".
    let mut restricted = None;
    if total == 0 && !text.is_empty() && collection == "public" {
        let probe: Option<Value> = async {
            http.get(SEARCH_URL)
                .query(&[("q", text.as_str()), ("limit", "1"), ("fields", "key,title,author_name,ebook_access")])
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()
        }
        .await;
        if let Some(p) = probe.filter(|p| p["numFound"].as_u64().unwrap_or(0) > 0) {
            let d = &p["docs"][0];
            restricted = d["key"].as_str().filter(|k| valid_work_key(k)).map(|k| RestrictedHit {
                key: k.to_string(),
                title: d["title"].as_str().unwrap_or("Untitled").to_string(),
                authors: str_list(&d["author_name"]),
                borrowable: d["ebook_access"].as_str() == Some("borrowable"),
            });
        }
    }

    Ok(CatalogPage { total, page, page_size: PAGE_SIZE, items, restricted })
}

/// OpenStax is small, so it is filtered locally: words match title, author or
/// subject; a drawer matches the book's subject name.
async fn openstax_search(
    http: &reqwest::Client,
    lib: &Library,
    cache: &openstax::Cache,
    text: &str,
    subject: Option<String>,
) -> Result<CatalogPage> {
    let books = openstax::books(http, cache).await?;
    let owned = lib.owned_work_keys();
    let words: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
    let subject = subject.map(|s| s.to_lowercase()).filter(|s| !s.is_empty() && text.is_empty());
    let items: Vec<CatalogItem> = books
        .iter()
        .filter(|b| {
            let hay = format!("{} {} {}", b.title, b.authors.join(" "), b.subjects.join(" ")).to_lowercase();
            words.iter().all(|w| hay.contains(w))
                && subject.as_ref().map_or(true, |s| b.subjects.iter().any(|x| x.to_lowercase().contains(s.as_str())))
        })
        .map(|b| CatalogItem {
            key: b.key(),
            owned: owned.contains(&b.key()),
            title: b.title.clone(),
            authors: b.authors.clone(),
            cover_id: None,
            rating: None,
            rating_count: None,
            year: b.year,
            subjects: b.subjects.clone(),
            ia: vec![],
            lending_id: None,
            collection: "openstax".into(),
            license: Some(openstax::short_license(&b.license)),
            cover_url: b.cover_url.clone(),
        })
        .collect();
    Ok(CatalogPage { total: items.len() as u64, page: 1, page_size: items.len() as u32, items, restricted: None })
}

/// Keeps letters, digits and simple punctuation. Strips Open Library query
/// syntax (`:` `"` `(` `*` …) so typed text is always plain words.
fn clean_query(s: &str) -> String {
    let kept: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '\'' | '-' | '.' | ',' | '&') { c } else { ' ' })
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect()
}

pub async fn details(http: &reqwest::Client, os_cache: &openstax::Cache, work_key: &str) -> Result<WorkDetails> {
    if openstax::slug_from_key(work_key).is_some() {
        let b = openstax::find(http, os_cache, work_key).await?;
        return Ok(WorkDetails { description: b.description, subjects: b.subjects, first_sentence: None });
    }
    if !valid_work_key(work_key) {
        return Err(Error::msg("invalid work key"));
    }
    let v: Value = http
        .get(format!("https://openlibrary.org{work_key}.json"))
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(WorkDetails {
        description: text_field(v.get("description")).map(strip_source_notes),
        subjects: tidy_subjects(str_list(&v["subjects"]), 16),
        first_sentence: text_field(v.get("first_sentence")),
    })
}

/// Descriptions often end in a "----------\nAlso contained in:" link list.
fn strip_source_notes(s: String) -> String {
    let cut = s.find("\n----").or_else(|| s.find("([source]")).unwrap_or(s.len());
    s[..cut].trim().to_string()
}

/// Order the Internet Archive ids most likely to hold a scanned PDF first and
/// drop the ones that never do (LibriVox audio, Gutenberg plain-text mirrors).
fn candidate_ids(item: &CatalogItem) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let all = item.lending_id.iter().chain(item.ia.iter());
    for id in all {
        let l = id.to_lowercase();
        if !valid_ia_id(id) || l.contains("librivox") || l.ends_with("gut") || l.starts_with("isbn_") {
            continue;
        }
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids.truncate(MAX_CANDIDATES);
    ids
}

/// Every word of our title appears in theirs and they add at most a short
/// subtitle ("The Worm Ouroboros: a romance"). Stricter than `title_score`.
fn strict_title_match(ours: &str, theirs: &str) -> bool {
    let a = title_words(ours);
    let b = title_words(theirs);
    !a.is_empty() && a.iter().all(|w| b.contains(w)) && b.len() <= a.len() + 4
}

/// The archive's creator field ("Le Fanu, Joseph Sheridan") names one of our authors.
fn creator_matches(authors: &[String], creator: &str) -> bool {
    let words = title_words(creator);
    authors.iter().any(|a| {
        let s = surname(a);
        !s.is_empty() && title_words(&s).iter().all(|w| words.contains(w))
    })
}

/// Searches the Internet Archive for unrestricted texts with the same title and
/// author, most-downloaded first. Returns validated identifiers only.
async fn search_archive(http: &reqwest::Client, item: &CatalogItem) -> Result<Vec<String>> {
    let title = clean_query(&item.title);
    if title_words(&title).is_empty() {
        return Ok(vec![]);
    }
    let q = format!("title:(\"{title}\") AND mediatype:texts AND -access-restricted-item:true");
    let v: Value = http
        .get("https://archive.org/advancedsearch.php")
        .query(&[
            ("q", q.as_str()),
            ("fl[]", "identifier"),
            ("fl[]", "title"),
            ("fl[]", "creator"),
            ("rows", "15"),
            ("sort[]", "downloads desc"),
            ("output", "json"),
        ])
        .timeout(Duration::from_secs(25))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut ids = Vec::new();
    for d in v["response"]["docs"].as_array().into_iter().flatten() {
        let id = d["identifier"].as_str().unwrap_or_default();
        let theirs = match &d["title"] {
            Value::String(t) => t.clone(),
            Value::Array(a) => a.first().and_then(|t| t.as_str()).unwrap_or_default().to_string(),
            _ => String::new(),
        };
        let creator = match &d["creator"] {
            Value::String(c) => c.clone(),
            Value::Array(a) => a.iter().filter_map(|c| c.as_str()).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        };
        let l = id.to_lowercase();
        if !valid_ia_id(id) || l.contains("librivox") || l.ends_with("gut") || l.starts_with("isbn_") {
            continue;
        }
        if !strict_title_match(&item.title, &theirs) {
            continue;
        }
        // When the archive names a creator it must be one of ours.
        if !creator.is_empty() && !item.authors.is_empty() && !creator_matches(&item.authors, &creator) {
            continue;
        }
        ids.push(id.to_string());
        if ids.len() == 6 {
            break;
        }
    }
    Ok(ids)
}

/// Asks the Internet Archive which file of an item is a downloadable PDF.
async fn find_pdf(http: &reqwest::Client, id: &str) -> Result<Option<(String, Option<u64>)>> {
    let v: Value = http
        .get(format!("https://archive.org/metadata/{id}"))
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let meta = &v["metadata"];
    if meta["mediatype"].as_str() != Some("texts") {
        return Ok(None);
    }
    let restricted = match &meta["access-restricted-item"] {
        Value::Bool(b) => *b,
        Value::String(s) => s == "true",
        _ => false,
    };
    if restricted {
        return Ok(None);
    }
    let files = match v["files"].as_array() {
        Some(f) => f,
        None => return Ok(None),
    };
    let usable = |f: &&Value| {
        f["private"].as_str() != Some("true")
            && f["name"].as_str().map(|n| n.to_lowercase().ends_with(".pdf")).unwrap_or(false)
    };
    let pick = files
        .iter()
        .filter(usable)
        .find(|f| f["format"].as_str() == Some("Text PDF"))
        .or_else(|| files.iter().filter(usable).next());
    Ok(pick.map(|f| {
        let name = f["name"].as_str().unwrap_or_default();
        let size: Option<u64> = f["size"].as_str().and_then(|s| s.parse().ok());
        let url = format!(
            "https://archive.org/download/{}/{}",
            id,
            name.split('/').map(urlencode).collect::<Vec<_>>().join("/")
        );
        (url, size)
    }))
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn is_image(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF]) || b.starts_with(b"\x89PNG\r\n\x1a\n")
}

/// Tags a downloaded file with Windows' "Mark of the Web", exactly as a browser
/// does, so Windows Defender SmartScreen and other apps treat it as coming from
/// the internet. A no-op on other platforms.
fn mark_from_internet(path: &std::path::Path, url: &str) {
    #[cfg(windows)]
    {
        let ads = format!("{}:Zone.Identifier", path.display());
        let body = format!("[ZoneTransfer]\r\nZoneId=3\r\nHostUrl={url}\r\n");
        if let Err(e) = std::fs::write(ads, body) {
            eprintln!("could not mark {} as downloaded: {e}", path.display());
        }
    }
    #[cfg(not(windows))]
    let _ = (path, url);
}

fn emit(app: &AppHandle, p: Progress) {
    let _ = app.emit("download-progress", p);
}

/// Where a download comes from, decided per source before any bytes move.
struct Plan {
    id: String,
    url: String,
    expected: Option<u64>,
    cover_url: Option<String>,
    book: Book,
}

pub async fn download(
    app: &AppHandle,
    http: &reqwest::Client,
    lib: &Library,
    os_cache: &openstax::Cache,
    item: CatalogItem,
) -> Result<Book> {
    let key = item.key.clone();
    let progress = |stage, received, total, message: Option<String>| Progress {
        key: key.clone(),
        stage,
        received,
        total,
        message,
    };
    let fail = |msg: String| {
        emit(app, progress("failed", 0, None, Some(msg.clone())));
        Error::msg(msg)
    };

    // The item comes from the UI: re-validate everything that becomes a path
    // or URL, and never trust a download URL sent by the UI.
    let is_openstax = openstax::slug_from_key(&item.key).is_some();
    if !is_openstax && !valid_work_key(&item.key) {
        return Err(Error::msg("Invalid catalogue entry."));
    }
    if item.collection == "lending" {
        return Err(Error::msg("Lending-library books can only be borrowed and read online."));
    }
    if lib.has_work(&item.key) {
        return Err(Error::msg("This book is already on your shelves."));
    }
    emit(app, progress("searching", 0, None, None));

    let plan = if is_openstax {
        let b = openstax::find(http, os_cache, &item.key).await.map_err(|e| fail(e.to_string()))?;
        let id = format!("os-{}", b.slug);
        Plan {
            url: b.pdf_url.clone(),
            expected: None,
            cover_url: b.cover_url.clone(),
            book: blank_book(&id, &b.key(), "openstax", b.title.clone(), b.authors.clone(), b.subjects.clone(),
                b.description.clone(), None, None, b.year, Some(openstax::short_license(&b.license))),
            id,
        }
    } else {
        // Find an Internet Archive edition with a real, unrestricted PDF.
        let mut found = None;
        let mut network_trouble = false;
        let mut tried: Vec<String> = Vec::new();
        for id in candidate_ids(&item) {
            tried.push(id.clone());
            match find_pdf(http, &id).await {
                Ok(Some(hit)) => {
                    found = Some(hit);
                    break;
                }
                Ok(None) => continue,
                Err(e) => {
                    network_trouble = true;
                    eprintln!("metadata for {id} failed: {e}");
                }
            }
        }
        // Open Library often lists only lending-locked scans for a work, even
        // though a free copy exists elsewhere on the Archive. Search by title
        // and author, accepting only close matches.
        if found.is_none() {
            emit(app, progress("searching", 0, None, Some("Looking for another edition…".into())));
            match search_archive(http, &item).await {
                Ok(ids) => {
                    for id in ids.into_iter().filter(|i| !tried.contains(i)) {
                        match find_pdf(http, &id).await {
                            Ok(Some(hit)) => {
                                found = Some(hit);
                                break;
                            }
                            Ok(None) => {}
                            Err(e) => {
                                network_trouble = true;
                                eprintln!("metadata for {id} failed: {e}");
                            }
                        }
                    }
                }
                Err(e) => {
                    network_trouble = true;
                    eprintln!("archive search failed: {e}");
                }
            }
        }
        let (url, expected) = found.ok_or_else(|| {
            fail(if network_trouble {
                "Couldn't reach the Internet Archive just now. Check your connection and try again.".into()
            } else {
                "No free PDF of this title is on the Internet Archive. It may exist only as a lending copy or an e-book.".into()
            })
        })?;
        let id = format!("ol-{}", item.key.trim_start_matches("/works/"));
        let info = details(http, os_cache, &item.key).await.ok();
        let mut tags = item.subjects.clone();
        for s in info.iter().flat_map(|i| i.subjects.iter()) {
            if tags.len() >= 12 {
                break;
            }
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(s)) {
                tags.push(s.clone());
            }
        }
        Plan {
            url,
            expected,
            cover_url: item.cover_id.map(|c| format!("https://covers.openlibrary.org/b/id/{c}-L.jpg")),
            book: blank_book(&id, &item.key, "openlibrary", item.title.clone(), item.authors.clone(), tags,
                info.and_then(|i| i.description), item.rating, item.rating_count, item.year, Some("Public domain".into())),
            id,
        }
    };

    // Stream to disk with the shared safety checks.
    let file = format!("{}.pdf", plan.id);
    let dest = lib.books_dir().join(&file);
    let part = lib.books_dir().join(format!("{file}.part"));
    let url = plan.url.clone();
    let result: Result<u64> = async {
        let resp = http.get(&url).send().await?.error_for_status()?;
        let total = resp.content_length().or(plan.expected);
        if total.map_or(false, |t| t > MAX_PDF_BYTES) {
            return Err(Error::msg("This PDF is larger than the 600 MB safety limit."));
        }
        let mut out = tokio::fs::File::create(&part).await?;
        let mut stream = resp.bytes_stream();
        let mut received: u64 = 0;
        let mut last_emit: u64 = 0;
        let mut first = true;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if first {
                first = false;
                if !chunk.starts_with(b"%PDF") {
                    return Err(Error::msg("The server returned something that is not a PDF."));
                }
            }
            received += chunk.len() as u64;
            if received > MAX_PDF_BYTES {
                return Err(Error::msg("Download exceeded the 600 MB safety limit and was stopped."));
            }
            out.write_all(&chunk).await?;
            if received - last_emit > 256 * 1024 {
                last_emit = received;
                emit(app, progress("downloading", received, total, None));
            }
        }
        out.flush().await?;
        drop(out);
        if received == 0 {
            return Err(Error::msg("The download was empty."));
        }
        tokio::fs::rename(&part, &dest).await?;
        mark_from_internet(&dest, &url);
        Ok(received)
    }
    .await;

    let size = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(fail(e.to_string()));
        }
    };

    // Cover art is optional. Only real JPEG/PNG files within the cap are kept
    // (SVG covers are skipped and the book gets a cloth binding instead).
    let cover = match plan.cover_url {
        Some(u) => save_cover(http, lib, &plan.id, &u).await,
        None => None,
    };

    let mut book = plan.book;
    book.file = file;
    book.size = size;
    book.cover = cover;
    let saved = lib.insert(book)?;
    emit(app, progress("done", size, Some(size), None));
    Ok(saved)
}

/// Downloads a cover into `covers/<id>.jpg`. Only real JPEG/PNG files within
/// the size cap are kept; anything else (SVG, HTML error pages) is ignored.
async fn save_cover(http: &reqwest::Client, lib: &Library, id: &str, url: &str) -> Option<String> {
    let resp = http.get(url).timeout(Duration::from_secs(20)).send().await.ok()?;
    if !resp.status().is_success() || resp.content_length().is_some_and(|n| n as usize > MAX_COVER_BYTES) {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.len() > MAX_COVER_BYTES || !is_image(&bytes) {
        return None;
    }
    let name = format!("{id}.jpg");
    tokio::fs::write(lib.covers_dir().join(&name), &bytes).await.ok()?;
    Some(name)
}

// ---- Details for imported books ---------------------------------------------

const STOPWORDS: [&str; 9] = ["the", "a", "an", "of", "and", "to", "in", "on", "for"];

fn title_words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOPWORDS.contains(w))
        .map(String::from)
        .collect()
}

/// How well a catalogue title matches ours, 0..1. The catalogue title must be
/// almost fully contained in ours (file names carry extra words like
/// "2nd edition"), and cover a fair share of ours.
fn title_score(ours: &str, theirs: &str) -> f32 {
    let a = title_words(ours);
    let b = title_words(theirs);
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = b.iter().filter(|w| a.contains(w)).count() as f32;
    let contained = shared / b.len() as f32;
    let coverage = shared / a.len() as f32;
    if contained < 0.75 || coverage < 0.4 {
        0.0
    } else {
        contained * 0.6 + coverage * 0.4
    }
}

fn surname(name: &str) -> String {
    // "Martin, Robert C." -> "martin"; "Robert C. Martin" -> "martin"
    let n = name.trim();
    let last = if let Some((l, _)) = n.split_once(',') { l } else { n.rsplit(' ').next().unwrap_or(n) };
    last.trim().trim_end_matches('.').to_lowercase()
}

/// Finds an imported book in Open Library and fills in whatever is missing:
/// cover, description, subjects, year and the global rating.
pub async fn lookup(http: &reqwest::Client, lib: &Library, os_cache: &openstax::Cache, id: &str) -> Result<Book> {
    let mut book = lib.get(id).ok_or_else(|| Error::msg("book not found"))?;
    if book.auto_title {
        // Titles guessed from file names may still carry timestamps and noise.
        book.title = crate::library::tidy_title(&book.title);
    }
    let title = clean_query(&book.title);
    if title_words(&title).is_empty() {
        return Err(Error::msg("The title is too short to look up. Edit it and try again."));
    }
    let author = book.authors.first().map(|a| clean_query(a)).filter(|a| !a.is_empty());

    let fields = "key,title,author_name,cover_i,first_publish_year,subject,ratings_average,ratings_count";
    let query = |with_author: bool| {
        let mut p: Vec<(&str, String)> =
            vec![("title", title.clone()), ("limit", "10".into()), ("fields", fields.into())];
        if with_author {
            if let Some(a) = &author {
                p.push(("author", a.clone()));
            }
        }
        p
    };
    let mut docs: Vec<Value> = Vec::new();
    for with_author in [true, false] {
        if !with_author && author.is_none() {
            break; // the first query was already title-only
        }
        let v: Value = http
            .get(SEARCH_URL)
            .query(&query(with_author))
            .timeout(Duration::from_secs(25))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        docs = v["docs"].as_array().cloned().unwrap_or_default();
        if !docs.is_empty() {
            break;
        }
    }

    let our_surnames: Vec<String> = book.authors.iter().map(|a| surname(a)).collect();
    let best = docs
        .iter()
        .filter(|d| d["key"].as_str().is_some_and(valid_work_key))
        .filter_map(|d| {
            let mut score = title_score(&book.title, d["title"].as_str().unwrap_or(""));
            if score == 0.0 {
                return None;
            }
            if !our_surnames.is_empty() {
                let theirs: Vec<String> = str_list(&d["author_name"]).iter().map(|a| surname(a)).collect();
                if theirs.iter().any(|s| our_surnames.contains(s)) {
                    score += 0.3;
                } else {
                    return None; // a different author means a different book
                }
            }
            let popularity = d["ratings_count"].as_u64().unwrap_or(0) as f32;
            Some((score + (popularity.ln_1p() / 100.0), d))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, d)| d.clone())
        .ok_or_else(|| Error::msg("No matching book was found online. Check the title and author, then try again."))?;

    let key = best["key"].as_str().unwrap_or_default().to_string();
    let info = details(http, os_cache, &key).await.ok();
    let mut tags = tidy_subjects(str_list(&best["subject"]), 8);
    for s in info.iter().flat_map(|i| i.subjects.iter()) {
        if tags.len() >= 12 {
            break;
        }
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(s)) {
            tags.push(s.clone());
        }
    }
    let cover = match best["cover_i"].as_u64().filter(|&c| c > 0) {
        Some(c) if book.cover.is_none() => {
            save_cover(http, lib, &book.id, &format!("https://covers.openlibrary.org/b/id/{c}-L.jpg")).await
        }
        _ => None,
    };
    let count = best["ratings_count"].as_u64().map(|n| n as u32).filter(|&n| n > 0);
    lib.enrich(
        id,
        Enrichment {
            title: best["title"].as_str().map(String::from),
            authors: str_list(&best["author_name"]).into_iter().take(4).collect(),
            tags,
            description: info.and_then(|i| i.description),
            rating: count.and(best["ratings_average"].as_f64().map(|r| r as f32)),
            rating_count: count,
            year: best["first_publish_year"].as_i64().map(|y| y as i32),
            cover,
            work_key: Some(key),
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn blank_book(
    id: &str,
    key: &str,
    source: &str,
    title: String,
    authors: Vec<String>,
    tags: Vec<String>,
    description: Option<String>,
    rating: Option<f32>,
    rating_count: Option<u32>,
    year: Option<i32>,
    license: Option<String>,
) -> Book {
    Book {
        id: id.to_string(),
        title,
        authors,
        tags,
        description,
        rating,
        rating_count,
        year,
        cover: None,
        file: String::new(),
        size: 0,
        source: source.to_string(),
        work_key: Some(key.to_string()),
        license,
        favorite: false,
        auto_title: false,
        last_page: None,
        page_count: None,
        added_at: now(),
        last_opened: None,
        file_path: String::new(),
        cover_path: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_keys() {
        assert!(valid_work_key("/works/OL41081W"));
        for bad in [
            "/works/OL41081W/../../x", "/works/../OL1W", "/works/OLW", "/works/OL1", "OL1W",
            "/works/OL1W\\..\\x", "/works/OL12a3W", "", "/works/OL1234567890123W",
        ] {
            assert!(!valid_work_key(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn ia_ids() {
        assert!(valid_ia_id("adventuresofsher00doyl"));
        assert!(valid_ia_id("anneofgreengable00mont_11"));
        for bad in ["", "..", "../etc", "a/b", "a\\b", "a?x=1", "a b", ".hidden", "a%2f"] {
            assert!(!valid_ia_id(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn hosts() {
        let ok = |u: &str| trusted_host(&reqwest::Url::parse(u).unwrap());
        assert!(ok("https://archive.org/download/x/x.pdf"));
        assert!(ok("https://ia800100.us.archive.org/1/items/x/x.pdf"));
        assert!(ok("https://covers.openlibrary.org/b/id/1-M.jpg"));
        assert!(ok("https://assets.openstax.org/x.pdf"));
        assert!(!ok("https://openstax.org.evil.com/x"));
        assert!(!ok("https://evilarchive.org/x"));
        assert!(!ok("https://archive.org.evil.com/x"));
        assert!(!ok("https://example.com/x"));
    }

    #[test]
    fn query_cleaning() {
        assert_eq!(clean_query("  Rich Dad,  Poor Dad "), "Rich Dad, Poor Dad");
        assert_eq!(clean_query("title:\"x\" OR (y*)"), "title x OR y");
        assert_eq!(clean_query("Œuvres d'Émile"), "Œuvres d'Émile");
    }

    /// Real network: `cargo test live_find_pdf -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_find_pdf() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let http = client();
        for id in ["dracula00stok_8", "carmilla0000lefa"] {
            let r = rt.block_on(find_pdf(&http, id));
            println!("{id}: {r:?}");
        }
        for (title, author) in [("Carmilla", "Joseph Sheridan Le Fanu"), ("The king of Elfland's daughter", "Lord Dunsany"), ("The worm Ouroboros", "Eric Rücker Eddison")] {
            let item = CatalogItem { title: title.into(), authors: vec![author.into()], ..Default::default() };
            let ids = rt.block_on(search_archive(&http, &item)).unwrap();
            println!("{title}: {ids:?}");
            for id in ids.iter().take(3) {
                println!("   {id}: {:?}", rt.block_on(find_pdf(&http, id)).map(|r| r.map(|x| x.0)));
            }
        }
    }

    #[test]
    fn archive_fallback_matching() {
        assert!(strict_title_match("The worm Ouroboros", "The worm Ouroboros : a romance"));
        assert!(strict_title_match("The King of Elfland's Daughter", "The King of Elfland's Daughter"));
        assert!(!strict_title_match("Carmilla", "In a glass darkly"));
        assert!(!strict_title_match(
            "The King of Elfland's Daughter",
            "The Illusion of Endless Desire: A Philosophical Introduction to The King of Elfland's Daughter"
        ));
        let le_fanu = vec!["Joseph Sheridan Le Fanu".to_string()];
        assert!(creator_matches(&le_fanu, "Le Fanu, Joseph Sheridan,"));
        assert!(!creator_matches(&le_fanu, "Archivio Grafton9"));
        assert!(creator_matches(&["Lord Dunsany".to_string()], "Lord Dunsany"));
    }

    #[test]
    fn title_matching() {
        assert!(title_score("Clean Code 2nd Edition", "Clean Code") > 0.6);
        assert!(title_score("The Art of War", "Art of War") > 0.9);
        assert_eq!(title_score("Clean Code", "Clean Architecture"), 0.0);
        assert_eq!(title_score("Python", "Python Crash Course for Beginners and Experts"), 0.0);
        assert_eq!(surname("Martin, Robert C."), "martin");
        assert_eq!(surname("Robert C. Martin"), "martin");
    }

    #[test]
    fn images() {
        assert!(is_image(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(is_image(b"\x89PNG\r\n\x1a\n...."));
        assert!(!is_image(b"<html>"));
        assert!(!is_image(b"MZ\x90\x00"));
    }
}
