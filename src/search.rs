//! Zero-lag in-memory SIMD search, query tokenization, row memoization, search-time grouping
//! pause, and microsecond search-delay tracking.
//!
//! `on_key()` runs on the main UI thread once per character typed into a filter box. Running a
//! synchronous database query, decoding JSON blobs, or recounting facets the screen does not show
//! turns ordinary typing into 100+ ms stalls. Load rows into a contiguous [`SearchIndex`] once on
//! load or revision change, compile the user's input into a [`CompiledQuery`] once per keystroke,
//! and scan pre-lowercased haystacks with SIMD [`Needle`]s in single-digit milliseconds.
//!
//! Alongside the index, this module provides three small helpers shared across searchable views:
//! - [`Memo`] — single-slot derived-value cache keyed by a `PartialEq` input stamp.
//! - [`SearchGrouping`] — pauses list grouping into a flat list while searching so matches are not
//!   buried under group headers, allows a manual per-search override without clobbering the saved
//!   grouping, and restores the saved grouping when the search clears.
//! - [`DelayRing`] — bounded microsecond ring buffer that reports `last`, `p50`, `p95`, `max`, and
//!   slow-budget breaches for search operations.
//!
//! For fuzzy subsequence scoring with per-character highlight offsets, see [`crate::pick`].

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use memchr::memmem::Finder;

crate::provenance! {
    component: "search",
    about: "In-memory SIMD multi-token search index, query tokenizer, single-facet counting, memoizer, search-time grouping pause, and search-delay ring",
    origin: crate::Origin::Private,
    lineage: crate::Lineage::Original,
    since: "0.1",
}

/// Default slow-search budget in microseconds (16 ms, one 60 Hz frame).
pub const DEFAULT_SLOW_SEARCH_US: u64 = 16_000;

/// A precompiled, owned SIMD substring finder over lowercased UTF-8 bytes.
#[derive(Clone)]
pub struct Needle {
    lower: String,
    finder: Finder<'static>,
}

impl fmt::Debug for Needle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Needle").field(&self.lower).finish()
    }
}

impl PartialEq for Needle {
    fn eq(&self, other: &Self) -> bool {
        self.lower == other.lower
    }
}

impl Eq for Needle {}

impl Needle {
    /// Compile a case-insensitive needle (lowercased once upfront).
    #[must_use]
    pub fn new(term: &str) -> Self {
        let lower = term.to_lowercase();
        let finder = Finder::new(lower.as_bytes()).into_owned();
        Self { lower, finder }
    }

    /// Compile an already-lowercased needle without allocating a second copy.
    #[must_use]
    pub fn from_lower(lower: String) -> Self {
        let finder = Finder::new(lower.as_bytes()).into_owned();
        Self { lower, finder }
    }

    /// Whether the needle is empty (an empty needle matches every haystack).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lower.is_empty()
    }

    /// The lowercased text of this needle.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.lower
    }

    /// Whether this needle occurs anywhere in a pre-lowercased haystack.
    #[inline]
    #[must_use]
    pub fn matches_lower(&self, haystack_lower: &[u8]) -> bool {
        self.lower.is_empty() || self.finder.find(haystack_lower).is_some()
    }

    /// Return the first byte offset of this needle inside a pre-lowercased haystack.
    #[inline]
    #[must_use]
    pub fn find_lower(&self, haystack_lower: &[u8]) -> Option<usize> {
        if self.lower.is_empty() {
            Some(0)
        } else {
            self.finder.find(haystack_lower)
        }
    }
}

/// One parsed token from a filter query such as `status:active -tag:wip "release notes"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryToken {
    /// Exact slice as typed by the user.
    pub raw: String,
    /// Whether the token was prefixed with `-`.
    pub negated: bool,
    /// Optional lowercased field name before `:`.
    pub field: Option<String>,
    /// Unquoted value (or the bare term when `field` is `None`).
    pub value: String,
}

const fn is_field_char(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_'
}

fn quoted_end(input: &str, start: usize, quote: char) -> Option<usize> {
    if !input[start..].starts_with(quote) {
        return None;
    }
    let body = start + quote.len_utf8();
    input[body..]
        .find(quote)
        .map(|offset| body + offset + quote.len_utf8())
}

fn run_end(input: &str, start: usize) -> Option<usize> {
    let end = input[start..]
        .find(char::is_whitespace)
        .map_or(input.len(), |offset| start + offset);
    (end > start).then_some(end)
}

fn token_end(input: &str, start: usize) -> Option<usize> {
    let value_end = |at: usize| {
        quoted_end(input, at, '"')
            .or_else(|| quoted_end(input, at, '\''))
            .or_else(|| run_end(input, at))
    };
    let negations: &[usize] = if input[start..].starts_with('-') {
        &[1, 0]
    } else {
        &[0]
    };
    for &dash in negations {
        let at = start + dash;
        let letters = input[at..]
            .find(|character: char| !is_field_char(character))
            .unwrap_or(input.len() - at);
        if letters > 0
            && input[at + letters..].starts_with(':')
            && let Some(end) = value_end(at + letters + 1)
        {
            return Some(end);
        }
        if let Some(end) = value_end(at) {
            return Some(end);
        }
    }
    None
}

fn unquote(value: &str) -> &str {
    let quoted = value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')));
    if quoted {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// Tokenize a query string supporting `-` negation, `field:value`, and single/double quotes.
///
/// URLs such as `https://example.com` are kept as bare text tokens rather than split on `:`.
/// A lone `-` is ignored.
#[must_use]
pub fn parse_query(input: &str) -> Vec<QueryToken> {
    let mut tokens = Vec::new();
    let mut cursor = 0;
    while cursor < input.len() {
        let Some(character) = input[cursor..].chars().next() else {
            break;
        };
        if character.is_whitespace() {
            cursor += character.len_utf8();
            continue;
        }
        let Some(end) = token_end(input, cursor) else {
            cursor += character.len_utf8();
            continue;
        };
        let start = cursor;
        cursor = end;
        let raw = &input[start..end];
        let negated = raw.starts_with('-');
        let body = if negated { &raw[1..] } else { raw };
        if body.is_empty() {
            continue;
        }
        let separator = body.find(':').filter(|&at| {
            at > 0 && body[..at].chars().all(is_field_char) && !body[at + 1..].starts_with("//")
        });
        if let Some(separator) = separator {
            let field = body[..separator].to_ascii_lowercase();
            let value = unquote(&body[separator + 1..]).to_string();
            tokens.push(QueryToken {
                raw: raw.to_string(),
                negated,
                field: Some(field),
                value,
            });
        } else {
            let value = unquote(body).to_string();
            if !value.is_empty() {
                tokens.push(QueryToken {
                    raw: raw.to_string(),
                    negated,
                    field: None,
                    value,
                });
            }
        }
    }
    tokens
}

/// A query compiled once per keystroke for fast repeated evaluation across rows.
///
/// Matching semantics:
/// - Every negated term (`-word` or `-field:value`) excludes a row on match.
/// - Every positive bare text term must match (AND).
/// - Positive terms sharing the same `field` OR together (multi-select); distinct fields AND.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledQuery {
    raw: String,
    positive_text: Vec<Needle>,
    negated_text: Vec<Needle>,
    positive_fields: BTreeMap<String, Vec<String>>,
    negated_fields: Vec<(String, String)>,
}

impl CompiledQuery {
    /// Parse and compile `input` into a [`CompiledQuery`].
    #[must_use]
    pub fn parse(input: &str) -> Self {
        let mut query = Self {
            raw: input.to_string(),
            ..Self::default()
        };
        for token in parse_query(input) {
            match token.field {
                None => {
                    let needle = Needle::new(&token.value);
                    if !needle.is_empty() {
                        if token.negated {
                            query.negated_text.push(needle);
                        } else {
                            query.positive_text.push(needle);
                        }
                    }
                }
                Some(field) => {
                    let value_lower = token.value.to_lowercase();
                    if token.negated {
                        query.negated_fields.push((field, value_lower));
                    } else {
                        query
                            .positive_fields
                            .entry(field)
                            .or_default()
                            .push(value_lower);
                    }
                }
            }
        }
        query
    }

    /// The original query string.
    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// Whether the query contains no active predicates (matches every row).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.positive_text.is_empty()
            && self.negated_text.is_empty()
            && self.positive_fields.is_empty()
            && self.negated_fields.is_empty()
    }

    /// Whether the query contains any positive or negative free-text terms.
    #[must_use]
    pub const fn has_text_terms(&self) -> bool {
        !self.positive_text.is_empty() || !self.negated_text.is_empty()
    }

    /// Add an explicit facet filter (for example from a filter dropdown), combined with `raw`.
    pub fn add_facet_values<I, S>(&mut self, field: &str, values: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let entry = self
            .positive_fields
            .entry(field.to_ascii_lowercase())
            .or_default();
        for value in values {
            entry.push(value.as_ref().to_lowercase());
        }
    }

    /// Evaluate free-text predicates alone against a pre-lowercased haystack.
    #[inline]
    #[must_use]
    pub fn matches_text(&self, haystack_lower: &[u8]) -> bool {
        self.negated_text
            .iter()
            .all(|needle| !needle.matches_lower(haystack_lower))
            && self
                .positive_text
                .iter()
                .all(|needle| needle.matches_lower(haystack_lower))
    }

    /// Evaluate all predicates against a pre-lowercased haystack and a `field_matches` callback.
    ///
    /// Both arguments passed to `field_matches(field, value)` are already lowercased.
    #[inline]
    pub fn matches(
        &self,
        haystack_lower: &[u8],
        field_matches: impl FnMut(&str, &str) -> bool,
    ) -> bool {
        self.matches_ignoring_field(haystack_lower, None, field_matches)
    }

    /// Evaluate all predicates while optionally skipping one `field` (for leave-one-out counts).
    #[inline]
    pub fn matches_ignoring_field(
        &self,
        haystack_lower: &[u8],
        ignored_field: Option<&str>,
        mut field_matches: impl FnMut(&str, &str) -> bool,
    ) -> bool {
        if !self.matches_text(haystack_lower) {
            return false;
        }
        for (field, value) in &self.negated_fields {
            if ignored_field == Some(field.as_str()) {
                continue;
            }
            if field_matches(field, value) {
                return false;
            }
        }
        for (field, values) in &self.positive_fields {
            if ignored_field == Some(field.as_str()) || values.is_empty() {
                continue;
            }
            if !values.iter().any(|value| field_matches(field, value)) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
struct IndexedRow<T> {
    item: T,
    haystack_lower: String,
    fields: Vec<(String, String)>,
}

/// Contiguous in-RAM row index scanned with SIMD [`Needle`]s.
#[derive(Debug, Clone)]
pub struct SearchIndex<T> {
    rows: Vec<IndexedRow<T>>,
}

impl<T> Default for SearchIndex<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> SearchIndex<T> {
    /// Create an empty index.
    #[must_use]
    pub const fn new() -> Self {
        Self { rows: Vec::new() }
    }

    /// Create an empty index pre-allocated for `capacity` rows.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            rows: Vec::with_capacity(capacity),
        }
    }

    /// Remove all rows without releasing the underlying allocation.
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Number of indexed rows.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the index holds zero rows.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Append a row with searchable text (lowercased once on insert).
    pub fn push(&mut self, item: T, text: &str) {
        self.rows.push(IndexedRow {
            item,
            haystack_lower: text.to_lowercase(),
            fields: Vec::new(),
        });
    }

    /// Append a row with searchable text and `(field, value)` pairs for facet filtering/counting.
    pub fn push_with_fields<I, F, V>(&mut self, item: T, text: &str, fields: I)
    where
        I: IntoIterator<Item = (F, V)>,
        F: AsRef<str>,
        V: AsRef<str>,
    {
        let normalized = fields
            .into_iter()
            .map(|(f, v)| (f.as_ref().to_ascii_lowercase(), v.as_ref().to_lowercase()))
            .collect();
        self.rows.push(IndexedRow {
            item,
            haystack_lower: text.to_lowercase(),
            fields: normalized,
        });
    }

    /// Borrow the indexed item at `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.rows.get(index).map(|row| &row.item)
    }

    /// Iterate over all indexed items in insertion order.
    pub fn items(&self) -> impl Iterator<Item = &T> {
        self.rows.iter().map(|row| &row.item)
    }

    /// Return the indices of all rows matching `query`.
    #[must_use]
    pub fn filter(&self, query: &CompiledQuery) -> Vec<usize> {
        let mut out = Vec::new();
        self.filter_into(query, &mut out);
        out
    }

    /// Populate `out` (clearing it first) with the indices of all rows matching `query`.
    ///
    /// Reusing `out` across keystrokes avoids repeated allocations.
    pub fn filter_into(&self, query: &CompiledQuery, out: &mut Vec<usize>) {
        self.filter_with_into(query, out, |_, _| true);
    }

    /// Return the indices of all rows matching `query` and an additional predicate `extra`.
    pub fn filter_with(
        &self,
        query: &CompiledQuery,
        extra: impl FnMut(usize, &T) -> bool,
    ) -> Vec<usize> {
        let mut out = Vec::new();
        self.filter_with_into(query, &mut out, extra);
        out
    }

    /// Populate `out` with the indices of all rows matching `query` and `extra`.
    pub fn filter_with_into(
        &self,
        query: &CompiledQuery,
        out: &mut Vec<usize>,
        mut extra: impl FnMut(usize, &T) -> bool,
    ) {
        out.clear();
        if query.is_empty() {
            out.reserve(self.rows.len());
            for (idx, row) in self.rows.iter().enumerate() {
                if extra(idx, &row.item) {
                    out.push(idx);
                }
            }
            return;
        }
        for (idx, row) in self.rows.iter().enumerate() {
            let matched = query.matches(row.haystack_lower.as_bytes(), |field, value| {
                row.fields.iter().any(|(f, v)| f == field && v == value)
            });
            if matched && extra(idx, &row.item) {
                out.push(idx);
            }
        }
    }

    /// Compute leave-one-out value counts for **only** the requested `facet`.
    ///
    /// Counting only the currently visible facet popover avoids paying for 10+ hidden facet
    /// groupings on every keystroke.
    #[must_use]
    pub fn count_facet(&self, query: &CompiledQuery, facet: &str) -> BTreeMap<String, usize> {
        let facet_lower = facet.to_ascii_lowercase();
        let mut counts: HashMap<&str, usize> = HashMap::new();
        for row in &self.rows {
            let matched = query.matches_ignoring_field(
                row.haystack_lower.as_bytes(),
                Some(facet_lower.as_str()),
                |field, value| row.fields.iter().any(|(f, v)| f == field && v == value),
            );
            if !matched {
                continue;
            }
            for (f, v) in &row.fields {
                if f == &facet_lower {
                    *counts.entry(v.as_str()).or_insert(0) += 1;
                }
            }
        }
        counts
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect()
    }
}

/// Single-slot memoizer for derived rows or layout artifacts keyed by `K`.
#[derive(Debug, Clone)]
pub struct Memo<K, V> {
    slot: Option<(K, V)>,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> Memo<K, V> {
    /// Create an empty memo slot.
    #[must_use]
    pub const fn new() -> Self {
        Self { slot: None }
    }

    /// Drop any cached value.
    pub fn invalidate(&mut self) {
        self.slot = None;
    }

    /// Whether the cached entry matches `key`.
    #[must_use]
    pub fn is_valid_for(&self, key: &K) -> bool
    where
        K: PartialEq,
    {
        self.slot.as_ref().is_some_and(|(k, _)| k == key)
    }

    /// Return the cached value if `key` matches; otherwise compute, store, and return it.
    pub fn get_or_compute(&mut self, key: K, compute: impl FnOnce() -> V) -> &V
    where
        K: PartialEq,
    {
        if let Some((k, _)) = self.slot.as_ref()
            && *k != key
        {
            self.slot = None;
        }
        &self.slot.get_or_insert_with(|| (key, compute())).1
    }
}

/// Pauses list grouping into a flat list while a search query is active.
///
/// Matches stay immediately visible instead of buried under group headers. If the user picks a
/// grouping explicitly while searching, it overrides only the active search without clobbering the
/// saved preference; clearing the search restores the saved grouping automatically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchGrouping<G> {
    saved: G,
    none: G,
    override_during_search: Option<G>,
    searching: bool,
}

impl<G> SearchGrouping<G> {
    /// Create a controller with the user's `saved` grouping and the ungrouped `none` sentinel.
    #[must_use]
    pub const fn new(saved: G, none: G) -> Self {
        Self {
            saved,
            none,
            override_during_search: None,
            searching: false,
        }
    }

    /// The grouping currently in effect for rendering.
    #[must_use]
    pub const fn active(&self) -> &G {
        if self.searching {
            match &self.override_during_search {
                Some(overridden) => overridden,
                None => &self.none,
            }
        } else {
            &self.saved
        }
    }

    /// The persisted user preference (unaffected by temporary search-time overrides).
    #[must_use]
    pub const fn saved(&self) -> &G {
        &self.saved
    }

    /// Whether a search is currently active.
    #[must_use]
    pub const fn is_searching(&self) -> bool {
        self.searching
    }

    /// Whether grouping is currently paused solely because a search is active.
    #[must_use]
    pub fn is_paused(&self) -> bool
    where
        G: PartialEq,
    {
        self.searching && self.override_during_search.is_none() && self.saved != self.none
    }

    /// Transition search state. Entering or leaving search clears any temporary override.
    pub fn set_searching(&mut self, searching: bool) {
        if self.searching != searching {
            self.searching = searching;
            self.override_during_search = None;
        }
    }

    /// Apply a user-initiated grouping choice.
    ///
    /// While searching, stores a temporary override and returns `false` (do not persist).
    /// Outside search, updates the saved grouping and returns `true` (safe to persist).
    pub fn set_group(&mut self, group: G) -> bool {
        if self.searching {
            self.override_during_search = Some(group);
            false
        } else {
            self.saved = group;
            true
        }
    }
}

/// One recorded search latency sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelaySample {
    /// Query text (or a caller-supplied label).
    pub query: String,
    /// Measured duration in microseconds.
    pub elapsed_us: u64,
    /// Number of matching rows returned.
    pub matches: usize,
}

/// Summary statistics over a [`DelayRing`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DelayStats {
    /// Total samples currently retained in the ring.
    pub count: usize,
    /// Most recently recorded duration in microseconds.
    pub last_us: u64,
    /// 50th percentile (median) in microseconds.
    pub p50_us: u64,
    /// 95th percentile in microseconds.
    pub p95_us: u64,
    /// Maximum duration in microseconds.
    pub max_us: u64,
    /// Count of retained samples meeting or exceeding the ring's slow threshold.
    pub slow_count: usize,
}

/// Bounded ring buffer tracking recent search delays in microseconds.
#[derive(Debug, Clone)]
pub struct DelayRing {
    samples: Vec<DelaySample>,
    capacity: usize,
    head: usize,
    slow_threshold_us: u64,
}

impl DelayRing {
    /// Create a ring holding up to `capacity` samples with the default 16 ms slow threshold.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            samples: Vec::with_capacity(cap),
            capacity: cap,
            head: 0,
            slow_threshold_us: DEFAULT_SLOW_SEARCH_US,
        }
    }

    /// Override the slow-search threshold in microseconds.
    pub const fn set_slow_threshold_us(&mut self, threshold_us: u64) {
        self.slow_threshold_us = threshold_us;
    }

    /// Record one completed search.
    pub fn record(&mut self, query: impl Into<String>, elapsed_us: u64, matches: usize) {
        let sample = DelaySample {
            query: query.into(),
            elapsed_us,
            matches,
        };
        if self.samples.len() < self.capacity {
            self.samples.push(sample);
        } else {
            self.samples[self.head] = sample;
            self.head = (self.head + 1) % self.capacity;
        }
    }

    /// Return retained samples in chronological order (oldest first).
    #[must_use]
    pub fn samples(&self) -> Vec<&DelaySample> {
        let mut out = Vec::with_capacity(self.samples.len());
        if self.samples.len() < self.capacity {
            out.extend(self.samples.iter());
        } else {
            out.extend(self.samples[self.head..].iter());
            out.extend(self.samples[..self.head].iter());
        }
        out
    }

    /// Compute `last`, `p50`, `p95`, `max`, and `slow_count` across retained samples.
    #[must_use]
    pub fn stats(&self) -> DelayStats {
        if self.samples.is_empty() {
            return DelayStats::default();
        }
        let last_idx = if self.samples.len() < self.capacity {
            self.samples.len() - 1
        } else {
            (self.head + self.capacity - 1) % self.capacity
        };
        let last_us = self.samples[last_idx].elapsed_us;
        let slow_count = self
            .samples
            .iter()
            .filter(|s| s.elapsed_us >= self.slow_threshold_us)
            .count();
        let mut sorted: Vec<u64> = self.samples.iter().map(|s| s.elapsed_us).collect();
        sorted.sort_unstable();
        let at = |num: usize, den: usize| -> u64 {
            let idx = (sorted.len() * num).div_ceil(den).saturating_sub(1);
            sorted[idx.min(sorted.len() - 1)]
        };
        DelayStats {
            count: sorted.len(),
            last_us,
            p50_us: at(50, 100),
            p95_us: at(95, 100),
            max_us: *sorted.last().unwrap_or(&0),
            slow_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_query_handles_quotes_negation_fields_and_urls() {
        let tokens = parse_query(
            r#"status:open -tag:wip "release notes" 'hot fix' https://example.com/a - -bare"#,
        );
        assert_eq!(tokens.len(), 6);
        assert_eq!(tokens[0].field.as_deref(), Some("status"));
        assert_eq!(tokens[0].value, "open");
        assert!(!tokens[0].negated);

        assert_eq!(tokens[1].field.as_deref(), Some("tag"));
        assert_eq!(tokens[1].value, "wip");
        assert!(tokens[1].negated);

        assert_eq!(tokens[2].field, None);
        assert_eq!(tokens[2].value, "release notes");

        assert_eq!(tokens[3].field, None);
        assert_eq!(tokens[3].value, "hot fix");

        assert_eq!(tokens[4].field, None);
        assert_eq!(tokens[4].value, "https://example.com/a");

        assert_eq!(tokens[5].field, None);
        assert!(tokens[5].negated);
        assert_eq!(tokens[5].value, "bare");
    }

    #[test]
    fn index_filters_multi_token_facets_and_leave_one_out_counts() {
        let mut index = SearchIndex::new();
        index.push_with_fields(
            "alpha",
            "Daily standup notes",
            [("status", "open"), ("tag", "team")],
        );
        index.push_with_fields(
            "beta",
            "Daily build report",
            [("status", "done"), ("tag", "ci")],
        );
        index.push_with_fields(
            "gamma",
            "Daily backlog wip",
            [("status", "open"), ("tag", "wip")],
        );
        index.push_with_fields(
            "delta",
            "Weekly review",
            [("status", "open"), ("tag", "team")],
        );

        let q = CompiledQuery::parse("daily status:open -tag:wip");
        let hits: Vec<&str> = index
            .filter(&q)
            .into_iter()
            .map(|i| index.get(i).copied().unwrap())
            .collect();
        assert_eq!(hits, vec!["alpha"]);

        // Positive terms on the same facet OR together.
        let q_or = CompiledQuery::parse("daily status:open status:done");
        assert_eq!(index.filter(&q_or), vec![0, 1, 2]);

        // Leave-one-out count for `status` ignores the `status:open` filter while keeping `daily -tag:wip`.
        let status_counts = index.count_facet(&q, "status");
        assert_eq!(status_counts.get("open"), Some(&1));
        assert_eq!(status_counts.get("done"), Some(&1));
    }

    #[test]
    fn memo_recomputes_only_when_key_changes_or_invalidated() {
        let mut memo = Memo::new();
        let mut calls = 0;
        assert_eq!(
            *memo.get_or_compute(1, || {
                calls += 1;
                "one"
            }),
            "one"
        );
        assert_eq!(
            *memo.get_or_compute(1, || {
                calls += 1;
                "again"
            }),
            "one"
        );
        assert_eq!(calls, 1);

        assert_eq!(
            *memo.get_or_compute(2, || {
                calls += 1;
                "two"
            }),
            "two"
        );
        assert_eq!(calls, 2);

        memo.invalidate();
        assert!(!memo.is_valid_for(&2));
        assert_eq!(
            *memo.get_or_compute(2, || {
                calls += 1;
                "two-b"
            }),
            "two-b"
        );
        assert_eq!(calls, 3);
    }

    #[test]
    fn search_grouping_pauses_allows_override_and_restores_saved() {
        let mut g = SearchGrouping::new("project", "none");
        assert_eq!(*g.active(), "project");
        assert!(!g.is_paused());

        g.set_searching(true);
        assert_eq!(*g.active(), "none");
        assert!(g.is_paused());

        // Manual override during search does not overwrite saved preference.
        assert!(!g.set_group("status"));
        assert_eq!(*g.active(), "status");
        assert_eq!(*g.saved(), "project");
        assert!(!g.is_paused());

        // Clearing search restores saved preference.
        g.set_searching(false);
        assert_eq!(*g.active(), "project");

        // Changing grouping outside search persists.
        assert!(g.set_group("day"));
        assert_eq!(*g.saved(), "day");
        assert_eq!(*g.active(), "day");
    }

    #[test]
    fn delay_ring_tracks_percentiles_and_wraps() {
        let mut ring = DelayRing::new(5);
        ring.set_slow_threshold_us(10_000);
        for (q, us) in [
            ("a", 1_000),
            ("b", 2_000),
            ("c", 5_000),
            ("d", 10_000),
            ("e", 25_000),
            ("f", 3_000),
        ] {
            ring.record(q, us, 10);
        }
        let stats = ring.stats();
        assert_eq!(stats.count, 5);
        assert_eq!(stats.last_us, 3_000);
        assert_eq!(stats.p50_us, 5_000);
        assert_eq!(stats.p95_us, 25_000);
        assert_eq!(stats.max_us, 25_000);
        assert_eq!(stats.slow_count, 2);
        let queries: Vec<&str> = ring
            .samples()
            .into_iter()
            .map(|s| s.query.as_str())
            .collect();
        assert_eq!(queries, vec!["b", "c", "d", "e", "f"]);
    }
}
