//! A-share board classification, exact cent limit-price & price-cage formulas,
//! Chinese 1/2-gram stock-name tokenizer with hot-reloadable stopword filtering,
//! and compact `u16` `TagInterner` + `StockDictionary`.

use std::collections::{HashMap, HashSet};

use piranha_proto::{BoardType, StaticStockDictEntry, StrategyConfig};
use smallvec::SmallVec;
use thiserror::Error;

/// Compact `u16` identifier representing an interned industry, concept, region, n-gram, or `+` reason.
pub type TagId = u16;

/// Default 2-character corporate/generic stopwords (`"建设"` is intentionally NOT a stopword).
pub const DEFAULT_STOPWORDS_2GRAM: &[&str] = &[
    "股份", "科技", "集团", "控股", "发展", "实业", "国际", "有限", "公司", "投资",
];

/// Default single-character stopwords derived from pure corporate suffixes.
pub const DEFAULT_STOPWORDS_1GRAM: &[char] = &['股', '份', '科', '技', '集', '团', '控'];

/// Built-in noise concepts (still stored & interned in the dictionary, excluded from §2.3 concept ranking).
pub const BUILTIN_NOISE_CONCEPTS: &[&str] = &[
    "融资融券",
    "转融券标的",
    "深股通",
    "沪股通",
    "标普道琼斯A股",
    "MSCI概念",
    "富时罗素概念",
    "富时罗素概念股",
    "证金持股",
    "汇金持股",
    "社保重仓",
    "QFII重仓",
    "基金重仓",
    "预盈预增",
    "预亏预减",
    "高送转",
    "破净股",
    "低价股",
    "次新股",
    "注册制次新股",
    "同花顺漂亮100",
    "同花顺中特估100",
    "同花顺出海50",
    "央视50",
    "中证500成份股",
    "沪深300样本股",
    "上证50样本股",
    "上证180成份股",
    "上证380成份股",
    "创业板综",
    "专精特新",
];

/// Returns `true` if `tag` is one of the built-in non-thematic index/style noise concepts (`§3.4`).
#[inline]
pub fn is_builtin_noise_concept(tag: &str) -> bool {
    BUILTIN_NOISE_CONCEPTS.contains(&tag.trim())
}

/// Errors returned by dictionary/interner operations when capacity boundaries are reached.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DictionaryError {
    #[error("tag interner u16 capacity ({max}) exceeded while interning `{tag}`")]
    TagCapacityExceeded { max: usize, tag: String },
    #[error("cannot intern empty tag")]
    EmptyTag,
}

/// Extracted Chinese 1-grams and adjacent 2-grams from a cleaned stock name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TokenizedStockName {
    pub clean_stem: String,
    pub ngrams_1: SmallVec<[String; 6]>,
    pub ngrams_2: SmallVec<[String; 6]>,
}

/// Configurable Chinese 1-gram and multi-character stopword filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopwordFilter {
    words_multi: HashSet<String>,
    chars_single: HashSet<char>,
}

impl Default for StopwordFilter {
    fn default() -> Self {
        Self {
            words_multi: DEFAULT_STOPWORDS_2GRAM
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            chars_single: DEFAULT_STOPWORDS_1GRAM.iter().copied().collect(),
        }
    }
}

impl StopwordFilter {
    /// Builds a `StopwordFilter` from `StrategyConfig::stopwords`.
    pub fn from_config_stopwords(stopwords: &[String]) -> Self {
        let mut filter = Self {
            words_multi: HashSet::new(),
            chars_single: HashSet::new(),
        };
        filter.update_from_config_stopwords(stopwords);
        filter
    }

    /// Replaces active stopwords from runtime `StrategyConfig::stopwords`.
    ///
    /// Single-character items in `stopwords` populate the 1-gram stopword set directly;
    /// multi-character items populate the multi-char stopword set, and pure corporate
    /// suffix words (`"股份"`, `"科技"`, `"集团"`, `"控股"`) also project their suffix characters
    /// into the 1-gram stopword set.
    pub fn update_from_config_stopwords(&mut self, stopwords: &[String]) {
        self.words_multi.clear();
        self.chars_single.clear();

        for raw in stopwords {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut chars = trimmed.chars();
            let Some(first) = chars.next() else {
                continue;
            };
            if chars.next().is_none() {
                self.chars_single.insert(first);
            } else {
                self.words_multi.insert(trimmed.to_string());
                match trimmed {
                    "股份" => self.chars_single.extend(['股', '份']),
                    "科技" => self.chars_single.extend(['科', '技']),
                    "集团" => self.chars_single.extend(['集', '团']),
                    "控股" => {
                        self.chars_single.insert('控');
                    }
                    _ => {}
                }
            }
        }
    }

    /// Returns `true` if `token` (1-gram or multi-char tag) is classified as noise.
    #[inline]
    pub fn is_noise(&self, token: &str) -> bool {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return true;
        }
        let mut chars = trimmed.chars();
        let Some(first) = chars.next() else {
            return true;
        };
        if chars.next().is_none() {
            self.chars_single.contains(&first)
        } else {
            self.words_multi.contains(trimmed)
        }
    }

    /// Returns a reference to the multi-character stopword set.
    pub fn multi_stopwords(&self) -> &HashSet<String> {
        &self.words_multi
    }

    /// Returns a reference to the single-character stopword set.
    pub fn single_stopwords(&self) -> &HashSet<char> {
        &self.chars_single
    }
}

/// Bidirectional `u16` string interner with `O(1)` `id -> &str` and `id -> is_noise` lookup.
#[derive(Debug, Clone, Default)]
pub struct TagInterner {
    to_id: HashMap<String, TagId>,
    strings: Vec<String>,
    noise_flags: Vec<bool>,
}

impl TagInterner {
    /// Creates an empty `TagInterner`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fallibly interns `raw` into a compact `u16` `TagId`.
    pub fn try_intern_with_filter(
        &mut self,
        raw: &str,
        filter: &StopwordFilter,
    ) -> Result<TagId, DictionaryError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(DictionaryError::EmptyTag);
        }
        if let Some(&existing) = self.to_id.get(trimmed) {
            return Ok(existing);
        }
        if self.strings.len() >= usize::from(u16::MAX) {
            return Err(DictionaryError::TagCapacityExceeded {
                max: usize::from(u16::MAX),
                tag: trimmed.to_string(),
            });
        }
        let id = self.strings.len() as TagId;
        let owned = trimmed.to_string();
        let is_noise = filter.is_noise(trimmed);
        self.strings.push(owned.clone());
        self.noise_flags.push(is_noise);
        self.to_id.insert(owned, id);
        Ok(id)
    }

    /// Interns a non-empty tag string, returning `None` if empty or if `u16` capacity is exhausted.
    #[inline]
    pub fn intern_with_filter(&mut self, raw: &str, filter: &StopwordFilter) -> Option<TagId> {
        self.try_intern_with_filter(raw, filter).ok()
    }

    /// Looks up the `TagId` of an already-interned string without inserting.
    #[inline]
    pub fn lookup(&self, raw: &str) -> Option<TagId> {
        self.to_id.get(raw.trim()).copied()
    }

    /// Resolves `id -> &str` in `O(1)`.
    #[inline]
    pub fn resolve(&self, id: TagId) -> Option<&str> {
        self.strings.get(usize::from(id)).map(String::as_str)
    }

    /// Resolves `id -> is_noise` in `O(1)`.
    #[inline]
    pub fn is_noise(&self, id: TagId) -> bool {
        self.noise_flags.get(usize::from(id)).copied().unwrap_or(false)
    }

    /// Total number of unique interned tags.
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// Returns `true` if no tags have been interned.
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    /// Recomputes `is_noise` flags across all interned tags in `O(num_tags)` without changing `TagId`s.
    pub fn refresh_noise_flags(&mut self, filter: &StopwordFilter) {
        for (idx, tag) in self.strings.iter().enumerate() {
            self.noise_flags[idx] = filter.is_noise(tag);
        }
    }
}

/// Per-stock static gene profile with `u16` interned tag vectors and precomputed limit prices.
#[derive(Debug, Clone, PartialEq)]
pub struct StockStaticProfile {
    pub code: String,
    pub name: String,
    pub board: BoardType,
    pub is_st: bool,
    pub industry_l1: String,
    pub industry_l2: String,
    pub industry_l3_id: Option<TagId>,
    pub province_id: Option<TagId>,
    pub city_id: Option<TagId>,
    pub concept_ids: SmallVec<[TagId; 24]>,
    pub ngram1_ids: SmallVec<[TagId; 6]>,
    pub ngram2_ids: SmallVec<[TagId; 6]>,
    pub hist_reason_ids: SmallVec<[TagId; 8]>,
    pub intraday_reason_ids: SmallVec<[TagId; 8]>,
    pub float_mkt_cap_yi: f32,
    pub prev_close_cents: u32,
    pub limit_up_cents: Option<u32>,
    pub limit_down_cents: Option<u32>,
}

/// In-memory static stock gene dictionary and shared `TagInterner`.
#[derive(Debug, Clone, Default)]
pub struct StockDictionary {
    interner: TagInterner,
    stopword_filter: StopwordFilter,
    profiles: HashMap<String, StockStaticProfile>,
}

impl StockDictionary {
    /// Creates a new `StockDictionary` with default stopwords.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a `StockDictionary` initialized from `StrategyConfig`.
    pub fn with_strategy(config: &StrategyConfig) -> Self {
        let mut dict = Self::new();
        dict.update_stopwords(&config.stopwords);
        dict
    }

    /// Shared reference to the underlying `TagInterner`.
    pub fn interner(&self) -> &TagInterner {
        &self.interner
    }

    /// Mutable reference to the underlying `TagInterner`.
    pub fn interner_mut(&mut self) -> &mut TagInterner {
        &mut self.interner
    }

    /// Shared reference to the active `StopwordFilter`.
    pub fn stopword_filter(&self) -> &StopwordFilter {
        &self.stopword_filter
    }

    /// Dynamically updates stopwords from `StrategyConfig::stopwords` and refreshes all interned `is_noise` flags.
    pub fn update_stopwords(&mut self, stopwords: &[String]) {
        self.stopword_filter.update_from_config_stopwords(stopwords);
        self.interner.refresh_noise_flags(&self.stopword_filter);
    }

    /// Interns a non-empty tag string using the dictionary's active stopword filter.
    pub fn intern_tag(&mut self, raw: &str) -> Option<TagId> {
        self.interner
            .try_intern_with_filter(raw, &self.stopword_filter)
            .ok()
    }

    /// Inserts or refreshes a stock's static dictionary entry, preserving existing `prev_close` and reason bindings.
    pub fn upsert_static_entry(&mut self, entry: StaticStockDictEntry) -> &StockStaticProfile {
        let code = normalize_stock_code(&entry.code).to_string();
        let is_unlimited = entry.board == BoardType::UnlimitedNew;
        let (board, classified_st) = classify_board(&code, &entry.name, is_unlimited);
        let is_st = entry.is_st || classified_st;

        let industry_l3_id = self.intern_tag(&entry.industry_l3);
        let province_id = self.intern_tag(&entry.province);
        let city_id = self.intern_tag(&entry.city);

        let mut concept_ids: SmallVec<[TagId; 24]> = SmallVec::new();
        for c in &entry.concepts {
            if let Some(id) = self.intern_tag(c) {
                if !concept_ids.contains(&id) {
                    concept_ids.push(id);
                }
            }
        }

        let tokenized = tokenize_stock_name(&entry.name);
        let mut ngram1_ids: SmallVec<[TagId; 6]> = SmallVec::new();
        for g1 in &tokenized.ngrams_1 {
            if let Some(id) = self.intern_tag(g1) {
                if !ngram1_ids.contains(&id) {
                    ngram1_ids.push(id);
                }
            }
        }
        let mut ngram2_ids: SmallVec<[TagId; 6]> = SmallVec::new();
        for g2 in &tokenized.ngrams_2 {
            if let Some(id) = self.intern_tag(g2) {
                if !ngram2_ids.contains(&id) {
                    ngram2_ids.push(id);
                }
            }
        }

        let (prev_close_cents, hist_reason_ids, intraday_reason_ids) =
            if let Some(existing) = self.profiles.remove(&code) {
                (
                    existing.prev_close_cents,
                    existing.hist_reason_ids,
                    existing.intraday_reason_ids,
                )
            } else {
                (0, SmallVec::new(), SmallVec::new())
            };

        let limits = calc_limit_prices_cents(prev_close_cents, board);
        let profile = StockStaticProfile {
            code: code.clone(),
            name: entry.name,
            board,
            is_st,
            industry_l1: entry.industry_l1,
            industry_l2: entry.industry_l2,
            industry_l3_id,
            province_id,
            city_id,
            concept_ids,
            ngram1_ids,
            ngram2_ids,
            hist_reason_ids,
            intraday_reason_ids,
            float_mkt_cap_yi: entry.float_mkt_cap_yi,
            prev_close_cents,
            limit_up_cents: limits.map(|x| x.0),
            limit_down_cents: limits.map(|x| x.1),
        };
        self.profiles.entry(code).or_insert(profile)
    }

    /// Updates `prev_close_cents` for `code` and recomputes exact `(limit_up_cents, limit_down_cents)`.
    pub fn set_prev_close_cents(
        &mut self,
        code: &str,
        prev_close_cents: u32,
    ) -> Option<(Option<u32>, Option<u32>)> {
        let norm = normalize_stock_code(code);
        let profile = self.profiles.get_mut(norm)?;
        profile.prev_close_cents = prev_close_cents;
        let limits = calc_limit_prices_cents(prev_close_cents, profile.board);
        profile.limit_up_cents = limits.map(|x| x.0);
        profile.limit_down_cents = limits.map(|x| x.1);
        Some((profile.limit_up_cents, profile.limit_down_cents))
    }

    /// Splits a `+`-delimited historical limit-up reason string, interns each sub-reason, and binds them to `code`.
    pub fn bind_hist_reasons_plus(&mut self, code: &str, raw_reason: &str) -> SmallVec<[TagId; 8]> {
        let ids = self.intern_plus_reasons(raw_reason);
        let norm = normalize_stock_code(code);
        if let Some(profile) = self.profiles.get_mut(norm) {
            for &id in &ids {
                if !profile.hist_reason_ids.contains(&id) {
                    profile.hist_reason_ids.push(id);
                }
            }
        }
        ids
    }

    /// Splits a `+`-delimited intraday limit-up reason string (e.g. `"兵装重组+汽车光电+智能眼镜+央企"`),
    /// dynamically interns each sub-reason, and binds them to `code`'s `intraday_reason_ids`.
    pub fn bind_intraday_reasons_plus(
        &mut self,
        code: &str,
        raw_reason: &str,
    ) -> SmallVec<[TagId; 8]> {
        let ids = self.intern_plus_reasons(raw_reason);
        let norm = normalize_stock_code(code);
        if let Some(profile) = self.profiles.get_mut(norm) {
            profile.intraday_reason_ids.clear();
            for &id in &ids {
                if !profile.intraday_reason_ids.contains(&id) {
                    profile.intraday_reason_ids.push(id);
                }
            }
        }
        ids
    }

    /// Interns all `+`-split sub-reasons without binding to a specific stock.
    pub fn intern_plus_reasons(&mut self, raw_reason: &str) -> SmallVec<[TagId; 8]> {
        let mut ids = SmallVec::new();
        for part in split_plus_reasons(raw_reason) {
            if let Some(id) = self.intern_tag(part) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        ids
    }

    /// Looks up a stock profile by code (`"002189"`, `"sz002189"`, or `"002189.SZ"`).
    pub fn get(&self, code: &str) -> Option<&StockStaticProfile> {
        self.profiles.get(normalize_stock_code(code))
    }

    /// Mutably looks up a stock profile by code.
    pub fn get_mut(&mut self, code: &str) -> Option<&mut StockStaticProfile> {
        self.profiles.get_mut(normalize_stock_code(code))
    }

    /// Number of stocks stored in the dictionary.
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// Returns `true` if no stock profiles have been loaded.
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Iterates over all `(code, profile)` pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &StockStaticProfile)> {
        self.profiles.iter()
    }

    /// Resolves `TagId -> &str`.
    #[inline]
    pub fn tag_str(&self, id: TagId) -> Option<&str> {
        self.interner.resolve(id)
    }

    /// Resolves `TagId -> is_noise`.
    #[inline]
    pub fn is_tag_noise(&self, id: TagId) -> bool {
        self.interner.is_noise(id)
    }

    /// Returns `true` if `id` is a noise concept under either runtime `StrategyConfig.stopwords`
    /// or the built-in THS noise concept list (`§3.4`).
    #[inline]
    pub fn is_concept_noise(&self, id: TagId) -> bool {
        self.interner.is_noise(id)
            || self
                .interner
                .resolve(id)
                .is_some_and(is_builtin_noise_concept)
    }

    /// Replaces `concept_ids` for each stock covered by `ths_concepts` (with non-empty THS lists),
    /// interning concepts via `TagInterner` so limit-up reasons and concepts share `TagId`s.
    /// Stocks not covered by `ths_concepts` keep their existing (e.g. Eastmoney) concepts.
    pub fn apply_ths_concepts(&mut self, ths_concepts: &HashMap<String, Vec<String>>) -> usize {
        let mut updated = 0usize;
        let mut sorted_codes: Vec<&String> = ths_concepts.keys().collect();
        sorted_codes.sort_unstable();

        for raw_code in sorted_codes {
            let Some(concepts) = ths_concepts.get(raw_code) else {
                continue;
            };
            if concepts.is_empty() {
                continue;
            }
            let norm = normalize_stock_code(raw_code).to_string();
            if !self.profiles.contains_key(&norm) {
                continue;
            }
            let mut new_ids: SmallVec<[TagId; 24]> = SmallVec::new();
            for c in concepts {
                if let Some(id) = self.intern_tag(c) {
                    if !new_ids.contains(&id) {
                        new_ids.push(id);
                    }
                }
            }
            if !new_ids.is_empty() {
                if let Some(profile) = self.profiles.get_mut(&norm) {
                    profile.concept_ids = new_ids;
                    updated += 1;
                }
            }
        }
        updated
    }
}

/// Normalizes an A-share stock code by stripping optional exchange prefixes/suffixes (`sz002189`, `002189.SZ` -> `002189`).
///
/// Validates ASCII prefixes/suffixes via `&[u8]` prior to slicing `&str` so arbitrary multibyte UTF-8
/// inputs (e.g. `"中光学"` or `"002189中a"`) never panic on non-character boundaries.
pub fn normalize_stock_code(raw: &str) -> &str {
    let mut s = raw.trim();
    let bytes = s.as_bytes();
    if bytes.len() >= 8 {
        let prefix = &bytes[..2];
        if (prefix.eq_ignore_ascii_case(b"sh")
            || prefix.eq_ignore_ascii_case(b"sz")
            || prefix.eq_ignore_ascii_case(b"bj"))
            && bytes[2].is_ascii_digit()
        {
            s = &s[2..];
        }
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 9 {
        let tail = &bytes[bytes.len() - 3..];
        if tail.eq_ignore_ascii_case(b".sh")
            || tail.eq_ignore_ascii_case(b".sz")
            || tail.eq_ignore_ascii_case(b".bj")
        {
            s = &s[..s.len() - 3];
        }
    }
    s
}

/// Classifies an A-share stock into `(BoardType, is_st)` per updated SSE/SZSE/BSE exchange rules.
///
/// Main-Board risk-warning stocks (`ST`, `*ST`, `SST`) execute under `BoardType::Main10` (`10%`)
/// while carrying `is_st = true`.
pub fn classify_board(code: &str, name: &str, is_unlimited_new: bool) -> (BoardType, bool) {
    let clean_code = normalize_stock_code(code);
    let is_st = name.to_ascii_uppercase().contains("ST")
        || name.contains("ＳＴ")
        || name.contains("ｓｔ");

    if is_unlimited_new {
        return (BoardType::UnlimitedNew, is_st);
    }
    if clean_code.starts_with("688") || clean_code.starts_with("689") {
        return (BoardType::Star20, is_st);
    }
    if clean_code.starts_with("300") || clean_code.starts_with("301") {
        return (BoardType::ChiNext20, is_st);
    }
    if clean_code.starts_with('8') || clean_code.starts_with("92") || clean_code.starts_with("43") {
        return (BoardType::Bse30, is_st);
    }
    (BoardType::Main10, is_st)
}

/// Computes `(limit_up_cents, limit_down_cents)` using exact integer-cent half-up rounding:
/// `limit_up = (prev_close_cents * (100 + pct) + 50) / 100`,
/// `limit_down = (prev_close_cents * (100 - pct) + 50) / 100`, saturating at `u32::MAX`.
#[inline]
pub fn calc_limit_prices_cents(prev_close_cents: u32, board: BoardType) -> Option<(u32, u32)> {
    if prev_close_cents == 0 {
        return None;
    }
    let pct = u64::from(board.limit_ratio_pct()?);
    let base = u64::from(prev_close_cents);
    let limit_up = ((base * (100 + pct) + 50) / 100).min(u64::from(u32::MAX)) as u32;
    let limit_down = ((base * (100 - pct) + 50) / 100).min(u64::from(u32::MAX)) as u32;
    Some((limit_up, limit_down))
}

/// Computes the 2% / 10-tick continuous-auction order price cage `(max_buy_cents, min_sell_cents)`,
/// saturating at `u32::MAX`.
#[inline]
pub fn calc_price_cage_cents(ref_cents: u32) -> (u32, u32) {
    if ref_cents == 0 {
        return (0, 0);
    }
    let base = u64::from(ref_cents);
    let pct_up = ((base * 102 + 50) / 100).min(u64::from(u32::MAX)) as u32;
    let pct_down = ((base * 98 + 50) / 100).min(u64::from(u32::MAX)) as u32;
    let max_buy = pct_up.max(ref_cents.saturating_add(10));
    let min_sell = pct_down.min(ref_cents.saturating_sub(10));
    (max_buy, min_sell)
}

#[inline]
fn is_cjk_ideograph(ch: char) -> bool {
    matches!(
        ch,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3007}'
    )
}

/// Strips exchange risk/listing affixes (`*ST`, `ST`, `SST`, `N`, `C`, `-U`, `-W`, `-UW`, `A`, `B`, ASCII/whitespace),
/// returning the pure Chinese stem.
pub fn strip_stock_affixes(name: &str) -> String {
    name.chars().filter(|&c| is_cjk_ideograph(c)).collect()
}

/// Extracts deduplicated Chinese 1-grams and adjacent 2-grams from a stock name after stripping
/// prefixes/suffixes (`*ST`, `ST`, `SST`, `N`, `C`, `-U`, `-W`, `-UW`, `A`, `B`) and ASCII/whitespace.
pub fn tokenize_stock_name(name: &str) -> TokenizedStockName {
    let mut clean_stem = String::new();
    let mut ngrams_1: SmallVec<[String; 6]> = SmallVec::new();
    let mut ngrams_2: SmallVec<[String; 6]> = SmallVec::new();
    let mut current_run: SmallVec<[char; 8]> = SmallVec::new();

    let mut flush_run = |run: &mut SmallVec<[char; 8]>| {
        if run.is_empty() {
            return;
        }
        for &ch in run.iter() {
            clean_stem.push(ch);
            let mut s1 = String::with_capacity(4);
            s1.push(ch);
            if !ngrams_1.iter().any(|existing| existing == &s1) {
                ngrams_1.push(s1);
            }
        }
        for pair in run.windows(2) {
            let mut s2 = String::with_capacity(8);
            s2.push(pair[0]);
            s2.push(pair[1]);
            if !ngrams_2.iter().any(|existing| existing == &s2) {
                ngrams_2.push(s2);
            }
        }
        run.clear();
    };

    for ch in name.chars() {
        if is_cjk_ideograph(ch) {
            current_run.push(ch);
        } else {
            flush_run(&mut current_run);
        }
    }
    flush_run(&mut current_run);

    TokenizedStockName {
        clean_stem,
        ngrams_1,
        ngrams_2,
    }
}

/// Hard cap on unique `+`-delimited reasons returned by `split_plus_reasons` (`R3`).
pub const MAX_SPLIT_REASONS: usize = 64;

/// Maximum byte prefix inspected by `split_plus_reasons` to guarantee bounded linear work (`R3`).
const MAX_REASON_INPUT_BYTES: usize = 4_096;

/// Maximum delimiter tokens scanned before terminating early (`R3`).
const MAX_REASON_TOKENS_SCANNED: usize = 512;

/// Splits `+`-delimited (or fullwidth `＋`-delimited) limit-up reason strings into clean non-empty
/// sub-reasons in strictly bounded `O(N)` time using a `HashSet` at the first stage (`R3`).
pub fn split_plus_reasons(raw_reason: &str) -> SmallVec<[&str; 8]> {
    let bounded = if raw_reason.len() > MAX_REASON_INPUT_BYTES {
        let mut end = MAX_REASON_INPUT_BYTES;
        while end > 0 && !raw_reason.is_char_boundary(end) {
            end -= 1;
        }
        &raw_reason[..end]
    } else {
        raw_reason
    };

    let mut out = SmallVec::new();
    let mut seen: HashSet<&str> = HashSet::with_capacity(16);
    for seg in bounded.split(['+', '＋']).take(MAX_REASON_TOKENS_SCANNED) {
        let trimmed = seg.trim();
        if !trimmed.is_empty() && seen.insert(trimmed) {
            out.push(trimmed);
            if out.len() >= MAX_SPLIT_REASONS {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_classification_and_half_up_limit_prices_across_all_boards() {
        // 1. Main10 standard stock: 002189 中光学 (prev_close 17.36 -> limit_up 19.10, limit_down 15.62)
        let (board, is_st) = classify_board("002189", "中光学", false);
        assert_eq!(board, BoardType::Main10);
        assert!(!is_st);
        assert_eq!(calc_limit_prices_cents(1736, board), Some((1910, 1562)));
        assert_eq!(normalize_stock_code("sz002189"), "002189");
        assert_eq!(normalize_stock_code("002189.SZ"), "002189");

        // Half-up .5 cent boundary: 10.05 -> +10% = 11.055 -> 11.06; -10% = 9.045 -> 9.05
        assert_eq!(
            calc_limit_prices_cents(1005, BoardType::Main10),
            Some((1106, 905))
        );

        // 2. Main-Board normal & *ST risk-warning stocks: BOTH use Main10 (10% limit!) while ST carries is_st = true
        let (b_pingan, st_pingan) = classify_board("000001", "平安银行", false);
        assert_eq!(b_pingan, BoardType::Main10);
        assert!(!st_pingan);

        let (b_st_main, is_st_main) = classify_board("000608", "*ST景峰", false);
        assert_eq!(b_st_main, BoardType::Main10);
        assert!(is_st_main);
        assert_eq!(calc_limit_prices_cents(355, b_st_main), Some((391, 320)));

        let (b_sst_sh, is_sst_sh) = classify_board("600518", "SST康美", false);
        assert_eq!(b_sst_sh, BoardType::Main10);
        assert!(is_sst_sh);
        assert_eq!(calc_limit_prices_cents(210, b_sst_sh), Some((231, 189)));

        // 3. ChiNext 20%: 301583 托伦斯 & ST ChiNext
        let (b_chinext, st_chinext) = classify_board("301583", "托伦斯", false);
        assert_eq!(b_chinext, BoardType::ChiNext20);
        assert!(!st_chinext);
        assert_eq!(calc_limit_prices_cents(2453, b_chinext), Some((2944, 1962)));

        // 4. STAR 20%: 688237 超卓航科
        let (b_star, st_star) = classify_board("688237", "超卓航科", false);
        assert_eq!(b_star, BoardType::Star20);
        assert!(!st_star);
        assert_eq!(calc_limit_prices_cents(3333, b_star), Some((4000, 2666)));

        // 5. BSE 30%: 831152, 920001, 430047
        let (b_bse8, st_bse8) = classify_board("831152", "昆工科技", false);
        assert_eq!(b_bse8, BoardType::Bse30);
        assert!(!st_bse8);
        assert_eq!(calc_limit_prices_cents(1525, b_bse8), Some((1983, 1068)));

        let (b_bse92, _) = classify_board("920001", "纬达光电", false);
        assert_eq!(b_bse92, BoardType::Bse30);
        let (b_bse43, _) = classify_board("430047", "诺思兰德", false);
        assert_eq!(b_bse43, BoardType::Bse30);

        // 6. UnlimitedNew (first 5 IPO days on SSE/SZSE or day 1 on BSE)
        let (b_ipo, st_ipo) = classify_board("301600", "N新股", true);
        assert_eq!(b_ipo, BoardType::UnlimitedNew);
        assert!(!st_ipo);
        assert_eq!(calc_limit_prices_cents(2500, b_ipo), None);
        assert_eq!(calc_limit_prices_cents(0, BoardType::Main10), None);
    }

    #[test]
    fn price_cage_handles_both_two_percent_and_ten_tick_regimes() {
        // Low-priced stock (3.00 RMB = 300 cents): 10-tick (0.10 RMB) dominates 2% (0.06 RMB)
        assert_eq!(calc_price_cage_cents(300), (310, 290));

        // Mid/high-priced stock (20.00 RMB = 2000 cents): 2% (0.40 RMB) dominates 10-tick (0.10 RMB)
        assert_eq!(calc_price_cage_cents(2000), (2040, 1960));

        // Half-up rounding on 2%: 12.25 RMB (1225 cents) * 1.02 = 1249.5 -> 1250; * 0.98 = 1200.5 -> 1201
        assert_eq!(calc_price_cage_cents(1225), (1250, 1201));

        // Sub-0.10 RMB edge guard never underflows
        assert_eq!(calc_price_cage_cents(5), (15, 0));
    }

    #[test]
    fn chinese_tokenizer_and_runtime_stopword_updates_work_accurately() {
        let filter = StopwordFilter::default();

        // "中光学" -> 1-grams ["中", "光", "学"], 2-grams ["中光", "光学"], zero noise
        let tok_zgx = tokenize_stock_name("中光学");
        assert_eq!(tok_zgx.ngrams_1.as_slice(), &["中", "光", "学"]);
        assert_eq!(tok_zgx.ngrams_2.as_slice(), &["中光", "光学"]);
        assert!(tok_zgx.ngrams_1.iter().all(|g| !filter.is_noise(g)));
        assert!(tok_zgx.ngrams_2.iter().all(|g| !filter.is_noise(g)));

        // "瑞星股份" -> "瑞星" non-noise, "股份" noise; '瑞','星' non-noise, '股','份' noise
        let tok_rx = tokenize_stock_name("瑞星股份");
        assert_eq!(tok_rx.ngrams_1.as_slice(), &["瑞", "星", "股", "份"]);
        assert_eq!(tok_rx.ngrams_2.as_slice(), &["瑞星", "星股", "股份"]);
        assert!(!filter.is_noise("瑞星"));
        assert!(filter.is_noise("股份"));
        assert!(!filter.is_noise("瑞"));
        assert!(!filter.is_noise("星"));
        assert!(filter.is_noise("股"));
        assert!(filter.is_noise("份"));

        // "*ST景峰" & "百济-U" & "万科A" -> affixes cleanly stripped
        let tok_st = tokenize_stock_name("*ST景峰");
        assert_eq!(strip_stock_affixes("*ST景峰"), "景峰");
        assert_eq!(tok_st.clean_stem, "景峰");
        assert_eq!(tok_st.ngrams_1.as_slice(), &["景", "峰"]);
        assert_eq!(tok_st.ngrams_2.as_slice(), &["景峰"]);

        let tok_u = tokenize_stock_name("百济-UW");
        assert_eq!(tok_u.ngrams_2.as_slice(), &["百济"]);
        let tok_a = tokenize_stock_name("深物业A");
        assert_eq!(tok_a.ngrams_2.as_slice(), &["深物", "物业"]);

        // "建设工业" -> "建设" MUST NOT be a stopword by default!
        let tok_js = tokenize_stock_name("建设工业");
        assert_eq!(tok_js.ngrams_2.as_slice(), &["建设", "设工", "工业"]);
        assert!(!filter.is_noise("建设"));
    }

    #[test]
    fn stock_dictionary_interns_tags_reasons_and_hot_reloads_stopwords() {
        let mut dict = StockDictionary::new();
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "电子".to_string(),
            industry_l2: "光学光电子".to_string(),
            industry_l3: "光学元件".to_string(),
            concepts: vec!["智能眼镜".to_string(), "军工信息化".to_string()],
            province: "河南".to_string(),
            city: "南阳".to_string(),
            float_mkt_cap_yi: 50.1,
        });
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "002265".to_string(),
            name: "建设工业".to_string(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "国防军工".to_string(),
            industry_l2: "地面兵装".to_string(),
            industry_l3: "兵装集团".to_string(),
            concepts: vec!["机器人概念".to_string()],
            province: "云南".to_string(),
            city: "昆明".to_string(),
            float_mkt_cap_yi: 98.4,
        });
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "002156".to_string(),
            name: "瑞星股份".to_string(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "机械设备".to_string(),
            industry_l2: "专用设备".to_string(),
            industry_l3: "燃气设备".to_string(),
            concepts: vec!["天然气".to_string()],
            province: "河北".to_string(),
            city: "衡水".to_string(),
            float_mkt_cap_yi: 12.5,
        });

        assert_eq!(dict.len(), 3);
        assert_eq!(
            dict.set_prev_close_cents("002189", 1736),
            Some((Some(1910), Some(1562)))
        );

        let hist_ids = dict.bind_hist_reasons_plus("002189", "央企改革+光学显示");
        assert_eq!(hist_ids.len(), 2);

        let reason_ids =
            dict.bind_intraday_reasons_plus("002189", "兵装重组+汽车光电+智能眼镜+央企");
        assert_eq!(reason_ids.len(), 4);
        let resolved_reasons: Vec<&str> = reason_ids
            .iter()
            .filter_map(|&id| dict.tag_str(id))
            .collect();
        assert_eq!(
            resolved_reasons,
            vec!["兵装重组", "汽车光电", "智能眼镜", "央企"]
        );

        let zgx = dict.get("002189").unwrap();
        assert_eq!(zgx.limit_up_cents, Some(1910));
        assert_eq!(zgx.limit_down_cents, Some(1562));
        assert_eq!(zgx.hist_reason_ids.len(), 2);
        // "智能眼镜" was already interned from concepts -> must share the exact same TagId!
        assert!(zgx.concept_ids.contains(&reason_ids[2]));

        let id_gufen = dict.interner().lookup("股份").unwrap();
        let id_jianshe = dict.interner().lookup("建设").unwrap();
        assert!(dict.is_tag_noise(id_gufen));
        assert!(!dict.is_tag_noise(id_jianshe));

        // Runtime StrategyConfig::default() marks "中国" as 2-gram noise while keeping '中' non-noise!
        let default_cfg = StrategyConfig::default();
        dict.update_stopwords(&default_cfg.stopwords);
        let id_zhong = dict.interner().lookup("中").unwrap();
        assert!(!dict.is_tag_noise(id_zhong));
        assert!(dict.is_tag_noise(id_gufen));
        let id_gu_single = dict.interner().lookup("股").unwrap();
        assert!(dict.is_tag_noise(id_gu_single));

        // Runtime StrategyConfig::stopwords hot-reload flips noise flags without invalidating TagIds
        let mut custom_cfg = StrategyConfig::default();
        custom_cfg.stopwords = vec!["建设".to_string(), "工业".to_string(), "星".to_string()];
        dict.update_stopwords(&custom_cfg.stopwords);
        assert!(!dict.is_tag_noise(id_gufen));
        assert!(!dict.is_tag_noise(id_gu_single));
        assert!(dict.is_tag_noise(id_jianshe));
        let id_xing = dict.interner().lookup("星").unwrap();
        assert!(dict.is_tag_noise(id_xing));
    }

    #[test]
    fn normalize_stock_code_multibyte_utf8_safety_and_interner_u32_saturation() {
        // Multibyte UTF-8 strings (9+ bytes with non-ASCII char boundaries at index 2 and len-3) must NEVER panic!
        assert_eq!(normalize_stock_code("中光学"), "中光学");
        assert_eq!(normalize_stock_code("002189中a"), "002189中a");
        assert_eq!(normalize_stock_code("sz中光学"), "sz中光学");
        assert_eq!(normalize_stock_code("中光学.SZ"), "中光学");
        assert_eq!(normalize_stock_code("SH600518.SH"), "600518");

        let mut dict = StockDictionary::new();
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "002189".to_string(),
            name: "中光学".to_string(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "电子".to_string(),
            industry_l2: "光学光电子".to_string(),
            industry_l3: "光学元件".to_string(),
            concepts: vec!["军工".to_string()],
            province: "河南".to_string(),
            city: "南阳".to_string(),
            float_mkt_cap_yi: 50.1,
        });
        assert!(dict.get("中光学").is_none());
        assert!(dict.get("002189中a").is_none());
        assert!(dict.get("sz002189.SZ").is_some());

        // TagInterner::intern_with_filter returns None on empty/whitespace instead of aliasing TagId(0)
        let filter = StopwordFilter::default();
        let mut interner = TagInterner::new();
        let id0 = interner.intern_with_filter("兵装重组", &filter);
        assert_eq!(id0, Some(0));
        assert_eq!(interner.intern_with_filter("", &filter), None);
        assert_eq!(interner.intern_with_filter("   ", &filter), None);

        // Extreme u32::MAX saturation in calc_limit_prices_cents and calc_price_cage_cents
        let (up_max, down_max) = calc_limit_prices_cents(u32::MAX, BoardType::Bse30).unwrap();
        assert_eq!(up_max, u32::MAX);
        assert!(down_max < u32::MAX && down_max > 0);

        let (cage_buy_max, cage_sell_max) = calc_price_cage_cents(u32::MAX);
        assert_eq!(cage_buy_max, u32::MAX);
        assert!(cage_sell_max < u32::MAX && cage_sell_max > 0);
    }

    #[test]
    fn ths_concepts_replace_em_for_covered_keep_em_for_uncovered_and_preserve_noise_in_dict() {
        let mut dict = StockDictionary::with_strategy(&StrategyConfig::default());
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "000158".to_string(),
            name: "常山北明".to_string(),
            board: BoardType::Main10,
            is_st: false,
            industry_l1: "计算机".to_string(),
            industry_l2: "IT服务".to_string(),
            industry_l3: "IT服务Ⅱ".to_string(),
            concepts: vec!["东财旧概念".to_string()],
            province: "河北".to_string(),
            city: "石家庄".to_string(),
            float_mkt_cap_yi: 310.0,
        });
        dict.upsert_static_entry(StaticStockDictEntry {
            code: "300750".to_string(),
            name: "宁德时代".to_string(),
            board: BoardType::ChiNext20,
            is_st: false,
            industry_l1: "电力设备".to_string(),
            industry_l2: "电池".to_string(),
            industry_l3: "锂电池".to_string(),
            concepts: vec!["东财保留概念".to_string()],
            province: "福建".to_string(),
            city: "宁德".to_string(),
            float_mkt_cap_yi: 9600.0,
        });

        let ths_map = HashMap::from([(
            "000158".to_string(),
            vec![
                "华为昇腾".to_string(),
                "融资融券".to_string(),
                "专精特新".to_string(),
                "科技".to_string(),
            ],
        )]);
        assert_eq!(dict.apply_ths_concepts(&ths_map), 1);

        // Covered code replaced EM concepts with THS concepts (noise concepts still stored in dict)
        let csbm = dict.get("000158").unwrap();
        let csbm_names: Vec<&str> = csbm
            .concept_ids
            .iter()
            .filter_map(|&id| dict.tag_str(id))
            .collect();
        assert_eq!(
            csbm_names,
            vec!["华为昇腾", "融资融券", "专精特新", "科技"]
        );
        assert!(!csbm_names.contains(&"东财旧概念"));

        // Non-noise concepts pass §2.3 noise check; built-in noise & StrategyConfig stopwords are excluded
        let ranked_names: Vec<&str> = csbm
            .concept_ids
            .iter()
            .copied()
            .filter(|&id| !dict.is_concept_noise(id))
            .filter_map(|id| dict.tag_str(id))
            .collect();
        assert_eq!(ranked_names, vec!["华为昇腾"]);

        // Intraday limit-up reason shares exact TagId with THS concept
        let reason_ids = dict.bind_intraday_reasons_plus("000158", "华为昇腾+鸿蒙");
        assert!(dict.get("000158").unwrap().concept_ids.contains(&reason_ids[0]));

        // Uncovered code keeps Eastmoney concepts
        let catl_names: Vec<&str> = dict
            .get("300750")
            .unwrap()
            .concept_ids
            .iter()
            .filter_map(|&id| dict.tag_str(id))
            .collect();
        assert_eq!(catl_names, vec!["东财保留概念"]);
    }
}
