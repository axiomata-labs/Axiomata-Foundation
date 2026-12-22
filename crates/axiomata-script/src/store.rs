//! `store()` and `load()`: small values a script keeps for later ones, and their limits — which the script's process
//! keeps to so that a script learns why a value is refused, and the host again when it takes them over.

use std::collections::HashMap;

/// One value, and all values together, in characters.
pub(crate) const MAX_VALUE_CHARS: usize = 262_144;
pub(crate) const MAX_TOTAL_CHARS: usize = 1_048_576;
/// A key's length and how many keys are kept.
const MAX_KEY_CHARS: usize = 200;
const MAX_KEYS: usize = 1_000;

/// The values one script sees: those kept before it, and its own writes.
pub(crate) struct Store {
    kept: HashMap<String, String>,
    written: HashMap<String, String>,
}

impl Store {
    pub(crate) fn new(kept: HashMap<String, String>) -> Self {
        Self {
            kept,
            written: HashMap::new(),
        }
    }

    pub(crate) fn load(&self, key: &str) -> Option<String> {
        self.written
            .get(key)
            .or_else(|| self.kept.get(key))
            .cloned()
    }

    /// Writes one value, within the limits on keys, values and all together.
    pub(crate) fn store(&mut self, key: String, value: String) -> Result<(), &'static str> {
        let mut all: HashMap<&String, &String> = self.kept.iter().collect();
        all.extend(self.written.iter());
        let others = all
            .iter()
            .filter(|(k, _)| **k != &key)
            .map(|(k, v)| chars(k, v))
            .sum();
        fits(all.len(), !all.contains_key(&key), others, &key, &value)?;
        self.written.insert(key, value);
        Ok(())
    }

    /// What the script wrote.
    pub(crate) fn into_written(self) -> HashMap<String, String> {
        self.written
    }
}

/// A script returned: what it wrote joins the `kept` values, each as long as it still fits — so two scripts at once
/// lose nothing of each other's. `false`, and nothing joins, for more values than any script can write.
pub(crate) fn keep(kept: &mut HashMap<String, String>, written: HashMap<String, String>) -> bool {
    if written.len() > MAX_KEYS {
        return false;
    }
    let mut total: usize = kept.iter().map(|(key, value)| chars(key, value)).sum();
    for (key, value) in written {
        let (before, new_key) = match kept.get(&key) {
            Some(value) => (chars(&key, value), false),
            None => (0, true),
        };
        let others = total - before;
        if fits(kept.len(), new_key, others, &key, &value).is_ok() {
            total = others + chars(&key, &value);
            kept.insert(key, value);
        }
    }
    true
}

fn chars(key: &str, value: &str) -> usize {
    key.chars().count() + value.chars().count()
}

/// Whether `key` with `value` fits beside `keys` keys whose others take `others` characters: the limits on one value,
/// one key, the keys and all together. Keys count too: many large keys with empty values would grow the map as well.
fn fits(
    keys: usize,
    new_key: bool,
    others: usize,
    key: &str,
    value: &str,
) -> Result<(), &'static str> {
    if value.chars().count() > MAX_VALUE_CHARS {
        return Err("store: the value is too large");
    }
    if key.chars().count() > MAX_KEY_CHARS || (new_key && keys >= MAX_KEYS) {
        return Err("store: too long a key, or too many keys");
    }
    if others + chars(key, value) > MAX_TOTAL_CHARS {
        return Err("store: the store is full");
    }
    Ok(())
}
