//! Tonghuashun (同花顺) stock concept classification provider.
//!
//! Primary path: `https://basic.10jqka.com.cn/{code}/concept.html` (F10 concept page,
//! GBK/UTF-8 HTML with `gnContent` tables, no cookie required).
//! Secondary path (when `ths_cookie` is configured and primary fails/is blocked):
//! `https://q.10jqka.com.cn/gn/` board index + `/gn/detail/code/{board}/page/{n}/ajax/1/`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use encoding_rs::GBK;
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};
use serde_json::Value;
use tokio::time::Instant as TokioInstant;

use crate::dictionary::normalize_stock_code;
use crate::providers::{
    read_bounded_bytes, HTTP_CONNECT_TIMEOUT, MAX_HTTP_RESPONSE_BYTES, ProviderError,
};

/// Hard cap on concepts retained per stock from THS (`§3.3`).
pub const MAX_THS_CONCEPTS_PER_STOCK: usize = 40;

/// Maximum characters retained per concept name (`MAX_STATIC_STRING_CHARS`).
pub const MAX_THS_CONCEPT_CHARS: usize = 128;

/// Maximum consecutive failures before aborting a full-market THS concept sync (`§3.3`).
pub const MAX_THS_CONSECUTIVE_FAILURES: usize = 50;

/// Minimum delay between requests per concurrent worker (`§3.3`).
pub const THS_WORKER_MIN_INTERVAL: Duration = Duration::from_millis(150);

/// Default worker concurrency (`§3.3`).
pub const THS_SYNC_CONCURRENCY: usize = 4;

/// Maximum retries on 5xx / timeout errors per stock or board page (`§3.3`).
pub const THS_MAX_RETRIES: usize = 2;

const MAX_GN_BOARDS: usize = 800;
const MAX_GN_PAGES_PER_BOARD: usize = 50;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const DEFAULT_BASIC_BASE_URL: &str = "https://basic.10jqka.com.cn";
const DEFAULT_GN_BASE_URL: &str = "https://q.10jqka.com.cn";

/// Summary report emitted by [`ThsConceptProvider::sync_all`].
#[derive(Debug, Clone, Default)]
pub struct ThsConceptSyncReport {
    pub concepts_by_code: HashMap<String, Vec<String>>,
    pub total_codes: usize,
    pub attempted: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub consecutive_failures: usize,
    pub aborted: bool,
    pub abort_reason: Option<String>,
    pub used_board_crawl: bool,
}

/// Polite, bounded Tonghuashun concept classification scraper.
#[derive(Debug, Clone)]
pub struct ThsConceptProvider {
    client: reqwest::Client,
    request_timeout: Duration,
    basic_base_url: String,
    gn_base_url: String,
    min_worker_interval: Duration,
    retry_base_delay: Duration,
    max_consecutive_failures: usize,
}

impl Default for ThsConceptProvider {
    fn default() -> Self {
        Self::new(Duration::from_millis(6_000))
    }
}

impl ThsConceptProvider {
    /// Creates a `ThsConceptProvider` targeting live `10jqka.com.cn` endpoints.
    pub fn new(request_timeout: Duration) -> Self {
        Self::with_base_urls(
            request_timeout,
            DEFAULT_BASIC_BASE_URL,
            DEFAULT_GN_BASE_URL,
            THS_WORKER_MIN_INTERVAL,
        )
    }

    /// Creates a `ThsConceptProvider` with custom base URLs and worker pacing (for tests).
    pub fn with_base_urls(
        request_timeout: Duration,
        basic_base_url: impl Into<String>,
        gn_base_url: impl Into<String>,
        min_worker_interval: Duration,
    ) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(6)
            .timeout(request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            request_timeout,
            basic_base_url: basic_base_url.into().trim_end_matches('/').to_string(),
            gn_base_url: gn_base_url.into().trim_end_matches('/').to_string(),
            min_worker_interval,
            retry_base_delay: Duration::from_millis(200),
            max_consecutive_failures: MAX_THS_CONSECUTIVE_FAILURES,
        }
    }

    /// Overrides retry backoff and consecutive failure threshold (intended for tests).
    pub fn with_retry_policy(
        mut self,
        retry_base_delay: Duration,
        max_consecutive_failures: usize,
    ) -> Self {
        self.retry_base_delay = retry_base_delay;
        self.max_consecutive_failures = max_consecutive_failures.max(1);
        self
    }

    /// Probes latency against the primary F10 concept endpoint, falling back to cookie-based `gn`
    /// index if primary fails and `ths_cookie` is provided.
    pub async fn probe_latency(&self, ths_cookie: Option<&str>) -> Result<u32, ProviderError> {
        let started = Instant::now();
        match self.fetch_stock_concepts("600519").await {
            Ok(_) => {
                return Ok(started
                    .elapsed()
                    .as_millis()
                    .max(1)
                    .min(u128::from(u32::MAX)) as u32);
            }
            Err(primary_err) => {
                let Some(cookie) = ths_cookie.map(str::trim).filter(|c| !c.is_empty()) else {
                    return Err(primary_err);
                };
                let gn_started = Instant::now();
                let url = format!("{}/gn/", self.gn_base_url);
                let resp = self
                    .client
                    .get(&url)
                    .header(REFERER, "https://q.10jqka.com.cn/")
                    .header(COOKIE, cookie)
                    .timeout(self.request_timeout)
                    .send()
                    .await?
                    .error_for_status()?;
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
                if bytes.len() < 64 {
                    return Err(ProviderError::UpstreamRejected {
                        provider: "ths_static",
                        reason: "THS concept board index returned empty/blocked body".to_string(),
                    });
                }
                let html = decode_ths_html(&bytes, content_type.as_deref());
                if parse_ths_gn_index_html(&html).is_empty() {
                    return Err(ProviderError::UpstreamRejected {
                        provider: "ths_static",
                        reason: "THS concept board index contained zero boards".to_string(),
                    });
                }
                Ok(gn_started
                    .elapsed()
                    .as_millis()
                    .max(1)
                    .min(u128::from(u32::MAX)) as u32)
            }
        }
    }

    /// Fetches and parses THS concept tags for a single 6-digit stock code.
    pub async fn fetch_stock_concepts(&self, code: &str) -> Result<Vec<String>, ProviderError> {
        let clean_code = normalize_stock_code(code);
        if clean_code.len() != 6 || !clean_code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ProviderError::Protocol {
                provider: "ths_concepts",
                reason: format!("invalid stock code `{code}`"),
            });
        }
        let url = format!("{}/{clean_code}/concept.html", self.basic_base_url);
        let resp = self
            .client
            .get(&url)
            .header(REFERER, "https://basic.10jqka.com.cn/")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        let text = decode_ths_html(&bytes, content_type.as_deref());
        let trimmed = text.trim_start();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            return parse_ths_conceptdetail_json(trimmed);
        }
        parse_ths_concept_html(&text)
    }

    async fn fetch_stock_concepts_with_retry(
        &self,
        code: &str,
    ) -> Result<Vec<String>, ProviderError> {
        let mut attempt = 0usize;
        loop {
            match self.fetch_stock_concepts(code).await {
                Ok(concepts) => return Ok(concepts),
                Err(err) => {
                    if attempt < THS_MAX_RETRIES && is_retryable_error(&err) {
                        let shift = u32::try_from(attempt).unwrap_or(0);
                        let backoff = self.retry_base_delay.saturating_mul(1u32 << shift);
                        if !backoff.is_zero() {
                            tokio::time::sleep(backoff).await;
                        }
                        attempt += 1;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    async fn fetch_gn_text_with_retry(
        &self,
        url: &str,
        cookie: &str,
    ) -> Result<String, ProviderError> {
        let mut attempt = 0usize;
        loop {
            let res: Result<String, ProviderError> = async {
                let resp = self
                    .client
                    .get(url)
                    .header(REFERER, "https://q.10jqka.com.cn/")
                    .header(COOKIE, cookie)
                    .timeout(self.request_timeout)
                    .send()
                    .await?
                    .error_for_status()?;
                let content_type = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
                Ok(decode_ths_html(&bytes, content_type.as_deref()))
            }
            .await;

            match res {
                Ok(html) => return Ok(html),
                Err(err) => {
                    if attempt < THS_MAX_RETRIES && is_retryable_error(&err) {
                        let shift = u32::try_from(attempt).unwrap_or(0);
                        let backoff = self.retry_base_delay.saturating_mul(1u32 << shift);
                        if !backoff.is_zero() {
                            tokio::time::sleep(backoff).await;
                        }
                        attempt += 1;
                        continue;
                    }
                    return Err(err);
                }
            }
        }
    }

    /// Synchronizes THS concepts across `codes` (concurrency 4, `>=150ms` per worker,
    /// `×2` retry on 5xx/timeout, abort after 50 consecutive failures).
    ///
    /// Falls back to cookie-based board crawl (`q.10jqka.com.cn/gn/`) if primary aborts with
    /// zero successes and a non-empty `cookie` is supplied.
    pub async fn sync_all(
        &self,
        codes: &[String],
        cookie: Option<&str>,
        progress: impl Fn(usize, usize),
    ) -> ThsConceptSyncReport {
        let mut clean_codes = Vec::with_capacity(codes.len());
        let mut seen_codes = HashSet::with_capacity(codes.len());
        for raw in codes {
            let norm = normalize_stock_code(raw);
            if norm.len() == 6
                && norm.bytes().all(|b| b.is_ascii_digit())
                && seen_codes.insert(norm.to_string())
            {
                clean_codes.push(norm.to_string());
            }
        }
        let total = clean_codes.len();
        if total == 0 {
            return ThsConceptSyncReport::default();
        }

        let primary = self.sync_primary_pages(&clean_codes, &progress).await;
        if primary.aborted && primary.succeeded == 0 {
            if let Some(clean_cookie) = cookie.map(str::trim).filter(|c| !c.is_empty()) {
                return self
                    .sync_via_board_crawl(&clean_codes, clean_cookie, &progress)
                    .await;
            }
        }
        primary
    }

    async fn sync_primary_pages(
        &self,
        clean_codes: &[String],
        progress: &impl Fn(usize, usize),
    ) -> ThsConceptSyncReport {
        let total = clean_codes.len();
        let cursor = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let succeeded = AtomicUsize::new(0);
        let failed = AtomicUsize::new(0);
        let consecutive_failures = AtomicUsize::new(0);
        let max_consecutive_seen = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        let results: Mutex<HashMap<String, Vec<String>>> = Mutex::new(HashMap::new());
        let progress_lock = Mutex::new(());

        let worker = || async {
            let mut last_req_at: Option<TokioInstant> = None;
            loop {
                if aborted.load(Ordering::Acquire) {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::AcqRel);
                if idx >= total {
                    break;
                }
                if let Some(prev) = last_req_at {
                    let elapsed = prev.elapsed();
                    if elapsed < self.min_worker_interval {
                        tokio::time::sleep(self.min_worker_interval - elapsed).await;
                    }
                }
                if aborted.load(Ordering::Acquire) {
                    break;
                }
                last_req_at = Some(TokioInstant::now());

                let code = &clean_codes[idx];
                match self.fetch_stock_concepts_with_retry(code).await {
                    Ok(concepts) => {
                        consecutive_failures.store(0, Ordering::Release);
                        succeeded.fetch_add(1, Ordering::Relaxed);
                        if !concepts.is_empty() {
                            if let Ok(mut map) = results.lock() {
                                map.insert(code.clone(), concepts);
                            }
                        }
                    }
                    Err(_) => {
                        failed.fetch_add(1, Ordering::Relaxed);
                        let streak = consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
                        max_consecutive_seen.fetch_max(streak, Ordering::Relaxed);
                        if streak >= self.max_consecutive_failures {
                            aborted.store(true, Ordering::Release);
                        }
                    }
                }

                let done = completed.fetch_add(1, Ordering::AcqRel) + 1;
                if let Ok(_guard) = progress_lock.lock() {
                    progress(done, total);
                }
            }
        };

        tokio::join!(worker(), worker(), worker(), worker());

        let was_aborted = aborted.load(Ordering::Acquire);
        let concepts_by_code = results.into_inner().unwrap_or_default();
        let attempted = completed.load(Ordering::Acquire);
        ThsConceptSyncReport {
            concepts_by_code,
            total_codes: total,
            attempted,
            succeeded: succeeded.load(Ordering::Relaxed),
            failed: failed.load(Ordering::Relaxed),
            consecutive_failures: max_consecutive_seen.load(Ordering::Relaxed),
            aborted: was_aborted,
            abort_reason: was_aborted.then(|| {
                format!(
                    "aborted after {} consecutive THS concept failures",
                    self.max_consecutive_failures
                )
            }),
            used_board_crawl: false,
        }
    }

    async fn sync_via_board_crawl(
        &self,
        clean_codes: &[String],
        cookie: &str,
        progress: &impl Fn(usize, usize),
    ) -> ThsConceptSyncReport {
        let wanted: HashSet<&str> = clean_codes.iter().map(String::as_str).collect();
        let index_url = format!("{}/gn/", self.gn_base_url);
        let Ok(index_html) = self.fetch_gn_text_with_retry(&index_url, cookie).await else {
            return ThsConceptSyncReport {
                total_codes: clean_codes.len(),
                aborted: true,
                abort_reason: Some("failed to fetch THS concept board index".to_string()),
                used_board_crawl: true,
                ..Default::default()
            };
        };

        let boards = parse_ths_gn_index_html(&index_html);
        if boards.is_empty() {
            return ThsConceptSyncReport {
                total_codes: clean_codes.len(),
                aborted: true,
                abort_reason: Some("THS concept board index returned zero boards".to_string()),
                used_board_crawl: true,
                ..Default::default()
            };
        }

        let total_boards = boards.len();
        let cursor = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let succeeded = AtomicUsize::new(0);
        let failed = AtomicUsize::new(0);
        let consecutive_failures = AtomicUsize::new(0);
        let max_consecutive_seen = AtomicUsize::new(0);
        let aborted = AtomicBool::new(false);
        let stock_map: Mutex<HashMap<String, Vec<String>>> = Mutex::new(HashMap::new());
        let progress_lock = Mutex::new(());

        let worker = || async {
            let mut last_req_at: Option<TokioInstant> = None;
            loop {
                if aborted.load(Ordering::Acquire) {
                    break;
                }
                let idx = cursor.fetch_add(1, Ordering::AcqRel);
                if idx >= total_boards {
                    break;
                }
                let (board_code, board_name) = &boards[idx];
                let mut board_ok = false;
                let mut page = 1usize;

                while page <= MAX_GN_PAGES_PER_BOARD {
                    if aborted.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(prev) = last_req_at {
                        let elapsed = prev.elapsed();
                        if elapsed < self.min_worker_interval {
                            tokio::time::sleep(self.min_worker_interval - elapsed).await;
                        }
                    }
                    last_req_at = Some(TokioInstant::now());

                    let url = format!(
                        "{}/gn/detail/code/{board_code}/page/{page}/ajax/1/",
                        self.gn_base_url
                    );
                    match self.fetch_gn_text_with_retry(&url, cookie).await {
                        Ok(html) => {
                            board_ok = true;
                            consecutive_failures.store(0, Ordering::Release);
                            let (members, total_pages) = parse_ths_gn_board_members_html(&html);
                            if members.is_empty() {
                                break;
                            }
                            if let Ok(mut map) = stock_map.lock() {
                                for stock_code in members {
                                    if !wanted.is_empty() && !wanted.contains(stock_code.as_str()) {
                                        continue;
                                    }
                                    let entry = map.entry(stock_code).or_default();
                                    if entry.len() < MAX_THS_CONCEPTS_PER_STOCK
                                        && !entry.iter().any(|existing| existing == board_name)
                                    {
                                        entry.push(board_name.clone());
                                    }
                                }
                            }
                            if total_pages.is_some_and(|tp| page >= tp) {
                                break;
                            }
                            page += 1;
                        }
                        Err(_) => {
                            let streak = consecutive_failures.fetch_add(1, Ordering::AcqRel) + 1;
                            max_consecutive_seen.fetch_max(streak, Ordering::Relaxed);
                            if streak >= self.max_consecutive_failures {
                                aborted.store(true, Ordering::Release);
                            }
                            break;
                        }
                    }
                }

                if board_ok {
                    succeeded.fetch_add(1, Ordering::Relaxed);
                } else {
                    failed.fetch_add(1, Ordering::Relaxed);
                }
                let done = completed.fetch_add(1, Ordering::AcqRel) + 1;
                if let Ok(_guard) = progress_lock.lock() {
                    progress(done, total_boards);
                }
            }
        };

        tokio::join!(worker(), worker(), worker(), worker());

        let was_aborted = aborted.load(Ordering::Acquire);
        let concepts_by_code = stock_map.into_inner().unwrap_or_default();
        ThsConceptSyncReport {
            concepts_by_code,
            total_codes: clean_codes.len(),
            attempted: completed.load(Ordering::Acquire),
            succeeded: succeeded.load(Ordering::Relaxed),
            failed: failed.load(Ordering::Relaxed),
            consecutive_failures: max_consecutive_seen.load(Ordering::Relaxed),
            aborted: was_aborted,
            abort_reason: was_aborted.then(|| {
                format!(
                    "board crawl aborted after {} consecutive failures",
                    self.max_consecutive_failures
                )
            }),
            used_board_crawl: true,
        }
    }
}

fn is_retryable_error(err: &ProviderError) -> bool {
    match err {
        ProviderError::Timeout { .. } | ProviderError::Io(_) => true,
        ProviderError::Http(req_err) => {
            if req_err.is_timeout() || req_err.is_connect() || req_err.is_request() {
                return true;
            }
            req_err
                .status()
                .is_some_and(|status| status.is_server_error() || status.as_u16() == 429)
        }
        _ => false,
    }
}

/// Decodes raw THS HTML/text bytes, detecting UTF-8 vs GBK/GB2312 from `Content-Type`,
/// HTML `<meta charset=...>`, or UTF-8 validation fallback via `encoding_rs::GBK`.
pub fn decode_ths_html(bytes: &[u8], content_type: Option<&str>) -> String {
    let ct_lower = content_type.unwrap_or("").to_ascii_lowercase();
    if ct_lower.contains("gbk") || ct_lower.contains("gb2312") || ct_lower.contains("gb18030") {
        let (cow, _, _) = GBK.decode(bytes);
        return cow.into_owned();
    }
    if ct_lower.contains("utf-8") || ct_lower.contains("utf8") {
        return String::from_utf8_lossy(bytes).into_owned();
    }

    let head_len = bytes.len().min(1024);
    let head_ascii: String = bytes[..head_len]
        .iter()
        .map(|&b| {
            if b.is_ascii() {
                (b as char).to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect();
    if head_ascii.contains("charset=gbk")
        || head_ascii.contains("charset=\"gbk\"")
        || head_ascii.contains("charset=gb2312")
        || head_ascii.contains("charset=\"gb2312\"")
        || head_ascii.contains("charset=gb18030")
        || head_ascii.contains("charset=\"gb18030\"")
    {
        let (cow, _, _) = GBK.decode(bytes);
        return cow.into_owned();
    }
    if head_ascii.contains("charset=utf-8") || head_ascii.contains("charset=\"utf-8\"") {
        return String::from_utf8_lossy(bytes).into_owned();
    }

    match std::str::from_utf8(bytes) {
        Ok(valid_utf8) => valid_utf8.to_string(),
        Err(_) => {
            let (cow, _, _) = GBK.decode(bytes);
            cow.into_owned()
        }
    }
}

fn sanitize_concept_name(raw: &str) -> Option<String> {
    let decoded = decode_basic_html_entities(raw);
    let cleaned: String = decoded
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_THS_CONCEPT_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "-" || trimmed == "--" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Parses concept names from Tonghuashun `https://basic.10jqka.com.cn/{code}/concept.html`.
///
/// Looks for `<table ... class="...gnContent...">` blocks and extracts the first-column link
/// text (falling back to stripped first `<td>` text), capped at `40` concepts per stock.
pub fn parse_ths_concept_html(html: &str) -> Result<Vec<String>, ProviderError> {
    let lower = html.to_ascii_lowercase();
    let mut concepts = Vec::new();
    let mut seen = HashSet::new();
    let mut found_gn_table = false;
    let mut search_from = 0usize;

    while let Some(rel_table) = lower[search_from..].find("<table") {
        let table_start = search_from + rel_table;
        let Some(rel_open_end) = lower[table_start..].find('>') else {
            break;
        };
        let open_end = table_start + rel_open_end + 1;
        let open_tag_lower = &lower[table_start..open_end];

        let table_end = lower[open_end..]
            .find("</table>")
            .map(|rel| open_end + rel + "</table>".len())
            .unwrap_or(html.len());

        if open_tag_lower.contains("gncontent") {
            found_gn_table = true;
            extract_gn_table_concepts(
                &html[open_end..table_end],
                &lower[open_end..table_end],
                &mut concepts,
                &mut seen,
            );
            if concepts.len() >= MAX_THS_CONCEPTS_PER_STOCK {
                break;
            }
        }
        search_from = table_end;
    }

    if !found_gn_table {
        if lower.contains("暂无概念") || lower.contains("id=\"concept\"") || lower.contains("id='concept'")
        {
            return Ok(Vec::new());
        }
        return Err(ProviderError::UpstreamRejected {
            provider: "ths_concepts",
            reason: "missing gnContent table in THS concept HTML".to_string(),
        });
    }

    Ok(concepts)
}

fn extract_gn_table_concepts(
    table_html: &str,
    table_lower: &str,
    concepts: &mut Vec<String>,
    seen: &mut HashSet<String>,
) {
    let mut pos = 0usize;
    while let Some(rel_tr) = table_lower[pos..].find("<tr") {
        if concepts.len() >= MAX_THS_CONCEPTS_PER_STOCK {
            break;
        }
        let tr_start = pos + rel_tr;
        let Some(rel_tr_open) = table_lower[tr_start..].find('>') else {
            break;
        };
        let row_body_start = tr_start + rel_tr_open + 1;
        let row_end = table_lower[row_body_start..]
            .find("</tr>")
            .map(|r| row_body_start + r)
            .unwrap_or(table_html.len());

        let row_html = &table_html[row_body_start..row_end];
        let row_lower = &table_lower[row_body_start..row_end];

        if !row_lower.contains("<th") {
            if let Some(rel_td) = row_lower.find("<td") {
                if let Some(rel_td_open) = row_lower[rel_td..].find('>') {
                    let td_body_start = rel_td + rel_td_open + 1;
                    let td_end = row_lower[td_body_start..]
                        .find("</td>")
                        .map(|r| td_body_start + r)
                        .unwrap_or(row_html.len());
                    let td_html = &row_html[td_body_start..td_end];
                    let td_lower = &row_lower[td_body_start..td_end];

                    let raw_text = if let Some(rel_a) = td_lower.find("<a") {
                        if let Some(rel_a_open) = td_lower[rel_a..].find('>') {
                            let a_body_start = rel_a + rel_a_open + 1;
                            let a_end = td_lower[a_body_start..]
                                .find("</a>")
                                .map(|r| a_body_start + r)
                                .unwrap_or(td_html.len());
                            strip_html_tags(&td_html[a_body_start..a_end])
                        } else {
                            strip_html_tags(td_html)
                        }
                    } else {
                        strip_html_tags(td_html)
                    };

                    if let Some(name) = sanitize_concept_name(&raw_text) {
                        if seen.insert(name.clone()) {
                            concepts.push(name);
                        }
                    }
                }
            }
        }

        pos = (row_end + "</tr>".len()).min(table_html.len());
    }
}

/// Parses optional JSON responses from `https://basic.10jqka.com.cn/api/stockph/conceptdetail/{code}/`.
pub fn parse_ths_conceptdetail_json(json_str: &str) -> Result<Vec<String>, ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    if let Some(code) = root.get("status_code").and_then(Value::as_i64) {
        if code != 0 {
            let msg = root
                .get("status_msg")
                .and_then(Value::as_str)
                .unwrap_or("non-zero status_code");
            return Err(ProviderError::UpstreamRejected {
                provider: "ths_concepts",
                reason: msg.to_string(),
            });
        }
    }

    let items = root
        .get("data")
        .and_then(|d| {
            d.as_array()
                .or_else(|| d.get("list").and_then(Value::as_array))
                .or_else(|| d.get("concepts").and_then(Value::as_array))
        })
        .or_else(|| root.as_array());

    let Some(arr) = items else {
        return Err(ProviderError::UpstreamRejected {
            provider: "ths_concepts",
            reason: "missing concept array in conceptdetail JSON".to_string(),
        });
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr {
        if out.len() >= MAX_THS_CONCEPTS_PER_STOCK {
            break;
        }
        let raw_opt = item
            .get("concept_name")
            .or_else(|| item.get("name"))
            .or_else(|| item.get("gn_name"))
            .or_else(|| item.get("plate_name"))
            .and_then(Value::as_str)
            .or_else(|| item.as_str());
        if let Some(raw) = raw_opt {
            if let Some(name) = sanitize_concept_name(raw) {
                if seen.insert(name.clone()) {
                    out.push(name);
                }
            }
        }
    }
    Ok(out)
}

/// Parses `(board_code, board_name)` pairs from `https://q.10jqka.com.cn/gn/`.
pub fn parse_ths_gn_index_html(html: &str) -> Vec<(String, String)> {
    let lower = html.to_ascii_lowercase();
    let mut boards = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0usize;

    while let Some(rel_a) = lower[pos..].find("<a") {
        if boards.len() >= MAX_GN_BOARDS {
            break;
        }
        let a_start = pos + rel_a;
        let Some(rel_open_end) = lower[a_start..].find('>') else {
            break;
        };
        let open_end = a_start + rel_open_end + 1;
        let close_pos = lower[open_end..]
            .find("</a>")
            .map(|r| open_end + r)
            .unwrap_or(html.len());

        let tag_lower = &lower[a_start..open_end];
        if let Some(code_rel) = tag_lower.find("/gn/detail/code/") {
            let digits_start = code_rel + "/gn/detail/code/".len();
            let board_code: String = tag_lower[digits_start..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if !board_code.is_empty() {
                let raw_name = strip_html_tags(&html[open_end..close_pos]);
                if let Some(name) = sanitize_concept_name(&raw_name) {
                    if seen.insert(board_code.clone()) {
                        boards.push((board_code, name));
                    }
                }
            }
        }

        pos = (close_pos + "</a>".len()).min(html.len());
    }

    boards
}

/// Parses 6-digit member stock codes and optional total page count from
/// `https://q.10jqka.com.cn/gn/detail/code/{board_code}/page/{n}/ajax/1/`.
pub fn parse_ths_gn_board_members_html(html: &str) -> (Vec<String>, Option<usize>) {
    let lower = html.to_ascii_lowercase();
    let mut codes = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = 0usize;

    while let Some(rel_tr) = lower[pos..].find("<tr") {
        let tr_start = pos + rel_tr;
        let Some(rel_open) = lower[tr_start..].find('>') else {
            break;
        };
        let body_start = tr_start + rel_open + 1;
        let body_end = lower[body_start..]
            .find("</tr>")
            .map(|r| body_start + r)
            .unwrap_or(html.len());

        let row_html = &html[body_start..body_end];
        let row_lower = &lower[body_start..body_end];
        if !row_lower.contains("<th") {
            let mut td_pos = 0usize;
            while let Some(rel_td) = row_lower[td_pos..].find("<td") {
                let td_start = td_pos + rel_td;
                let Some(rel_td_open) = row_lower[td_start..].find('>') else {
                    break;
                };
                let td_body = td_start + rel_td_open + 1;
                let td_end = row_lower[td_body..]
                    .find("</td>")
                    .map(|r| td_body + r)
                    .unwrap_or(row_html.len());
                let text = strip_html_tags(&row_html[td_body..td_end]);
                let candidate = normalize_stock_code(text.trim());
                if candidate.len() == 6 && candidate.bytes().all(|b| b.is_ascii_digit()) {
                    if seen.insert(candidate.to_string()) {
                        codes.push(candidate.to_string());
                    }
                    break;
                }
                td_pos = (td_end + "</td>".len()).min(row_html.len());
            }
        }
        pos = (body_end + "</tr>".len()).min(html.len());
    }

    let total_pages = lower.find("page_info").and_then(|pi| {
        let after = &lower[pi..];
        let open = after.find('>')?;
        let close = after[open + 1..].find('<')?;
        let text = after[open + 1..open + 1 + close].trim();
        let (_, total_str) = text.split_once('/')?;
        total_str.trim().parse::<usize>().ok()
    });

    (codes, total_pages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_gbk_concept_html_fixture_and_dedupes() {
        let raw_bytes = include_bytes!("../../tests/fixtures/ths/concept_000158.html");
        let html = decode_ths_html(raw_bytes, None);
        let concepts = parse_ths_concept_html(&html).unwrap();
        assert_eq!(
            concepts,
            vec![
                "华为昇腾",
                "开源鸿蒙",
                "信创国产化",
                "融资融券",
                "深股通",
                "沪深300样本股",
                "算力租赁 & 云计算",
            ]
        );
    }

    #[test]
    fn parses_conceptdetail_json_fixture() {
        let json_str = include_str!("../../tests/fixtures/ths/conceptdetail_300750.json");
        let concepts = parse_ths_conceptdetail_json(json_str).unwrap();
        assert_eq!(
            concepts,
            vec!["固态电池", "储能", "宁德时代概念", "创业板综"]
        );
    }

    #[test]
    fn parses_gn_index_and_board_members_fixtures() {
        let index_html = include_str!("../../tests/fixtures/ths/gn_index.html");
        let boards = parse_ths_gn_index_html(index_html);
        assert_eq!(
            boards,
            vec![
                ("308945".to_string(), "华为昇腾".to_string()),
                ("308710".to_string(), "开源鸿蒙".to_string()),
            ]
        );

        let members_html = include_str!("../../tests/fixtures/ths/gn_board_308945_p1.html");
        let (codes, total_pages) = parse_ths_gn_board_members_html(members_html);
        assert_eq!(codes, vec!["000158", "002261"]);
        assert_eq!(total_pages, Some(1));
    }

    #[test]
    fn enforces_max_40_concepts_and_rejects_blocked_html() {
        let mut rows = String::new();
        for i in 0..55 {
            rows.push_str(&format!(
                "<tr><td><a href=\"#\">概念{i}</a></td><td>说明</td></tr>"
            ));
        }
        let html = format!("<html><body><table class=\"gnContent\">{rows}</table></body></html>");
        let concepts = parse_ths_concept_html(&html).unwrap();
        assert_eq!(concepts.len(), MAX_THS_CONCEPTS_PER_STOCK);
        assert_eq!(concepts.first().map(String::as_str), Some("概念0"));
        assert_eq!(concepts.last().map(String::as_str), Some("概念39"));

        let blocked = "<html><head><title>访问受限</title></head><body>blocked</body></html>";
        assert!(parse_ths_concept_html(blocked).is_err());
    }

    #[tokio::test]
    async fn sync_all_retries_5xx_and_falls_back_to_board_crawl_with_cookie() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let attempts_600519 = Arc::new(AtomicUsize::new(0));
        let attempts_600519_srv = attempts_600519.clone();

        let gbk_fixture = include_bytes!("../../tests/fixtures/ths/concept_000158.html").to_vec();
        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let attempts_ref = attempts_600519_srv.clone();
                let gbk_bytes = gbk_fixture.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");

                    if path == "/000158/concept.html" {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=gbk\r\nContent-Length: {}\r\n\r\n",
                            gbk_bytes.len()
                        );
                        let _ = sock.write_all(header.as_bytes()).await;
                        let _ = sock.write_all(&gbk_bytes).await;
                    } else if path == "/600519/concept.html" {
                        let attempt = attempts_ref.fetch_add(1, Ordering::SeqCst);
                        if attempt < 2 {
                            let body = b"upstream error";
                            let resp = format!(
                                "HTTP/1.1 502 Bad Gateway\r\nContent-Length: {}\r\n\r\n",
                                body.len()
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                            let _ = sock.write_all(body).await;
                        } else {
                            let body = r##"<html><table class="gnContent"><tr><td><a href="#">白酒概念</a></td></tr></table></html>"##;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                    } else {
                        let body = b"not found";
                        let resp = format!(
                            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                    }
                });
            }
        });

        let base = format!("http://{addr}");
        let provider =
            ThsConceptProvider::with_base_urls(Duration::from_secs(2), &base, &base, Duration::from_millis(5))
                .with_retry_policy(Duration::from_millis(5), 50);

        let codes = vec!["000158".to_string(), "600519".to_string()];
        let progress_calls = Arc::new(AtomicUsize::new(0));
        let pc = progress_calls.clone();
        let report = provider
            .sync_all(&codes, None, move |_, _| {
                pc.fetch_add(1, Ordering::Relaxed);
            })
            .await;

        assert!(!report.aborted);
        assert_eq!(report.succeeded, 2);
        assert_eq!(attempts_600519.load(Ordering::SeqCst), 3);
        assert_eq!(progress_calls.load(Ordering::Relaxed), 2);
        assert!(report
            .concepts_by_code
            .get("000158")
            .unwrap()
            .contains(&"华为昇腾".to_string()));
        assert_eq!(
            report.concepts_by_code.get("600519").unwrap(),
            &vec!["白酒概念".to_string()]
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn sync_all_aborts_after_consecutive_failures_and_falls_back_to_cookie_board_crawl() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let index_html = include_str!("../../tests/fixtures/ths/gn_index.html").to_string();
        let board_308945 =
            include_str!("../../tests/fixtures/ths/gn_board_308945_p1.html").to_string();

        let server_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let idx_body = index_html.clone();
                let b1_body = board_308945.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let has_cookie = req.to_ascii_lowercase().contains("cookie: v=test_cookie");

                    if path == "/gn/" && has_cookie {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                            idx_body.len(),
                            idx_body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/gn/detail/code/308945/page/1/ajax/1/" && has_cookie {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                            b1_body.len(),
                            b1_body
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/gn/detail/code/308710/page/1/ajax/1/" && has_cookie {
                        let b2 = r#"<table class="m-table"><tbody><tr><td>1</td><td>000158</td><td>常山北明</td></tr></tbody></table><span class="page_info">1/1</span>"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
                            b2.len(),
                            b2
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else {
                        let body = b"blocked";
                        let resp = format!(
                            "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.write_all(body).await;
                    }
                });
            }
        });

        let base = format!("http://{addr}");
        let provider =
            ThsConceptProvider::with_base_urls(Duration::from_secs(2), &base, &base, Duration::from_millis(2))
                .with_retry_policy(Duration::from_millis(2), 3);

        let codes: Vec<String> = vec!["000158".into(), "002261".into(), "600519".into(), "300750".into()];

        // Without cookie -> aborts on 3 consecutive 403 failures
        let report_no_cookie = provider.sync_all(&codes, None, |_, _| {}).await;
        assert!(report_no_cookie.aborted);
        assert!(report_no_cookie.concepts_by_code.is_empty());

        // With cookie -> primary aborts, falls back to cookie-based board crawl
        let report_with_cookie = provider.sync_all(&codes, Some("v=test_cookie"), |_, _| {}).await;
        assert!(!report_with_cookie.aborted);
        assert!(report_with_cookie.used_board_crawl);
        assert_eq!(
            report_with_cookie.concepts_by_code.get("000158").unwrap(),
            &vec!["华为昇腾".to_string(), "开源鸿蒙".to_string()]
        );
        assert_eq!(
            report_with_cookie.concepts_by_code.get("002261").unwrap(),
            &vec!["华为昇腾".to_string()]
        );

        server_task.abort();
    }
}
