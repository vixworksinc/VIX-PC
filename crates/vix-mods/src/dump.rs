//! Snapshots: a JSON view of what the runtime knows, written outside the
//! repository.
//!
//! Hand-rolled rather than serde, because the shape is small, the ordering
//! should be stable between runs (a diff of two dumps should be readable), and
//! this crate has no other use for a serialiser.

use std::fmt::Write as _;
use std::path::Path;

/// A JSON value, in the order it was written.
#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    /// `null`
    Null,
    /// A string, escaped on the way out.
    Str(String),
    /// A whole number.
    Int(i64),
    /// A number with a fraction.
    Num(f64),
    /// `true` or `false`.
    Bool(bool),
    /// An array.
    Arr(Vec<Json>),
    /// An object: keys in insertion order.
    Obj(Vec<(String, Json)>),
}

impl Json {
    /// An object from pairs.
    pub fn obj<const N: usize>(pairs: [(&str, Json); N]) -> Self {
        Json::Obj(
            pairs
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        )
    }

    /// A string from anything printable.
    pub fn str(value: impl ToString) -> Self {
        Json::Str(value.to_string())
    }

    /// A number from a `u64`, which fits `i64` for every counter we export.
    pub fn uint(value: u64) -> Self {
        Json::Int(i64::try_from(value).unwrap_or(i64::MAX))
    }

    /// An array of strings.
    pub fn strs<I, S>(values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: ToString,
    {
        Json::Arr(values.into_iter().map(Json::str).collect())
    }

    /// The value as text: pretty-printed, two spaces per level.
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0);
        out.push('\n');
        out
    }

    fn write(&self, out: &mut String, depth: usize) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Json::Num(n) if n.is_finite() => {
                let _ = write!(out, "{n}");
            }
            Json::Num(_) => out.push_str("null"),
            Json::Str(s) => escape_into(out, s),
            Json::Arr(items) if items.is_empty() => out.push_str("[]"),
            Json::Obj(fields) if fields.is_empty() => out.push_str("{}"),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    indent(out, depth + 1);
                    item.write(out, depth + 1);
                }
                out.push('\n');
                indent(out, depth);
                out.push(']');
            }
            Json::Obj(fields) => {
                out.push('{');
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('\n');
                    indent(out, depth + 1);
                    escape_into(out, key);
                    out.push_str(": ");
                    value.write(out, depth + 1);
                }
                out.push('\n');
                indent(out, depth);
                out.push('}');
            }
        }
    }
}

fn indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("  ");
    }
}

/// JSON string escaping: quotes, backslashes and the control characters.
fn escape_into(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// One dump: what it is, and its fields.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Written as `kind` in the file.
    pub kind: &'static str,
    /// Fields, in the order they should be read.
    pub fields: Vec<(String, Json)>,
}

impl Snapshot {
    /// An empty snapshot of the given kind.
    pub fn new(kind: &'static str) -> Self {
        Snapshot {
            kind,
            fields: Vec::new(),
        }
    }

    /// Adds or replaces a field.
    pub fn with(mut self, key: &str, value: Json) -> Self {
        self.set(key, value);
        self
    }

    /// Adds or replaces a field in place.
    pub fn set(&mut self, key: &str, value: Json) {
        match self.fields.iter_mut().find(|(k, _)| k == key) {
            Some((_, slot)) => *slot = value,
            None => self.fields.push((key.to_owned(), value)),
        }
    }

    /// The snapshot as text, with `kind` and a version first.
    pub fn to_json(&self) -> String {
        let mut fields = vec![
            ("kind".to_owned(), Json::str(self.kind)),
            ("version".to_owned(), Json::Int(1)),
        ];
        fields.extend(self.fields.iter().cloned());
        Json::Obj(fields).pretty()
    }

    /// Writes the snapshot, creating the parent directory if it is missing.
    pub fn write(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.to_json())?;
        Ok(())
    }
}

/// Writes `snapshot` to `path` and says how many bytes went there.
pub fn write_snapshot(path: &Path, snapshot: &Snapshot) -> anyhow::Result<u64> {
    snapshot.write(path)?;
    let bytes = std::fs::metadata(path)?.len();
    tracing::info!(path = %path.display(), bytes, "snapshot written");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_covers_quotes_backslashes_and_controls() {
        let json = Json::str("a\"b\\c\nd\te\u{1}");
        assert_eq!(json.pretty().trim(), r#""a\"b\\c\nd\te\u0001""#);
    }

    #[test]
    fn a_snapshot_starts_with_kind_and_version_and_keeps_field_order() {
        let snapshot = Snapshot::new("test")
            .with("b", Json::Int(2))
            .with("a", Json::Bool(true));
        let text = snapshot.to_json();
        let kind = text.find("\"kind\"").unwrap();
        let version = text.find("\"version\"").unwrap();
        let b = text.find("\"b\"").unwrap();
        let a = text.find("\"a\"").unwrap();
        assert!(kind < version && version < b && b < a);
        assert!(text.contains("\"kind\": \"test\""));
    }

    #[test]
    fn an_empty_snapshot_is_still_an_object() {
        let text = Snapshot::new("empty").to_json();
        assert!(text.trim_start().starts_with('{'));
        assert!(text.trim_end().ends_with('}'));
    }

    #[test]
    fn non_finite_numbers_are_null_not_nan() {
        assert_eq!(Json::Num(f64::NAN).pretty().trim(), "null");
        assert_eq!(Json::Num(1.5).pretty().trim(), "1.5");
    }
}
