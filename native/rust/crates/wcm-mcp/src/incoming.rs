use std::fmt;

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value, map::Entry};

/// Keep the envelope for routing errors, but never dispatch ambiguous JSON.
pub(super) struct Incoming {
    pub value: Value,
    pub duplicate: bool,
}

impl Incoming {
    fn new(value: impl Into<Value>) -> Self {
        Self {
            value: value.into(),
            duplicate: false,
        }
    }
}

impl<'de> Deserialize<'de> for Incoming {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(IncomingVisitor)
    }
}

struct IncomingVisitor;

impl<'de> Visitor<'de> for IncomingVisitor {
    type Value = Incoming;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Incoming, A::Error> {
        let mut fields = Map::new();
        let mut duplicate = false;
        while let Some((key, child)) = map.next_entry::<String, Incoming>()? {
            duplicate |= child.duplicate;
            match fields.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert(child.value);
                }
                Entry::Occupied(mut entry) => {
                    // In particular, never echo either candidate for a repeated request id.
                    entry.insert(Value::Null);
                    duplicate = true;
                }
            }
        }
        Ok(Incoming {
            value: Value::Object(fields),
            duplicate,
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Incoming, A::Error> {
        let mut items = Vec::new();
        let mut duplicate = false;
        while let Some(child) = seq.next_element::<Incoming>()? {
            duplicate |= child.duplicate;
            items.push(child.value);
        }
        Ok(Incoming {
            value: Value::Array(items),
            duplicate,
        })
    }

    fn visit_unit<E>(self) -> Result<Incoming, E> {
        Ok(Incoming::new(Value::Null))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Incoming, E> {
        Ok(Incoming::new(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Incoming, E> {
        Ok(Incoming::new(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Incoming, E> {
        Ok(Incoming::new(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Incoming, E> {
        Ok(Incoming::new(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Incoming, E> {
        Ok(Incoming::new(value))
    }
}
