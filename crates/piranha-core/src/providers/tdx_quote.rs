//! Public Tongdaxin (TDX) Level-1 binary TCP quote client (`:7709`), handshake
//! latency prober, signed variable-length integer codec, and `0x053E` batch
//! 5-level orderbook snapshot builder/parser.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flate2::read::ZlibDecoder;
use piranha_proto::{FiveLevelBook, StockTickSnapshot};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinSet;

use crate::dictionary::{classify_board, normalize_stock_code};
use crate::providers::ProviderError;

/// Maximum number of stocks requested per TDX `0x053E` packet.
pub const TDX_MAX_BATCH_SIZE: usize = 80;

/// Maximum persistent TCP connections striped concurrently per active TDX node.
pub const TDX_POOL_CONCURRENCY: usize = 4;

/// TDX response frame 4-byte little-endian magic (`0x0074CBB1`).
pub const TDX_RESPONSE_MAGIC: [u8; 4] = [0xB1, 0xCB, 0x74, 0x00];

/// Standard 13-byte TDX TCP session hello handshake packet (`0x000D` step 1).
pub const TDX_HELLO_PACKET: [u8; 13] = [
    0x0c, 0x02, 0x18, 0x93, 0x00, 0x01, 0x03, 0x00, 0x03, 0x00, 0x0d, 0x00, 0x01,
];

/// Secondary 13-byte TDX session setup packet (`0x000D` step 2).
pub const TDX_SETUP_PACKET_2: [u8; 13] = [
    0x0c, 0x02, 0x18, 0x94, 0x00, 0x01, 0x03, 0x00, 0x03, 0x00, 0x0d, 0x00, 0x02,
];

/// Standard 42-byte TDX `SetupCmd3` (`0x0FDB` step 3) required by strict broker gateways before `0x053E`.
pub const TDX_SETUP_PACKET_3: [u8; 42] = [
    0x0c, 0x03, 0x18, 0x99, 0x00, 0x01, 0x20, 0x00, 0x20, 0x00, 0xdb, 0x0f, 0xd5, 0xd0, 0xc9,
    0xcc, 0xd6, 0xa4, 0xc8, 0xaf, 0x00, 0x00, 0x00, 0x8f, 0xc2, 0x25, 0x40, 0x13, 0x00, 0x00,
    0xd5, 0x00, 0xc9, 0xcc, 0xbd, 0xf0, 0xd7, 0xea, 0x00, 0x00, 0x00, 0x02,
];

/// Public Tongdaxin Level-1 broker server endpoint specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TdxNodeSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub addr: &'static str,
}

/// South China / Shenzhen / Guangzhou prioritized public TDX `:7709` broker nodes.
pub const DEFAULT_TDX_NODES: &[TdxNodeSpec] = &[
    TdxNodeSpec {
        id: "tdx_cms_sz",
        name: "招商深圳行情主站",
        addr: "119.147.212.81:7709",
    },
    TdxNodeSpec {
        id: "tdx_ht_gz",
        name: "华泰华南高速主站",
        addr: "221.231.141.60:7709",
    },
    TdxNodeSpec {
        id: "tdx_gx_sz",
        name: "国信深圳行情主站",
        addr: "14.17.75.71:7709",
    },
    TdxNodeSpec {
        id: "tdx_pa_sz",
        name: "平安深圳行情主站",
        addr: "113.105.142.162:7709",
    },
    TdxNodeSpec {
        id: "tdx_yh_hq",
        name: "银河华南行情主站",
        addr: "124.71.187.122:7709",
    },
];

/// Maps a normalized 6-digit A-share stock code to TDX market ID (`0` = SZ, `1` = SH, `2` = BJ).
#[inline]
pub fn tdx_market_id(code: &str) -> u8 {
    let clean = normalize_stock_code(code);
    if clean.starts_with('6') {
        1
    } else if clean.starts_with('8') || clean.starts_with("92") || clean.starts_with("43") {
        2
    } else {
        0
    }
}

/// Decodes a TDX signed variable-length integer from `buf` starting at `*pos`,
/// advancing `*pos` past all consumed continuation bytes on success.
///
/// Encoding layout:
/// - First byte: bit `0x80` = continuation, bit `0x40` = sign (`1` negative), bits `0..6` (`0x3F`) = low 6 bits.
/// - Subsequent bytes: bit `0x80` = continuation, bits `0..7` (`0x7F`) = next 7 bits.
pub fn decode_tdx_varint(buf: &[u8], pos: &mut usize) -> Option<i64> {
    let mut idx = *pos;
    let first = *buf.get(idx)?;
    idx += 1;

    let negative = (first & 0x40) != 0;
    let mut magnitude = u64::from(first & 0x3F);
    let mut shift: u32 = 6;

    if (first & 0x80) != 0 {
        loop {
            if shift > 56 {
                return None;
            }
            let b = *buf.get(idx)?;
            idx += 1;
            magnitude = magnitude.checked_add(u64::from(b & 0x7F) << shift)?;
            shift += 7;
            if (b & 0x80) == 0 {
                break;
            }
        }
    }

    *pos = idx;
    let signed = i64::try_from(magnitude).ok()?;
    if negative {
        signed.checked_neg()
    } else {
        Some(signed)
    }
}

/// Encodes a signed `i64` into TDX variable-length integer wire bytes.
pub fn encode_tdx_varint(val: i64, out: &mut Vec<u8>) {
    let negative = val < 0;
    let mut mag = val.unsigned_abs();

    let mut first = (mag & 0x3F) as u8;
    if negative {
        first |= 0x40;
    }
    mag >>= 6;
    if mag > 0 {
        first |= 0x80;
    }
    out.push(first);

    while mag > 0 {
        let mut next_b = (mag & 0x7F) as u8;
        mag >>= 7;
        if mag > 0 {
            next_b |= 0x80;
        }
        out.push(next_b);
    }
}

/// Decodes TDX's 4-byte compressed turnover representation (`get_volume` in `pytdx`) into RMB yuan.
pub fn decode_tdx_volume_f64(raw_u32: u32) -> f64 {
    if raw_u32 == 0 {
        return 0.0;
    }
    let logpoint = ((raw_u32 >> 24) & 0xFF) as i32;
    let hleax = ((raw_u32 >> 16) & 0xFF) as i32;
    let lheax = ((raw_u32 >> 8) & 0xFF) as i32;
    let lleax = (raw_u32 & 0xFF) as i32;

    let dw_ecx = logpoint * 2 - 0x7F;
    let dw_edx = logpoint * 2 - 0x86;
    let dw_esi = logpoint * 2 - 0x8E;
    let dw_eax = logpoint * 2 - 0x96;

    let dbl_xmm6 = 2.0_f64.powi(dw_ecx);
    let dbl_xmm4 = if hleax > 0x80 {
        2.0_f64.powi(dw_edx) * 128.0 + f64::from(hleax & 0x7F) * 2.0_f64.powi(dw_edx + 1)
    } else {
        2.0_f64.powi(dw_edx) * f64::from(hleax)
    };
    let dbl_xmm3 = 2.0_f64.powi(dw_esi) * f64::from(lheax);
    let dbl_xmm1 = 2.0_f64.powi(dw_eax) * f64::from(lleax);

    if (hleax & 0x80) != 0 {
        dbl_xmm6 + dbl_xmm4 + dbl_xmm3 * 2.0 + dbl_xmm1 * 2.0
    } else {
        dbl_xmm6 + dbl_xmm4 + dbl_xmm3 + dbl_xmm1
    }
}

/// Builds a TDX `0x053E` batch 5-level quote request packet for up to 80 stock codes.
pub fn build_tdx_053e_request(codes: &[String], seq_id: u32) -> Result<Vec<u8>, ProviderError> {
    let mut valid_codes: Vec<(u8, [u8; 6])> = Vec::with_capacity(codes.len().min(TDX_MAX_BATCH_SIZE));
    for raw in codes.iter().take(TDX_MAX_BATCH_SIZE) {
        let clean = normalize_stock_code(raw);
        let bytes = clean.as_bytes();
        if bytes.len() == 6 && bytes.iter().all(u8::is_ascii_digit) {
            let mut arr = [0u8; 6];
            arr.copy_from_slice(bytes);
            valid_codes.push((tdx_market_id(clean), arr));
        }
    }

    if valid_codes.is_empty() {
        return Err(ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: "no valid 6-digit stock codes in 0x053E batch".to_string(),
        });
    }

    let body_len = (12 + valid_codes.len() * 7) as u16;
    let mut pkt = Vec::with_capacity(10 + usize::from(body_len));
    pkt.push(0x0c);
    pkt.extend_from_slice(&seq_id.to_le_bytes());
    pkt.push(0x01);
    pkt.extend_from_slice(&body_len.to_le_bytes());
    pkt.extend_from_slice(&body_len.to_le_bytes());
    // Method 0x053E + 8-byte header preamble
    pkt.extend_from_slice(&[0x3e, 0x05, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    pkt.extend_from_slice(&(valid_codes.len() as u16).to_le_bytes());

    for (market, code_bytes) in valid_codes {
        pkt.push(market);
        pkt.extend_from_slice(&code_bytes);
    }
    Ok(pkt)
}

/// Parses an uncompressed TDX `0x053E` quote response body into `StockTickSnapshot`s.
pub fn parse_tdx_053e_quotes(
    payload: &[u8],
    ts_ms: i64,
) -> Result<Vec<StockTickSnapshot>, ProviderError> {
    parse_tdx_053e_quotes_with_names(payload, ts_ms, None)
}

/// Parses an uncompressed TDX `0x053E` response body, enriching Chinese stock names when provided.
pub fn parse_tdx_053e_quotes_with_names(
    payload: &[u8],
    ts_ms: i64,
    name_map: Option<&HashMap<String, String>>,
) -> Result<Vec<StockTickSnapshot>, ProviderError> {
    parse_tdx_053e_quotes_internal(payload, ts_ms, name_map, None)
}

/// Parses an uncompressed TDX `0x053E` response body while strictly enforcing batch membership:
/// - `parsed_count <= requested_codes.len()` (and `<= TDX_MAX_BATCH_SIZE`)
/// - every symbol is strictly 6 ASCII digits
/// - every returned symbol belongs to `requested_codes` (rejecting unsolicited symbols!)
pub fn parse_tdx_053e_quotes_for_batch(
    payload: &[u8],
    ts_ms: i64,
    name_map: Option<&HashMap<String, String>>,
    requested_codes: &[String],
) -> Result<Vec<StockTickSnapshot>, ProviderError> {
    parse_tdx_053e_quotes_internal(payload, ts_ms, name_map, Some(requested_codes))
}

fn parse_tdx_053e_quotes_internal(
    payload: &[u8],
    ts_ms: i64,
    name_map: Option<&HashMap<String, String>>,
    requested_codes: Option<&[String]>,
) -> Result<Vec<StockTickSnapshot>, ProviderError> {
    if payload.len() < 4 {
        return Err(ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: format!("0x053E payload too short ({} bytes)", payload.len()),
        });
    }

    let count = usize::from(u16::from_le_bytes([payload[2], payload[3]]));
    let max_allowed = requested_codes
        .map(|req| req.len().min(TDX_MAX_BATCH_SIZE))
        .unwrap_or(TDX_MAX_BATCH_SIZE);
    if count > max_allowed {
        return Err(ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: format!(
                "0x053E response count {count} exceeds requested batch cap {max_allowed}"
            ),
        });
    }

    let allowed_set: Option<HashSet<(u8, String)>> = requested_codes.map(|req| {
        req.iter()
            .map(|c| normalize_stock_code(c).to_string())
            .filter(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))
            .map(|c| (tdx_market_id(&c), c))
            .collect()
    });
    let mut seen_symbols: HashSet<(u8, String)> = HashSet::with_capacity(count);

    let mut pos: usize = 4;
    let mut out = Vec::with_capacity(count);

    for idx in 0..count {
        if pos + 9 > payload.len() {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: format!("truncated 0x053E stock header at index {idx}"),
            });
        }
        let market = payload[pos];
        let code_slice = &payload[pos + 1..pos + 7];
        if code_slice.len() != 6 || !code_slice.iter().all(u8::is_ascii_digit) {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: format!("invalid non-6-digit ASCII stock code at index {idx}"),
            });
        }
        let code_str = std::str::from_utf8(code_slice).map_err(|_| ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: format!("non-ASCII stock code at index {idx}"),
        })?;
        // R2: Validate TDX market byte matches canonical market ID for this 6-digit symbol!
        let expected_market = tdx_market_id(code_str);
        if market != expected_market {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: format!(
                    "mismatched TDX market {market} for `{code_str}` (expected {expected_market})"
                ),
            });
        }
        // Skip 2-byte active1 field
        pos += 9;

        let err_at = |field: &str| ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: format!("malformed varint `{field}` for `{code_str}` at index {idx}"),
        };

        let last_raw = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("price"))?;
        let prev_diff = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("prev_diff"))?;
        let open_diff = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("open_diff"))?;
        let high_diff = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("high_diff"))?;
        let low_diff = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("low_diff"))?;

        let _rev0 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev0"))?;
        let _rev1 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev1"))?;
        let vol_lots = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("vol"))?;
        let _cur_vol = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("cur_vol"))?;

        if pos + 4 > payload.len() {
            return Err(err_at("amount_u32"));
        }
        let raw_amount = u32::from_le_bytes([
            payload[pos],
            payload[pos + 1],
            payload[pos + 2],
            payload[pos + 3],
        ]);
        pos += 4;
        let turnover_yuan = decode_tdx_volume_f64(raw_amount).max(0.0);

        let _s_vol = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("s_vol"))?;
        let _b_vol = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("b_vol"))?;
        let _rev2 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev2"))?;
        let _rev3 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev3"))?;

        let mut book = FiveLevelBook::default();
        for level in 0..5 {
            let bid_diff =
                decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("bid_diff"))?;
            let ask_diff =
                decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("ask_diff"))?;
            let bid_vol = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("bid_vol"))?;
            let ask_vol = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("ask_vol"))?;

            book.bid_prices_cents[level] = clamp_cents(last_raw.saturating_add(bid_diff));
            book.ask_prices_cents[level] = clamp_cents(last_raw.saturating_add(ask_diff));
            book.bid_vols_lots[level] = bid_vol.max(0) as u64;
            book.ask_vols_lots[level] = ask_vol.max(0) as u64;
        }

        // Trailing metadata per stock in TDX 0x053E: u16 + 4 varints + i16 + u16
        if pos + 2 > payload.len() {
            return Err(err_at("rev4"));
        }
        pos += 2;
        let _rev5 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev5"))?;
        let _rev6 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev6"))?;
        let _rev7 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev7"))?;
        let _rev8 = decode_tdx_varint(payload, &mut pos).ok_or_else(|| err_at("rev8"))?;
        if pos + 4 > payload.len() {
            return Err(err_at("tail_active2"));
        }
        pos += 4;

        let last_cents = clamp_cents(last_raw);
        let prev_close_cents = clamp_cents(last_raw.saturating_add(prev_diff));
        let open_cents = if last_raw == 0 && open_diff == 0 {
            0
        } else {
            clamp_cents(last_raw.saturating_add(open_diff))
        };
        let high_cents = if last_raw == 0 && high_diff == 0 {
            0
        } else {
            clamp_cents(last_raw.saturating_add(high_diff))
        };
        let low_cents = if last_raw == 0 && low_diff == 0 {
            0
        } else {
            clamp_cents(last_raw.saturating_add(low_diff))
        };
        let volume_lots = vol_lots.max(0) as u64;
        let vwap_cents = if volume_lots > 0 && turnover_yuan > 0.0 {
            (turnover_yuan / (volume_lots as f64)).round() as u32
        } else {
            last_cents
        };

        let clean_code = normalize_stock_code(code_str).to_string();
        if clean_code.len() != 6 || !clean_code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: format!("invalid normalized stock code `{clean_code}` at index {idx}"),
            });
        }
        if let Some(ref allowed) = allowed_set {
            if !allowed.contains(&(market, clean_code.clone())) {
                return Err(ProviderError::Protocol {
                    provider: "tdx_tcp",
                    reason: format!(
                        "unsolicited stock `(market={market}, code={clean_code})` not in requested batch"
                    ),
                });
            }
        }
        if !seen_symbols.insert((market, clean_code.clone())) {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: format!("duplicate stock `(market={market}, code={clean_code})` in 0x053E batch"),
            });
        }
        let name = name_map
            .and_then(|m| m.get(&clean_code))
            .cloned()
            .unwrap_or_default();
        let (board, is_st) = classify_board(&clean_code, &name, false);

        out.push(StockTickSnapshot {
            code: clean_code,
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
        });
    }

    Ok(out)
}

#[inline]
fn clamp_cents(v: i64) -> u32 {
    v.clamp(0, i64::from(u32::MAX)) as u32
}

async fn read_tdx_response_frame(stream: &mut TcpStream) -> Result<Vec<u8>, ProviderError> {
    let mut hdr = [0u8; 16];
    stream.read_exact(&mut hdr).await?;
    if hdr[0..4] != TDX_RESPONSE_MAGIC {
        return Err(ProviderError::Protocol {
            provider: "tdx_tcp",
            reason: format!("invalid TDX response header magic {:02X?}", &hdr[0..4]),
        });
    }

    let zip_len = usize::from(u16::from_le_bytes([hdr[12], hdr[13]]));
    let unzip_len = usize::from(u16::from_le_bytes([hdr[14], hdr[15]]));
    if zip_len == 0 {
        return Ok(Vec::new());
    }

    let mut raw_body = vec![0u8; zip_len];
    stream.read_exact(&mut raw_body).await?;

    if zip_len != unzip_len && unzip_len > 0 {
        let cap = unzip_len.min(4 * 1024 * 1024);
        let decoder = ZlibDecoder::new(raw_body.as_slice());
        let mut inflated = Vec::with_capacity(cap);
        decoder
            .take((cap as u64).saturating_add(1))
            .read_to_end(&mut inflated)?;
        if inflated.len() > cap {
            return Err(ProviderError::Protocol {
                provider: "tdx_tcp",
                reason: "decompressed TDX body exceeded safety cap".to_string(),
            });
        }
        Ok(inflated)
    } else {
        Ok(raw_body)
    }
}

/// Measures TCP connect + TDX hello handshake round-trip latency in milliseconds.
pub async fn measure_node_latency(addr: &str, timeout: Duration) -> Result<u32, ProviderError> {
    let timeout_ms = timeout.as_millis() as u64;
    let fut = async {
        let started = Instant::now();
        let mut stream = TcpStream::connect(addr).await?;
        let _ = stream.set_nodelay(true);
        stream.write_all(&TDX_HELLO_PACKET).await?;
        let _ = read_tdx_response_frame(&mut stream).await?;
        let ms = started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32;
        Ok::<u32, ProviderError>(ms)
    };

    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| ProviderError::Timeout {
            provider_id: addr.to_string(),
            timeout_ms,
        })?
}

async fn connect_and_init_tdx_stream(addr: &str) -> Result<TcpStream, ProviderError> {
    let mut stream = TcpStream::connect(addr).await?;
    let _ = stream.set_nodelay(true);
    stream.write_all(&TDX_HELLO_PACKET).await?;
    let _ = read_tdx_response_frame(&mut stream).await?;
    stream.write_all(&TDX_SETUP_PACKET_2).await?;
    let _ = read_tdx_response_frame(&mut stream).await?;
    stream.write_all(&TDX_SETUP_PACKET_3).await?;
    let _ = read_tdx_response_frame(&mut stream).await?;
    Ok(stream)
}

async fn send_053e_and_read(stream: &mut TcpStream, req: &[u8]) -> Result<Vec<u8>, ProviderError> {
    stream.write_all(req).await?;
    read_tdx_response_frame(stream).await
}

#[derive(Debug, Default)]
struct NodeConnPool {
    addr: String,
    idle: Vec<TcpStream>,
}

/// Pooled TDX `:7709` quote client maintaining up to `4` persistent initialized `TcpStream`s
/// per active broker node and striping `80`-stock `0x053E` chunks in parallel.
#[derive(Debug, Clone)]
pub struct TdxQuoteClient {
    request_timeout: Duration,
    pool: Arc<AsyncMutex<NodeConnPool>>,
}

impl Default for TdxQuoteClient {
    fn default() -> Self {
        Self::new(Duration::from_millis(2_500))
    }
}

impl TdxQuoteClient {
    /// Creates a `TdxQuoteClient` with the specified per-operation timeout and 4-socket pool.
    pub fn new(request_timeout: Duration) -> Self {
        Self {
            request_timeout,
            pool: Arc::new(AsyncMutex::new(NodeConnPool::default())),
        }
    }

    async fn checkout_streams(&self, addr: &str, count: usize) -> Vec<Option<TcpStream>> {
        let mut guard = self.pool.lock().await;
        if guard.addr != addr {
            guard.idle.clear();
            guard.addr = addr.to_string();
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(guard.idle.pop());
        }
        out
    }

    async fn checkin_streams(&self, addr: &str, streams: Vec<TcpStream>) {
        let mut guard = self.pool.lock().await;
        if guard.addr != addr {
            guard.idle.clear();
            guard.addr = addr.to_string();
        }
        for s in streams {
            if guard.idle.len() < TDX_POOL_CONCURRENCY {
                guard.idle.push(s);
            }
        }
    }

    /// Fetches `0x053E` 5-level snapshots across `codes` (striped across up to `4` persistent sockets).
    pub async fn fetch_quotes_from_node(
        &self,
        addr: &str,
        codes: &[String],
        name_map: Option<&HashMap<String, String>>,
        ts_ms: i64,
    ) -> Result<Vec<StockTickSnapshot>, ProviderError> {
        if codes.is_empty() {
            return Ok(Vec::new());
        }
        let chunks: Vec<Vec<String>> = codes
            .chunks(TDX_MAX_BATCH_SIZE)
            .map(|c| c.to_vec())
            .collect();
        let worker_count = chunks.len().min(TDX_POOL_CONCURRENCY).max(1);
        let timeout_ms = self.request_timeout.as_millis() as u64;
        let shared_names = name_map.cloned().map(Arc::new);

        let work = async {
            let mut checked_out = self.checkout_streams(addr, worker_count).await;
            let mut striped: Vec<Vec<(usize, Vec<String>)>> =
                (0..worker_count).map(|_| Vec::new()).collect();
            for (chunk_idx, chunk_codes) in chunks.into_iter().enumerate() {
                striped[chunk_idx % worker_count].push((chunk_idx, chunk_codes));
            }

            let mut join_set = JoinSet::new();
            for worker_batches in striped {
                let maybe_stream = checked_out.pop().flatten();
                let addr_owned = addr.to_string();
                let names_arc = shared_names.clone();

                join_set.spawn(async move {
                    let mut was_reused = maybe_stream.is_some();
                    let mut stream = match maybe_stream {
                        Some(s) => s,
                        None => connect_and_init_tdx_stream(&addr_owned).await?,
                    };
                    let mut chunk_outputs = Vec::with_capacity(worker_batches.len());
                    for (c_idx, c_codes) in worker_batches {
                        let req = build_tdx_053e_request(&c_codes, (c_idx as u32).saturating_add(4))?;
                        let body = match send_053e_and_read(&mut stream, &req).await {
                            Ok(b) => {
                                was_reused = false;
                                b
                            }
                            Err(_) if was_reused => {
                                was_reused = false;
                                stream = connect_and_init_tdx_stream(&addr_owned).await?;
                                send_053e_and_read(&mut stream, &req).await?
                            }
                            Err(e) => return Err(e),
                        };
                        let parsed = parse_tdx_053e_quotes_for_batch(
                            &body,
                            ts_ms,
                            names_arc.as_deref(),
                            &c_codes,
                        )?;
                        chunk_outputs.push((c_idx, parsed));
                    }
                    Ok::<(TcpStream, Vec<(usize, Vec<StockTickSnapshot>)>), ProviderError>((
                        stream,
                        chunk_outputs,
                    ))
                });
            }

            let mut healthy_streams = Vec::with_capacity(worker_count);
            let mut all_chunks = Vec::new();
            let mut first_err: Option<ProviderError> = None;

            while let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok(Ok((stream, mut vecs))) => {
                        healthy_streams.push(stream);
                        all_chunks.append(&mut vecs);
                    }
                    Ok(Err(e)) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                    Err(join_err) => {
                        if first_err.is_none() {
                            first_err = Some(ProviderError::Protocol {
                                provider: "tdx_tcp",
                                reason: format!("TDX worker join error: {join_err}"),
                            });
                        }
                    }
                }
            }

            self.checkin_streams(addr, healthy_streams).await;
            if let Some(err) = first_err {
                return Err(err);
            }

            all_chunks.sort_unstable_by_key(|(idx, _)| *idx);
            let mut out = Vec::with_capacity(codes.len());
            for (_, mut batch) in all_chunks {
                out.append(&mut batch);
            }
            if out.is_empty() {
                return Err(ProviderError::UpstreamRejected {
                    provider: "tdx_tcp",
                    reason: format!("TDX node `{addr}` returned 0 quotes for {} codes", codes.len()),
                });
            }
            Ok::<Vec<StockTickSnapshot>, ProviderError>(out)
        };

        tokio::time::timeout(self.request_timeout, work)
            .await
            .map_err(|_| ProviderError::Timeout {
                provider_id: addr.to_string(),
                timeout_ms,
            })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use piranha_proto::BoardType;
    use tokio::net::TcpListener;

    #[test]
    fn tdx_varint_roundtrips_positive_negative_and_boundaries() {
        let samples: &[i64] = &[
            0, 1, -1, 63, -63, 64, -64, 174, -174, 1_910, -1_910, 58_200, -58_200, 12_345_678,
            -12_345_678,
        ];
        let mut buf = Vec::new();
        for &v in samples {
            encode_tdx_varint(v, &mut buf);
        }

        let mut pos = 0;
        for &expected in samples {
            let actual = decode_tdx_varint(&buf, &mut pos);
            assert_eq!(actual, Some(expected));
        }
        assert_eq!(pos, buf.len());
        assert_eq!(decode_tdx_varint(&buf, &mut pos), None);
    }

    #[test]
    fn build_and_parse_tdx_053e_quotes_deterministic_fixture() {
        let req = build_tdx_053e_request(
            &["002189".to_string(), "688237".to_string(), "831167".to_string()],
            7,
        )
        .unwrap();
        assert_eq!(req[0], 0x0c);
        assert_eq!(&req[10..12], &[0x3e, 0x05]);
        assert_eq!(u16::from_le_bytes([req[20], req[21]]), 3);

        // Build deterministic 2-stock 0x053E payload: 中光学 (002189, sealed 10%) & 超卓航科 (688237, 20%)
        let mut payload = vec![0x00, 0x00, 0x02, 0x00];

        // Stock 1: 002189, last=1910, prev=1736 (-174), open=1780 (-130), high=1910 (0), low=1775 (-135)
        append_mock_tdx_stock(
            &mut payload,
            0,
            b"002189",
            [1910, -174, -130, 0, -135, 125_000],
            0x4D80_0000,
            [(0, 58_200), (-1, 1_200), (-2, 850), (-3, 600), (-4, 450)],
            true,
        );
        // Stock 2: 688237 (Star20), last=3120, prev=2600 (-520), open=2700 (-420), high=3120 (0), low=2680 (-440)
        append_mock_tdx_stock(
            &mut payload,
            1,
            b"688237",
            [3120, -520, -420, 0, -440, 42_000],
            0x4C80_0000,
            [(0, 2_000), (-1, 1_900), (-2, 1_800), (-3, 1_700), (-4, 1_600)],
            false,
        );

        let mut names = HashMap::new();
        names.insert("002189".to_string(), "中光学".to_string());
        names.insert("688237".to_string(), "超卓航科".to_string());

        let parsed = parse_tdx_053e_quotes_with_names(&payload, 1_732_932_303_000, Some(&names)).unwrap();
        assert_eq!(parsed.len(), 2);

        let s0 = &parsed[0];
        assert_eq!((s0.code.as_str(), s0.name.as_str(), s0.board), ("002189", "中光学", BoardType::Main10));
        assert_eq!([s0.last_cents, s0.prev_close_cents, s0.open_cents, s0.high_cents, s0.low_cents], [1910, 1736, 1780, 1910, 1775]);
        assert_eq!(s0.volume_lots, 125_000);
        assert!((s0.turnover_yuan - 268_435_456.0).abs() < 1.0);
        assert_eq!((s0.book.bid_prices_cents[0], s0.book.bid_vols_lots[0]), (1910, 58_200));
        assert_eq!((s0.book.ask_prices_cents[0], s0.book.ask_vols_lots[0]), (0, 0));

        let s1 = &parsed[1];
        assert_eq!((s1.code.as_str(), s1.name.as_str(), s1.board), ("688237", "超卓航科", BoardType::Star20));
        assert_eq!((s1.last_cents, s1.prev_close_cents), (3120, 2600));
    }

    fn append_mock_tdx_stock(
        payload: &mut Vec<u8>,
        market: u8,
        code: &[u8; 6],
        ohlcv: [i64; 6],
        raw_amount: u32,
        bids: [(i64, i64); 5],
        sealed_empty_asks: bool,
    ) {
        payload.push(market);
        payload.extend_from_slice(code);
        payload.extend_from_slice(&100u16.to_le_bytes());
        for &v in &ohlcv[..5] {
            encode_tdx_varint(v, payload);
        }
        encode_tdx_varint(100503, payload);
        encode_tdx_varint(0, payload);
        encode_tdx_varint(ohlcv[5], payload);
        encode_tdx_varint(100, payload);
        payload.extend_from_slice(&raw_amount.to_le_bytes());
        for v in [50_000, 75_000, 0, 0] {
            encode_tdx_varint(v, payload);
        }
        for (lvl, (b_diff, b_vol)) in bids.into_iter().enumerate() {
            encode_tdx_varint(b_diff, payload);
            encode_tdx_varint(if sealed_empty_asks { -ohlcv[0] } else { (lvl as i64) + 1 }, payload);
            encode_tdx_varint(b_vol, payload);
            encode_tdx_varint(if sealed_empty_asks { 0 } else { 500 + (lvl as i64) * 100 }, payload);
        }
        payload.extend_from_slice(&0u16.to_le_bytes());
        for _ in 0..4 {
            encode_tdx_varint(0, payload);
        }
        payload.extend_from_slice(&[0, 0, 100, 0]);
    }

    #[tokio::test]
    async fn measure_node_latency_against_local_mock_tdx_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut hello = [0u8; 13];
            sock.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello, TDX_HELLO_PACKET);

            let mut resp = Vec::new();
            resp.extend_from_slice(&TDX_RESPONSE_MAGIC);
            resp.extend_from_slice(&[0x0c, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
            resp.extend_from_slice(&4u16.to_le_bytes());
            resp.extend_from_slice(&4u16.to_le_bytes());
            resp.extend_from_slice(&[1, 2, 3, 4]);
            sock.write_all(&resp).await.unwrap();
        });

        let latency = measure_node_latency(&addr, Duration::from_millis(1000))
            .await
            .unwrap();
        assert!(latency >= 1);
    }

    #[tokio::test]
    async fn setup_cmd3_persistent_pool_striping_and_empty_053e_guard_work() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let accepted_conns = Arc::new(AtomicUsize::new(0));
        let return_empty_quotes = Arc::new(AtomicBool::new(false));

        let conns_clone = Arc::clone(&accepted_conns);
        let empty_clone = Arc::clone(&return_empty_quotes);
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { break };
                conns_clone.fetch_add(1, Ordering::SeqCst);
                let empty_flag = Arc::clone(&empty_clone);
                tokio::spawn(async move {
                    let ok_ack = {
                        let mut r = Vec::from(TDX_RESPONSE_MAGIC);
                        r.extend_from_slice(&[0x0c, 0x02, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0, 0xAA, 0x55]);
                        r
                    };
                    // Must receive all 3 setup packets: Hello, Setup2, SetupCmd3 (0x0FDB)
                    let mut p1 = [0u8; 13];
                    sock.read_exact(&mut p1).await.unwrap();
                    assert_eq!(p1, TDX_HELLO_PACKET);
                    sock.write_all(&ok_ack).await.unwrap();

                    let mut p2 = [0u8; 13];
                    sock.read_exact(&mut p2).await.unwrap();
                    assert_eq!(p2, TDX_SETUP_PACKET_2);
                    sock.write_all(&ok_ack).await.unwrap();

                    let mut p3 = [0u8; 42];
                    sock.read_exact(&mut p3).await.unwrap();
                    assert_eq!(p3, TDX_SETUP_PACKET_3);
                    sock.write_all(&ok_ack).await.unwrap();

                    // Loop serving 0x053E requests on the persistent connection
                    loop {
                        let mut hdr = [0u8; 10];
                        if sock.read_exact(&mut hdr).await.is_err() {
                            break;
                        }
                        let body_len = usize::from(u16::from_le_bytes([hdr[6], hdr[7]]));
                        let mut req_body = vec![0u8; body_len];
                        sock.read_exact(&mut req_body).await.unwrap();
                        assert_eq!(&req_body[0..2], &[0x3e, 0x05]);
                        let req_cnt = usize::from(u16::from_le_bytes([req_body[10], req_body[11]]));

                        let mut payload = vec![0x00, 0x00];
                        if empty_flag.load(Ordering::SeqCst) {
                            payload.extend_from_slice(&0u16.to_le_bytes());
                        } else {
                            payload.extend_from_slice(&(req_cnt as u16).to_le_bytes());
                            for i in 0..req_cnt {
                                let off = 12 + i * 7;
                                let mkt = req_body[off];
                                let mut c6 = [0u8; 6];
                                c6.copy_from_slice(&req_body[off + 1..off + 7]);
                                append_mock_tdx_stock(
                                    &mut payload, mkt, &c6, [1910, -174, -130, 0, -135, 10_000],
                                    0x4B80_0000, [(0, 5_000); 5], true,
                                );
                            }
                        }
                        let mut frame = Vec::from(TDX_RESPONSE_MAGIC);
                        frame.extend_from_slice(&[0x0c, 0x01, 0, 0, 0, 0, 0, 0]);
                        let plen = payload.len() as u16;
                        frame.extend_from_slice(&plen.to_le_bytes());
                        frame.extend_from_slice(&plen.to_le_bytes());
                        frame.extend_from_slice(&payload);
                        sock.write_all(&frame).await.unwrap();
                    }
                });
            }
        });

        let client = TdxQuoteClient::new(Duration::from_millis(2_000));
        // 340 codes = 5 chunks of 80 -> striped across 4 pooled connections!
        let codes: Vec<String> = (1..=340).map(|n| format!("{n:06}")).collect();
        let snap1 = client.fetch_quotes_from_node(&addr, &codes, None, 1_732_932_303_000).await.unwrap();
        assert_eq!(snap1.len(), 340);
        assert_eq!(snap1[0].code, "000001");
        assert_eq!(snap1[339].code, "000340");
        assert_eq!(accepted_conns.load(Ordering::SeqCst), 4);

        // Second sweep reuses the 4 persistent sockets (0 new handshakes!)
        let snap2 = client.fetch_quotes_from_node(&addr, &codes, None, 1_732_932_303_500).await.unwrap();
        assert_eq!(snap2.len(), 340);
        assert_eq!(accepted_conns.load(Ordering::SeqCst), 4);

        // Empty 0x053E payload triggers UpstreamRejected so ProviderCoordinator fails over
        return_empty_quotes.store(true, Ordering::SeqCst);
        let err = client.fetch_quotes_from_node(&addr, &codes[..10], None, 1_732_932_304_000).await.unwrap_err();
        assert!(matches!(err, ProviderError::UpstreamRejected { provider: "tdx_tcp", .. }));
    }

    #[test]
    fn tdx_053e_parser_rejects_unsolicited_symbols_non_digits_and_excess_count() {
        // 1. Unsolicited stock code not in requested batch -> rejected
        let mut payload = vec![0x00, 0x00, 0x01, 0x00];
        append_mock_tdx_stock(
            &mut payload,
            0,
            b"999999",
            [1000, -10, -5, 0, -5, 1000],
            0x4B80_0000,
            [(0, 100); 5],
            true,
        );
        let req = vec!["002189".to_string()];
        let err = parse_tdx_053e_quotes_for_batch(&payload, 1_732_932_303_000, None, &req)
            .unwrap_err();
        assert!(matches!(err, ProviderError::Protocol { provider: "tdx_tcp", .. }));

        // 2. Non-6-digit ASCII stock code -> rejected
        let mut bad_code_payload = vec![0x00, 0x00, 0x01, 0x00];
        append_mock_tdx_stock(
            &mut bad_code_payload,
            0,
            b"00AB89",
            [1000, -10, -5, 0, -5, 1000],
            0x4B80_0000,
            [(0, 100); 5],
            true,
        );
        let err2 = parse_tdx_053e_quotes_with_names(&bad_code_payload, 1_732_932_303_000, None)
            .unwrap_err();
        assert!(matches!(err2, ProviderError::Protocol { provider: "tdx_tcp", .. }));

        // 3. Response count > requested_codes.len() -> rejected
        let mut excess_payload = vec![0x00, 0x00, 0x02, 0x00];
        append_mock_tdx_stock(
            &mut excess_payload,
            0,
            b"002189",
            [1910, -174, -130, 0, -135, 1000],
            0x4B80_0000,
            [(0, 100); 5],
            true,
        );
        append_mock_tdx_stock(
            &mut excess_payload,
            0,
            b"002189",
            [1910, -174, -130, 0, -135, 1000],
            0x4B80_0000,
            [(0, 100); 5],
            true,
        );
        let err3 = parse_tdx_053e_quotes_for_batch(&excess_payload, 1_732_932_303_000, None, &req)
            .unwrap_err();
        assert!(matches!(err3, ProviderError::Protocol { provider: "tdx_tcp", .. }));
    }
}
