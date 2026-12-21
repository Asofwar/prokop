//! Read only rule keys. A single domain_suffix can have hundreds of
//! thousands of elements. Keep the existing .validated format so that a
//! downgrade and the route resolver can reuse the result.
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::{fmt, fs::File, io::BufReader, path::Path};

struct Document(&'static str);
struct Rules(bool);
struct Rule(bool);

impl<'de> Deserialize<'de> for Document {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_map(Document("other"))
    }
}
impl<'de> Visitor<'de> for Document {
    type Value = Self;
    fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
        out.write_str("a rule-set object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let mut plain = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == "rules" {
                plain = Some(map.next_value::<Rules>()?.0);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        match plain {
            Some(true) => Ok(Document("plain")),
            Some(false) => Ok(Document("other")),
            None => Err(serde::de::Error::missing_field("rules")),
        }
    }
}

impl<'de> Deserialize<'de> for Rules {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_seq(Rules(true))
    }
}
impl<'de> Visitor<'de> for Rules {
    type Value = Self;
    fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
        out.write_str("an array of rules")
    }
    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self, A::Error> {
        while let Some(Rule(plain)) = seq.next_element()? {
            if !plain {
                self.0 = false;
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                break;
            }
        }
        Ok(self)
    }
}

impl<'de> Deserialize<'de> for Rule {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        de.deserialize_any(Rule(true))
    }
}
impl<'de> Visitor<'de> for Rule {
    type Value = Self;
    fn expecting(&self, out: &mut fmt::Formatter) -> fmt::Result {
        out.write_str("a destination rule")
    }
    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            self.0 &= match key.as_str() {
                "type" => map.next_value::<Value>()? == "default",
                "invert" => map.next_value::<Value>()? == false,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    matches!(
                        key.as_str(),
                        "domain" | "domain_suffix" | "domain_keyword" | "domain_regex" | "ip_cidr"
                    )
                }
            };
        }
        Ok(self)
    }
    // Unexpected rules are unsafe for single-address matching. Leave
    // sing-box itself responsible for semantic config validation.
    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(Rule(false))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Rule(false))
    }
}

#[cfg(feature = "test-fixtures")]
pub(in crate::router) fn test_shape(bytes: &[u8]) -> Option<&'static str> {
    serde_json::from_slice::<Document>(bytes)
        .ok()
        .map(|doc| doc.0)
}

pub(in crate::router) fn read(path: &Path) -> Option<&'static str> {
    let reader = BufReader::new(File::open(path).ok()?);
    serde_json::from_reader::<_, Document>(reader)
        .ok()
        .map(|doc| doc.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_destination_matchers_are_plain() {
        for (source, expected) in [
            (
                r#"{"version":3,"rules":[{"type":"default","domain_suffix":["site.test"],"invert":false},{"ip_cidr":["::/0"]}]}"#,
                Some("plain"),
            ),
            (r#"{"rules":[]}"#, Some("plain")),
            (
                r#"{"rules":[{"domain":["test"]},{"network":"tcp"}]}"#,
                Some("other"),
            ),
            (r#"{"rules":[null]}"#, Some("other")),
            (r#"{"rules":[{"invert":true}]}"#, Some("other")),
            (r#"{"rules":[{"port":80},{}"#, None),
            (r#"{"rules":{}}"#, None),
            (r#"{"data":[]}"#, None),
            (r#"{"rules":[]}x"#, None),
        ] {
            assert_eq!(
                serde_json::from_str::<Document>(source).ok().map(|v| v.0),
                expected,
                "{source}"
            );
        }
    }
}
