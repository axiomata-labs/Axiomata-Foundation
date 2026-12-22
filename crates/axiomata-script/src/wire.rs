//! What a script's process and its host tell each other: messages as JSON, each after its length, over two pipes. The
//! process is not trusted ([`crate::host`]); the host is.
//!
//! Everything that crosses is described in this file, so that its text stands for the protocol ([`PROTOCOL`]).

use std::collections::HashMap;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::catalog::ToolSpec;

/// The protocol's mark, made from this file: an app running since before its update starts the new program as the
/// script's process, and the two may understand each other or not. Nobody has to remember to raise a number.
pub(crate) const PROTOCOL: u64 = mark(include_bytes!("wire.rs"));

/// FNV-1a: tells versions of this file apart, no more.
const fn mark(text: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut at = 0;
    while at < text.len() {
        hash = (hash ^ text[at] as u64).wrapping_mul(0x0100_0000_01b3);
        at += 1;
    }
    hash
}

/// The longest tool name a call may carry.
pub(crate) const MAX_NAME_CHARS: usize = 64;
/// How many waits a script may have running at once.
pub(crate) const MAX_WAITS: usize = 16;

/// What the process needs to run its script: the host's first message.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Start {
    pub code: String,
    pub typescript: bool,
    pub memory_bytes: usize,
    pub max_calls: usize,
    pub max_output_chars: usize,
    pub max_argument_bytes: usize,
    pub max_wait_secs: f64,
    pub tools: Vec<Tool>,
    /// The values kept so far; what others store meanwhile this script does not see.
    pub kept: HashMap<String, String>,
}

/// A tool as the script can look it up.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

impl From<&ToolSpec> for Tool {
    fn from(spec: &ToolSpec) -> Self {
        Self {
            name: spec.name.clone(),
            description: spec.description.clone(),
            parameters: spec.parameters.clone(),
        }
    }
}

impl From<Tool> for ToolSpec {
    fn from(tool: Tool) -> Self {
        Self {
            name: tool.name,
            description: tool.description,
            parameters: tool.parameters,
        }
    }
}

/// From the host.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum ToScript {
    Start(Box<Start>),
    /// A call's answer: the tool's text, or why it failed.
    Answer {
        id: u64,
        answer: Result<String, String>,
    },
    /// A wait's end: whether the host cut it short.
    Waited {
        id: u64,
        woken: bool,
    },
}

/// From the script's process.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum FromScript {
    /// Its first message, once it has locked itself in: the protocol it speaks.
    Ready {
        protocol: u64,
    },
    /// Instead of `Ready`: it could not lock itself in, and runs nothing.
    Refused {
        why: String,
    },
    Line(String),
    Call {
        id: u64,
        name: String,
        arguments: String,
    },
    Wait {
        id: u64,
        seconds: f64,
    },
    /// The last message.
    End(End),
}

/// How a script ended by itself.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum End {
    /// What it returned, if anything, and what it stored.
    Returned {
        text: Option<String>,
        stored: HashMap<String, String>,
    },
    Failed(String),
    Stuck,
}

/// One message as it goes over the pipe.
pub(crate) fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut framed = vec![0; 4];
    serde_json::to_writer(&mut framed, message)?;
    let length = u32::try_from(framed.len() - 4).map_err(io::Error::other)?;
    framed[..4].copy_from_slice(&length.to_le_bytes());
    Ok(framed)
}

/// Writes one message.
pub(crate) fn write(pipe: &mut impl Write, message: &impl Serialize) -> io::Result<()> {
    pipe.write_all(&encode(message)?)?;
    pipe.flush()
}

/// Reads one message of at most `most` bytes; `None` where the pipe ends between two. Memory is taken as the bytes
/// come, never for a length only promised.
pub(crate) fn read<T: for<'de> Deserialize<'de>>(
    pipe: &mut impl Read,
    most: usize,
) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    if pipe.read(&mut length[..1])? == 0 {
        return Ok(None);
    }
    pipe.read_exact(&mut length[1..])?;
    let length = u32::from_le_bytes(length) as usize;
    if length > most {
        return Err(io::Error::other(format!("a message of {length} bytes")));
    }
    let mut message = Vec::new();
    pipe.take(length as u64).read_to_end(&mut message)?;
    if message.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(serde_json::from_slice(&message)?))
}
