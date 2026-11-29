//! A minimal JSON writer, so the crate needs no serialization dependency.
//!
//! The caller writes structure with [`Json::begin_object`] / [`Json::key`] /
//! [`Json::end_object`] and friends; the writer inserts commas itself.

use std::fmt::Write as _;

/// Bytes below this are control characters and must be escaped in a string.
const FIRST_PRINTABLE: char = ' ';

/// A JSON document being written into a `String`.
#[derive(Default)]
pub struct Json {
    out: String,
    /// One entry per open object or array: true once it has an element, so
    /// the next element needs a comma first.
    has_element: Vec<bool>,
    /// True right after a key, when the value must not get a comma.
    after_key: bool,
}

impl Json {
    /// The finished text.
    pub fn finish(self) -> String {
        self.out
    }

    /// Writes the comma before a new element, if one is needed.
    fn element(&mut self) {
        if self.after_key {
            self.after_key = false;
            return;
        }
        if let Some(has) = self.has_element.last_mut() {
            if *has {
                self.out.push(',');
            }
            *has = true;
        }
    }

    /// Opens an object `{`.
    pub fn begin_object(&mut self) {
        self.element();
        self.out.push('{');
        self.has_element.push(false);
    }

    /// Closes the innermost object.
    pub fn end_object(&mut self) {
        self.has_element.pop();
        self.out.push('}');
    }

    /// Opens an array `[`.
    pub fn begin_array(&mut self) {
        self.element();
        self.out.push('[');
        self.has_element.push(false);
    }

    /// Closes the innermost array.
    pub fn end_array(&mut self) {
        self.has_element.pop();
        self.out.push(']');
    }

    /// Writes an object key. The next call writes its value.
    pub fn key(&mut self, key: &str) {
        self.element();
        self.write_escaped(key);
        self.out.push(':');
        self.after_key = true;
    }

    /// Writes a string value.
    pub fn string(&mut self, value: &str) {
        self.element();
        self.write_escaped(value);
    }

    /// Writes an unsigned number.
    pub fn number(&mut self, value: u64) {
        self.element();
        // Writing to a `String` cannot fail.
        let _ = write!(self.out, "{value}");
    }

    /// Writes `true` or `false`.
    pub fn bool(&mut self, value: bool) {
        self.element();
        self.out.push_str(if value { "true" } else { "false" });
    }

    /// Writes `null`.
    pub fn null(&mut self) {
        self.element();
        self.out.push_str("null");
    }

    /// Shorthand for a key followed by a string value.
    pub fn field_str(&mut self, key: &str, value: &str) {
        self.key(key);
        self.string(value);
    }

    /// Shorthand for a key followed by a number value.
    pub fn field_num(&mut self, key: &str, value: u64) {
        self.key(key);
        self.number(value);
    }

    fn write_escaped(&mut self, text: &str) {
        self.out.push('"');
        for c in text.chars() {
            match c {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                '\r' => self.out.push_str("\\r"),
                '\t' => self.out.push_str("\\t"),
                c if c < FIRST_PRINTABLE => {
                    let _ = write!(self.out, "\\u{:04x}", u32::from(c));
                }
                c => self.out.push(c),
            }
        }
        self.out.push('"');
    }
}

#[cfg(test)]
mod tests {
    use super::Json;

    #[test]
    fn writes_nested_values_with_commas() {
        let mut j = Json::default();
        j.begin_object();
        j.field_str("a", "x\"y\n\u{1}");
        j.key("b");
        j.begin_array();
        j.number(1);
        j.bool(true);
        j.null();
        j.end_array();
        j.end_object();
        assert_eq!(j.finish(), r#"{"a":"x\"y\n\u0001","b":[1,true,null]}"#);
    }
}
