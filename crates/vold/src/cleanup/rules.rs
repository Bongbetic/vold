use super::{ChunkResult, Cleanup, CommandFailure, CommandRequest, UtteranceResult};
use crate::supervision::Deadline;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Default,
    Code,
    Prompt,
    Document,
}

#[derive(Clone, Debug)]
pub struct Entry {
    trigger: String,
    value: String,
    snippet: bool,
}
impl Entry {
    pub(super) fn budget_entry(&self) -> Option<super::BudgetEntry> {
        (!self.snippet).then(|| {
            super::BudgetEntry::new(
                &self.trigger,
                &format!("Dictionary: {} → {}", self.trigger, self.value),
            )
        })
    }
    pub fn replacement(trigger: &str, value: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: value.into(),
            snippet: false,
        }
    }
    pub fn snippet(trigger: &str, body: &str) -> Self {
        Self {
            trigger: trigger.into(),
            value: body.into(),
            snippet: true,
        }
    }
}

pub struct RuleCleaner {
    profile: Profile,
    entries: Vec<Entry>,
}
impl RuleCleaner {
    pub fn new(profile: Profile, entries: Vec<Entry>) -> Self {
        Self { profile, entries }
    }
}

fn normalize(s: &str) -> String {
    let s: String = s.nfkc().flat_map(char::to_lowercase).collect();
    s.trim_matches(|c: char| !c.is_alphanumeric()).to_string()
}
fn flatten(s: &str) -> String {
    let mut result = String::new();
    let mut newline = false;
    for c in s.chars() {
        if c == '\n' || c == '\r' {
            if !newline {
                result.push(' ');
            }
            newline = true;
        } else {
            result.push(c);
            newline = false;
        }
    }
    result
}
fn ascii(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '‘' | '’' | '‚' | '‛' => out.push('\''),
            '“' | '”' | '„' | '‟' => out.push('"'),
            '–' | '—' | '−' => out.push('-'),
            '…' => out.push_str("..."),
            _ => out.push(c),
        }
    }
    out
}
fn is_protected(s: &str) -> bool {
    let normalized = normalize(s);
    s.contains(['-', '_'])
        || s.chars().any(|c| c.is_numeric())
        || normalized.ends_with("n't")
        || normalized.ends_with("n’t")
        || [
            "no",
            "not",
            "never",
            "none",
            "zero",
            "one",
            "two",
            "three",
            "four",
            "five",
            "six",
            "seven",
            "eight",
            "nine",
            "ten",
            "eleven",
            "twelve",
            "thirteen",
            "fourteen",
            "fifteen",
            "sixteen",
            "seventeen",
            "eighteen",
            "nineteen",
            "twenty",
            "thirty",
            "forty",
            "fifty",
            "sixty",
            "seventy",
            "eighty",
            "ninety",
            "hundred",
            "thousand",
            "million",
            "billion",
            "first",
            "second",
            "third",
            "fourth",
            "fifth",
            "sixth",
            "seventh",
            "eighth",
            "ninth",
            "tenth",
            "eleventh",
            "twelfth",
            "thirteenth",
            "fourteenth",
            "fifteenth",
            "sixteenth",
            "seventeenth",
            "eighteenth",
            "nineteenth",
            "twentieth",
            "thirtieth",
            "fortieth",
            "fiftieth",
            "sixtieth",
            "seventieth",
            "eightieth",
            "ninetieth",
            "hundredth",
            "thousandth",
            "millionth",
            "billionth",
            "neither",
            "nor",
            "nothing",
            "nobody",
            "nowhere",
            "cannot",
            "without",
        ]
        .contains(&normalize(s).as_str())
}

// Byte ranges always refer to the original UTF-8 string, never normalized text.
fn core_bounds(word: &str) -> Option<(usize, usize)> {
    use unicode_normalization::char::is_combining_mark;
    let core = |c: char| c.is_alphanumeric() || is_combining_mark(c);
    let start = word.char_indices().find(|(_, c)| core(*c))?.0;
    let (last, c) = word.char_indices().rev().find(|(_, c)| core(*c))?;
    Some((start, last + c.len_utf8()))
}
fn core(word: &str) -> &str {
    core_bounds(word).map(|(a, b)| &word[a..b]).unwrap_or("")
}

#[derive(Debug, PartialEq, Eq)]
pub enum PreparationError {
    ReservedSentinel,
    ChunkingRequired,
    Cancelled,
}

/// The sentinel-bearing text is suitable for Stage 2. Expansion is always checked.
pub struct PreparedText {
    input: String,
    raw: String,
    profile: Profile,
    entries: Vec<Entry>,
    bodies: Vec<String>,
    units: Vec<(String, String)>,
}
impl PreparedText {
    pub fn new(text: &str, profile: Profile, entries: &[Entry]) -> Result<Self, PreparationError> {
        if text.contains("__VOLD_SNIPPET_")
            || entries
                .iter()
                .any(|e| !e.snippet && e.value.contains("__VOLD_SNIPPET_"))
        {
            return Err(PreparationError::ReservedSentinel);
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut output = Vec::new();
        let mut bodies = Vec::new();
        let mut units = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let literal = normalize(core(words[i])) == "literally" && i + 1 < words.len();
            let start = i + usize::from(literal);
            let found = entries
                .iter()
                .enumerate()
                .filter_map(|(order, entry)| {
                    if literal && !entry.snippet {
                        return None;
                    }
                    let trigger: Vec<_> = entry
                        .trigger
                        .split_whitespace()
                        .map(|w| normalize(core(w)))
                        .collect();
                    if trigger.is_empty()
                        || trigger.iter().any(String::is_empty)
                        || start + trigger.len() > words.len()
                    {
                        return None;
                    }
                    let slice = &words[start..start + trigger.len()];
                    if slice.iter().any(|w| is_protected(w))
                        || !slice
                            .iter()
                            .map(|w| normalize(core(w)))
                            .eq(trigger.iter().cloned())
                    {
                        return None;
                    }
                    Some((entry, trigger.len(), order))
                })
                .max_by(|a, b| {
                    a.1.cmp(&b.1)
                        .then_with(|| {
                            a.0.trigger
                                .chars()
                                .count()
                                .cmp(&b.0.trigger.chars().count())
                        })
                        .then_with(|| b.2.cmp(&a.2))
                });
            let old = i;
            if let Some((entry, n, _)) = found {
                if literal {
                    output.push(words[start..start + n].join(" "));
                } else {
                    let first = words[start];
                    let last = words[start + n - 1];
                    let (prefix, _) = core_bounds(first).unwrap();
                    let (_, suffix) = core_bounds(last).unwrap();
                    let value = if entry.snippet {
                        let marker = format!("__VOLD_SNIPPET_{}__", bodies.len());
                        bodies.push(entry.value.clone());
                        marker
                    } else {
                        entry.value.clone()
                    };
                    output.push(format!("{}{}{}", &first[..prefix], value, &last[suffix..]));
                }
                i = start + n;
            } else {
                output.push(words[i].to_owned());
                i += 1;
            }
            units.push((output.last().unwrap().clone(), words[old..i].join(" ")));
        }
        Ok(Self {
            input: output.join(" "),
            raw: text.into(),
            profile,
            entries: entries.to_vec(),
            bodies,
            units,
        })
    }
    pub(super) fn units_len(&self) -> usize {
        self.units.len()
    }
    pub(super) fn slice(&self, begin: usize, end: usize) -> Self {
        let units = self.units[begin..end].to_vec();
        Self {
            input: units
                .iter()
                .map(|p| p.0.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            raw: units
                .iter()
                .map(|p| p.1.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            profile: self.profile,
            entries: self.entries.clone(),
            bodies: self.bodies.clone(),
            units,
        }
    }
    pub fn input(&self) -> &str {
        &self.input
    }
    pub(super) fn raw(&self) -> &str {
        &self.raw
    }
    pub fn finish(
        &self,
        output: &str,
        finish_reason: &str,
    ) -> Result<String, super::validation::CompletionError> {
        super::validation::validate_completion(&self.input, output, finish_reason)?;
        Ok(self.expand(output))
    }
    pub fn fallback(&self) -> Result<String, PreparationError> {
        rule_clean(&self.raw, self.profile, &self.entries)
    }
    fn expand(&self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(pos) = rest.find("__VOLD_SNIPPET_") {
            let (outside, next) = rest.split_at(pos);
            out.push_str(&outside_profile(outside, self.profile));
            let end = next[15..].find("__").unwrap() + 17;
            let index: usize = next[15..end - 2].parse().unwrap();
            let body = &self.bodies[index];
            if matches!(self.profile, Profile::Default | Profile::Prompt) {
                out.push_str(&flatten(body));
            } else {
                out.push_str(body);
            }
            rest = &next[end..];
        }
        out.push_str(&outside_profile(rest, self.profile));
        if matches!(self.profile, Profile::Default | Profile::Document) {
            out.push(' ');
        }
        out
    }
}
fn outside_profile(text: &str, profile: Profile) -> String {
    let text = if matches!(profile, Profile::Code | Profile::Prompt) {
        ascii(text)
    } else {
        text.to_owned()
    };
    if profile == Profile::Document {
        let mut out = String::new();
        let mut pos = 0;
        while pos < text.len() {
            let rest = &text[pos..];
            let boundary = pos == 0
                || text[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace);
            let phrase = [("new paragraph", "\n\n"), ("new line", "\n")]
                .into_iter()
                .find(|(p, _)| {
                    boundary
                        && rest.starts_with(p)
                        && rest[p.len()..]
                            .chars()
                            .next()
                            .is_none_or(char::is_whitespace)
                });
            if let Some((p, replacement)) = phrase {
                if out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(replacement);
                pos += p.len();
                if text[pos..].starts_with(' ') {
                    pos += 1;
                }
            } else {
                let c = rest.chars().next().unwrap();
                out.push(c);
                pos += c.len_utf8();
            }
        }
        out
    } else {
        flatten(&text)
    }
}
fn rule_clean(text: &str, profile: Profile, entries: &[Entry]) -> Result<String, PreparationError> {
    let mut words: Vec<String> = Vec::new();
    let mut previous = String::new();
    for word in text.split_whitespace() {
        let token = normalize(core(word));
        if !is_protected(word) && ["um", "uh", "er", "ah", "mm", "hmm"].contains(&token.as_str()) {
            if let Some((a, b)) = core_bounds(word) {
                let mut prefix = word[..a].to_owned();
                let mut suffix = word[b..].to_owned();
                if suffix.starts_with(',') {
                    suffix.remove(0);
                } else if prefix.ends_with(',') {
                    prefix.pop();
                }
                let punctuation = format!("{prefix}{suffix}");
                if !punctuation.is_empty() {
                    if let Some(last) = words.last_mut() {
                        last.push_str(&punctuation);
                    } else {
                        words.push(punctuation);
                    }
                }
            }
            continue;
        }
        if !is_protected(word)
            && [
                "the", "a", "an", "i", "to", "and", "of", "in", "it", "is", "that", "we", "you",
            ]
            .contains(&token.as_str())
            && previous == token
        {
            if let (Some((a, b)), Some(last)) = (core_bounds(word), words.last_mut()) {
                last.push_str(&word[..a]);
                last.push_str(&word[b..]);
            }
            continue;
        }
        previous = token;
        words.push(word.to_owned());
    }
    let prepared = PreparedText::new(&words.join(" "), profile, entries)?;
    Ok(prepared.expand(prepared.input()))
}
impl Cleanup for RuleCleaner {
    type Error = PreparationError;
    fn clean_dictation(
        &mut self,
        _: u64,
        transcript: &str,
        _: Deadline,
    ) -> Result<UtteranceResult, Self::Error> {
        Ok(UtteranceResult::Whole(ChunkResult {
            text: rule_clean(transcript, self.profile, &self.entries)?,
            fallback_reason: None,
        }))
    }
    fn run_command(
        &mut self,
        _: CommandRequest<'_>,
        _: Deadline,
    ) -> Result<Result<String, CommandFailure>, Self::Error> {
        Ok(Err(CommandFailure::Unavailable))
    }
}
