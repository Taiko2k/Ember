//! What a scaffold can say, and reading it line by line without trusting it.

use std::io::{BufRead, ErrorKind};

use serde::Deserialize;

use crate::manifest::Choice;

/// Longest line that is read; longer ones are skipped.
pub(crate) const MAX_LINE: usize = 256 * 1024;

/// An option in the bubble beside a gizmo.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct GizmoOption {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub choices: Vec<Choice>,
    /// Id of the current choice.
    #[serde(default)]
    pub chosen: Option<String>,
}

/// A text box in a question.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Field {
    pub id: String,
    pub label: String,
    /// What is in the box to begin with.
    #[serde(default)]
    pub value: String,
}

/// A button of a question or beside an input that is needed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Action {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub(crate) enum FromScaffold {
    Ready,
    Applies {
        ask: String,
        yes: bool,
        /// What the text box of the item starts with, for one that has a text box.
        #[serde(default)]
        text: String,
    },
    Progress {
        /// Without a job it is about the object itself.
        job: Option<String>,
        object: Option<String>,
        fraction: Option<f64>,
        #[serde(default)]
        text: String,
        /// What is being made, for the list of what a gizmo works on.
        #[serde(default)]
        label: String,
        /// How it looks so far: a PNG or JPEG in the temporary folder. It may be replaced later.
        #[serde(default)]
        preview: Option<String>,
    },
    Result {
        job: String,
        object: Option<String>,
        files: Vec<String>,
        /// Not in the first contract: something the user should know about the result.
        #[serde(default)]
        text: String,
        /// What the files were made from, such as a prompt. It stays on them.
        #[serde(default)]
        caption: String,
    },
    Error {
        job: Option<String>,
        object: Option<String>,
        text: String,
        #[serde(default)]
        detail: String,
        #[serde(default)]
        inputs: Vec<String>,
    },
    Options {
        object: String,
        options: Vec<GizmoOption>,
    },
    Make {
        job: String,
        gizmo: String,
        tag: String,
    },
    /// One of the two.
    Open {
        job: String,
        folder: Option<String>,
        url: Option<String>,
    },
    Set {
        object: String,
        input: String,
        text: Option<String>,
        files: Option<Vec<String>>,
    },
    Withdraw {
        ask: String,
    },
    Needs {
        object: String,
        input: Option<String>,
        #[serde(default)]
        text: String,
        #[serde(default)]
        actions: Vec<Action>,
    },
    Question {
        ask: String,
        object: Option<String>,
        title: String,
        #[serde(default)]
        fields: Vec<Field>,
        #[serde(default)]
        actions: Vec<Action>,
    },
    Agent {
        object: Option<String>,
        task: String,
    },
    /// It is about to have a model loaded onto this computer's graphics card, and waits for the answer.
    Memory {
        ask: String,
        /// Bytes.
        need: u64,
        /// What it is called, for the user.
        #[serde(default)]
        what: String,
    },
    /// What it had asked for is no longer in use, or no longer wanted.
    Release {
        ask: String,
    },
    /// The answer to `free`: nothing of its is on the card any more.
    Freed,
    #[serde(other)]
    Unknown,
}

pub(crate) enum Line {
    Text(Vec<u8>),
    TooLong,
    End,
}

/// Reads one line of at most `max` bytes. The rest of a longer one is skipped without being kept.
pub(crate) fn read_line(input: &mut impl BufRead, max: usize) -> Line {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let (used, done) = match input.fill_buf() {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            // A last line without a line break was cut off, so only a complete one counts.
            Err(_) | Ok([]) => return Line::End,
            Ok(buffer) => {
                let end = buffer.iter().position(|b| *b == b'\n');
                let part = &buffer[..end.unwrap_or(buffer.len())];
                if too_long || line.len() + part.len() > max {
                    too_long = true;
                    line = Vec::new();
                } else {
                    line.extend_from_slice(part);
                }
                (part.len() + usize::from(end.is_some()), end.is_some())
            }
        };
        input.consume(used);
        if done {
            return if too_long { Line::TooLong } else { Line::Text(line) };
        }
    }
}

/// Text to be shown: no control characters other than line breaks, and not endless.
pub(crate) fn tidy(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control() || *c == '\n').take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        let mut input = std::io::BufReader::with_capacity(3, &b"abc\n0123456789\n\nxyz\ncut"[..]);
        let mut seen = Vec::new();
        loop {
            match read_line(&mut input, 5) {
                Line::Text(t) => seen.push(String::from_utf8(t).unwrap()),
                Line::TooLong => seen.push("LONG".into()),
                Line::End => break,
            }
        }
        assert_eq!(seen, ["abc", "LONG", "", "xyz"]);
    }

    #[test]
    fn unknown_types_and_fields_are_fine() {
        assert!(matches!(serde_json::from_str(r#"{"type":"dance","x":1}"#), Ok(FromScaffold::Unknown)));
        assert!(matches!(serde_json::from_str(r#"{"type":"ready","x":1}"#), Ok(FromScaffold::Ready)));
        assert!(serde_json::from_str::<FromScaffold>(r#"{"type":"result","job":"1"}"#).is_err());
    }
}
