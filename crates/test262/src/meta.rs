//! The YAML front matter of a test: just the subset test262 uses.

#[derive(Default, Debug)]
pub struct Meta {
    pub includes: Vec<String>,
    pub flags: Vec<String>,
    pub features: Vec<String>,
    /// (phase, error constructor name)
    pub negative: Option<(String, String)>,
}

impl Meta {
    pub fn parse(src: &str) -> Meta {
        let mut m = Meta::default();
        let Some(start) = src.find("/*---") else { return m };
        let Some(len) = src[start..].find("---*/") else { return m };
        let yaml = &src[start + 5..start + len];

        let mut key = String::new();
        let mut value = String::new();
        // A trailing line without indentation flushes the last key.
        for line in yaml.split(['\n', '\r']).chain(["end:"]) {
            let indented = line.starts_with([' ', '\t', '-', '#']) || line.is_empty();
            if indented {
                value.push('\n');
                value.push_str(line);
            } else if let Some((k, v)) = line.split_once(':') {
                m.set(&key, &value);
                key = k.trim().to_string();
                value = v.to_string();
            }
        }
        m
    }

    fn set(&mut self, key: &str, value: &str) {
        match key {
            "includes" => self.includes = list(value),
            "flags" => self.flags = list(value),
            "features" => self.features = list(value),
            "negative" => {
                let field = |name: &str| {
                    value
                        .lines()
                        .filter_map(|l| l.trim().strip_prefix(name)?.strip_prefix(':'))
                        .map(|v| v.trim().to_string())
                        .next()
                        .unwrap_or_default()
                };
                self.negative = Some((field("phase"), field("type")));
            }
            _ => {}
        }
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }
}

/// `[a, b]` or lines of `- a`.
fn list(v: &str) -> Vec<String> {
    let v = v.trim();
    let clean = |s: &str| s.split(" #").next().unwrap_or("").trim().to_string();
    let items: Vec<String> = match v.strip_prefix('[') {
        Some(inner) => inner.trim_end_matches(']').split([',', '\n']).map(clean).collect(),
        None => v.lines().filter_map(|l| l.trim().strip_prefix('-')).map(clean).collect(),
    };
    items.into_iter().filter(|s| !s.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter() {
        let m = Meta::parse(
            "// c\n/*---\ndescription: >\n  flags: [no]\nflags: [onlyStrict, async]\nincludes:\n  - a.js\n  - b.js\nnegative:\n  phase: parse\n  type: SyntaxError\nfeatures: [x]\n---*/\nflags: [z]",
        );
        assert_eq!(m.flags, ["onlyStrict", "async"]);
        assert_eq!(m.includes, ["a.js", "b.js"]);
        assert_eq!(m.features, ["x"]);
        assert_eq!(m.negative, Some(("parse".into(), "SyntaxError".into())));
    }
}
