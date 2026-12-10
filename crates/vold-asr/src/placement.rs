//! Fail-closed parser for ORT 1.22 session-bound placement diagnostics.
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashSet};
const POLICY: [u8; 32] = [
    0xb8, 0x3a, 0xf5, 0x63, 0x16, 0x9b, 0x72, 0x29, 0x88, 0xc3, 0xcd, 0x7f, 0xdc, 0xb3, 0xca, 0x6f,
    0x54, 0xb3, 0x4d, 0xae, 0x36, 0xab, 0x1a, 0xff, 0x33, 0xa1, 0x1e, 0x2f, 0x95, 0x80, 0x04, 0x2c,
];
#[derive(Clone, Copy)]
pub enum SessionKind {
    Encoder,
    Decoder,
    Joiner,
}
#[derive(Debug)]
pub struct PlacementError;
pub struct PlacementGuard {
    kind: SessionKind,
    started: bool,
    failed: bool,
    completed: bool,
    provider: Option<String>,
    remaining: usize,
    headers: HashSet<String>,
    names: HashSet<String>,
    rows: BTreeSet<String>,
    bytes: usize,
}
impl PlacementGuard {
    pub fn new(kind: SessionKind) -> Self {
        Self {
            kind,
            started: false,
            failed: false,
            completed: false,
            provider: None,
            remaining: 0,
            headers: HashSet::new(),
            names: HashSet::new(),
            rows: BTreeSet::new(),
            bytes: 0,
        }
    }
    pub(crate) fn advisory(&mut self) {
        if !matches!(self.kind, SessionKind::Encoder)
            || self.failed
            || !self.started
            || self.completed
            || self.remaining != 0
            || self.headers.len() != 2
            || self.rows.len() != 2883
        {
            self.failed = true;
        }
    }
    /// Receives only placement messages from the session-specific ORT callback.
    pub fn record(&mut self, message: &str) {
        if self.completed || self.failed {
            self.failed = true;
            return;
        }
        self.bytes = self.bytes.saturating_add(message.len());
        if self.bytes > 512_000 || message.len() > 4096 {
            self.failed = true;
            return;
        }
        let msg = message.trim();
        if msg == "Node placements" {
            if self.started {
                self.failed = true
            } else {
                self.started = true
            };
            return;
        }
        if !self.started {
            self.failed = true;
            return;
        }
        if let Some(rest) = msg.strip_prefix("All nodes placed on [") {
            if self.provider.is_some() || !self.headers.is_empty() {
                self.failed = true;
                return;
            }
            let Some((ep, n)) = parse_header(rest) else {
                self.failed = true;
                return;
            };
            let expected = match self.kind {
                SessionKind::Decoder => 20,
                SessionKind::Joiner => 15,
                SessionKind::Encoder => 0,
            };
            if ep != "CUDAExecutionProvider" || n != expected {
                self.failed = true;
                return;
            }
            self.headers.insert(ep.to_owned());
            self.completed = true;
            return;
        }
        if let Some(rest) = msg.strip_prefix("Node(s) placed on [") {
            if self.remaining != 0 || !matches!(self.kind, SessionKind::Encoder) {
                self.failed = true;
                return;
            }
            let Some((ep, n)) = parse_header(rest) else {
                self.failed = true;
                return;
            };
            let expected = match ep {
                "CPUExecutionProvider" => 706,
                "CUDAExecutionProvider" => 2177,
                _ => 0,
            };
            if expected == 0 || n != expected || !self.headers.insert(ep.to_owned()) {
                self.failed = true;
                return;
            }
            self.provider = Some(ep.to_owned());
            self.remaining = n;
            return;
        }
        if self.remaining == 0 {
            self.failed = true;
            return;
        }
        let Some((op, name)) = msg.split_once(" (") else {
            self.failed = true;
            return;
        };
        let Some(name) = name.strip_suffix(')') else {
            self.failed = true;
            return;
        };
        if op.is_empty()
            || name.is_empty()
            || !op.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || name.contains(['\t', '\n', '\r', '(', ')'])
            || !self.names.insert(name.to_owned())
        {
            self.failed = true;
            return;
        }
        let Some(ep) = self.provider.as_ref() else {
            self.failed = true;
            return;
        };
        if !self.rows.insert(format!("{ep}\t{op}\t{name}\n")) {
            self.failed = true;
            return;
        }
        self.remaining -= 1;
    }
    pub fn finish(mut self) -> Result<(), PlacementError> {
        if self.failed || !self.started || self.remaining != 0 {
            return Err(PlacementError);
        }
        match self.kind {
            SessionKind::Encoder => {
                if self.completed || self.headers.len() != 2 || self.rows.len() != 2883 {
                    return Err(PlacementError);
                }
                let mut hash = Sha256::new();
                for row in &self.rows {
                    hash.update(row.as_bytes());
                }
                if hash.finalize().as_slice() != POLICY {
                    return Err(PlacementError);
                }
            }
            SessionKind::Decoder | SessionKind::Joiner => {
                if !self.completed || self.headers.len() != 1 {
                    return Err(PlacementError);
                }
            }
        }
        self.completed = true;
        Ok(())
    }
}
fn parse_header(rest: &str) -> Option<(&str, usize)> {
    let (ep, n) = rest.split_once("]. Number of nodes: ")?;
    if ep.is_empty() || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((ep, n.parse().ok()?))
}
