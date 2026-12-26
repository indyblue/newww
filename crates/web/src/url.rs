//! URL helpers on top of the runtime's parser.

pub use nw_node::url::Url;

/// Percent-decoded bytes.
pub fn percent_decode(s: &str) -> Vec<u8> {
    nw_node::url::percent_decode(s.as_bytes())
}

/// Attribute of `location`, `<a>` and `URL`.
pub fn part(u: &Url, name: &str) -> String {
    let prefixed = |c: char, s: &Option<String>| s.as_ref().filter(|s| !s.is_empty()).map_or(String::new(), |s| format!("{c}{s}"));
    match name {
        "origin" => u.origin(),
        "protocol" => format!("{}:", u.scheme),
        "username" => u.username.clone(),
        "password" => u.password.clone(),
        "host" => u.host_port(),
        "hostname" => u.host.clone().unwrap_or_default(),
        "port" => u.port.map(|p| p.to_string()).unwrap_or_default(),
        "pathname" => u.pathname(),
        "search" => prefixed('?', &u.query),
        "hash" => prefixed('#', &u.fragment),
        _ => u.href(),
    }
}

/// Media type and bytes of a `data:` URL.
pub fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.get(..5).filter(|s| s.eq_ignore_ascii_case("data:")).map(|_| &url[5..])?;
    let (meta, body) = rest.split_once(',')?;
    let body = percent_decode(body.split('#').next().unwrap_or(""));
    let meta = meta.trim();
    Some(match meta.strip_suffix("base64").and_then(|m| m.trim_end().strip_suffix(';')) {
        Some(mime) => (mime.to_owned(), nw_node::encoding::base64_decode(&body)),
        None => (meta.to_owned(), body),
    })
}
