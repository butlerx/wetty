//! Who owns which sessions, as the ownership file records it.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use serde::de::{Deserializer, Error as _, MapAccess, Visitor};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::services::rex) struct Assignments {
    pub version: u32,
    pub socket: PathBuf,
    pub server_id: Option<String>,
    #[serde(deserialize_with = "unique_assignments")]
    pub sessions: BTreeMap<String, String>,
    #[serde(deserialize_with = "unique_assignments")]
    pub active: BTreeMap<String, String>,
    /// The name Rex chose for each session that was created without one. While a session still has
    /// it, nobody has named the session.
    #[serde(default, deserialize_with = "unique_assignments")]
    pub default_labels: BTreeMap<String, String>,
}

fn unique_assignments<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Unique;
    impl<'de> Visitor<'de> for Unique {
        type Value = BTreeMap<String, String>;
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an assignment map without duplicate keys")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut assignments = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, String>()? {
                if assignments.insert(key, value).is_some() {
                    return Err(M::Error::custom("duplicate assignment"));
                }
            }
            Ok(assignments)
        }
    }
    deserializer.deserialize_map(Unique)
}

/// Whether `text` can be a session, block, host or account ID.
pub(in crate::services::rex) fn valid_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 256 && !text.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_assignments_are_refused() {
        let json = r#"{"version":1,"socket":"/rex.sock","server_id":null,"sessions":{"session:one":"alice","session:one":"bob"},"active":{}}"#;
        assert!(serde_json::from_str::<Assignments>(json).is_err());
    }
}
