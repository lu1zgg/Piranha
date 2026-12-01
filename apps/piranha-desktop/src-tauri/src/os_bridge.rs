//! Cross-platform macOS & Windows external trading terminal stock-linkage OS bridge.
//!
//! Security guarantee: EVERY external OS dispatch (`PostMessageW`, clipboard write,
//! `pbcopy`, `open`, `rundll32`) validates that the input reduces strictly to a 6-digit
//! ASCII A-share code BEFORE invoking any OS primitive, and NEVER spawns a shell.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// External trading terminal or OS target for one-click stock linkage (`双击/快捷键联动`).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ExternalTerminalTarget {
    /// 通达信（Windows 原生 `RegisterWindowMessageW("Stock")` 广播；macOS 降级剪贴板）
    Tdx,
    /// 同花顺（剪贴板代码协同）
    Ths,
    /// 东方财富客户端（剪贴板代码协同）
    Eastmoney,
    /// 浏览器打开东方财富个股行情页
    BrowserEastmoney,
    /// 仅复制 6 位代码到系统剪贴板
    Clipboard,
}

/// Structured result returned after dispatching external terminal stock linkage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LinkageDispatchResult {
    pub code: String,
    pub target: ExternalTerminalTarget,
    pub channel: String,
    pub message: String,
}

/// Errors returned by external stock-linkage validation or OS dispatch.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BridgeError {
    #[error("无效的 A 股证券代码（严格仅允许 6 位 ASCII 数字及可选 sh/sz/bj 前后缀）: {0}")]
    InvalidStockCode(String),

    #[error("系统剪贴板写入失败: {0}")]
    ClipboardFailed(String),

    #[error("外部行情软件联动发送失败: {0}")]
    DispatchFailed(String),

    #[error("当前操作系统 ({platform}) 暂不支持目标联动方式: {target:?}")]
    UnsupportedPlatform {
        target: ExternalTerminalTarget,
        platform: &'static str,
    },
}

/// Strictly validates and normalizes an A-share stock code to exactly 6 ASCII digits.
///
/// Accepted forms (case-insensitive exchange prefix/suffix, optional leading/trailing spaces):
/// - `"601606"`
/// - `"sh601606"`, `"sz002189"`, `"bj830799"`
/// - `"sh.601606"`, `"sz.002189"`, `"bj.830799"`
/// - `"601606.SH"`, `"002189.SZ"`, `"830799.BJ"`
///
/// Any shell metacharacter, whitespace inside, non-ASCII character, control byte,
/// or length mismatch is unconditionally rejected before any OS call.
pub fn validate_a_share_code(raw: &str) -> Result<String, BridgeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() {
        return Err(BridgeError::InvalidStockCode(
            sanitize_error_sample(raw),
        ));
    }
    if trimmed.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace()) {
        return Err(BridgeError::InvalidStockCode(
            sanitize_error_sample(raw),
        ));
    }

    let candidate = if trimmed.len() == 6 {
        trimmed
    } else if trimmed.len() == 8 {
        let prefix = &trimmed[..2];
        if is_exchange_tag(prefix) {
            &trimmed[2..]
        } else {
            return Err(BridgeError::InvalidStockCode(sanitize_error_sample(raw)));
        }
    } else if trimmed.len() == 9 {
        let bytes = trimmed.as_bytes();
        if bytes[2] == b'.' && is_exchange_tag(&trimmed[..2]) {
            &trimmed[3..]
        } else if bytes[6] == b'.' && is_exchange_tag(&trimmed[7..]) {
            &trimmed[..6]
        } else {
            return Err(BridgeError::InvalidStockCode(sanitize_error_sample(raw)));
        }
    } else {
        return Err(BridgeError::InvalidStockCode(sanitize_error_sample(raw)));
    };

    if candidate.len() == 6 && candidate.bytes().all(|b| b.is_ascii_digit()) {
        Ok(candidate.to_string())
    } else {
        Err(BridgeError::InvalidStockCode(sanitize_error_sample(raw)))
    }
}

/// Computes the Windows TDX `RegisterWindowMessageW("Stock")` `wParam` payload for a validated
/// A-share stock code:
/// - `6xxxxx` (SSE Main / STAR): `7_000_000 + code_u32` (e.g. `601606` -> `7_601_606`)
/// - `0xxxxx` / `3xxxxx` (SZSE Main / ChiNext): `6_000_000 + code_u32` (e.g. `002189` -> `6_002_189`, `300414` -> `6_300_414`)
/// - `8xxxxx` / `92xxxx` / `43xxxx` (BSE): `4_000_000 + code_u32`
pub fn tdx_stock_message_wparam(code6: &str) -> Result<usize, BridgeError> {
    let valid = validate_a_share_code(code6)?;
    let code_u32 = valid
        .parse::<u32>()
        .map_err(|_| BridgeError::InvalidStockCode(valid.clone()))?;

    let market_base: u32 = if valid.starts_with('6') {
        7_000_000
    } else if valid.starts_with('0') || valid.starts_with('3') {
        6_000_000
    } else if valid.starts_with('8') || valid.starts_with("92") || valid.starts_with("43") {
        4_000_000
    } else {
        return Err(BridgeError::InvalidStockCode(valid));
    };

    Ok((market_base + code_u32) as usize)
}

/// Builds a strictly validated Eastmoney individual-stock quote URL using only static literals
/// and a verified 6-digit A-share code.
pub fn eastmoney_quote_url(code6: &str) -> Result<String, BridgeError> {
    let valid = validate_a_share_code(code6)?;
    let url = if valid.starts_with('6') {
        format!("https://quote.eastmoney.com/sh{valid}.html")
    } else if valid.starts_with('0') || valid.starts_with('3') {
        format!("https://quote.eastmoney.com/sz{valid}.html")
    } else if valid.starts_with('8') || valid.starts_with("92") || valid.starts_with("43") {
        format!("https://quote.eastmoney.com/bj/{valid}.html")
    } else {
        return Err(BridgeError::InvalidStockCode(valid));
    };
    Ok(url)
}

/// Dispatches stock linkage to the requested external terminal or OS channel.
///
/// Validates `raw_code` strictly as 6 ASCII digits before executing any OS operation.
pub fn dispatch_stock_linkage(
    raw_code: &str,
    target: ExternalTerminalTarget,
) -> Result<LinkageDispatchResult, BridgeError> {
    let code6 = validate_a_share_code(raw_code)?;
    dispatch_validated_code(&code6, target)
}

#[cfg(target_os = "macos")]
fn dispatch_validated_code(
    code6: &str,
    target: ExternalTerminalTarget,
) -> Result<LinkageDispatchResult, BridgeError> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    match target {
        ExternalTerminalTarget::BrowserEastmoney => {
            let url = eastmoney_quote_url(code6)?;
            let status = Command::new("open")
                .arg(&url)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| BridgeError::DispatchFailed(e.to_string()))?;
            if !status.success() {
                return Err(BridgeError::DispatchFailed(format!(
                    "open 进程退出码异常: {status}"
                )));
            }
            Ok(LinkageDispatchResult {
                code: code6.to_string(),
                target,
                channel: "macos-open".to_string(),
                message: format!("已在浏览器打开东方财富行情页: {url}"),
            })
        }
        ExternalTerminalTarget::Tdx
        | ExternalTerminalTarget::Ths
        | ExternalTerminalTarget::Eastmoney
        | ExternalTerminalTarget::Clipboard => {
            let mut child = Command::new("pbcopy")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| BridgeError::ClipboardFailed(e.to_string()))?;

            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(code6.as_bytes())
                    .map_err(|e| BridgeError::ClipboardFailed(e.to_string()))?;
            } else {
                return Err(BridgeError::ClipboardFailed(
                    "无法获取 pbcopy 标准输入句柄".to_string(),
                ));
            }

            let status = child
                .wait()
                .map_err(|e| BridgeError::ClipboardFailed(e.to_string()))?;
            if !status.success() {
                return Err(BridgeError::ClipboardFailed(format!(
                    "pbcopy 退出码异常: {status}"
                )));
            }

            let target_label = match target {
                ExternalTerminalTarget::Tdx => "通达信(剪贴板)",
                ExternalTerminalTarget::Ths => "同花顺(剪贴板)",
                ExternalTerminalTarget::Eastmoney => "东方财富(剪贴板)",
                ExternalTerminalTarget::Clipboard => "系统剪贴板",
                ExternalTerminalTarget::BrowserEastmoney => "浏览器",
            };
            Ok(LinkageDispatchResult {
                code: code6.to_string(),
                target,
                channel: "macos-pbcopy".to_string(),
                message: format!("已复制代码 {code6} 至 {target_label}"),
            })
        }
    }
}

#[cfg(target_os = "windows")]
fn dispatch_validated_code(
    code6: &str,
    target: ExternalTerminalTarget,
) -> Result<LinkageDispatchResult, BridgeError> {
    use std::process::{Command, Stdio};

    match target {
        ExternalTerminalTarget::Tdx => {
            let wparam = tdx_stock_message_wparam(code6)?;
            send_windows_tdx_stock_message(wparam)?;
            Ok(LinkageDispatchResult {
                code: code6.to_string(),
                target,
                channel: "win32-tdx-postmessage".to_string(),
                message: format!("已向通达信广播联动消息 ({code6}, wParam={wparam})"),
            })
        }
        ExternalTerminalTarget::Ths
        | ExternalTerminalTarget::Eastmoney
        | ExternalTerminalTarget::Clipboard => {
            write_windows_clipboard_utf16(code6)?;
            Ok(LinkageDispatchResult {
                code: code6.to_string(),
                target,
                channel: "win32-clipboard".to_string(),
                message: format!("已复制代码 {code6} 到 Windows 剪贴板"),
            })
        }
        ExternalTerminalTarget::BrowserEastmoney => {
            let url = eastmoney_quote_url(code6)?;
            let status = Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", &url])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| BridgeError::DispatchFailed(e.to_string()))?;
            if !status.success() {
                return Err(BridgeError::DispatchFailed(format!(
                    "rundll32 退出码异常: {status}"
                )));
            }
            Ok(LinkageDispatchResult {
                code: code6.to_string(),
                target,
                channel: "win32-browser".to_string(),
                message: format!("已在浏览器打开东方财富行情页: {url}"),
            })
        }
    }
}

#[cfg(target_os = "windows")]
fn send_windows_tdx_stock_message(wparam: usize) -> Result<(), BridgeError> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PostMessageW, RegisterWindowMessageW, HWND_BROADCAST,
    };

    let wide_name: Vec<u16> = "Stock\0".encode_utf16().collect();
    // SAFETY: `wide_name` is a valid NUL-terminated UTF-16 buffer for the duration of the call.
    let msg_id = unsafe { RegisterWindowMessageW(wide_name.as_ptr()) };
    if msg_id == 0 {
        return Err(BridgeError::DispatchFailed(
            "RegisterWindowMessageW(\"Stock\") 返回 0".to_string(),
        ));
    }
    // SAFETY: Broadcasting a registered application message with integer `wparam` and `0` `lparam`.
    let ok = unsafe { PostMessageW(HWND_BROADCAST, msg_id, wparam, 0) };
    if ok == 0 {
        return Err(BridgeError::DispatchFailed(
            "PostMessageW(HWND_BROADCAST, Stock) 调用失败".to_string(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn write_windows_clipboard_utf16(text: &str) -> Result<(), BridgeError> {
    use std::ptr;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;

    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    // SAFETY: Standard Win32 clipboard ownership sequence with cleanup on every error path.
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(BridgeError::ClipboardFailed(
                "OpenClipboard 失败（可能被其他程序占用）".to_string(),
            ));
        }

        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err(BridgeError::ClipboardFailed(
                "EmptyClipboard 失败".to_string(),
            ));
        }

        let hglobal = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hglobal.is_null() {
            CloseClipboard();
            return Err(BridgeError::ClipboardFailed(
                "GlobalAlloc 分配剪贴板内存失败".to_string(),
            ));
        }

        let locked = GlobalLock(hglobal) as *mut u16;
        if locked.is_null() {
            GlobalFree(hglobal);
            CloseClipboard();
            return Err(BridgeError::ClipboardFailed(
                "GlobalLock 锁定剪贴板内存失败".to_string(),
            ));
        }

        ptr::copy_nonoverlapping(wide.as_ptr(), locked, wide.len());
        GlobalUnlock(hglobal);

        let set_res = SetClipboardData(CF_UNICODETEXT, hglobal);
        if set_res.is_null() {
            GlobalFree(hglobal);
            CloseClipboard();
            return Err(BridgeError::ClipboardFailed(
                "SetClipboardData 失败".to_string(),
            ));
        }

        CloseClipboard();
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn dispatch_validated_code(
    _code6: &str,
    target: ExternalTerminalTarget,
) -> Result<LinkageDispatchResult, BridgeError> {
    Err(BridgeError::UnsupportedPlatform {
        target,
        platform: std::env::consts::OS,
    })
}

#[inline]
fn is_exchange_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("sh")
        || tag.eq_ignore_ascii_case("sz")
        || tag.eq_ignore_ascii_case("bj")
}

fn sanitize_error_sample(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_a_share_code_accepts_strict_formats_and_rejects_shell_injection() {
        assert_eq!(validate_a_share_code("601606").unwrap(), "601606");
        assert_eq!(validate_a_share_code(" 002189 ").unwrap(), "002189");
        assert_eq!(validate_a_share_code("sh601606").unwrap(), "601606");
        assert_eq!(validate_a_share_code("SZ002189").unwrap(), "002189");
        assert_eq!(validate_a_share_code("bj.830799").unwrap(), "830799");
        assert_eq!(validate_a_share_code("300414.SZ").unwrap(), "300414");
        assert_eq!(validate_a_share_code("601606.sh").unwrap(), "601606");

        let malicious_inputs = [
            "; rm -rf /",
            "002189 && calc",
            "601606 | whoami",
            "$(touch /tmp/pwn)",
            "`id`",
            "002189\nwhoami",
            "sh601606;ls",
            "60160",
            "6016067",
            "hk00700",
            "usAAPL01",
            "６０１６０６", // full-width unicode digits must be rejected
            "",
            "   ",
        ];
        for bad in malicious_inputs {
            assert!(
                matches!(validate_a_share_code(bad), Err(BridgeError::InvalidStockCode(_))),
                "expected rejection for malicious/invalid input: {bad:?}"
            );
            assert!(
                matches!(
                    dispatch_stock_linkage(bad, ExternalTerminalTarget::BrowserEastmoney),
                    Err(BridgeError::InvalidStockCode(_))
                ),
                "dispatch must reject invalid code before touching OS: {bad:?}"
            );
        }
    }

    #[test]
    fn tdx_stock_message_wparam_and_eastmoney_urls_match_exchange_rules() {
        assert_eq!(tdx_stock_message_wparam("601606").unwrap(), 7_601_606);
        assert_eq!(tdx_stock_message_wparam("sh601606").unwrap(), 7_601_606);
        assert_eq!(tdx_stock_message_wparam("002189").unwrap(), 6_002_189);
        assert_eq!(tdx_stock_message_wparam("300414").unwrap(), 6_300_414);
        assert_eq!(tdx_stock_message_wparam("830799").unwrap(), 4_830_799);
        assert_eq!(tdx_stock_message_wparam("920001").unwrap(), 4_920_001);
        assert_eq!(tdx_stock_message_wparam("430047").unwrap(), 4_430_047);

        assert!(tdx_stock_message_wparam("123456").is_err());
        assert!(tdx_stock_message_wparam("002189 && calc").is_err());

        assert_eq!(
            eastmoney_quote_url("601606").unwrap(),
            "https://quote.eastmoney.com/sh601606.html"
        );
        assert_eq!(
            eastmoney_quote_url("002189").unwrap(),
            "https://quote.eastmoney.com/sz002189.html"
        );
        assert_eq!(
            eastmoney_quote_url("300414").unwrap(),
            "https://quote.eastmoney.com/sz300414.html"
        );
        assert_eq!(
            eastmoney_quote_url("830799").unwrap(),
            "https://quote.eastmoney.com/bj/830799.html"
        );
    }
}
