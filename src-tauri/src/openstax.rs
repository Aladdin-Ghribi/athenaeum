//! Open textbooks from OpenStax (Rice University): modern, peer-reviewed books
//! published by OpenStax itself under Creative Commons licences.
//!
//! Unlike user-uploaded "Creative Commons" items elsewhere, the licence here
//! comes from the publisher, so every book is genuinely free to keep. The whole
//! catalogue is small (under 150 titles), so it is fetched once and cached.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::error::{Error, Result};

const LIST_URL: &str = "https://openstax.org/apps/cms/api/v2/pages/?type=books.Book\
&fields=title,book_state,cover_url,high_resolution_pdf_url,description,book_subjects,authors,publish_date,license_name\
&limit=250";

pub const KEY_PREFIX: &str = "openstax:";

#[derive(Debug, Clone)]
pub struct OsBook {
    pub slug: String,
    pub title: String,
    pub authors: Vec<String>,
    pub subjects: Vec<String>,
    pub year: Option<i32>,
    pub description: Option<String>,
    pub license: String,
    pub pdf_url: String,
    pub cover_url: Option<String>,
}

impl OsBook {
    pub fn key(&self) -> String {
        format!("{KEY_PREFIX}{}", self.slug)
    }
}

#[derive(Default)]
pub struct Cache(Mutex<Option<Arc<Vec<OsBook>>>>);

/// Slugs look like `biology-2e`: lowercase letters, digits and hyphens.
pub fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && !s.starts_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn slug_from_key(key: &str) -> Option<&str> {
    key.strip_prefix(KEY_PREFIX).filter(|s| valid_slug(s))
}

/// Accepts only https URLs on openstax.org hosts.
fn safe_url(u: &str) -> Option<String> {
    let url = reqwest::Url::parse(u).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    (url.scheme() == "https" && (host == "openstax.org" || host.ends_with(".openstax.org")))
        .then(|| url.to_string())
}

/// Turns the CMS's HTML description into plain paragraphs.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for c in html.chars() {
        match (in_tag, c) {
            (false, '<') => {
                in_tag = true;
                tag.clear();
            }
            (true, '>') => {
                in_tag = false;
                let t = tag.trim_start_matches('/').to_ascii_lowercase();
                if t.starts_with("p") || t.starts_with("br") || t.starts_with("li") || t.starts_with("div") {
                    out.push_str("\n\n");
                }
            }
            (true, c) => tag.push(c),
            (false, c) => out.push(c),
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    decoded
        .split("\n\n")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn parse(v: &Value) -> Vec<OsBook> {
    let Some(items) = v["items"].as_array() else { return vec![] };
    items
        .iter()
        .filter(|i| i["book_state"].as_str() == Some("live"))
        .filter_map(|i| {
            let slug = i["meta"]["slug"].as_str().filter(|s| valid_slug(s))?.to_string();
            let pdf_url = i["high_resolution_pdf_url"].as_str().and_then(safe_url)?;
            let names = |arr: &Value, f: &dyn Fn(&Value) -> Option<String>| -> Vec<String> {
                arr.as_array().map(|a| a.iter().filter_map(f).collect()).unwrap_or_default()
            };
            Some(OsBook {
                slug,
                title: i["title"].as_str().unwrap_or("Untitled").to_string(),
                authors: names(&i["authors"], &|a| a["value"]["name"].as_str().map(String::from)),
                subjects: names(&i["book_subjects"], &|s| s["subject_name"].as_str().map(String::from)),
                year: i["publish_date"].as_str().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok()),
                description: i["description"].as_str().map(html_to_text).filter(|d| !d.is_empty()),
                license: i["license_name"].as_str().unwrap_or("Creative Commons").to_string(),
                pdf_url,
                cover_url: i["cover_url"].as_str().and_then(safe_url),
            })
        })
        .collect()
}

pub async fn books(http: &reqwest::Client, cache: &Cache) -> Result<Arc<Vec<OsBook>>> {
    if let Some(list) = cache.0.lock().unwrap().clone() {
        return Ok(list);
    }
    let v: Value = http
        .get(LIST_URL)
        .timeout(Duration::from_secs(25))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let mut list = parse(&v);
    list.sort_by(|a, b| a.title.cmp(&b.title));
    if list.is_empty() {
        return Err(Error::msg("OpenStax returned no books."));
    }
    let list = Arc::new(list);
    *cache.0.lock().unwrap() = Some(list.clone());
    Ok(list)
}

pub async fn find(http: &reqwest::Client, cache: &Cache, key: &str) -> Result<OsBook> {
    let slug = slug_from_key(key).ok_or_else(|| Error::msg("Invalid catalogue entry."))?;
    books(http, cache)
        .await?
        .iter()
        .find(|b| b.slug == slug)
        .cloned()
        .ok_or_else(|| Error::msg("That textbook is no longer offered by OpenStax."))
}

/// Short licence label: "Creative Commons Attribution License" -> "CC BY".
pub fn short_license(name: &str) -> String {
    let n = name.to_ascii_lowercase();
    if !n.contains("creative commons") {
        return name.to_string();
    }
    let mut parts = vec!["CC BY"];
    if n.contains("noncommercial") {
        parts.push("NC");
    }
    if n.contains("sharealike") {
        parts.push("SA");
    }
    if n.contains("noderivatives") || n.contains("no derivatives") {
        parts.push("ND");
    }
    parts.join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert!(valid_slug("biology-2e"));
        for bad in ["", "-x", "../x", "Biology", "a/b", "a\\b", "a b", "a.b"] {
            assert!(!valid_slug(bad), "{bad} should be rejected");
        }
        assert_eq!(slug_from_key("openstax:biology-2e"), Some("biology-2e"));
        assert_eq!(slug_from_key("openstax:../evil"), None);
        assert_eq!(slug_from_key("/works/OL1W"), None);
    }

    #[test]
    fn urls() {
        assert!(safe_url("https://assets.openstax.org/x.pdf").is_some());
        assert!(safe_url("http://assets.openstax.org/x.pdf").is_none());
        assert!(safe_url("https://openstax.org.evil.com/x.pdf").is_none());
        assert!(safe_url("https://evil.com/openstax.org").is_none());
    }

    #[test]
    fn html() {
        assert_eq!(
            html_to_text("<p data-x=\"1\"><i>Algebra</i> is &amp; fun.</p><p>Second&nbsp;para</p>"),
            "Algebra is & fun.\n\nSecond para"
        );
        assert_eq!(html_to_text("<script>alert(1)</script>x"), "alert(1)x");
    }

    #[test]
    fn licences() {
        assert_eq!(short_license("Creative Commons Attribution License"), "CC BY");
        assert_eq!(
            short_license("Creative Commons Attribution-NonCommercial-ShareAlike License"),
            "CC BY-NC-SA"
        );
    }
}
