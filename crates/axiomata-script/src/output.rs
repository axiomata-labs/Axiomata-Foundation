//! What a script printed: how much is kept, and how much of it the model reads.

/// The line that stands for output dropped once the buffer is full.
pub(crate) const DROPPED: &str = "[… more output dropped: the script printed too much]";

/// How much of a script's output is kept until it ends, in characters: the host gets less anyway, and a loop printing
/// for ever must not fill the memory.
pub(crate) fn buffered(max_output_chars: usize) -> usize {
    max_output_chars.saturating_mul(10)
}

/// Why a call with too large arguments is refused.
pub(crate) fn too_large(max_argument_bytes: usize) -> String {
    format!("the arguments are larger than {max_argument_bytes} bytes")
}

/// What a script printed so far, in characters, a newline for each line. Both sides count: the script's process so as
/// not to send what is dropped anyway, the host because it trusts no process.
#[derive(Default)]
pub(crate) struct Printed {
    chars: usize,
    dropped: bool,
}

impl Printed {
    /// `line` while all stay within `max` characters, then once [`DROPPED`] for the rest until a line fits again.
    pub(crate) fn keep(&mut self, line: String, max: usize) -> Option<String> {
        let size = line.chars().count() + 1;
        if self.chars + size <= max {
            self.chars += size;
            self.dropped = false;
            Some(line)
        } else if self.dropped {
            None
        } else {
            self.dropped = true;
            Some(DROPPED.to_owned())
        }
    }
}

/// The output within `max` characters: whole when it fits; else two thirds head, one third tail and a line between
/// that says how much was left out.
pub(crate) fn bounded(text: String, max: usize) -> (String, bool) {
    let length = text.chars().count();
    if length <= max {
        return (text, false);
    }
    let head = max * 2 / 3;
    let tail = max - head;
    let left_out = length - head - tail;
    let first: String = text.chars().take(head).collect();
    let last: String = text.chars().skip(length - tail).collect();
    (
        format!("{first}\n[… {left_out} characters left out …]\n{last}"),
        true,
    )
}
