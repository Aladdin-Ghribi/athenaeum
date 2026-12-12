//! Reads the title and author a PDF carries about itself, without loading the
//! whole document: only the first and last 2 MB are scanned, which is where
//! the XMP packet and the trailer's /Info dictionary live in practice.
//!
//! Sources, best first: XMP `dc:title` / `dc:creator`, then `/Title` and
//! `/Author` in the Info dictionary (literal or hex strings, PDFDocEncoding or
//! UTF-16BE). Junk values ("Microsoft Word - x.docx", "untitled") are dropped.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const WINDOW: u64 = 2 * 1024 * 1024;

#[derive(Debug, Default, PartialEq)]
pub struct PdfMeta {
    pub title: Option<String>,
    pub author: Option<String>,
}

pub fn read(path: &Path) -> PdfMeta {
    let Ok(bytes) = head_and_tail(path) else { return PdfMeta::default() };
    parse(&bytes)
}

fn head_and_tail(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let mut buf = Vec::new();
    if len <= WINDOW * 2 {
        f.read_to_end(&mut buf)?;
        return Ok(buf);
    }
    let mut head = vec![0u8; WINDOW as usize];
    f.read_exact(&mut head)?;
    f.seek(SeekFrom::Start(len - WINDOW))?;
    let mut tail = vec![0u8; WINDOW as usize];
    f.read_exact(&mut tail)?;
    // Tail first: the newest Info dictionary is appended at the end.
    buf.extend_from_slice(&tail);
    buf.extend_from_slice(&head);
    Ok(buf)
}

pub fn parse(bytes: &[u8]) -> PdfMeta {
    let xmp_title = xmp_field(bytes, b"<dc:title").and_then(clean);
    let xmp_author = xmp_field(bytes, b"<dc:creator").and_then(clean);
    PdfMeta {
        title: xmp_title.or_else(|| info_field(bytes, b"/Title").and_then(clean)),
        author: xmp_author.or_else(|| info_field(bytes, b"/Author").and_then(clean)),
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if from >= hay.len() {
        return None;
    }
    hay[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from)
}

/// `<dc:title><rdf:Alt><rdf:li xml:lang="x-default">The Title</rdf:li>…`
fn xmp_field(bytes: &[u8], tag: &[u8]) -> Option<String> {
    let start = find(bytes, tag, 0)?;
    let li = find(bytes, b"<rdf:li", start)?;
    if li - start > 400 {
        return None;
    }
    let open_end = find(bytes, b">", li)? + 1;
    let close = find(bytes, b"</rdf:li>", open_end)?;
    if close - open_end > 1000 {
        return None;
    }
    let raw = String::from_utf8_lossy(&bytes[open_end..close]);
    Some(
        raw.replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&#39;", "'"),
    )
}

/// `/Title (Literal \(string\))` or `/Title <FEFF0054…>`
fn info_field(bytes: &[u8], key: &[u8]) -> Option<String> {
    let mut from = 0;
    while let Some(k) = find(bytes, key, from) {
        from = k + key.len();
        let mut i = from;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\r' | b'\n' | b'\t') {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'(') => return literal_string(&bytes[i + 1..]).map(|b| decode(&b)),
            Some(b'<') if bytes.get(i + 1) != Some(&b'<') => {
                return hex_string(&bytes[i + 1..]).map(|b| decode(&b));
            }
            _ => continue, // e.g. "/TitleFoo" or an indirect reference: keep looking
        }
    }
    None
}

fn literal_string(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut i = 0;
    while i < b.len() && out.len() < 2000 {
        match b[i] {
            b'\\' => {
                i += 1;
                match b.get(i)? {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'(' => out.push(b'('),
                    b')' => out.push(b')'),
                    b'\\' => out.push(b'\\'),
                    d @ b'0'..=b'7' => {
                        let mut v = (d - b'0') as u32;
                        for _ in 0..2 {
                            match b.get(i + 1) {
                                Some(n @ b'0'..=b'7') => {
                                    v = v * 8 + (n - b'0') as u32;
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(v as u8);
                    }
                    b'\r' | b'\n' => {}
                    other => out.push(*other),
                }
            }
            b'(' => {
                depth += 1;
                out.push(b'(');
            }
            b')' if depth == 0 => return Some(out),
            b')' => {
                depth -= 1;
                out.push(b')');
            }
            c => out.push(c),
        }
        i += 1;
    }
    None
}

fn hex_string(b: &[u8]) -> Option<Vec<u8>> {
    let end = b.iter().position(|&c| c == b'>')?;
    let digits: Vec<u8> = b[..end].iter().copied().filter(|c| c.is_ascii_hexdigit()).collect();
    let mut out = Vec::with_capacity(digits.len() / 2 + 1);
    for pair in digits.chunks(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = pair.get(1).map_or(Some(0), |c| (*c as char).to_digit(16))?;
        out.push((hi * 16 + lo) as u8);
    }
    Some(out)
}

/// UTF-16BE with BOM, UTF-8 with BOM, else PDFDocEncoding (≈ Latin-1).
fn decode(b: &[u8]) -> String {
    if b.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = b[2..].chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&b[3..]).into_owned();
    }
    b.iter().map(|&c| c as char).collect()
}

/// Rejects values that are file names, tool output or placeholders.
fn clean(s: String) -> Option<String> {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let lower = s.to_lowercase();
    let junk = s.chars().count() < 2
        || s.chars().count() > 300
        || ["untitled", "unknown", "title", "author", "anonymous", "user", "admin", "owner", "none", "n/a"]
            .contains(&lower.as_str())
        || lower.starts_with("microsoft word")
        || lower.starts_with("microsoft powerpoint")
        || lower.starts_with("untitled")
        || [".doc", ".docx", ".pdf", ".tex", ".dvi", ".indd", ".qxd", ".rtf", ".odt", ".ps"]
            .iter()
            .any(|e| lower.ends_with(e))
        || lower.contains("\\") || lower.starts_with("c:") || lower.starts_with('/');
    (!junk).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_literal() {
        let m = parse(b"1 0 obj << /Title (The Art of War) /Author (Sun Tzu) >> endobj");
        assert_eq!(m.title.as_deref(), Some("The Art of War"));
        assert_eq!(m.author.as_deref(), Some("Sun Tzu"));
    }

    #[test]
    fn info_escapes_and_hex() {
        let m = parse(b"<< /Title (A \\(Very\\) Good Book) /Author <FEFF004A006F00EB006C> >>");
        assert_eq!(m.title.as_deref(), Some("A (Very) Good Book"));
        assert_eq!(m.author.as_deref(), Some("Jo\u{eb}l"));
    }

    #[test]
    fn xmp_wins() {
        let m = parse(
            b"<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Clean Code</rdf:li></rdf:Alt></dc:title>\
              <dc:creator><rdf:Seq><rdf:li>Robert C. Martin</rdf:li></rdf:Seq></dc:creator>\
              << /Title (Microsoft Word - cc.docx) >>",
        );
        assert_eq!(m.title.as_deref(), Some("Clean Code"));
        assert_eq!(m.author.as_deref(), Some("Robert C. Martin"));
    }

    #[test]
    fn junk_rejected() {
        assert_eq!(parse(b"<< /Title (Microsoft Word - thesis.docx) /Author (admin) >>"), PdfMeta::default());
        assert_eq!(parse(b"<< /Title (untitled) >>"), PdfMeta::default());
        assert_eq!(parse(b"<< /Title 12 0 R >>"), PdfMeta::default());
    }
}
