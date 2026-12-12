//! English -> Arabic lookup for text selected in the reader.
//!
//! Privacy: only the words you select are sent, over HTTPS, to MyMemory's
//! public API. Nothing that identifies you, the book or the library is sent
//! (no e-mail, no title, no file name), and redirects are never followed.
//! Results are cached in memory so a repeated word costs no request.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use serde::Serialize;
use serde_json::Value;

use crate::error::{Error, Result};

const ENDPOINT: &str = "https://api.mymemory.translated.net/get";
/// MyMemory accepts at most 500 bytes per request.
pub const MAX_CHARS: usize = 500;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const CACHE_LIMIT: usize = 300;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Translation {
    pub text: String,
    pub alternatives: Vec<String>,
}

pub struct Translator {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, Translation>>,
}

impl Translator {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Athenaeum/", env!("CARGO_PKG_VERSION"), " (desktop library app)"))
            .connect_timeout(Duration::from_secs(8))
            .build()
            .expect("failed to build the translation HTTP client");
        Self { http, cache: Mutex::new(HashMap::new()) }
    }

    pub async fn translate(&self, raw: &str) -> Result<Translation> {
        let text = clean(raw)?;
        let key = text.to_lowercase();
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return Ok(hit.clone());
        }

        let resp = self
            .http
            .get(ENDPOINT)
            .query(&[("q", text.as_str()), ("langpair", "en|ar")])
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(|_| Error::msg("Couldn't reach the translation service. Check your internet connection."))?;
        let status = resp.status();
        if status.as_u16() == 429 {
            return Err(quota_error());
        }
        if !status.is_success() {
            return Err(Error::msg("The translation service is busy. Try again in a moment."));
        }
        if resp.content_length().is_some_and(|n| n as usize > MAX_RESPONSE_BYTES) {
            return Err(Error::msg("The translation service sent an unexpected reply."));
        }
        let body = resp
            .bytes()
            .await
            .map_err(|_| Error::msg("The translation was interrupted. Try again."))?;
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(Error::msg("The translation service sent an unexpected reply."));
        }
        let json: Value = serde_json::from_slice(&body)
            .map_err(|_| Error::msg("The translation service sent an unexpected reply."))?;
        let result = parse(&json, word_count(&text))?;

        let mut cache = self.cache.lock().unwrap();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, result.clone());
        Ok(result)
    }
}

fn quota_error() -> Error {
    Error::msg("Today's free translation limit has been reached. It resets daily.")
}

fn word_count(s: &str) -> usize {
    s.split_whitespace().count()
}

/// Normalises a selection copied out of a PDF: joins words broken across lines,
/// collapses whitespace and trims stray punctuation.
pub fn clean(raw: &str) -> Result<String> {
    let joined: String = raw
        .replace("-\n", "")
        .replace("\u{ad}", "")
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .collect();
    let mut s = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.trim_start_matches(|c: char| !c.is_alphanumeric()).to_string();
    s = if word_count(&s) == 1 {
        s.trim_end_matches(|c: char| !c.is_alphanumeric()).to_string()
    } else {
        s.trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '?' | '!' | '"' | '\'' | '”' | '’')).to_string()
    };
    if !s.chars().any(|c| c.is_alphabetic()) {
        return Err(Error::msg("Select some words to translate."));
    }
    if s.chars().count() > MAX_CHARS {
        return Err(Error::msg(format!("Select up to {MAX_CHARS} characters at a time.")));
    }
    Ok(s)
}

/// The same word without surrounding spaces or a stray full stop ("تساءل. " == "تساءل").
fn bare(s: &str) -> &str {
    s.trim().trim_matches(|c: char| matches!(c, '.' | '،' | '؟' | '!' | ' ' | '\u{a0}'))
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06FF}').contains(&c))
}

fn decode_entities(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Reads a MyMemory reply. For one to three words it also keeps a few other
/// translations the service knows, which helps when a word has several senses.
fn parse(v: &Value, words: usize) -> Result<Translation> {
    let status = match &v["responseStatus"] {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    };
    let main = v["responseData"]["translatedText"].as_str().unwrap_or("").trim();
    if status == 429 || v["quotaFinished"].as_bool() == Some(true) || main.starts_with("MYMEMORY WARNING") {
        return Err(quota_error());
    }
    if status != 200 || main.is_empty() {
        return Err(Error::msg("No translation was found for that text."));
    }
    let text = decode_entities(main);

    let mut alternatives: Vec<String> = Vec::new();
    if words <= 3 {
        let same = |a: &str, b: &str| bare(a) == bare(b);
        for m in v["matches"].as_array().into_iter().flatten() {
            let t = decode_entities(m["translation"].as_str().unwrap_or("").trim());
            let t = bare(&t).to_string();
            if t.is_empty() || same(&t, &text) || !has_arabic(&t) || t.chars().count() > 60 || alternatives.iter().any(|a| same(a, &t)) {
                continue;
            }
            alternatives.push(t);
            if alternatives.len() == 3 {
                break;
            }
        }
    }
    Ok(Translation { text, alternatives })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cleans_selections() {
        assert_eq!(clean("  “Ouroboros,”  ").unwrap(), "Ouroboros");
        assert_eq!(clean("won-\nderful tale\n of kings.").unwrap(), "wonderful tale of kings.");
        assert_eq!(clean("anon\u{ad}").unwrap(), "anon");
        assert!(clean("  123 ... ").is_err());
        assert!(clean("").is_err());
        assert!(clean(&"word ".repeat(200)).is_err());
    }

    #[test]
    fn parses_replies() {
        let ok = json!({
            "responseStatus": 200,
            "responseData": { "translatedText": "ملك", "match": 1 },
            "matches": [
                { "translation": "ملك" },
                { "translation": "الملك" },
                { "translation": "king" },
                { "translation": "عاهل" },
                { "translation": "الملك. " }
            ]
        });
        let t = parse(&ok, 1).unwrap();
        assert_eq!(t.text, "ملك");
        assert_eq!(t.alternatives, vec!["الملك", "عاهل"]);
        let dotted = json!({
            "responseStatus": 200,
            "responseData": { "translatedText": "تساءل" },
            "matches": [{ "translation": "تساءل. " }, { "translation": "تساءلت . " }]
        });
        assert_eq!(parse(&dotted, 1).unwrap().alternatives, vec!["تساءلت"]);
        // Long selections never show alternatives (they are unrelated memory fragments).
        assert!(parse(&ok, 12).unwrap().alternatives.is_empty());
    }

    /// Talks to the real service: `cargo test live_translation -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_translation() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let t = rt.block_on(Translator::new().translate("wondered")).expect("translation");
        println!("{} {:?}", t.text, t.alternatives);
        assert!(has_arabic(&t.text));
    }

    #[test]
    fn handles_failures() {
        let quota = json!({
            "responseStatus": 429,
            "quotaFinished": true,
            "responseData": { "translatedText": "MYMEMORY WARNING: YOU USED ALL AVAILABLE FREE TRANSLATIONS FOR TODAY." }
        });
        assert!(parse(&quota, 1).unwrap_err().to_string().contains("limit"));
        let string_status = json!({ "responseStatus": "403", "responseData": { "translatedText": "x" } });
        assert!(parse(&string_status, 1).is_err());
        let encoded = json!({ "responseStatus": "200", "responseData": { "translatedText": "&quot;مرحبا&quot;" } });
        assert_eq!(parse(&encoded, 1).unwrap().text, "\"مرحبا\"");
    }
}
