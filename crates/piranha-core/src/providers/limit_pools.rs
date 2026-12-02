//! Tonghuashun (`data.10jqka.com.cn`) & Eastmoney (`push2ex.eastmoney.com`)
//! intraday limit-up (`涨停池`) and broken-board (`炸板池`) parsers, `+` dark-theme
//! reason extractor, `"2连板"` / `"4天3板"` board-height parser, and dual-source merger.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};
use serde_json::Value;

use crate::aggregator::IntradayPoolMeta;
use crate::calendar::format_shanghai_time;
use crate::dictionary::{normalize_stock_code, split_plus_reasons};
use crate::providers::{
    read_bounded_utf8, HTTP_CONNECT_TIMEOUT, MAX_HTTP_RESPONSE_BYTES, ProviderError,
};

const MAX_REASONS_PER_STOCK: usize = 64;
const MAX_REASON_CHARS: usize = 128;
const MAX_REASON_DETAIL_CHARS: usize = 512;
const MAX_POOL_ROWS_PER_RESP: usize = 2_000;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Extracts board height from THS `high_days` strings (`"首板"`, `"2连板"`, `"3天2板"`, `"4天3板"`)
/// or fallback integer fields.
pub fn parse_board_height_label(raw_label: Option<&str>, int_fallback: Option<u64>, is_sealed: bool) -> u8 {
    let from_label = raw_label.and_then(|raw| {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if s.contains("首板") {
            return Some(1u8);
        }
        if let Some((_, after_day)) = s.split_once('天') {
            let digits: String = after_day
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<u16>() {
                if n > 0 {
                    return Some(n.min(u16::from(u8::MAX)) as u8);
                }
            }
        }
        let leading_digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = leading_digits.parse::<u16>() {
            if n > 0 {
                return Some(n.min(u16::from(u8::MAX)) as u8);
            }
        }
        None
    });

    let from_int = int_fallback
        .filter(|&v| v > 0)
        .map(|v| v.min(u64::from(u8::MAX)) as u8);

    match (from_label, from_int) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => u8::from(is_sealed),
    }
}

/// Normalizes seal timestamps from THS Unix seconds/milliseconds, `"09:30:05"`, or Eastmoney `93005`/`145218` (`HHMMSS`).
pub fn normalize_pool_time_value(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    match v {
        Value::Number(num) => {
            if let Some(n) = num.as_i64() {
                format_numeric_pool_time(n)
            } else {
                String::new()
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "0" {
                return String::new();
            }
            if trimmed.contains(':') {
                return trimmed.to_string();
            }
            if let Ok(n) = trimmed.parse::<i64>() {
                return format_numeric_pool_time(n);
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn format_numeric_pool_time(n: i64) -> String {
    if n <= 0 {
        return String::new();
    }
    // Unix epoch milliseconds
    if n >= 1_000_000_000_000 {
        return format_shanghai_time(n);
    }
    // Unix epoch seconds
    if n >= 1_000_000_000 {
        return format_shanghai_time(n.saturating_mul(1_000));
    }
    // Eastmoney HHMMSS / HMMSS integer (e.g. 92500 -> 09:25:00, 145608 -> 14:56:08)
    let hh = (n / 10_000).clamp(0, 23);
    let mm = ((n / 100) % 100).clamp(0, 59);
    let ss = (n % 100).clamp(0, 59);
    format!("{hh:02}:{mm:02}:{ss:02}")
}

fn value_as_u64(val: Option<&Value>) -> Option<u64> {
    match val? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn extract_reasons_vec(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in split_plus_reasons(raw) {
        for sub in part.split([';', '；', '、']) {
            if out.len() >= MAX_REASONS_PER_STOCK {
                return out;
            }
            let cleaned: String = sub.trim().chars().take(MAX_REASON_CHARS).collect();
            if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                out.push(cleaned);
            }
        }
    }
    out
}

fn parse_ths_pool_internal(
    json_str: &str,
    is_sealed_pool: bool,
) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    if let Some(status_code) = value_as_u64(root.get("status_code")) {
        if status_code != 0 {
            let msg = root
                .get("status_msg")
                .and_then(Value::as_str)
                .unwrap_or("non-zero status_code");
            return Err(ProviderError::UpstreamRejected {
                provider: "ths_limit_pool",
                reason: format!("status_code={status_code}: {msg}"),
            });
        }
    }

    let data_opt = root.get("data");
    let Some(data) = data_opt else {
        return Ok(Vec::new());
    };
    if data.is_null() {
        return Ok(Vec::new());
    }

    let items_opt = data
        .get("info")
        .and_then(Value::as_array)
        .or_else(|| data.get("list").and_then(Value::as_array))
        .or_else(|| data.as_array());

    let Some(items) = items_opt else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(items.len().min(MAX_POOL_ROWS_PER_RESP));
    for item in items.iter().take(MAX_POOL_ROWS_PER_RESP) {
        let Some(raw_code) = item.get("code").and_then(Value::as_str) else {
            continue;
        };
        let code = normalize_stock_code(raw_code).to_string();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let raw_reason_type = item
            .get("reason_type")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let raw_reason_info = item
            .get("reason_info")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let raw_reason_fallback = item
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let short_reason_src = if !raw_reason_type.is_empty() {
            raw_reason_type
        } else {
            raw_reason_fallback
        };
        let reasons = extract_reasons_vec(short_reason_src);
        let reason_detail = if !raw_reason_info.is_empty() && raw_reason_info != short_reason_src {
            raw_reason_info.chars().take(MAX_REASON_DETAIL_CHARS).collect()
        } else {
            String::new()
        };

        let high_days_str = item.get("high_days").and_then(Value::as_str);
        let cont_int = value_as_u64(
            item.get("continuous_limit_up_days")
                .or_else(|| item.get("limit_up_days"))
                .or_else(|| item.get("boards")),
        );
        let continuous_boards = if is_sealed_pool {
            parse_board_height_label(high_days_str, cont_int, true)
        } else {
            0
        };

        let first_seal_time = normalize_pool_time_value(
            item.get("first_limit_up_time")
                .or_else(|| item.get("first_seal_time")),
        );
        let last_seal_time = normalize_pool_time_value(
            item.get("last_limit_up_time")
                .or_else(|| item.get("last_seal_time")),
        );

        let open_raw = value_as_u64(item.get("open_num").or_else(|| item.get("open_count")))
            .unwrap_or(0)
            .min(u64::from(u8::MAX)) as u8;
        let open_count = if is_sealed_pool {
            open_raw
        } else {
            open_raw.max(1)
        };

        out.push(IntradayPoolMeta {
            code,
            continuous_boards,
            first_seal_time,
            last_seal_time,
            open_count,
            reasons,
            reason_detail,
            ever_touched_limit_up: true,
        });
    }

    Ok(out)
}

/// Parses Tonghuashun `limit_up_pool` (`实时涨停池`) JSON into `IntradayPoolMeta` items.
pub fn parse_ths_limit_up_json(json_str: &str) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    parse_ths_pool_internal(json_str, true)
}

/// Parses Tonghuashun `open_limit_pool` (`炸板池`) JSON into `IntradayPoolMeta` items.
pub fn parse_ths_open_limit_json(json_str: &str) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    parse_ths_pool_internal(json_str, false)
}

fn parse_eastmoney_pool_internal(
    json_str: &str,
    is_sealed_pool: bool,
) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    if let Some(rc) = root.get("rc").and_then(Value::as_i64) {
        if rc != 0 && root.get("data").map_or(true, Value::is_null) {
            return Err(ProviderError::UpstreamRejected {
                provider: "eastmoney_pool",
                reason: format!("rc={rc}"),
            });
        }
    }

    let Some(data) = root.get("data") else {
        return Ok(Vec::new());
    };
    if data.is_null() {
        return Ok(Vec::new());
    }
    let Some(pool) = data.get("pool").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::with_capacity(pool.len().min(MAX_POOL_ROWS_PER_RESP));
    for item in pool.iter().take(MAX_POOL_ROWS_PER_RESP) {
        let Some(raw_code) = item.get("c").and_then(Value::as_str) else {
            continue;
        };
        let code = normalize_stock_code(raw_code).to_string();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let lbc = value_as_u64(item.get("lbc")).unwrap_or(0).min(u64::from(u8::MAX)) as u8;
        let continuous_boards = if is_sealed_pool { lbc.max(1) } else { 0 };

        let first_seal_time = normalize_pool_time_value(item.get("fbt"));
        let last_seal_time = if is_sealed_pool {
            let lbt = normalize_pool_time_value(item.get("lbt"));
            if lbt.is_empty() {
                first_seal_time.clone()
            } else {
                lbt
            }
        } else {
            normalize_pool_time_value(item.get("lbt"))
        };

        let zbc = value_as_u64(item.get("zbc")).unwrap_or(0).min(u64::from(u8::MAX)) as u8;
        let open_count = if is_sealed_pool { zbc } else { zbc.max(1) };

        let hybk = item.get("hybk").and_then(Value::as_str).unwrap_or("");
        let reasons = extract_reasons_vec(hybk);

        out.push(IntradayPoolMeta {
            code,
            continuous_boards,
            first_seal_time,
            last_seal_time,
            open_count,
            reasons,
            reason_detail: String::new(),
            ever_touched_limit_up: true,
        });
    }

    Ok(out)
}

/// Parses Eastmoney `getTopicZTPool` (`涨停股池`) JSON into `IntradayPoolMeta` items.
pub fn parse_eastmoney_zt_pool_json(json_str: &str) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    parse_eastmoney_pool_internal(json_str, true)
}

/// Parses Eastmoney `getTopicZBPool` (`炸板股池`) JSON into `IntradayPoolMeta` items.
pub fn parse_eastmoney_zb_pool_json(json_str: &str) -> Result<Vec<IntradayPoolMeta>, ProviderError> {
    parse_eastmoney_pool_internal(json_str, false)
}

/// Merges two `IntradayPoolMeta` records for the same stock, preserving granular `+` reasons
/// from `preferred` (typically THS) while keeping earliest `first_seal_time`, latest `last_seal_time`,
/// maximum `open_count` / `continuous_boards`, and deduplicated `fallback` reasons.
pub fn merge_single_pool_meta(
    mut preferred: IntradayPoolMeta,
    fallback: &IntradayPoolMeta,
) -> IntradayPoolMeta {
    preferred.continuous_boards = preferred.continuous_boards.max(fallback.continuous_boards);
    if preferred.first_seal_time.is_empty()
        || (!fallback.first_seal_time.is_empty() && fallback.first_seal_time < preferred.first_seal_time)
    {
        preferred.first_seal_time = fallback.first_seal_time.clone();
    }
    if preferred.last_seal_time.is_empty()
        || (!fallback.last_seal_time.is_empty() && fallback.last_seal_time > preferred.last_seal_time)
    {
        preferred.last_seal_time = fallback.last_seal_time.clone();
    }
    preferred.open_count = preferred.open_count.max(fallback.open_count);
    preferred.ever_touched_limit_up =
        preferred.ever_touched_limit_up || fallback.ever_touched_limit_up;

    let mut seen: HashSet<String> = HashSet::with_capacity(
        (preferred.reasons.len() + fallback.reasons.len()).min(MAX_REASONS_PER_STOCK),
    );
    let mut normalized = Vec::with_capacity(preferred.reasons.len().min(MAX_REASONS_PER_STOCK));
    for r in preferred.reasons.into_iter().chain(fallback.reasons.iter().cloned()) {
        if normalized.len() >= MAX_REASONS_PER_STOCK {
            break;
        }
        let cleaned: String = r.trim().chars().take(MAX_REASON_CHARS).collect();
        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
            normalized.push(cleaned);
        }
    }
    preferred.reasons = normalized;
    let pref_detail = preferred.reason_detail.trim();
    if pref_detail.is_empty() {
        let fb_detail = fallback.reason_detail.trim();
        if !fb_detail.is_empty() {
            preferred.reason_detail = fb_detail.chars().take(MAX_REASON_DETAIL_CHARS).collect();
        } else {
            preferred.reason_detail.clear();
        }
    } else {
        preferred.reason_detail = pref_detail.chars().take(MAX_REASON_DETAIL_CHARS).collect();
    }
    preferred
}

/// Merges prioritized pool metadata slices (e.g. THS sealed + THS broken + Eastmoney ZT + Eastmoney ZB)
/// into a normalized `code -> IntradayPoolMeta` dictionary.
pub fn merge_pool_metadata<I>(batches: I) -> HashMap<String, IntradayPoolMeta>
where
    I: IntoIterator<Item = IntradayPoolMeta>,
{
    let mut map: HashMap<String, IntradayPoolMeta> = HashMap::new();
    for mut item in batches {
        let norm = normalize_stock_code(&item.code).to_string();
        if norm.is_empty() {
            continue;
        }
        item.code = norm.clone();
        if let Some(existing) = map.remove(&norm) {
            map.insert(norm, merge_single_pool_meta(existing, &item));
        } else {
            map.insert(norm, item);
        }
    }
    map
}

/// HTTP client for Tonghuashun (`data.10jqka.com.cn`) and Eastmoney (`push2ex.eastmoney.com`) limit pools.
#[derive(Debug, Clone)]
pub struct LimitPoolClient {
    client: reqwest::Client,
    request_timeout: Duration,
}

impl Default for LimitPoolClient {
    fn default() -> Self {
        Self::new(Duration::from_millis(2_500))
    }
}

impl LimitPoolClient {
    /// Creates a new `LimitPoolClient` with `1500ms` connect timeout and the specified request timeout.
    pub fn new(request_timeout: Duration) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(8)
            .timeout(request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            request_timeout,
        }
    }

    /// Measures round-trip HTTP latency to Tonghuashun `data.10jqka.com.cn`.
    pub async fn measure_ths_latency(&self, date_yyyymmdd: &str, ths_cookie: Option<&str>) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let url = format!(
            "https://data.10jqka.com.cn/dataapi/limit_up/limit_up_pool?page=1&limit=5&field=199112,10,9001,330323,330324,330325,9002,330329&filter=HS,GEM2STAR&order_field=330324&order_type=0&date={date_yyyymmdd}"
        );
        let mut req = self
            .client
            .get(&url)
            .header(REFERER, "https://data.10jqka.com.cn/datacenterph/limitup/limituptab.html")
            .timeout(self.request_timeout);
        if let Some(cookie) = ths_cookie.filter(|c| !c.trim().is_empty()) {
            req = req.header(COOKIE, cookie.trim());
        }
        let resp = req.send().await?.error_for_status()?;
        let text = read_bounded_utf8(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        let _ = parse_ths_limit_up_json(&text)?;
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Measures round-trip HTTP latency to Eastmoney `push2ex.eastmoney.com`.
    pub async fn measure_eastmoney_latency(&self, date_yyyymmdd: &str) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let url = format!(
            "https://push2ex.eastmoney.com/getTopicZTPool?ut=7eea3edcaed734bea9cbfc24409ed989&dpt=wz.ztzt&Pageindex=0&pagesize=5&sort=fbt:asc&date={date_yyyymmdd}"
        );
        let resp = self
            .client
            .get(&url)
            .header(REFERER, "https://quote.eastmoney.com/")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let text = read_bounded_utf8(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        let _ = parse_eastmoney_zt_pool_json(&text)?;
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Fetches THS `limit_up_pool` + `open_limit_pool` for `date_yyyymmdd` (`YYYYMMDD`).
    pub async fn fetch_ths_pools(
        &self,
        date_yyyymmdd: &str,
        ths_cookie: Option<&str>,
    ) -> Result<HashMap<String, IntradayPoolMeta>, ProviderError> {
        let zt_url = format!(
            "https://data.10jqka.com.cn/dataapi/limit_up/limit_up_pool?page=1&limit=300&field=199112,10,9001,330323,330324,330325,9002,330329&filter=HS,GEM2STAR&order_field=330324&order_type=0&date={date_yyyymmdd}"
        );
        let zb_url = format!(
            "https://data.10jqka.com.cn/dataapi/limit_up/open_limit_pool?page=1&limit=300&field=199112,10,9001,330324,330325,9002,330329&filter=HS,GEM2STAR&order_field=199112&order_type=0&date={date_yyyymmdd}"
        );

        let build_req = |url: &str| {
            let mut r = self
                .client
                .get(url)
                .header(REFERER, "https://data.10jqka.com.cn/datacenterph/limitup/limituptab.html")
                .timeout(self.request_timeout);
            if let Some(cookie) = ths_cookie.filter(|c| !c.trim().is_empty()) {
                r = r.header(COOKIE, cookie.trim());
            }
            r
        };

        let (zt_res, zb_res) = tokio::join!(build_req(&zt_url).send(), build_req(&zb_url).send());
        let zt_resp = zt_res?.error_for_status()?;
        let zt_text = read_bounded_utf8(zt_resp, MAX_HTTP_RESPONSE_BYTES).await?;
        let zt_items = parse_ths_limit_up_json(&zt_text)?;

        let mut zb_items = Vec::new();
        if let Ok(resp) = zb_res {
            if let Ok(ok_resp) = resp.error_for_status() {
                if let Ok(zb_text) = read_bounded_utf8(ok_resp, MAX_HTTP_RESPONSE_BYTES).await {
                    if let Ok(parsed) = parse_ths_open_limit_json(&zb_text) {
                        zb_items = parsed;
                    }
                }
            }
        }

        Ok(merge_pool_metadata(zt_items.into_iter().chain(zb_items)))
    }

    /// Fetches Eastmoney `getTopicZTPool` + `getTopicZBPool` for `date_yyyymmdd` (`YYYYMMDD`).
    pub async fn fetch_eastmoney_pools(
        &self,
        date_yyyymmdd: &str,
    ) -> Result<HashMap<String, IntradayPoolMeta>, ProviderError> {
        let zt_url = format!(
            "https://push2ex.eastmoney.com/getTopicZTPool?ut=7eea3edcaed734bea9cbfc24409ed989&dpt=wz.ztzt&Pageindex=0&pagesize=500&sort=fbt:asc&date={date_yyyymmdd}"
        );
        let zb_url = format!(
            "https://push2ex.eastmoney.com/getTopicZBPool?ut=7eea3edcaed734bea9cbfc24409ed989&dpt=wz.ztzt&Pageindex=0&pagesize=500&sort=fbt:asc&date={date_yyyymmdd}"
        );

        let zt_fut = self
            .client
            .get(&zt_url)
            .header(REFERER, "https://quote.eastmoney.com/")
            .timeout(self.request_timeout)
            .send();
        let zb_fut = self
            .client
            .get(&zb_url)
            .header(REFERER, "https://quote.eastmoney.com/")
            .timeout(self.request_timeout)
            .send();

        let (zt_res, zb_res) = tokio::join!(zt_fut, zb_fut);
        let zt_resp = zt_res?.error_for_status()?;
        let zt_text = read_bounded_utf8(zt_resp, MAX_HTTP_RESPONSE_BYTES).await?;
        let zt_items = parse_eastmoney_zt_pool_json(&zt_text)?;

        let mut zb_items = Vec::new();
        if let Ok(resp) = zb_res {
            if let Ok(ok_resp) = resp.error_for_status() {
                if let Ok(zb_text) = read_bounded_utf8(ok_resp, MAX_HTTP_RESPONSE_BYTES).await {
                    if let Ok(parsed) = parse_eastmoney_zb_pool_json(&zb_text) {
                        zb_items = parsed;
                    }
                }
            }
        }

        Ok(merge_pool_metadata(zt_items.into_iter().chain(zb_items)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ths_limit_up_and_open_limit_pools_parse_plus_reasons_and_board_heights() {
        let ths_zt_json = r#"{"status_code":0,"status_msg":"success","data":{"info":[
            {"code":"002189","name":"中光学","reason_type":"兵装重组+汽车光电+智能眼镜+央企","reason_info":"控股股东兵装集团推进资产重组，公司汽车光电及智能眼镜配套供货","high_days":"2连板","first_limit_up_time":"09:30:08","last_limit_up_time":"09:35:15","open_num":1},
            {"code":"601606","name":"长城军工","reason_type":"兵装重组+军工装备","reason_info":"兵装重组+军工装备","high_days":"4天3板","first_limit_up_time":1732930205,"last_limit_up_time":1732930205,"open_num":0}
        ]}}"#;
        let ths_zb_json = r#"{"status_code":0,"data":{"info":[
            {"code":"002156","name":"通富微电","reason_type":"先进封装+算力芯片","reason_info":"Chiplet先进封装产线满载","first_limit_up_time":"10:12:00","open_num":3}
        ]}}"#;

        let zt = parse_ths_limit_up_json(ths_zt_json).unwrap();
        assert_eq!(zt.len(), 2);
        assert_eq!((zt[0].code.as_str(), zt[0].continuous_boards, zt[0].open_count), ("002189", 2, 1));
        assert_eq!(zt[0].reasons, vec!["兵装重组", "汽车光电", "智能眼镜", "央企"]);
        assert_eq!(
            zt[0].reason_detail,
            "控股股东兵装集团推进资产重组，公司汽车光电及智能眼镜配套供货"
        );
        assert_eq!((zt[0].first_seal_time.as_str(), zt[0].last_seal_time.as_str()), ("09:30:08", "09:35:15"));
        assert!(zt[0].ever_touched_limit_up);
        assert_eq!((zt[1].code.as_str(), zt[1].continuous_boards, zt[1].first_seal_time.as_str()), ("601606", 3, "09:30:05"));
        assert_eq!(zt[1].reason_detail, "", "identical reason_info must not duplicate reason_type");

        let zb = parse_ths_open_limit_json(ths_zb_json).unwrap();
        assert_eq!(zb.len(), 1);
        assert_eq!((zb[0].code.as_str(), zb[0].continuous_boards, zb[0].open_count), ("002156", 0, 3));
        assert_eq!(zb[0].reason_detail, "Chiplet先进封装产线满载");
        assert!(zb[0].ever_touched_limit_up);
    }

    #[test]
    fn eastmoney_zt_zb_pools_and_dual_source_merge() {
        let em_zt_json = r#"{"rc":0,"rt":17,"data":{"tc":2,"pool":[
            {"c":"002189","n":"中光学","lbc":2,"fbt":93008,"lbt":93515,"zbc":1,"hybk":"光学光电子"},
            {"c":"002498","n":"汉缆股份","lbc":1,"fbt":130542,"lbt":130542,"zbc":0,"hybk":"电网设备"}
        ]}}"#;
        let em_zb_json = r#"{"rc":0,"data":{"pool":[
            {"c":"300480","n":"光力科技","lbc":0,"fbt":94810,"zbc":2,"hybk":"半导体设备"}
        ]}}"#;

        let em_zt = parse_eastmoney_zt_pool_json(em_zt_json).unwrap();
        let em_zb = parse_eastmoney_zb_pool_json(em_zb_json).unwrap();
        assert_eq!((em_zt[0].first_seal_time.as_str(), em_zt[1].first_seal_time.as_str()), ("09:30:08", "13:05:42"));
        assert_eq!((em_zb[0].first_seal_time.as_str(), em_zb[0].open_count), ("09:48:10", 2));

        let ths_primary = IntradayPoolMeta {
            code: "002189".to_string(),
            continuous_boards: 2,
            first_seal_time: String::new(),
            last_seal_time: String::new(),
            open_count: 1,
            reasons: vec!["兵装重组".to_string(), "汽车光电".to_string()],
            reason_detail: "兵装集团旗下光电平台".to_string(),
            ever_touched_limit_up: true,
        };
        let merged = merge_pool_metadata(std::iter::once(ths_primary).chain(em_zt).chain(em_zb));
        assert_eq!(merged.len(), 3);
        let m002189 = merged.get("002189").unwrap();
        assert_eq!(m002189.reasons, vec!["兵装重组", "汽车光电", "光学光电子"]);
        assert_eq!(m002189.reason_detail, "兵装集团旗下光电平台");
        assert_eq!((m002189.first_seal_time.as_str(), m002189.last_seal_time.as_str()), ("09:30:08", "09:35:15"));
    }
}
