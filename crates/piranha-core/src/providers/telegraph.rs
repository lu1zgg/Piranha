//! 7×24 breaking news telegraph stream parsers and HTTP fetchers for
//! Cailianshe (`www.cls.cn`) and Eastmoney (`np-weblist.eastmoney.com`).

use std::time::{Duration, Instant};

use chrono::NaiveDateTime;
use chrono_tz::Asia;
use piranha_proto::TelegraphItem;
use reqwest::header::{HeaderMap, HeaderValue, REFERER, USER_AGENT};
use serde_json::Value;

use crate::calendar::format_shanghai_time;
use crate::providers::{
    read_bounded_utf8, HTTP_CONNECT_TIMEOUT, MAX_HTTP_RESPONSE_BYTES, ProviderError,
};

const MAX_PARSED_TELEGRAPH_ITEMS: usize = 50;
const MAX_TELEGRAPH_TITLE_CHARS: usize = 128;
const MAX_TELEGRAPH_CONTENT_CHARS: usize = 1024;

const BROWSER_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn extract_id_string(val: Option<&Value>, prefix: &str) -> Option<String> {
    match val? {
        Value::String(s) if !s.trim().is_empty() => Some(format!("{prefix}:{}", s.trim())),
        Value::Number(n) => Some(format!("{prefix}:{n}")),
        _ => None,
    }
}

fn derive_fallback_title(content: &str) -> String {
    let trimmed = content.trim();
    if let Some(after_open) = trimmed.strip_prefix('【') {
        if let Some((bracket_inner, _)) = after_open.split_once('】') {
            let clean = bracket_inner.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
    }
    trimmed.chars().take(32).collect()
}

fn parse_shanghai_datetime_str(raw: &str) -> Option<(i64, String)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        let dt = naive.and_local_timezone(Asia::Shanghai).single()?;
        let ts_ms = dt.timestamp_millis();
        return Some((ts_ms, dt.format("%H:%M:%S").to_string()));
    }
    if let Ok(sec) = s.parse::<i64>() {
        let ts_ms = if sec >= 1_000_000_000_000 {
            sec
        } else {
            sec.saturating_mul(1_000)
        };
        return Some((ts_ms, format_shanghai_time(ts_ms)));
    }
    None
}

/// Parses Cailianshe (`财联社`) `nodeapi/telegraphList` JSON (`data.roll_data[]`) into `TelegraphItem`s.
pub fn parse_cls_telegraph_json(json_str: &str) -> Result<Vec<TelegraphItem>, ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    if let Some(err_code) = root.get("error").and_then(Value::as_i64) {
        if err_code != 0 {
            let msg = root
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("non-zero CLS error code");
            return Err(ProviderError::UpstreamRejected {
                provider: "cls_telegraph",
                reason: format!("error={err_code}: {msg}"),
            });
        }
    }

    let roll_opt = root
        .get("data")
        .and_then(|d| d.get("roll_data"))
        .and_then(Value::as_array)
        .or_else(|| root.get("roll_data").and_then(Value::as_array));

    let Some(roll_data) = roll_opt else {
        return Err(ProviderError::Protocol {
            provider: "cls_telegraph",
            reason: "missing `data.roll_data` array".to_string(),
        });
    };

    let mut out = Vec::with_capacity(roll_data.len().min(MAX_PARSED_TELEGRAPH_ITEMS));
    for item in roll_data.iter().take(MAX_PARSED_TELEGRAPH_ITEMS) {
        let Some(id) = extract_id_string(item.get("id"), "cls") else {
            continue;
        };

        let ctime_sec = item
            .get("ctime")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
            .unwrap_or(0);
        let ts_ms = if ctime_sec >= 1_000_000_000_000 {
            ctime_sec
        } else {
            ctime_sec.saturating_mul(1_000)
        };
        let time_str = format_shanghai_time(ts_ms);

        let content: String = item
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                item.get("brief")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or("")
            .trim()
            .chars()
            .take(MAX_TELEGRAPH_CONTENT_CHARS)
            .collect();

        let raw_title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let title: String = if raw_title.is_empty() {
            derive_fallback_title(&content)
        } else {
            raw_title.to_string()
        }
        .chars()
        .take(MAX_TELEGRAPH_TITLE_CHARS)
        .collect();

        if title.is_empty() && content.is_empty() {
            continue;
        }

        let level = item
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let is_red_alert = level.eq_ignore_ascii_case("A")
            || level.eq_ignore_ascii_case("B")
            || item.get("red").and_then(Value::as_i64) == Some(1);

        out.push(TelegraphItem {
            id,
            ts_ms,
            time_str,
            title,
            content,
            is_red_alert,
            source: "财联社".to_string(),
            matched_themes: Vec::new(),
            matched_dragons: Vec::new(),
        });
    }

    out.sort_unstable_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
    Ok(out)
}

/// Parses Eastmoney (`东方财富`) `getFastNewsList` JSON fallback into `TelegraphItem`s.
pub fn parse_eastmoney_fastnews_json(json_str: &str) -> Result<Vec<TelegraphItem>, ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    let list_opt = root
        .get("data")
        .and_then(|d| {
            d.get("fastNewsList")
                .or_else(|| d.get("FastNewsList"))
                .or_else(|| d.get("list"))
        })
        .and_then(Value::as_array)
        .or_else(|| root.get("FastNewsList").and_then(Value::as_array));

    let Some(list) = list_opt else {
        return Err(ProviderError::Protocol {
            provider: "eastmoney_telegraph",
            reason: "missing `fastNewsList` array".to_string(),
        });
    };

    let mut out = Vec::with_capacity(list.len().min(MAX_PARSED_TELEGRAPH_ITEMS));
    for item in list.iter().take(MAX_PARSED_TELEGRAPH_ITEMS) {
        let Some(id) = extract_id_string(item.get("code").or_else(|| item.get("id")), "em") else {
            continue;
        };

        let (ts_ms, time_str) = item
            .get("showTime")
            .or_else(|| item.get("showtime"))
            .and_then(Value::as_str)
            .and_then(parse_shanghai_datetime_str)
            .or_else(|| {
                item.get("realSort")
                    .or_else(|| item.get("sortTime"))
                    .and_then(|v| {
                        v.as_i64()
                            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                    })
                    .map(|raw| {
                        let ms = if raw >= 1_000_000_000_000 {
                            raw
                        } else {
                            raw.saturating_mul(1_000)
                        };
                        (ms, format_shanghai_time(ms))
                    })
            })
            .unwrap_or_else(|| (0, "00:00:00".to_string()));

        let content: String = item
            .get("summary")
            .or_else(|| item.get("digest"))
            .or_else(|| item.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .chars()
            .take(MAX_TELEGRAPH_CONTENT_CHARS)
            .collect();

        let raw_title = item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let title: String = if raw_title.is_empty() {
            derive_fallback_title(&content)
        } else {
            raw_title.to_string()
        }
        .chars()
        .take(MAX_TELEGRAPH_TITLE_CHARS)
        .collect();

        if title.is_empty() && content.is_empty() {
            continue;
        }

        // Eastmoney marks red headline fast-news via `titleColor == 3` or `important == 1`/`true`
        let title_color = item.get("titleColor").and_then(Value::as_i64).unwrap_or(0);
        let important_flag = item
            .get("important")
            .map(|v| v.as_bool() == Some(true) || v.as_i64() == Some(1))
            .unwrap_or(false);
        let is_red_alert = title_color == 3 || important_flag;

        out.push(TelegraphItem {
            id,
            ts_ms,
            time_str,
            title,
            content,
            is_red_alert,
            source: "东方财富".to_string(),
            matched_themes: Vec::new(),
            matched_dragons: Vec::new(),
        });
    }

    out.sort_unstable_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
    Ok(out)
}

/// HTTP client for 7×24 Cailianshe and Eastmoney breaking telegraph streams.
#[derive(Debug, Clone)]
pub struct TelegraphClient {
    client: reqwest::Client,
    request_timeout: Duration,
}

impl Default for TelegraphClient {
    fn default() -> Self {
        Self::new(Duration::from_millis(2_500))
    }
}

impl TelegraphClient {
    /// Creates a new `TelegraphClient` with `1500ms` connect timeout and the specified request timeout.
    pub fn new(request_timeout: Duration) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(4)
            .timeout(request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            client,
            request_timeout,
        }
    }

    /// Measures round-trip HTTP latency to Cailianshe telegraph endpoint.
    pub async fn measure_cls_latency(&self) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let _ = self.fetch_cls_telegraphs(5).await?;
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Measures round-trip HTTP latency to Eastmoney fastnews endpoint.
    pub async fn measure_eastmoney_latency(&self) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let _ = self.fetch_eastmoney_telegraphs(5).await?;
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Fetches the latest `rn` breaking telegraphs from Cailianshe (`www.cls.cn`).
    pub async fn fetch_cls_telegraphs(&self, rn: usize) -> Result<Vec<TelegraphItem>, ProviderError> {
        let count = rn.clamp(1, 50);
        let url = format!(
            "https://www.cls.cn/nodeapi/telegraphList?app=CailianpressWeb&os=web&rn={count}&sv=8.4.6"
        );
        let resp = self
            .client
            .get(&url)
            .header(REFERER, "https://www.cls.cn/telegraph")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let text = read_bounded_utf8(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        parse_cls_telegraph_json(&text)
    }

    /// Fetches the latest `page_size` breaking fast-news items from Eastmoney (`np-weblist.eastmoney.com`).
    pub async fn fetch_eastmoney_telegraphs(
        &self,
        page_size: usize,
    ) -> Result<Vec<TelegraphItem>, ProviderError> {
        let size = page_size.clamp(1, 50);
        let url = format!(
            "https://np-weblist.eastmoney.com/comm/web/getFastNewsList?client=web&biz=web_724&fastColumn=102&pageSize={size}&sortEnd="
        );
        let resp = self
            .client
            .get(&url)
            .header(REFERER, "https://kuaixun.eastmoney.com/")
            .timeout(self.request_timeout)
            .send()
            .await?
            .error_for_status()?;
        let text = read_bounded_utf8(resp, MAX_HTTP_RESPONSE_BYTES).await?;
        parse_eastmoney_fastnews_json(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cls_telegraph_json_classifies_level_a_b_as_red_alert() {
        let cls_json = r#"{
            "error": 0,
            "data": {
                "roll_data": [
                    {
                        "id": 1892001,
                        "ctime": 1732930500,
                        "title": "工信部加快推进先进封装与算力芯片协同创新",
                        "content": "【工信部加快推进先进封装与算力芯片协同创新】财联社11月30日电，推进先进封装产线升级。",
                        "level": "A"
                    },
                    {
                        "id": 1892002,
                        "ctime": 1732930620,
                        "title": "",
                        "brief": "【兵装重组专题会议召开】聚焦地面兵装光电资产整合。",
                        "level": "B"
                    },
                    {
                        "id": 1892003,
                        "ctime": 1732930400,
                        "title": "常规行业动态",
                        "content": "一般市场资讯。",
                        "level": "C"
                    }
                ]
            }
        }"#;

        let items = parse_cls_telegraph_json(cls_json).unwrap();
        assert_eq!(items.len(), 3);
        // Sorted newest ts_ms first
        assert_eq!(items[0].id, "cls:1892002");
        assert_eq!(items[0].title, "兵装重组专题会议召开");
        assert!(items[0].is_red_alert);
        assert_eq!(items[0].source, "财联社");

        assert_eq!(items[1].id, "cls:1892001");
        assert!(items[1].is_red_alert);
        assert_eq!(items[1].time_str, "09:35:00");

        assert_eq!(items[2].id, "cls:1892003");
        assert!(!items[2].is_red_alert);
    }

    #[test]
    fn eastmoney_fastnews_json_parses_red_headline_and_timestamps() {
        let em_json = r#"{
            "code": "1",
            "data": {
                "fastNewsList": [
                    {
                        "code": "20261130001",
                        "title": "特高压电网投资规模再创历史新高",
                        "summary": "特高压与海底电缆招标加速落地。",
                        "showTime": "2026-11-30 10:15:30",
                        "titleColor": 3
                    },
                    {
                        "code": "20261130002",
                        "title": "午间常规公告汇总",
                        "summary": "多家公司发布日常经营公告。",
                        "showTime": "2026-11-30 10:10:00",
                        "titleColor": 1
                    }
                ]
            }
        }"#;

        let items = parse_eastmoney_fastnews_json(em_json).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "em:20261130001");
        assert!(items[0].is_red_alert);
        assert_eq!(items[0].time_str, "10:15:30");
        assert_eq!(items[0].source, "东方财富");

        assert_eq!(items[1].id, "em:20261130002");
        assert!(!items[1].is_red_alert);
    }
}
