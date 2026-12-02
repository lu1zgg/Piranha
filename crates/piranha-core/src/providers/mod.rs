//! Multi-source free A-share market data providers and `ProviderCoordinator`
//! (automatic `2.5s` failover, bounded HTTP reads, concurrent speedtest, and manual switching).

pub mod http_quote;
pub mod limit_pools;
pub mod static_sync;
pub mod tdx_quote;
pub mod telegraph;
pub mod ths_concepts;

pub use http_quote::*;
pub use limit_pools::*;
pub use static_sync::*;
pub use tdx_quote::*;
pub use telegraph::*;
pub use ths_concepts::*;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use piranha_proto::{
    ProviderHealthStatus, StaticStockDictEntry, StockTickSnapshot, TelegraphItem,
};
use thiserror::Error;
use tokio::task::JoinSet;

use crate::aggregator::IntradayPoolMeta;
use crate::calendar::{format_shanghai_date, format_shanghai_time};

/// Default per-provider timeout before triggering automatic same-tick failover (`2,500 ms`).
pub const PROVIDER_FAILOVER_TIMEOUT: Duration = Duration::from_millis(2_500);

/// Default TCP connect timeout across all HTTP upstream clients (`1,500 ms`).
pub const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Hard upper bound (`8 MiB`) for any single upstream HTTP response body.
pub const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Boxed `Send` future alias for pluggable async `ProviderBackend` implementations.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors emitted by upstream market/pool/static/telegraph providers and `ProviderCoordinator`.
#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("network / io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http request error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("provider `{provider_id}` timed out after {timeout_ms}ms")]
    Timeout { provider_id: String, timeout_ms: u64 },
    #[error("protocol error ({provider}): {reason}")]
    Protocol { provider: &'static str, reason: String },
    #[error("upstream rejected ({provider}): {reason}")]
    UpstreamRejected { provider: &'static str, reason: String },
    #[error("unknown provider `{provider_id}` in category `{category}`")]
    UnknownProvider { category: String, provider_id: String },
    #[error("all providers failed in category `{category}` (last error: {last_error})")]
    AllProvidersFailed { category: String, last_error: String },
}

/// Streams a `reqwest::Response` body while enforcing `max_bytes` upfront (`Content-Length`)
/// and per-chunk so rogue/corrupted upstream payloads can never exhaust 4C4G VPS memory.
pub async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, ProviderError> {
    if let Some(content_len) = resp.content_length() {
        if content_len > max_bytes as u64 {
            return Err(ProviderError::Protocol {
                provider: "http",
                reason: format!("HTTP Content-Length ({content_len}) exceeds limit ({max_bytes})"),
            });
        }
    }
    let init_cap = resp
        .content_length()
        .map_or(4_096, |l| (l as usize).min(max_bytes).min(256 * 1024));
    let mut out = Vec::with_capacity(init_cap);
    while let Some(chunk) = resp.chunk().await? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ProviderError::Protocol {
                provider: "http",
                reason: format!("HTTP streaming body exceeded limit ({max_bytes} bytes)"),
            });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Reads a bounded HTTP response body (`<= max_bytes`) and decodes UTF-8 text.
pub async fn read_bounded_utf8(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, ProviderError> {
    let bytes = read_bounded_bytes(resp, max_bytes).await?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Normalized result of a batch Level-1 quote sweep.
#[derive(Debug, Clone)]
pub struct QuoteBatchResult {
    pub provider_id: String,
    pub ticks: Vec<StockTickSnapshot>,
    pub float_caps_yi: HashMap<String, f32>,
}

/// Pluggable upstream transport trait enabling live network clients in production and
/// deterministic zero-network injection in `cargo test`.
pub trait ProviderBackend: Send + Sync {
    fn probe_tdx_node<'a>(&'a self, addr: &'a str, timeout: Duration) -> BoxFuture<'a, Result<u32, ProviderError>>;
    fn probe_provider<'a>(&'a self, provider_id: &'a str, date_yyyymmdd: &'a str, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>>;
    fn fetch_quotes<'a>(&'a self, provider_id: &'a str, tdx_addr: &'a str, codes: &'a [String], name_map: Option<&'a HashMap<String, String>>, ts_ms: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>>;
    fn fetch_pools<'a>(&'a self, provider_id: &'a str, date_yyyymmdd: &'a str, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>>;
    fn fetch_telegraphs<'a>(&'a self, provider_id: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>>;
    fn fetch_static_dict<'a>(&'a self, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>>;
    fn sync_ths_concepts<'a>(
        &'a self,
        _codes: &'a [String],
        _ths_cookie: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ThsConceptSyncReport, ProviderError>> {
        Box::pin(async { Ok(ThsConceptSyncReport::default()) })
    }
}

/// Production `ProviderBackend` backed by `TdxQuoteClient`, `HttpQuoteClient`,
/// `LimitPoolClient`, `StaticSyncClient`, `TelegraphClient`, and `ThsConceptProvider`.
#[derive(Debug, Clone, Default)]
pub struct LiveProviderBackend {
    tdx: TdxQuoteClient,
    http_quote: HttpQuoteClient,
    pools: LimitPoolClient,
    static_sync: StaticSyncClient,
    telegraph: TelegraphClient,
    ths_concepts: ThsConceptProvider,
}

impl LiveProviderBackend {
    /// Creates a new `LiveProviderBackend` with `2.5s` real-time failover timeouts.
    pub fn new() -> Self {
        Self {
            tdx: TdxQuoteClient::new(PROVIDER_FAILOVER_TIMEOUT),
            http_quote: HttpQuoteClient::new(PROVIDER_FAILOVER_TIMEOUT),
            pools: LimitPoolClient::new(PROVIDER_FAILOVER_TIMEOUT),
            static_sync: StaticSyncClient::new(Duration::from_millis(6_000)),
            telegraph: TelegraphClient::new(PROVIDER_FAILOVER_TIMEOUT),
            ths_concepts: ThsConceptProvider::new(Duration::from_millis(6_000)),
        }
    }
}

impl ProviderBackend for LiveProviderBackend {
    fn probe_tdx_node<'a>(&'a self, addr: &'a str, timeout: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> {
        Box::pin(async move { measure_node_latency(addr, timeout).await })
    }

    fn probe_provider<'a>(&'a self, provider_id: &'a str, date_yyyymmdd: &'a str, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> {
        Box::pin(async move {
            match provider_id {
                "tencent_http" => self.http_quote.measure_tencent_latency().await,
                "sina_http" => self.http_quote.measure_sina_latency().await,
                "ths_limit_pool" => self.pools.measure_ths_latency(date_yyyymmdd, ths_cookie).await,
                "eastmoney_pool" => self.pools.measure_eastmoney_latency(date_yyyymmdd).await,
                "eastmoney_static" => self.static_sync.measure_eastmoney_static_latency().await,
                "ths_static" => self.static_sync.measure_ths_static_latency(ths_cookie).await,
                "cls_telegraph" => self.telegraph.measure_cls_latency().await,
                "eastmoney_telegraph" => self.telegraph.measure_eastmoney_latency().await,
                _ => Err(ProviderError::UnknownProvider { category: "probe".into(), provider_id: provider_id.into() }),
            }
        })
    }

    fn fetch_quotes<'a>(&'a self, provider_id: &'a str, tdx_addr: &'a str, codes: &'a [String], name_map: Option<&'a HashMap<String, String>>, ts_ms: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
        Box::pin(async move {
            match provider_id {
                "tdx_tcp" => {
                    let ticks = self.tdx.fetch_quotes_from_node(tdx_addr, codes, name_map, ts_ms).await?;
                    Ok(QuoteBatchResult { provider_id: provider_id.into(), ticks, float_caps_yi: HashMap::new() })
                }
                "tencent_http" => {
                    let pairs = self.http_quote.fetch_tencent_batch(codes, ts_ms).await?;
                    let mut ticks = Vec::with_capacity(pairs.len());
                    let mut float_caps_yi = HashMap::new();
                    for (snap, cap_opt) in pairs {
                        if let Some(cap) = cap_opt {
                            float_caps_yi.insert(snap.code.clone(), cap);
                        }
                        ticks.push(snap);
                    }
                    Ok(QuoteBatchResult { provider_id: provider_id.into(), ticks, float_caps_yi })
                }
                "sina_http" => {
                    let ticks = self.http_quote.fetch_sina_batch(codes, ts_ms).await?;
                    Ok(QuoteBatchResult { provider_id: provider_id.into(), ticks, float_caps_yi: HashMap::new() })
                }
                _ => Err(ProviderError::UnknownProvider { category: "quote".into(), provider_id: provider_id.into() }),
            }
        })
    }

    fn fetch_pools<'a>(&'a self, provider_id: &'a str, date_yyyymmdd: &'a str, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
        Box::pin(async move {
            match provider_id {
                "ths_limit_pool" => self.pools.fetch_ths_pools(date_yyyymmdd, ths_cookie).await,
                "eastmoney_pool" => self.pools.fetch_eastmoney_pools(date_yyyymmdd).await,
                _ => Err(ProviderError::UnknownProvider { category: "pool".into(), provider_id: provider_id.into() }),
            }
        })
    }

    fn fetch_telegraphs<'a>(&'a self, provider_id: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
        Box::pin(async move {
            match provider_id {
                "cls_telegraph" => self.telegraph.fetch_cls_telegraphs(20).await,
                "eastmoney_telegraph" => self.telegraph.fetch_eastmoney_telegraphs(20).await,
                _ => Err(ProviderError::UnknownProvider { category: "telegraph".into(), provider_id: provider_id.into() }),
            }
        })
    }

    fn fetch_static_dict<'a>(&'a self, ths_cookie: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
        Box::pin(async move { self.static_sync.sync_full_market_static_dict(ths_cookie).await })
    }

    fn sync_ths_concepts<'a>(
        &'a self,
        codes: &'a [String],
        ths_cookie: Option<&'a str>,
    ) -> BoxFuture<'a, Result<ThsConceptSyncReport, ProviderError>> {
        Box::pin(async move { Ok(self.ths_concepts.sync_all(codes, ths_cookie, |_, _| {}).await) })
    }
}

fn init_status(id: &str, category: &str, name: impl Into<String>, primary: bool) -> ProviderHealthStatus {
    ProviderHealthStatus {
        provider_id: id.to_string(),
        category: category.to_string(),
        name: name.into(),
        enabled: true,
        is_active_primary: primary,
        healthy: true,
        latency_ms: 0,
        error_count: 0,
        last_ok_time: String::new(),
    }
}

struct CoordinatorInner {
    providers: Vec<ProviderHealthStatus>,
    active_tdx_node: TdxNodeSpec,
    telegraph_enabled: bool,
}

/// Multi-source coordinator managing health telemetry, `2.5s` automatic failover,
/// concurrent speedtesting, and admin manual provider switching across `"quote"`, `"pool"`,
/// `"static"`, and `"telegraph"`.
pub struct ProviderCoordinator {
    inner: RwLock<CoordinatorInner>,
    backend: Arc<dyn ProviderBackend>,
    failover_timeout: Duration,
}

impl Default for ProviderCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderCoordinator {
    /// Creates a `ProviderCoordinator` backed by live TCP/HTTP upstream clients.
    pub fn new() -> Self {
        Self::with_backend(Arc::new(LiveProviderBackend::new()), PROVIDER_FAILOVER_TIMEOUT)
    }

    /// Creates a `ProviderCoordinator` with a custom `ProviderBackend` and per-provider timeout.
    pub fn with_backend(backend: Arc<dyn ProviderBackend>, failover_timeout: Duration) -> Self {
        let node = DEFAULT_TDX_NODES[0];
        let providers = vec![
            init_status("tdx_tcp", "quote", format!("通达信TCP ({})", node.name), true),
            init_status("tencent_http", "quote", "腾讯行情HTTP (qt.gtimg.cn)", false),
            init_status("sina_http", "quote", "新浪行情HTTP (hq.sinajs.cn)", false),
            init_status("ths_limit_pool", "pool", "同花顺涨停池 (10jqka)", true),
            init_status("eastmoney_pool", "pool", "东方财富涨停池 (push2ex)", false),
            init_status("eastmoney_static", "static", "东方财富静态基因库 (clist)", true),
            init_status("ths_static", "static", "同花顺概念基因库", false),
            init_status("cls_telegraph", "telegraph", "财联社7×24电报", true),
            init_status("eastmoney_telegraph", "telegraph", "东方财富7×24快讯", false),
        ];
        Self {
            inner: RwLock::new(CoordinatorInner { providers, active_tdx_node: node, telegraph_enabled: true }),
            backend,
            failover_timeout,
        }
    }

    fn read_inner(&self) -> RwLockReadGuard<'_, CoordinatorInner> {
        match self.inner.read() { Ok(g) => g, Err(p) => p.into_inner() }
    }

    fn write_inner(&self) -> RwLockWriteGuard<'_, CoordinatorInner> {
        match self.inner.write() { Ok(g) => g, Err(p) => p.into_inner() }
    }

    pub fn health_snapshot(&self) -> Vec<ProviderHealthStatus> { self.read_inner().providers.clone() }
    pub fn active_tdx_node(&self) -> TdxNodeSpec { self.read_inner().active_tdx_node }
    pub fn is_telegraph_enabled(&self) -> bool { self.read_inner().telegraph_enabled }

    pub fn set_telegraph_enabled(&self, enabled: bool) {
        let mut guard = self.write_inner();
        guard.telegraph_enabled = enabled;
        for p in &mut guard.providers {
            if p.category == "telegraph" {
                p.enabled = enabled;
            }
        }
    }

    pub fn switch_primary(&self, category: &str, provider_id: &str) -> Result<(), ProviderError> {
        let mut guard = self.write_inner();
        let mut target_id = provider_id.trim().to_string();
        if category == "quote" {
            if let Some(&node) = DEFAULT_TDX_NODES.iter().find(|n| n.id == target_id) {
                guard.active_tdx_node = node;
                target_id = "tdx_tcp".to_string();
                if let Some(tdx_p) = guard.providers.iter_mut().find(|p| p.provider_id == "tdx_tcp") {
                    tdx_p.name = format!("通达信TCP ({})", node.name);
                }
            }
        }
        if !guard.providers.iter().any(|p| p.category == category && p.provider_id == target_id) {
            return Err(ProviderError::UnknownProvider { category: category.into(), provider_id: provider_id.into() });
        }
        for p in &mut guard.providers {
            if p.category == category {
                p.is_active_primary = p.provider_id == target_id;
                if p.is_active_primary {
                    p.enabled = true;
                }
            }
        }
        Ok(())
    }

    fn ordered_candidates(&self, category: &str) -> (Vec<String>, String) {
        let guard = self.read_inner();
        let mut ordered = Vec::new();
        for want_primary in [true, false] {
            for p in &guard.providers {
                if p.category == category && p.enabled && p.is_active_primary == want_primary {
                    ordered.push(p.provider_id.clone());
                }
            }
        }
        (ordered, guard.active_tdx_node.addr.to_string())
    }

    fn record_success(&self, category: &str, provider_id: &str, latency_ms: u32, ts_ms: i64) {
        let time_str = format_shanghai_time(ts_ms);
        let mut guard = self.write_inner();
        for p in &mut guard.providers {
            if p.category == category {
                p.is_active_primary = p.provider_id == provider_id;
                if p.is_active_primary {
                    p.healthy = true;
                    p.latency_ms = latency_ms.max(1);
                    p.last_ok_time = time_str.clone();
                }
            }
        }
    }

    fn record_failure(&self, provider_id: &str) {
        let mut guard = self.write_inner();
        if let Some(p) = guard.providers.iter_mut().find(|p| p.provider_id == provider_id) {
            p.healthy = false;
            p.error_count = p.error_count.saturating_add(1);
        }
    }

    async fn execute_with_failover<'a, T, F>(&'a self, category: &'static str, ts_ms: i64, mut call_fn: F) -> Result<T, ProviderError>
    where
        F: FnMut(String, String) -> BoxFuture<'a, Result<T, ProviderError>>,
    {
        let (candidates, tdx_addr) = self.ordered_candidates(category);
        let timeout_ms = self.failover_timeout.as_millis() as u64;
        let mut last_err = format!("no enabled `{category}` providers");

        for pid in candidates {
            let started = Instant::now();
            match tokio::time::timeout(self.failover_timeout, call_fn(pid.clone(), tdx_addr.clone())).await {
                Ok(Ok(val)) => {
                    let ms = started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32;
                    self.record_success(category, &pid, ms, ts_ms);
                    return Ok(val);
                }
                Ok(Err(e)) => {
                    self.record_failure(&pid);
                    last_err = e.to_string();
                }
                Err(_) => {
                    self.record_failure(&pid);
                    last_err = format!("provider `{pid}` timed out after {timeout_ms}ms");
                }
            }
        }
        Err(ProviderError::AllProvidersFailed { category: category.into(), last_error: last_err })
    }

    pub async fn fetch_quotes(&self, codes: &[String], name_map: Option<&HashMap<String, String>>, ts_ms: i64) -> Result<QuoteBatchResult, ProviderError> {
        if codes.is_empty() {
            return Ok(QuoteBatchResult { provider_id: "none".into(), ticks: Vec::new(), float_caps_yi: HashMap::new() });
        }
        self.execute_with_failover("quote", ts_ms, |pid, tdx_addr| {
            Box::pin(async move { self.backend.fetch_quotes(&pid, &tdx_addr, codes, name_map, ts_ms).await })
        }).await
    }

    pub async fn fetch_pools(&self, ths_cookie: Option<&str>, ts_ms: i64) -> Result<HashMap<String, IntradayPoolMeta>, ProviderError> {
        let date_yyyymmdd = format_shanghai_date(ts_ms).replace('-', "");
        self.execute_with_failover("pool", ts_ms, |pid, _| {
            let date_copy = date_yyyymmdd.clone();
            Box::pin(async move { self.backend.fetch_pools(&pid, &date_copy, ths_cookie).await })
        }).await
    }

    pub async fn fetch_telegraphs(&self, ts_ms: i64) -> Result<Vec<TelegraphItem>, ProviderError> {
        if !self.is_telegraph_enabled() {
            return Ok(Vec::new());
        }
        self.execute_with_failover("telegraph", ts_ms, |pid, _| {
            Box::pin(async move { self.backend.fetch_telegraphs(&pid).await })
        }).await
    }

    pub async fn fetch_static_dict(&self, ths_cookie: Option<&str>, ts_ms: i64) -> Result<Vec<StaticStockDictEntry>, ProviderError> {
        let started = Instant::now();
        match self.backend.fetch_static_dict(ths_cookie).await {
            Ok(entries) => {
                let ms = started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32;
                self.record_success("static", "eastmoney_static", ms, ts_ms);
                Ok(entries)
            }
            Err(e) => {
                self.record_failure("eastmoney_static");
                Err(e)
            }
        }
    }

    /// Synchronizes per-stock THS concepts via the configured backend and updates `"ths_static"` telemetry.
    pub async fn sync_ths_concepts(
        &self,
        codes: &[String],
        ths_cookie: Option<&str>,
        ts_ms: i64,
    ) -> Result<ThsConceptSyncReport, ProviderError> {
        let started = Instant::now();
        match self.backend.sync_ths_concepts(codes, ths_cookie).await {
            Ok(report) => {
                let ms = started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32;
                if report.aborted {
                    self.record_failure("ths_static");
                } else if !report.concepts_by_code.is_empty() {
                    let time_str = format_shanghai_time(ts_ms);
                    let mut guard = self.write_inner();
                    if let Some(p) = guard.providers.iter_mut().find(|p| p.provider_id == "ths_static") {
                        p.healthy = true;
                        p.latency_ms = ms;
                        p.last_ok_time = time_str;
                    }
                }
                Ok(report)
            }
            Err(e) => {
                self.record_failure("ths_static");
                Err(e)
            }
        }
    }

    /// Concurrently probes all TDX `:7709` broker nodes and HTTP endpoints (bounded by
    /// `self.failover_timeout`), promoting the fastest quote node and healthy fallbacks.
    pub async fn run_speedtest(&self, ths_cookie: Option<&str>, now_ts_ms: i64) -> Vec<ProviderHealthStatus> {
        let date_yyyymmdd = format_shanghai_date(now_ts_ms).replace('-', "");
        let now_str = format_shanghai_time(now_ts_ms);
        let timeout = self.failover_timeout;
        let timeout_ms = timeout.as_millis() as u64;
        let cookie_owned = ths_cookie.map(str::to_string);

        let mut tdx_set = JoinSet::new();
        for &node in DEFAULT_TDX_NODES {
            let backend = Arc::clone(&self.backend);
            tdx_set.spawn(async move {
                let res = tokio::time::timeout(timeout, backend.probe_tdx_node(node.addr, timeout))
                    .await
                    .unwrap_or_else(|_| Err(ProviderError::Timeout { provider_id: node.id.into(), timeout_ms }));
                (node, res)
            });
        }

        let probe_ids = [
            "tencent_http", "sina_http", "ths_limit_pool", "eastmoney_pool",
            "eastmoney_static", "ths_static", "cls_telegraph", "eastmoney_telegraph",
        ];
        let mut http_set = JoinSet::new();
        for pid in probe_ids {
            let backend = Arc::clone(&self.backend);
            let d_copy = date_yyyymmdd.clone();
            let c_copy = cookie_owned.clone();
            http_set.spawn(async move {
                let res = tokio::time::timeout(timeout, backend.probe_provider(pid, &d_copy, c_copy.as_deref()))
                    .await
                    .unwrap_or_else(|_| Err(ProviderError::Timeout { provider_id: pid.into(), timeout_ms }));
                (pid, res)
            });
        }

        let mut best_tdx: Option<(TdxNodeSpec, u32)> = None;
        while let Some(Ok((node, Ok(ms)))) = tdx_set.join_next().await {
            if best_tdx.map_or(true, |(_, prev_ms)| ms < prev_ms) {
                best_tdx = Some((node, ms));
            }
        }

        let mut probe_results: HashMap<&str, Result<u32, ProviderError>> = HashMap::new();
        while let Some(Ok((pid, res))) = http_set.join_next().await {
            probe_results.insert(pid, res);
        }

        let mut guard = self.write_inner();
        if let Some((win_node, ms)) = best_tdx {
            guard.active_tdx_node = win_node;
            if let Some(p) = guard.providers.iter_mut().find(|p| p.provider_id == "tdx_tcp") {
                p.name = format!("通达信TCP ({})", win_node.name);
                p.healthy = true;
                p.latency_ms = ms.max(1);
                p.last_ok_time = now_str.clone();
            }
        } else if let Some(p) = guard.providers.iter_mut().find(|p| p.provider_id == "tdx_tcp") {
            p.healthy = false;
            p.error_count = p.error_count.saturating_add(1);
        }

        for p in &mut guard.providers {
            if let Some(res) = probe_results.get(p.provider_id.as_str()) {
                match res {
                    Ok(ms) => {
                        p.healthy = true;
                        p.latency_ms = (*ms).max(1);
                        p.last_ok_time = now_str.clone();
                    }
                    Err(_) => {
                        p.healthy = false;
                        p.error_count = p.error_count.saturating_add(1);
                    }
                }
            }
        }

        // Quote always promotes the lowest-latency healthy node; pool/static/telegraph promote healthy fallback if primary failed
        for category in ["quote", "pool", "static", "telegraph"] {
            let primary_healthy = guard
                .providers
                .iter()
                .any(|p| p.category == category && p.is_active_primary && p.enabled && p.healthy);
            if category == "quote" || !primary_healthy {
                let winner = guard
                    .providers
                    .iter()
                    .filter(|p| p.category == category && p.enabled && p.healthy && p.latency_ms > 0)
                    .min_by_key(|p| p.latency_ms)
                    .map(|p| p.provider_id.clone());
                if let Some(win_id) = winner {
                    for p in &mut guard.providers {
                        if p.category == category {
                            p.is_active_primary = p.provider_id == win_id;
                        }
                    }
                }
            }
        }
        guard.providers.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use piranha_proto::{BoardType, FiveLevelBook};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct SimulatedFailoverBackend {
        tdx_fail: AtomicBool,
        ths_fail: AtomicBool,
        cls_fail: AtomicBool,
        cls_calls: AtomicUsize,
    }

    impl ProviderBackend for SimulatedFailoverBackend {
        fn probe_tdx_node<'a>(&'a self, addr: &'a str, _t: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(25)).await;
                Ok(if addr.starts_with("221.231") { 12 } else { 45 })
            })
        }
        fn probe_provider<'a>(&'a self, pid: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if pid == "ths_limit_pool" && self.ths_fail.load(Ordering::SeqCst) {
                    return Err(ProviderError::UpstreamRejected { provider: "ths_limit_pool", reason: "blocked".into() });
                }
                if pid == "cls_telegraph" && self.cls_fail.load(Ordering::SeqCst) {
                    return Err(ProviderError::UpstreamRejected { provider: "cls_telegraph", reason: "blocked".into() });
                }
                Ok(if pid == "tencent_http" { 28 } else { 36 })
            })
        }
        fn fetch_quotes<'a>(&'a self, pid: &'a str, _a: &'a str, codes: &'a [String], _n: Option<&'a HashMap<String, String>>, ts_ms: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
            Box::pin(async move {
                if pid == "tdx_tcp" && self.tdx_fail.load(Ordering::SeqCst) {
                    return Err(ProviderError::Protocol { provider: "tdx_tcp", reason: "reset".into() });
                }
                let ticks = codes.iter().map(|c| StockTickSnapshot {
                    code: c.clone(), name: "中光学".into(), board: BoardType::Main10, is_st: false,
                    ts_ms, prev_close_cents: 1736, open_cents: 1780, high_cents: 1910, low_cents: 1775,
                    last_cents: 1910, volume_lots: 100_000, turnover_yuan: 190_000_000.0, vwap_cents: 1900,
                    book: FiveLevelBook::default(),
                }).collect();
                Ok(QuoteBatchResult { provider_id: pid.into(), ticks, float_caps_yi: HashMap::new() })
            })
        }
        fn fetch_pools<'a>(&'a self, pid: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
            Box::pin(async move {
                if pid == "ths_limit_pool" && self.ths_fail.load(Ordering::SeqCst) {
                    return Err(ProviderError::UpstreamRejected { provider: "ths_limit_pool", reason: "429".into() });
                }
                Ok(HashMap::from([("002189".into(), IntradayPoolMeta {
                    code: "002189".into(), continuous_boards: 2, first_seal_time: "09:30:08".into(),
                    last_seal_time: "09:30:08".into(), open_count: 0, reasons: vec!["光学光电子".into()],
                    reason_detail: String::new(),
                    ever_touched_limit_up: true,
                })]))
            })
        }
        fn fetch_telegraphs<'a>(&'a self, pid: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
            Box::pin(async move {
                if pid == "cls_telegraph" { self.cls_calls.fetch_add(1, Ordering::SeqCst); }
                Ok(vec![TelegraphItem {
                    id: "cls:1".into(), ts_ms: 1_732_930_500_000, time_str: "09:35:00".into(),
                    title: "快讯".into(), content: "内容".into(), is_red_alert: true, source: "财联社".into(),
                    matched_themes: Vec::new(), matched_dragons: Vec::new(),
                }])
            })
        }
        fn fetch_static_dict<'a>(&'a self, _c: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
            Box::pin(async move { Ok(builtin_seed_dictionary()) })
        }
    }

    #[tokio::test]
    async fn coordinator_auto_failover_concurrent_speedtest_and_telegraph_toggle() {
        let sim = Arc::new(SimulatedFailoverBackend {
            tdx_fail: AtomicBool::new(true),
            ths_fail: AtomicBool::new(true),
            cls_fail: AtomicBool::new(true),
            cls_calls: AtomicUsize::new(0),
        });
        let coord = ProviderCoordinator::with_backend(sim.clone(), Duration::from_millis(500));

        let batch = coord.fetch_quotes(&["002189".to_string()], None, 1_732_930_500_000).await.unwrap();
        assert_eq!(batch.provider_id, "tencent_http");

        coord.switch_primary("quote", "sina_http").unwrap();
        assert_eq!(coord.fetch_quotes(&["002189".to_string()], None, 1_732_930_501_000).await.unwrap().provider_id, "sina_http");

        // 13 probes each sleeping 25ms must complete concurrently well under 200ms AND promote healthy fallbacks
        let started = Instant::now();
        let speed = coord.run_speedtest(None, 1_732_930_502_000).await;
        assert!(started.elapsed() < Duration::from_millis(200));
        assert_eq!(coord.active_tdx_node().id, "tdx_ht_gz");
        assert!(speed.iter().find(|p| p.provider_id == "tdx_tcp").unwrap().is_active_primary);
        assert!(speed.iter().find(|p| p.provider_id == "eastmoney_pool").unwrap().is_active_primary);
        assert!(speed.iter().find(|p| p.provider_id == "eastmoney_telegraph").unwrap().is_active_primary);

        sim.cls_fail.store(false, Ordering::SeqCst);
        coord.switch_primary("telegraph", "cls_telegraph").unwrap();
        coord.set_telegraph_enabled(false);
        assert!(coord.fetch_telegraphs(1_732_930_503_000).await.unwrap().is_empty());
        assert_eq!(sim.cls_calls.load(Ordering::SeqCst), 0);

        coord.set_telegraph_enabled(true);
        assert_eq!(coord.fetch_telegraphs(1_732_930_504_000).await.unwrap().len(), 1);
        assert_eq!(sim.cls_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn bounded_http_reader_accepts_normal_and_rejects_oversized_payloads() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for idx in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut req_buf = [0u8; 512];
                let _ = sock.read(&mut req_buf).await;
                let resp = if idx == 0 {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello world".to_vec()
                } else {
                    let body = vec![b'X'; 1024];
                    let mut h = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
                    h.extend_from_slice(&body);
                    h
                };
                sock.write_all(&resp).await.unwrap();
            }
        });

        let client = reqwest::Client::new();
        let url = format!("http://{addr}/test");
        let ok_text = read_bounded_utf8(client.get(&url).send().await.unwrap(), 64).await.unwrap();
        assert_eq!(ok_text, "hello world");

        let err = read_bounded_bytes(client.get(&url).send().await.unwrap(), 128).await.unwrap_err();
        assert!(err.to_string().contains("exceeds limit"));
    }
}
