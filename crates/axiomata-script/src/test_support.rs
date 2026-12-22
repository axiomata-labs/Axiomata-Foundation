//! What the tests of the scripts and those of their processes share.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::{Catalog, Interrupt, ToolSpec};

/// A deadline no test reaches unless it hangs.
pub(crate) const LONG: Duration = Duration::from_secs(30);

pub(crate) fn soon() -> Interrupt {
    Interrupt::until(Instant::now() + LONG)
}

/// One tool, `echo`.
pub(crate) fn echo_catalog() -> Arc<Catalog> {
    Arc::new(Catalog::new(vec![ToolSpec {
        name: "echo".into(),
        description: "Echoes text. More words.".into(),
        parameters: json!({"type": "object", "properties": {"text": {"type": "string"}}}),
    }]))
}
