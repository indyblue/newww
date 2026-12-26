//! What a navigation ends at: a page, another kind of file that a page can show, or a download.

use crate::loader::decode;
use nw_node::http_client::{Head, header};

pub struct Reply {
    /// After redirects.
    pub url: String,
    pub status: u16,
    /// Of the `Content-Type` header, in lower case. Empty if unknown.
    mime: String,
    charset: String,
    download: bool,
    pub body: Vec<u8>,
}

/// Why a page did not load when its address is that of a download, or the old page wants to stay.
pub const ABORTED: &str = "ERR_ABORTED";

/// Whether a page shows files of this type.
fn is_shown(mime: &str) -> bool {
    mime.is_empty() || is_text(mime) || mime.starts_with("image/") || matches!(mime, "text/html" | "application/xhtml+xml")
}
fn is_text(mime: &str) -> bool {
    mime.starts_with("text/") && mime != "text/html"
        || ["json", "javascript", "xml"].iter().any(|t| mime.starts_with("application/") && mime.ends_with(t) && mime != "application/xhtml+xml")
}

impl Reply {
    /// Asks a server. Blocks, so this is for pool threads.
    pub fn remote(url: &str, user_agent: &str, post: Option<crate::Post>) -> Result<(Reply, Head), String> {
        let mut r = crate::loader::request(url, user_agent, "text/html,application/xhtml+xml,application/xml;q=0.9,image/*,*/*;q=0.8", post)?;
        let head = |name: &str| header(&r.head.headers, name).unwrap_or("").to_ascii_lowercase();
        let ty = head("content-type");
        let (mime, options) = ty.split_once(';').unwrap_or((&ty, ""));
        let charset = options.split(';').find_map(|o| o.trim().strip_prefix("charset=")).unwrap_or("").trim_matches('"').to_owned();
        let mime = mime.trim().to_owned();
        let (status, ok) = (r.head.status, (200..300).contains(&r.head.status));
        let download = ok && (head("content-disposition").trim_start().starts_with("attachment") || !is_shown(&mime));
        let mut body = Vec::new();
        if !download {
            std::io::Read::read_to_end(&mut r.body, &mut body).map_err(|e| e.to_string())?;
        }
        // Servers describe most errors with a page.
        if !ok && body.is_empty() {
            return Err(format!("{status} {}", r.head.reason));
        }
        Ok((Reply { url: r.url.href(), status, mime, charset, download, body }, r.head))
    }
    pub fn local(url: &str, body: Vec<u8>) -> Reply {
        let path = nw_node::url::file_url_to_path(url).unwrap_or_default();
        let mime = crate::desktop::mime(path.as_ref()).to_owned();
        let mime = if is_shown(&mime) { mime } else { String::new() };
        Reply { url: url.to_owned(), status: 200, mime, charset: String::new(), download: false, body }
    }

    /// Whether [`Self::html`] is to be parsed as XML.
    pub fn is_xhtml(&self) -> bool {
        self.mime == "application/xhtml+xml"
    }
    /// Source of the page to show. None if this is a file to save.
    pub fn html(&self) -> Option<String> {
        const HEAD: &str = "<!doctype html><meta name=color-scheme content='light dark'>";
        let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
        if self.download {
            return None;
        }
        Some(if self.mime.starts_with("image/") {
            let style = "display:grid;place-items:center;min-height:100vh;margin:0;background:#0e0e0e";
            format!("{HEAD}<body style='{style}'><img style='max-width:100%' src=\"{}\">", escape(&self.url))
        } else if is_text(&self.mime) {
            format!("{HEAD}<pre style='white-space:pre-wrap;overflow-wrap:anywhere'>{}</pre>", escape(&self.text()))
        } else {
            self.text()
        })
    }
    fn text(&self) -> String {
        let declared = if self.charset.is_empty() { meta_charset(&self.body) } else { Some(self.charset.clone()) };
        let western = match declared.as_deref() {
            Some(name) => matches!(name, "iso-8859-1" | "latin1" | "windows-1252" | "cp1252" | "us-ascii" | "ascii"),
            None => std::str::from_utf8(&self.body).is_err(),
        };
        if western { self.body.iter().map(|&b| windows_1252(b)).collect() } else { decode(&self.body) }
    }
}

/// The charset an HTML source names near its start.
fn meta_charset(body: &[u8]) -> Option<String> {
    let start = String::from_utf8_lossy(&body[..body.len().min(1024)]).to_ascii_lowercase();
    let i = start.find("charset=")? + "charset=".len();
    let name = start[i..].trim_start_matches(['"', '\'', ' ']);
    Some(name.chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).collect())
}
fn windows_1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—',
        '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    if (0x80..0xa0).contains(&b) { HIGH[b as usize - 0x80] } else { b as char }
}
