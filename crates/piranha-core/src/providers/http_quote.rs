//! Tencent (`qt.gtimg.cn`) & Sina (`hq.sinajs.cn`) GB18030/GBK batch HTTP
//! Level-1 snapshot parsers and concurrent chunked (`500` codes × `6` workers) fetchers.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use encoding_rs::GB18030;
use piranha_proto::{FiveLevelBook, StockTickSnapshot};
use reqwest::header::{HeaderMap, HeaderValue, REFERER, USER_AGENT};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::dictionary::{classify_board, normalize_stock_code};
use crate::providers::{
    read_bounded_bytes, HTTP_CONNECT_TIMEOUT, MAX_HTTP_RESPONSE_BYTES, ProviderError,
};

/// Default number of stock symbols requested per HTTP batch URL.
pub const HTTP_QUOTE_CHUNK_SIZE: usize = 500;

/// Maximum concurrent HTTP chunk requests per market-wide snapshot sweep.
pub const HTTP_QUOTE_MAX_CONCURRENCY: usize = 6;

const MAX_QUOTE_NAME_CHARS: usize = 128;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Formats a 6-digit stock code with lowercase exchange prefix (`sh600519`, `sz002189`, `bj831167`).
pub fn format_exchange_prefixed_code(raw: &str) -> Option<String> {
    let clean = normalize_stock_code(raw);
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let prefix = if clean.starts_with('6') {
        "sh"
    } else if clean.starts_with('8') || clean.starts_with("92") || clean.starts_with("43") {
        "bj"
    } else {
        "sz"
    };
    Some(format!("{prefix}{clean}"))
}

/// Converts a RMB yuan decimal string (e.g. `"19.10"`, `"17.36"`, `"8.5"`) into exact integer cents.
pub fn parse_yuan_to_cents(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if s.is_empty() || s.starts_with('-') {
        return None;
    }
    if let Some((int_part, frac_part)) = s.split_once('.') {
        let whole: u64 = if int_part.is_empty() {
            0
        } else {
            int_part.parse().ok()?
        };
        let mut frac_digits = frac_part.bytes();
        let d1 = match frac_digits.next() {
            Some(b) if b.is_ascii_digit() => u64::from(b - b'0'),
            None => 0,
            _ => return None,
        };
        let d2 = match frac_digits.next() {
            Some(b) if b.is_ascii_digit() => u64::from(b - b'0'),
            None => 0,
            _ => return None,
        };
        let round_up = match frac_digits.next() {
            Some(b) if b.is_ascii_digit() => (b - b'0') >= 5,
            None => false,
            _ => return None,
        };
        for rest in frac_digits {
            if !rest.is_ascii_digit() {
                return None;
            }
        }
        let cents = whole
            .checked_mul(100)?
            .checked_add(d1 * 10 + d2)?
            .checked_add(u64::from(round_up))?;
        u32::try_from(cents).ok()
    } else {
        let whole: u64 = s.parse().ok()?;
        let cents = whole.checked_mul(100)?;
        u32::try_from(cents).ok()
    }
}

/// Converts raw Sina share counts (`股`) into 100-share lots (`手`).
#[inline]
pub fn shares_to_lots(shares: u64) -> u64 {
    if shares == 0 {
        0
    } else if shares < 100 {
        1
    } else {
        (shares + 50) / 100
    }
}

/// Decodes GB18030 / GBK response bytes into UTF-8 string losslessly.
pub fn decode_gb18030(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    let (cow, _, _) = GB18030.decode(bytes);
    cow
}

/// Parses a single Tencent `qt.gtimg.cn` quote line (`v_sz002189="51~中光学~002189~19.10~17.36~..."`),
/// returning `(StockTickSnapshot, Option<float_mkt_cap_yi>)`.
pub fn parse_tencent_quote_line(line: &str, ts_ms: i64) -> Option<(StockTickSnapshot, Option<f32>)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (_, rhs) = trimmed.split_once('=')?;
    let inner = rhs
        .trim()
        .trim_end_matches(';')
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')?;
    if inner.is_empty() {
        return None;
    }

    // R3: Bound field collection so adversarial lines with millions of `~` cannot allocate huge Vecs.
    let fields: Vec<&str> = inner.split('~').take(64).collect();
    if fields.len() < 38 {
        return None;
    }

    let name: String = fields[1].trim().chars().take(MAX_QUOTE_NAME_CHARS).collect();
    let code = normalize_stock_code(fields[2]).to_string();
    if name.is_empty() || code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let last_cents = parse_yuan_to_cents(fields[3])?;
    let prev_close_cents = parse_yuan_to_cents(fields[4])?;
    let open_cents = parse_yuan_to_cents(fields[5]).unwrap_or(0);
    let volume_lots = fields[6].trim().parse::<u64>().unwrap_or(0);

    let mut book = FiveLevelBook::default();
    for lvl in 0..5 {
        let b_price_idx = 9 + lvl * 2;
        let b_vol_idx = 10 + lvl * 2;
        let a_price_idx = 19 + lvl * 2;
        let a_vol_idx = 20 + lvl * 2;
        book.bid_prices_cents[lvl] = parse_yuan_to_cents(fields[b_price_idx]).unwrap_or(0);
        book.bid_vols_lots[lvl] = fields[b_vol_idx].trim().parse::<u64>().unwrap_or(0);
        book.ask_prices_cents[lvl] = parse_yuan_to_cents(fields[a_price_idx]).unwrap_or(0);
        book.ask_vols_lots[lvl] = fields[a_vol_idx].trim().parse::<u64>().unwrap_or(0);
    }

    let high_cents = parse_yuan_to_cents(fields[33]).unwrap_or(last_cents);
    let low_cents = parse_yuan_to_cents(fields[34]).unwrap_or(last_cents);

    // Prefer exact yuan from `price/vol_lots/amount_yuan` in field ~35, falling back to ~37 (万元)
    let exact_yuan_35 = fields[35]
        .split('/')
        .nth(2)
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|&v| v.is_finite() && v > 0.0 && v < 1e16);
    let turnover_yuan = exact_yuan_35.unwrap_or_else(|| {
        fields[37]
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&v| v.is_finite() && v >= 0.0 && v < 1e12)
            .map(|wan| (wan * 10_000.0).max(0.0))
            .unwrap_or(0.0)
    });

    // F4: Strictly reject NaN / +Infinity in Tencent float market cap field (~44).
    let float_mkt_cap_yi = fields
        .get(44)
        .and_then(|s| s.trim().parse::<f32>().ok())
        .filter(|&v| v.is_finite() && v > 0.0 && v < 1e8);

    let explicit_vwap_cents = fields
        .get(51)
        .and_then(|s| parse_yuan_to_cents(s))
        .filter(|&c| c > 0);
    let vwap_cents = explicit_vwap_cents.unwrap_or_else(|| {
        if volume_lots > 0 && turnover_yuan > 0.0 {
            (turnover_yuan / (volume_lots as f64)).round() as u32
        } else {
            last_cents
        }
    });

    let (board, is_st) = classify_board(&code, &name, false);

    Some((
        StockTickSnapshot {
            code,
            name,
            board,
            is_st,
            ts_ms,
            prev_close_cents,
            open_cents,
            high_cents,
            low_cents,
            last_cents,
            volume_lots,
            turnover_yuan,
            vwap_cents,
            book,
        },
        float_mkt_cap_yi,
    ))
}

/// Decodes a GB18030/GBK Tencent batch response body into `(StockTickSnapshot, Option<f32>)` items.
pub fn parse_tencent_quote_bytes(
    bytes: &[u8],
    ts_ms: i64,
) -> Vec<(StockTickSnapshot, Option<f32>)> {
    parse_tencent_quote_bytes_for_batch(bytes, ts_ms, None)
}

/// Decodes a GB18030/GBK Tencent batch response body, retaining ONLY quotes whose normalized
/// 6-digit code belongs to `allowed_codes` when provided (rejecting unsolicited symbols).
pub fn parse_tencent_quote_bytes_for_batch(
    bytes: &[u8],
    ts_ms: i64,
    allowed_codes: Option<&HashSet<String>>,
) -> Vec<(StockTickSnapshot, Option<f32>)> {
    let decoded = decode_gb18030(bytes);
    let mut seen: HashSet<String> = HashSet::new();
    let max_items = allowed_codes.map(|s| s.len()).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    for segment in decoded.lines().flat_map(|l| l.split(';')) {
        if out.len() >= max_items {
            break;
        }
        let Some((snap, cap)) = parse_tencent_quote_line(segment, ts_ms) else {
            continue;
        };
        if let Some(allowed) = allowed_codes {
            if !allowed.contains(&snap.code) {
                continue;
            }
        }
        if seen.insert(snap.code.clone()) {
            out.push((snap, cap));
        }
    }
    out
}

/// Parses a single Sina `hq.sinajs.cn` quote line (`var hq_str_sz002189="中光学,17.80,17.36,19.10,..."`).
pub fn parse_sina_quote_line(line: &str, ts_ms: i64) -> Option<StockTickSnapshot> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (lhs, rhs) = trimmed.split_once('=')?;
    let raw_sym = lhs.trim().rsplit('_').next()?;
    let code = normalize_stock_code(raw_sym).to_string();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let inner = rhs
        .trim()
        .trim_end_matches(';')
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')?;
    if inner.is_empty() {
        return None;
    }

    // R3: Bound field collection so adversarial lines with millions of `,` cannot allocate huge Vecs.
    let fields: Vec<&str> = inner.split(',').take(40).collect();
    if fields.len() < 30 {
        return None;
    }

    let name: String = fields[0].trim().chars().take(MAX_QUOTE_NAME_CHARS).collect();
    if name.is_empty() {
        return None;
    }

    let open_cents = parse_yuan_to_cents(fields[1]).unwrap_or(0);
    let prev_close_cents = parse_yuan_to_cents(fields[2])?;
    let last_cents = parse_yuan_to_cents(fields[3])?;
    let high_cents = parse_yuan_to_cents(fields[4]).unwrap_or(last_cents);
    let low_cents = parse_yuan_to_cents(fields[5]).unwrap_or(last_cents);

    let volume_shares = fields[8].trim().parse::<u64>().unwrap_or(0);
    let volume_lots = shares_to_lots(volume_shares);
    let turnover_yuan = fields[9]
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|&v| v.is_finite() && v >= 0.0 && v < 1e16)
        .unwrap_or(0.0);

    let mut book = FiveLevelBook::default();
    for lvl in 0..5 {
        let b_shares_idx = 10 + lvl * 2;
        let b_price_idx = 11 + lvl * 2;
        let a_shares_idx = 20 + lvl * 2;
        let a_price_idx = 21 + lvl * 2;

        let b_shares = fields[b_shares_idx].trim().parse::<u64>().unwrap_or(0);
        let a_shares = fields[a_shares_idx].trim().parse::<u64>().unwrap_or(0);
        book.bid_vols_lots[lvl] = shares_to_lots(b_shares);
        book.bid_prices_cents[lvl] = parse_yuan_to_cents(fields[b_price_idx]).unwrap_or(0);
        book.ask_vols_lots[lvl] = shares_to_lots(a_shares);
        book.ask_prices_cents[lvl] = parse_yuan_to_cents(fields[a_price_idx]).unwrap_or(0);
    }

    let vwap_cents = if volume_lots > 0 && turnover_yuan > 0.0 {
        (turnover_yuan / (volume_lots as f64)).round() as u32
    } else {
        last_cents
    };

    let (board, is_st) = classify_board(&code, &name, false);

    Some(StockTickSnapshot {
        code,
        name,
        board,
        is_st,
        ts_ms,
        prev_close_cents,
        open_cents,
        high_cents,
        low_cents,
        last_cents,
        volume_lots,
        turnover_yuan,
        vwap_cents,
        book,
    })
}

/// Decodes a GB18030/GBK Sina batch response body into `StockTickSnapshot` items.
pub fn parse_sina_quote_bytes(bytes: &[u8], ts_ms: i64) -> Vec<StockTickSnapshot> {
    parse_sina_quote_bytes_for_batch(bytes, ts_ms, None)
}

/// Decodes a GB18030/GBK Sina batch response body, retaining ONLY quotes whose normalized
/// 6-digit code belongs to `allowed_codes` when provided (rejecting unsolicited symbols).
pub fn parse_sina_quote_bytes_for_batch(
    bytes: &[u8],
    ts_ms: i64,
    allowed_codes: Option<&HashSet<String>>,
) -> Vec<StockTickSnapshot> {
    let decoded = decode_gb18030(bytes);
    let mut seen: HashSet<String> = HashSet::new();
    let max_items = allowed_codes.map(|s| s.len()).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    for line in decoded.lines() {
        if out.len() >= max_items {
            break;
        }
        let Some(snap) = parse_sina_quote_line(line, ts_ms) else {
            continue;
        };
        if let Some(allowed) = allowed_codes {
            if !allowed.contains(&snap.code) {
                continue;
            }
        }
        if seen.insert(snap.code.clone()) {
            out.push(snap);
        }
    }
    out
}

/// Reusable concurrent HTTP snapshot client for Tencent (`qt.gtimg.cn`) and Sina (`hq.sinajs.cn`).
#[derive(Debug, Clone)]
pub struct HttpQuoteClient {
    client: reqwest::Client,
    chunk_size: usize,
    max_concurrency: usize,
    request_timeout: Duration,
}

impl Default for HttpQuoteClient {
    fn default() -> Self {
        Self::new(Duration::from_millis(2_500))
    }
}

impl HttpQuoteClient {
    /// Creates a new `HttpQuoteClient` with connection pooling, `1500ms` connect timeout, and gzip enabled.
    pub fn new(request_timeout: Duration) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(12)
            .timeout(request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            chunk_size: HTTP_QUOTE_CHUNK_SIZE,
            max_concurrency: HTTP_QUOTE_MAX_CONCURRENCY,
            request_timeout,
        }
    }

    /// Probes round-trip HTTP latency to Tencent `qt.gtimg.cn`.
    pub async fn measure_tencent_latency(&self) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let resp = self
            .client
            .get("https://qt.gtimg.cn/q=sh000001,sz399001")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        if bytes.len() < 16 {
            return Err(ProviderError::UpstreamRejected {
                provider: "tencent_http",
                reason: "empty probe payload".to_string(),
            });
        }
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Probes round-trip HTTP latency to Sina `hq.sinajs.cn` with mandatory `Referer`.
    pub async fn measure_sina_latency(&self) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let resp = self
            .client
            .get("https://hq.sinajs.cn/list=sh000001,sz399001")
            .header(REFERER, "https://finance.sina.com.cn")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        if bytes.len() < 16 {
            return Err(ProviderError::UpstreamRejected {
                provider: "sina_http",
                reason: "empty probe payload".to_string(),
            });
        }
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Fetches full-market Tencent snapshots concurrently (`chunk_size = 500`, up to `6` chunks).
    pub async fn fetch_tencent_batch(
        &self,
        codes: &[String],
        ts_ms: i64,
    ) -> Result<Vec<(StockTickSnapshot, Option<f32>)>, ProviderError> {
        let prefixed: Vec<String> = codes
            .iter()
            .filter_map(|c| format_exchange_prefixed_code(c))
            .collect();
        if prefixed.is_empty() {
            return Ok(Vec::new());
        }

        let sem = Arc::new(Semaphore::new(self.max_concurrency.max(1)));
        let mut join_set = JoinSet::new();

        for chunk in prefixed.chunks(self.chunk_size.max(1)) {
            let query_list = chunk.join(",");
            let url = format!("https://qt.gtimg.cn/q={query_list}");
            let allowed_codes: HashSet<String> = chunk
                .iter()
                .map(|c| normalize_stock_code(c).to_string())
                .collect();
            let client = self.client.clone();
            let timeout = self.request_timeout;
            let sem_clone = Arc::clone(&sem);

            join_set.spawn(async move {
                let _permit = sem_clone.acquire_owned().await.map_err(|_| {
                    ProviderError::Protocol {
                        provider: "tencent_http",
                        reason: "semaphore closed".to_string(),
                    }
                })?;
                let resp = client
                    .get(&url)
                    .timeout(timeout)
                    .send()
                    .await?
                    .error_for_status()?;
                let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
                Ok::<Vec<(StockTickSnapshot, Option<f32>)>, ProviderError>(
                    parse_tencent_quote_bytes_for_batch(&bytes, ts_ms, Some(&allowed_codes)),
                )
            });
        }

        let mut aggregated = Vec::with_capacity(prefixed.len());
        while let Some(res) = join_set.join_next().await {
            let chunk_items = res.map_err(|e| ProviderError::Protocol {
                provider: "tencent_http",
                reason: format!("chunk task join error: {e}"),
            })??;
            aggregated.extend(chunk_items);
        }

        if aggregated.is_empty() {
            return Err(ProviderError::UpstreamRejected {
                provider: "tencent_http",
                reason: "zero valid quote rows parsed".to_string(),
            });
        }
        Ok(aggregated)
    }

    /// Fetches full-market Sina snapshots concurrently (`chunk_size = 500`, up to `6` chunks).
    pub async fn fetch_sina_batch(
        &self,
        codes: &[String],
        ts_ms: i64,
    ) -> Result<Vec<StockTickSnapshot>, ProviderError> {
        let prefixed: Vec<String> = codes
            .iter()
            .filter_map(|c| format_exchange_prefixed_code(c))
            .collect();
        if prefixed.is_empty() {
            return Ok(Vec::new());
        }

        let sem = Arc::new(Semaphore::new(self.max_concurrency.max(1)));
        let mut join_set = JoinSet::new();

        for chunk in prefixed.chunks(self.chunk_size.max(1)) {
            let query_list = chunk.join(",");
            let url = format!("https://hq.sinajs.cn/list={query_list}");
            let allowed_codes: HashSet<String> = chunk
                .iter()
                .map(|c| normalize_stock_code(c).to_string())
                .collect();
            let client = self.client.clone();
            let timeout = self.request_timeout;
            let sem_clone = Arc::clone(&sem);

            join_set.spawn(async move {
                let _permit = sem_clone.acquire_owned().await.map_err(|_| {
                    ProviderError::Protocol {
                        provider: "sina_http",
                        reason: "semaphore closed".to_string(),
                    }
                })?;
                let resp = client
                    .get(&url)
                    .header(REFERER, "https://finance.sina.com.cn")
                    .timeout(timeout)
                    .send()
                    .await?
                    .error_for_status()?;
                let bytes = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES).await?;
                Ok::<Vec<StockTickSnapshot>, ProviderError>(parse_sina_quote_bytes_for_batch(
                    &bytes,
                    ts_ms,
                    Some(&allowed_codes),
                ))
            });
        }

        let mut aggregated = Vec::with_capacity(prefixed.len());
        while let Some(res) = join_set.join_next().await {
            let chunk_items = res.map_err(|e| ProviderError::Protocol {
                provider: "sina_http",
                reason: format!("chunk task join error: {e}"),
            })??;
            aggregated.extend(chunk_items);
        }

        if aggregated.is_empty() {
            return Err(ProviderError::UpstreamRejected {
                provider: "sina_http",
                reason: "zero valid quote rows parsed".to_string(),
            });
        }
        Ok(aggregated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use piranha_proto::BoardType;

    #[test]
    fn tencent_gb18030_quote_parses_orderbook_and_float_mkt_cap() {
        // Construct realistic 53-field Tencent qt.gtimg.cn line for 002189 (中光学)
        let mut f = vec![""; 53];
        f[0] = "51";
        f[1] = "中光学";
        f[2] = "002189";
        f[3] = "19.10";
        f[4] = "17.36";
        f[5] = "17.80";
        f[6] = "125600";
        f[7] = "75600";
        f[8] = "50000";
        f[9] = "19.10";
        f[10] = "58200";
        f[11] = "19.09";
        f[12] = "1200";
        f[13] = "19.08";
        f[14] = "850";
        f[15] = "19.07";
        f[16] = "600";
        f[17] = "19.06";
        f[18] = "450";
        f[19] = "0.00";
        f[20] = "0";
        f[21] = "0.00";
        f[22] = "0";
        f[23] = "0.00";
        f[24] = "0";
        f[25] = "0.00";
        f[26] = "0";
        f[27] = "0.00";
        f[28] = "0";
        f[30] = "20261130100503";
        f[31] = "1.74";
        f[32] = "10.02";
        f[33] = "19.10";
        f[34] = "17.75";
        f[35] = "19.10/125600/234567890";
        f[36] = "125600";
        f[37] = "23457";
        f[44] = "50.62";
        f[45] = "50.62";
        f[51] = "18.68";

        let line = format!("v_sz002189=\"{}\";\n", f.join("~"));
        let (gbk_bytes, _, _) = GB18030.encode(&line);

        let parsed = parse_tencent_quote_bytes(&gbk_bytes, 1_732_932_303_000);
        assert_eq!(parsed.len(), 1);
        let (snap, cap_opt) = &parsed[0];
        assert_eq!(snap.code, "002189");
        assert_eq!(snap.name, "中光学");
        assert_eq!(snap.board, BoardType::Main10);
        assert!(!snap.is_st);
        assert_eq!(snap.last_cents, 1910);
        assert_eq!(snap.prev_close_cents, 1736);
        assert_eq!(snap.open_cents, 1780);
        assert_eq!(snap.high_cents, 1910);
        assert_eq!(snap.low_cents, 1775);
        assert_eq!(snap.volume_lots, 125_600);
        assert!((snap.turnover_yuan - 234_567_890.0).abs() < 0.01);
        assert_eq!(snap.vwap_cents, 1868);
        assert_eq!(snap.book.bid_prices_cents, [1910, 1909, 1908, 1907, 1906]);
        assert_eq!(snap.book.bid_vols_lots, [58_200, 1_200, 850, 600, 450]);
        assert_eq!(snap.book.ask_vols_lots, [0, 0, 0, 0, 0]);
        assert!((cap_opt.unwrap() - 50.62).abs() < 1e-3);
    }

    #[test]
    fn sina_gb18030_quote_converts_shares_to_lots_cleanly() {
        let raw = concat!(
            "var hq_str_sz002189=\"中光学,17.80,17.36,19.10,19.10,17.75,19.10,0.00,",
            "12560000,234567890.00,",
            "5820000,19.10,120000,19.09,85000,19.08,60000,19.07,45000,19.06,",
            "0,0.00,0,0.00,0,0.00,0,0.00,0,0.00,2026-11-30,10:05:03,00\";\n",
            "var hq_str_bj831167=\"鑫汇科,18.00,17.50,22.75,22.75,17.90,22.75,0.00,",
            "3400000,72500000.00,",
            "950000,22.75,15000,22.74,10000,22.73,8000,22.72,5000,22.70,",
            "0,0.00,0,0.00,0,0.00,0,0.00,0,0.00,2026-11-30,10:05:03,00\";\n"
        );
        let (gbk_bytes, _, _) = GB18030.encode(raw);
        let snaps = parse_sina_quote_bytes(&gbk_bytes, 1_732_932_303_500);
        assert_eq!(snaps.len(), 2);

        let s0 = &snaps[0];
        assert_eq!(s0.code, "002189");
        assert_eq!(s0.name, "中光学");
        assert_eq!(s0.open_cents, 1780);
        assert_eq!(s0.prev_close_cents, 1736);
        assert_eq!(s0.last_cents, 1910);
        assert_eq!(s0.volume_lots, 125_600);
        assert_eq!(s0.book.bid_vols_lots, [58_200, 1_200, 850, 600, 450]);
        assert_eq!(s0.book.bid_prices_cents[0], 1910);

        let s1 = &snaps[1];
        assert_eq!(s1.code, "831167");
        assert_eq!(s1.board, BoardType::Bse30);
        assert_eq!(s1.last_cents, 2275);
        assert_eq!(s1.book.bid_vols_lots[0], 9_500);

        // H4: Unsolicited symbol not in requested batch must be filtered out
        let requested: HashSet<String> = HashSet::from(["002189".to_string()]);
        let filtered_sina =
            parse_sina_quote_bytes_for_batch(&gbk_bytes, 1_732_932_303_500, Some(&requested));
        assert_eq!(filtered_sina.len(), 1);
        assert_eq!(filtered_sina[0].code, "002189");
    }
}
