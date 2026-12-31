use serde::{Deserialize, Serialize};

/// Keep the original label/ID array on the wire. Parse the distinct IDs once
/// on load, in declaration order, including for deserialized campaign snapshots.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(from = "Vec<String>")]
pub struct Techniques {
    entries: Vec<String>,
    #[serde(skip)]
    ids: Vec<String>,
}

impl Serialize for Techniques {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.entries.serialize(serializer)
    }
}

impl Techniques {
    pub fn entries(&self) -> &[String] {
        &self.entries
    }
    pub fn ids(&self) -> &[String] {
        &self.ids
    }
}

impl From<Vec<String>> for Techniques {
    fn from(entries: Vec<String>) -> Self {
        let digits = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let mut ids = Vec::new();
        for entry in &entries {
            let id = entry.trim();
            let Some(number) = id.strip_prefix('T') else {
                continue;
            };
            let valid = match number.split_once('.') {
                Some((base, sub)) => digits(base, 4) && digits(sub, 3),
                None => digits(number, 4),
            };
            if valid && !ids.iter().any(|known| known == id) {
                ids.push(id.to_owned());
            }
        }
        Self { entries, ids }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_ids_and_preserves_wire_format() {
        let raw = serde_json::json!([
            "Name",
            "T123",
            "TA0001",
            "T1234.1",
            "T1234.000.001",
            "T1234",
            " T1234 ",
            "T1234.001"
        ]);
        let parsed: Techniques = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(parsed.ids(), ["T1234", "T1234.001"]);
        assert_eq!(serde_json::to_value(parsed).unwrap(), raw);
    }
}
