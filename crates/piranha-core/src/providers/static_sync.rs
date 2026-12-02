//! Pre-market `08:50` static gene dictionary synchronization (`clist/get` + THS
//! concept enrichment) and built-in ~42-stock representative A-share seed dictionary.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::time::{Duration, Instant};

use piranha_proto::{BoardType, StaticStockDictEntry};
use reqwest::header::{HeaderMap, HeaderValue, REFERER, USER_AGENT};
use serde_json::Value;

use crate::calendar::{format_shanghai_date, format_shanghai_time};
use crate::dictionary::{classify_board, normalize_stock_code};
use crate::providers::{
    read_bounded_utf8, ProviderCoordinator, ThsConceptProvider, HTTP_CONNECT_TIMEOUT,
    MAX_HTTP_RESPONSE_BYTES, MAX_THS_CONCEPTS_PER_STOCK, ProviderError,
};
use crate::storage::CoreStorage;

/// Eastmoney `clist/get` caps `data.diff` at 100 rows per page regardless of larger `pz`.
pub const EASTMONEY_CLIST_PAGE_SIZE: usize = 100;

/// Maximum pagination bound (`65 * 100 = 6,500` equities) matching global tracked-buffer cap (`R2`).
pub const EASTMONEY_CLIST_MAX_PAGES: usize = 65;

/// Maximum rows parsed from a single `clist/get` response page (`200`).
pub const MAX_CLIST_ROWS_PER_PAGE: usize = 200;

/// Maximum accumulated static stocks across pagination (`6,500`, aligned with `MAX_TRACKED_BUFFERS`).
pub const MAX_ACCUMULATED_STATIC_STOCKS: usize = 6_500;

const MAX_CONCEPTS_PER_STOCK: usize = 64;
const MAX_STATIC_STRING_CHARS: usize = 128;

const EASTMONEY_CLIST_UT: &str = "bd1d9ddb04089700cf9c27f6f7426281";

const BROWSER_UA: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Generic Eastmoney index/channel noise tags stripped from static concept lists.
const GENERIC_CONCEPT_BLACKLIST: &[&str] = &[
    "融资融券",
    "深股通",
    "沪股通",
    "富时罗素",
    "标准普尔",
    "MSCI中国",
    "HS300_",
    "深成500",
    "中证500",
    "上证180_",
    "上证380",
    "创业成份",
    "昨日涨停",
    "昨日涨停_含一字",
    "昨日连板",
    "昨日连板_含一字",
    "昨日触板",
    "转融券标的",
    "机构重仓",
    "基金重仓",
    "百元股",
];

#[allow(clippy::too_many_arguments)]
fn seed_entry(
    code: &str,
    name: &str,
    ind_l1: &str,
    ind_l2: &str,
    ind_l3: &str,
    concepts: &[&str],
    province: &str,
    city: &str,
    float_mkt_cap_yi: f32,
) -> StaticStockDictEntry {
    let clean = normalize_stock_code(code).to_string();
    let (board, is_st) = classify_board(&clean, name, false);
    StaticStockDictEntry {
        code: clean,
        name: name.to_string(),
        board,
        is_st,
        industry_l1: ind_l1.to_string(),
        industry_l2: ind_l2.to_string(),
        industry_l3: ind_l3.to_string(),
        concepts: concepts.iter().map(|s| (*s).to_string()).collect(),
        province: province.to_string(),
        city: city.to_string(),
        float_mkt_cap_yi,
    }
}

/// Returns a curated 42-stock built-in seed dictionary spanning Main10, ChiNext20,
/// Star20, Bse30, defense/ordnance, semiconductors, power grid, AI compute, and
/// defensive seesaw sectors so cold installs work out-of-the-box before `08:50` sync.
pub fn builtin_seed_dictionary() -> Vec<StaticStockDictEntry> {
    vec![
        // 兵装重组 / 国防军工梯队
        seed_entry("002189", "中光学", "国防军工", "地面兵装", "军工光电", &["兵装重组", "汽车光电", "智能眼镜", "央企改革"], "河南", "南阳", 50.6),
        seed_entry("601606", "长城军工", "国防军工", "地面兵装", "弹药装备", &["兵装重组", "军工装备", "央企改革"], "安徽", "合肥", 118.4),
        seed_entry("002265", "建设工业", "汽车", "汽车零部件", "地面兵装", &["兵装重组", "人形机器人", "央企改革", "成渝特区"], "云南", "昆明", 96.2),
        seed_entry("300414", "中光防雷", "通信", "通信设备", "军工防雷", &["军工信息化", "5G通信", "商业航天"], "四川", "成都", 32.5),
        seed_entry("688237", "超卓航科", "国防军工", "航空装备", "航空维修", &["商业航天", "增材制造", "军民融合"], "湖北", "襄阳", 24.8),
        // 半导体 / 先进封装 / 存储芯片梯队
        seed_entry("002156", "通富微电", "电子", "半导体", "集成电路封测", &["先进封装", "Chiplet", "算力芯片", "国家大基金"], "江苏", "南通", 412.0),
        seed_entry("000670", "盈方微", "电子", "半导体", "数字芯片设计", &["存储芯片", "国产芯片", "汽车电子"], "湖北", "荆州", 58.3),
        seed_entry("002208", "合肥城建", "房地产", "房地产开发", "住宅开发", &["长鑫存储", "安徽国资", "创投概念"], "安徽", "合肥", 64.5),
        seed_entry("603726", "朗迪集团", "家用电器", "家电零部件", "暖通风叶", &["芯片创投", "人形机器人", "汽车热管理"], "浙江", "宁波", 29.4),
        seed_entry("831167", "鑫汇科", "家用电器", "家电零部件", "智能控制芯片", &["智能家居", "国产芯片", "北证专精特新"], "广东", "深圳", 9.8),
        seed_entry("300480", "光力科技", "机械设备", "专用设备", "半导体设备", &["先进封装", "半导体设备", "传感器"], "河南", "郑州", 46.1),
        seed_entry("603690", "至纯科技", "电子", "半导体", "半导体设备", &["半导体设备", "国产芯片", "光刻胶配套"], "上海", "上海", 132.0),
        seed_entry("002371", "北方华创", "电子", "半导体", "半导体设备", &["半导体设备", "刻蚀机", "先进封装", "国家大基金"], "北京", "北京", 2150.0),
        seed_entry("688981", "中芯国际", "电子", "半导体", "晶圆代工", &["国产芯片", "晶圆代工", "国家大基金"], "上海", "上海", 1860.0),
        // 基建 / 信创 / 重组活跃人气股
        seed_entry("000779", "甘咨询", "建筑装饰", "工程咨询服务", "规划设计", &["西部大开发", "数据要素", "甘肃国资"], "甘肃", "兰州", 43.2),
        seed_entry("001229", "魅视科技", "计算机", "计算机设备", "分布式视听", &["信创国产化", "AI算力调度", "智慧应急"], "广东", "广州", 21.6),
        seed_entry("000668", "荣丰控股", "房地产", "房地产开发", "商业地产", &["医疗器械", "资产重组", "微创骨科"], "上海", "上海", 19.5),
        seed_entry("600984", "建设机械", "机械设备", "工程机械", "工程机械租赁", &["装配式建筑", "陕西国资", "一带一路"], "陕西", "西安", 56.8),
        // 电网设备 / 电力 / 算力变压器梯队
        seed_entry("000539", "粤电力A", "公用事业", "电力", "火力发电", &["电力改革", "绿电虚拟电厂", "广东国资"], "广东", "广州", 138.0),
        seed_entry("600396", "华电辽能", "公用事业", "电力", "火力发电", &["电力改革", "风电绿电", "央企改革"], "辽宁", "沈阳", 42.5),
        seed_entry("002498", "汉缆股份", "电力设备", "电网设备", "线缆部件及其他", &["特高压", "海底电缆", "智能电网", "氢能源"], "山东", "青岛", 126.4),
        seed_entry("002300", "太阳电缆", "电力设备", "电网设备", "线缆部件及其他", &["特高压", "海底电缆", "海峡两岸"], "福建", "南平", 48.7),
        seed_entry("002879", "长缆科技", "电力设备", "电网设备", "线缆部件及其他", &["特高压", "智能电网", "专精特新"], "湖南", "长沙", 28.9),
        seed_entry("000533", "顺钠股份", "电力设备", "电网设备", "输变电设备", &["算力中心变压器", "智能电网", "核电设备"], "广东", "佛山", 41.3),
        // 互联网金融 & AI算力 / 光模块梯队
        seed_entry("300059", "东方财富", "非银金融", "证券", "互联网券商", &["互联网金融", "AI金融大模型", "券商龙头"], "上海", "上海", 3420.0),
        seed_entry("300308", "中际旭创", "通信", "通信设备", "光模块", &["CPO光模块", "AI算力集群", "英伟达链"], "山东", "烟台", 1680.0),
        seed_entry("300502", "新易盛", "通信", "通信设备", "光模块", &["CPO光模块", "AI算力集群", "800G光模块"], "四川", "成都", 820.0),
        seed_entry("688256", "寒武纪", "电子", "半导体", "AI算力芯片", &["算力芯片", "国产AI大模型", "智算中心"], "北京", "北京", 2450.0),
        seed_entry("688041", "海光信息", "电子", "半导体", "服务器CPU", &["算力芯片", "信创国产化", "智算中心"], "天津", "天津", 1180.0),
        seed_entry("002261", "拓维信息", "计算机", "软件开发", "鸿蒙算力", &["华为昇腾", "开源鸿蒙", "AI算力调度"], "湖南", "长沙", 265.0),
        seed_entry("000158", "常山北明", "计算机", "IT服务", "信创软件", &["开源鸿蒙", "华为昇腾", "信创国产化"], "河北", "石家庄", 310.0),
        // 低空经济 / 人形机器人 / 新能源梯队
        seed_entry("002085", "万丰奥威", "汽车", "汽车零部件", "低空飞行器", &["低空经济", "eVTOL飞行汽车", "轻量化镁合金"], "浙江", "绍兴", 385.0),
        seed_entry("000099", "中信海直", "交通运输", "航空机场", "通用航空", &["低空经济", "央企改革", "海上通航"], "广东", "深圳", 172.0),
        seed_entry("603728", "鸣志电器", "电力设备", "电机", "空心杯电机", &["人形机器人", "灵巧手", "工业自动化"], "上海", "上海", 238.0),
        seed_entry("002050", "三花智控", "家用电器", "家电零部件", "热管理执行器", &["人形机器人", "汽车热管理", "特斯拉链"], "浙江", "绍兴", 980.0),
        seed_entry("300750", "宁德时代", "电力设备", "电池", "锂动力电池", &["固态电池", "储能系统", "麒麟电池"], "福建", "宁德", 9600.0),
        seed_entry("601127", "赛力斯", "汽车", "乘用车", "新能源整车", &["鸿蒙智行", "智能驾驶", "成渝特区"], "重庆", "重庆", 1980.0),
        // 北证30cm弹性液冷算力 & 防御跷跷板核心（银行/煤炭/水电）
        seed_entry("872808", "曙光数创", "计算机", "计算机设备", "液冷数据中心", &["液冷服务器", "AI算力集群", "北证专精特新"], "北京", "北京", 92.0),
        seed_entry("839493", "并行科技", "计算机", "IT服务", "超算云服务", &["AI算力调度", "智算中心", "北证专精特新"], "北京", "北京", 45.0),
        seed_entry("601398", "工商银行", "银行", "国有大型银行", "国有大型银行", &["高股息红利", "中特估", "央企改革"], "北京", "北京", 16800.0),
        seed_entry("601088", "中国神华", "煤炭", "煤炭开采", "动力煤", &["高股息红利", "中特估", "央企改革"], "北京", "北京", 6500.0),
        seed_entry("600900", "长江电力", "公用事业", "电力", "水力发电", &["高股息红利", "绿电水电", "央企改革"], "北京", "北京", 6900.0),
    ]
}

fn clean_region_province(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "-" {
        return String::new();
    }
    trimmed
        .trim_end_matches("板块")
        .trim_end_matches("省")
        .trim_end_matches("市")
        .trim_end_matches("壮族自治区")
        .trim_end_matches("回族自治区")
        .trim_end_matches("维吾尔自治区")
        .trim_end_matches("自治区")
        .trim()
        .chars()
        .take(MAX_STATIC_STRING_CHARS)
        .collect()
}

fn clean_concepts_csv(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in raw.split([',', '，', ';', '；']) {
        if out.len() >= MAX_CONCEPTS_PER_STOCK {
            break;
        }
        let t: String = token.trim().chars().take(MAX_STATIC_STRING_CHARS).collect();
        if t.is_empty() || t == "-" {
            continue;
        }
        if GENERIC_CONCEPT_BLACKLIST
            .iter()
            .any(|&noise| t == noise || t.starts_with("HS300") || t.starts_with("上证"))
        {
            continue;
        }
        if seen.insert(t.clone()) {
            out.push(t);
        }
    }
    out
}

fn value_as_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Parses an Eastmoney `clist/get` JSON page, returning `(entries, raw_diff_len, total_opt)`.
pub fn parse_eastmoney_clist_page(
    json_str: &str,
) -> Result<(Vec<StaticStockDictEntry>, usize, Option<usize>), ProviderError> {
    let root: Value = serde_json::from_str(json_str)?;
    let Some(data) = root.get("data") else {
        return Err(ProviderError::UpstreamRejected {
            provider: "eastmoney_static",
            reason: "missing `data` field in clist response".to_string(),
        });
    };
    if data.is_null() {
        return Ok((Vec::new(), 0, None));
    }

    let total_opt = data
        .get("total")
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok())))
        .map(|n| n as usize);

    let Some(diff) = data.get("diff") else {
        return Ok((Vec::new(), 0, total_opt));
    };

    let rows: Vec<&Value> = match diff {
        Value::Array(arr) => arr.iter().take(MAX_CLIST_ROWS_PER_PAGE).collect(),
        Value::Object(map) => map.values().take(MAX_CLIST_ROWS_PER_PAGE).collect(),
        _ => return Ok((Vec::new(), 0, total_opt)),
    };
    let raw_diff_len = rows.len();

    let mut out = Vec::with_capacity(raw_diff_len);
    for item in rows {
        let Some(raw_code) = item.get("f12").and_then(Value::as_str) else {
            continue;
        };
        let code = normalize_stock_code(raw_code).to_string();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(raw_name) = item.get("f14").and_then(Value::as_str) else {
            continue;
        };
        let name: String = raw_name.trim().chars().take(MAX_STATIC_STRING_CHARS).collect();
        if name.is_empty() || name == "-" || name.contains("退") {
            continue;
        }

        let is_new_unlim = name.starts_with('N') && !name.starts_with("NT");
        let (board, is_st) = classify_board(&code, &name, is_new_unlim);
        let board = if board == BoardType::UnlimitedNew && !is_new_unlim {
            BoardType::Main10
        } else {
            board
        };

        let float_mkt_cap_yi = value_as_f64(item.get("f21"))
            .filter(|&v| v > 0.0)
            .map(|yuan| (yuan / 100_000_000.0) as f32)
            .unwrap_or(0.0);

        let ind: String = item
            .get("f100")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|&s| s != "-")
            .unwrap_or("")
            .chars()
            .take(MAX_STATIC_STRING_CHARS)
            .collect();

        let province = item
            .get("f102")
            .and_then(Value::as_str)
            .map(clean_region_province)
            .unwrap_or_default();

        let concepts = item
            .get("f103")
            .and_then(Value::as_str)
            .map(clean_concepts_csv)
            .unwrap_or_default();

        out.push(StaticStockDictEntry {
            code,
            name,
            board,
            is_st,
            industry_l1: ind.clone(),
            industry_l2: ind.clone(),
            industry_l3: ind,
            concepts,
            province,
            city: String::new(),
            float_mkt_cap_yi,
        });
    }

    Ok((out, raw_diff_len, total_opt))
}

/// Parses an Eastmoney `clist/get` JSON page into `StaticStockDictEntry` items.
pub fn parse_eastmoney_clist_json(json_str: &str) -> Result<Vec<StaticStockDictEntry>, ProviderError> {
    parse_eastmoney_clist_page(json_str).map(|(entries, _, _)| entries)
}

/// Paginates `clist/get` pages (`pz = 100`), stopping when `raw_diff_len == 0`,
/// `total_opt.is_some_and(|tot| page * 100 >= tot)`, or `MAX_ACCUMULATED_STATIC_STOCKS` (`8,000`) is reached.
pub async fn paginate_eastmoney_clist<F, Fut>(
    max_pages: usize,
    mut fetch_page: F,
) -> Result<Vec<StaticStockDictEntry>, ProviderError>
where
    F: FnMut(usize, usize) -> Fut,
    Fut: Future<Output = Result<String, ProviderError>>,
{
    let mut collected: Vec<StaticStockDictEntry> = Vec::with_capacity(5_600);
    for page in 1..=max_pages.max(1) {
        let text = fetch_page(page, EASTMONEY_CLIST_PAGE_SIZE).await?;
        let (batch, raw_diff_len, total_opt) = parse_eastmoney_clist_page(&text)?;
        let remaining = MAX_ACCUMULATED_STATIC_STOCKS.saturating_sub(collected.len());
        collected.extend(batch.into_iter().take(remaining));
        if collected.len() >= MAX_ACCUMULATED_STATIC_STOCKS
            || raw_diff_len == 0
            || total_opt.is_some_and(|tot| page * EASTMONEY_CLIST_PAGE_SIZE >= tot)
        {
            break;
        }
    }
    Ok(collected)
}

/// Merges fresh upstream `StaticStockDictEntry` rows with `builtin_seed_dictionary()` enrichments
/// so fine-grained L1/L2/L3 industries, cities, and curated concepts are preserved.
pub fn merge_with_seed_dictionary(
    upstream: Vec<StaticStockDictEntry>,
) -> Vec<StaticStockDictEntry> {
    let mut map: HashMap<String, StaticStockDictEntry> = HashMap::new();
    for seed in builtin_seed_dictionary() {
        map.insert(seed.code.clone(), seed);
    }

    for mut item in upstream {
        let code = normalize_stock_code(&item.code).to_string();
        if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if !map.contains_key(&code) && map.len() >= MAX_ACCUMULATED_STATIC_STOCKS {
            continue;
        }
        item.code = code.clone();
        if let Some(existing_seed) = map.get(&code) {
            if item.industry_l3.is_empty() {
                item.industry_l1 = existing_seed.industry_l1.clone();
                item.industry_l2 = existing_seed.industry_l2.clone();
                item.industry_l3 = existing_seed.industry_l3.clone();
            } else if !existing_seed.industry_l1.is_empty() && item.industry_l1 == item.industry_l3
            {
                item.industry_l1 = existing_seed.industry_l1.clone();
                item.industry_l2 = existing_seed.industry_l2.clone();
            }
            if item.province.is_empty() {
                item.province = existing_seed.province.clone();
            }
            if item.city.is_empty() {
                item.city = existing_seed.city.clone();
            }
            if item.float_mkt_cap_yi <= 0.0 {
                item.float_mkt_cap_yi = existing_seed.float_mkt_cap_yi;
            }
            let mut seen: HashSet<String> = item.concepts.iter().cloned().collect();
            for c in &existing_seed.concepts {
                if item.concepts.len() >= MAX_CONCEPTS_PER_STOCK {
                    break;
                }
                let cleaned: String = c.trim().chars().take(MAX_STATIC_STRING_CHARS).collect();
                if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                    item.concepts.push(cleaned);
                }
            }
        }
        map.insert(code, item);
    }

    let mut merged: Vec<StaticStockDictEntry> = map.into_values().collect();
    merged.sort_unstable_by(|a, b| a.code.cmp(&b.code));
    merged
}

/// Replaces `entry.concepts` with THS concepts for each covered stock (`non-empty` THS list),
/// leaving Eastmoney concepts untouched for uncovered codes. Noise concepts are kept stored here
/// and excluded later during §2.3 concept ranking.
pub fn merge_ths_concepts_into_entries(
    entries: &mut [StaticStockDictEntry],
    ths_concepts: &HashMap<String, Vec<String>>,
) -> usize {
    let mut updated = 0usize;
    for entry in entries.iter_mut() {
        let norm = normalize_stock_code(&entry.code);
        let Some(raw_ths) = ths_concepts.get(norm).filter(|c| !c.is_empty()) else {
            continue;
        };
        let mut clean = Vec::with_capacity(raw_ths.len().min(MAX_THS_CONCEPTS_PER_STOCK));
        let mut seen = HashSet::new();
        for c in raw_ths {
            if clean.len() >= MAX_THS_CONCEPTS_PER_STOCK {
                break;
            }
            let t: String = c
                .trim()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(MAX_STATIC_STRING_CHARS)
                .collect();
            if !t.is_empty() && seen.insert(t.clone()) {
                clean.push(t);
            }
        }
        if !clean.is_empty() {
            entry.concepts = clean;
            updated += 1;
        }
    }
    updated
}

/// Outcome of a coordinated THS concept sync + SQLite cache update.
#[derive(Debug, Clone)]
pub enum ThsConceptSyncOutcome {
    SkippedAlreadySyncedToday,
    NoStocks,
    EmptyNoChange,
    AbortedKeepExisting { reason: String },
    Synced {
        updated_stocks: usize,
        sync_date: String,
        entries: Vec<StaticStockDictEntry>,
    },
}

/// Runs THS concept synchronization via `coordinator` and persists non-aborted results to
/// `storage`'s `ths_concepts` table, enforcing at most one sync per trading day unless `force` is set.
pub async fn sync_and_persist_ths_concepts(
    coordinator: &ProviderCoordinator,
    storage: &CoreStorage,
    ths_cookie: Option<&str>,
    now_ms: i64,
    force: bool,
) -> Result<ThsConceptSyncOutcome, ProviderError> {
    let today = format_shanghai_date(now_ms);
    if !force {
        let should = storage
            .should_resync_ths_concepts_today(&today)
            .map_err(|e| ProviderError::Protocol {
                provider: "ths_static",
                reason: e.to_string(),
            })?;
        if !should {
            return Ok(ThsConceptSyncOutcome::SkippedAlreadySyncedToday);
        }
    }

    let (entries, status) = storage
        .load_static_dict()
        .map_err(|e| ProviderError::Protocol {
            provider: "ths_static",
            reason: e.to_string(),
        })?;
    if entries.is_empty() {
        return Ok(ThsConceptSyncOutcome::NoStocks);
    }

    let codes: Vec<String> = entries.iter().map(|e| e.code.clone()).collect();
    let report = coordinator
        .sync_ths_concepts(&codes, ths_cookie, now_ms)
        .await?;
    if report.aborted {
        return Ok(ThsConceptSyncOutcome::AbortedKeepExisting {
            reason: report
                .abort_reason
                .unwrap_or_else(|| "THS concept sync aborted".to_string()),
        });
    }
    if report.concepts_by_code.is_empty() {
        return Ok(ThsConceptSyncOutcome::EmptyNoChange);
    }

    let synced_at = format!("{today} {}", format_shanghai_time(now_ms));
    let updated_stocks = storage
        .save_ths_concepts(&report.concepts_by_code, &synced_at)
        .map_err(|e| ProviderError::Protocol {
            provider: "ths_static",
            reason: e.to_string(),
        })?;
    let (merged_entries, _) = storage
        .load_static_dict()
        .map_err(|e| ProviderError::Protocol {
            provider: "ths_static",
            reason: e.to_string(),
        })?;
    let sync_date = if status.last_sync_date.trim().is_empty()
        || status.last_sync_date == "seed-builtin"
    {
        today
    } else {
        status.last_sync_date
    };

    Ok(ThsConceptSyncOutcome::Synced {
        updated_stocks,
        sync_date,
        entries: merged_entries,
    })
}

/// Pre-market `08:50` static stock dictionary HTTP synchronizer.
#[derive(Debug, Clone)]
pub struct StaticSyncClient {
    client: reqwest::Client,
    request_timeout: Duration,
}

impl Default for StaticSyncClient {
    fn default() -> Self {
        Self::new(Duration::from_millis(6_000))
    }
}

impl StaticSyncClient {
    /// Creates a `StaticSyncClient` with bounded connect (`1500ms`) and per-page timeouts.
    pub fn new(request_timeout: Duration) -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_UA));
        let client = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(HTTP_CONNECT_TIMEOUT)
            .pool_max_idle_per_host(6)
            .timeout(request_timeout)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client, request_timeout }
    }

    /// Probes round-trip latency to Eastmoney `clist/get`.
    pub async fn measure_eastmoney_static_latency(&self) -> Result<u32, ProviderError> {
        let started = Instant::now();
        let url = format!(
            "https://push2.eastmoney.com/api/qt/clist/get?pn=1&pz=5&po=1&np=1&ut={EASTMONEY_CLIST_UT}&fltt=2&invt=2&fid=f3&fs=m:0+t:6,m:1+t:2&fields=f12,f14,f21,f100,f102,f103"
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
        let parsed = parse_eastmoney_clist_json(&text)?;
        if parsed.is_empty() {
            return Err(ProviderError::UpstreamRejected {
                provider: "eastmoney_static",
                reason: "clist probe returned zero stocks".to_string(),
            });
        }
        Ok(started.elapsed().as_millis().max(1).min(u128::from(u32::MAX)) as u32)
    }

    /// Probes Tonghuashun concept endpoint (`basic.10jqka.com.cn/{code}/concept.html`, falling
    /// back to `q.10jqka.com.cn/gn/` when `ths_cookie` is configured).
    pub async fn measure_ths_static_latency(&self, ths_cookie: Option<&str>) -> Result<u32, ProviderError> {
        ThsConceptProvider::new(self.request_timeout)
            .probe_latency(ths_cookie)
            .await
    }

    /// Synchronizes full-market A-share static dictionary across paginated Eastmoney `clist/get` (`pz=100`, up to 80 pages).
    pub async fn sync_full_market_static_dict(
        &self,
        ths_cookie: Option<&str>,
    ) -> Result<Vec<StaticStockDictEntry>, ProviderError> {
        let client = self.client.clone();
        let timeout = self.request_timeout;
        let collected = paginate_eastmoney_clist(EASTMONEY_CLIST_MAX_PAGES, move |page, page_size| {
            let client = client.clone();
            async move {
                let url = format!(
                    "https://push2.eastmoney.com/api/qt/clist/get?pn={page}&pz={page_size}&po=1&np=1&ut={EASTMONEY_CLIST_UT}&fltt=2&invt=2&fid=f12&fs=m:0+t:6,m:0+t:80,m:1+t:2,m:1+t:23,m:0+t:81+s:2048&fields=f12,f14,f21,f100,f102,f103"
                );
                let resp = client
                    .get(&url)
                    .header(REFERER, "https://quote.eastmoney.com/")
                    .timeout(timeout)
                    .send()
                    .await?
                    .error_for_status()?;
                read_bounded_utf8(resp, MAX_HTTP_RESPONSE_BYTES).await
            }
        })
        .await?;

        if collected.is_empty() {
            return Err(ProviderError::UpstreamRejected {
                provider: "eastmoney_static",
                reason: "zero stocks returned during static sync".to_string(),
            });
        }

        if let Some(cookie) = ths_cookie.filter(|c| !c.trim().is_empty()) {
            let _ = self.measure_ths_static_latency(Some(cookie)).await;
        }
        Ok(merge_with_seed_dictionary(collected))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_seed_dictionary_covers_required_representative_stocks_and_boards() {
        let seeds = builtin_seed_dictionary();
        assert!(seeds.len() >= 40);

        let required = [
            "中光学", "长城军工", "建设工业", "中光防雷", "超卓航科", "通富微电", "盈方微",
            "合肥城建", "朗迪集团", "鑫汇科", "甘咨询", "魅视科技", "荣丰控股", "建设机械",
            "粤电力A", "华电辽能", "汉缆股份", "太阳电缆", "长缆科技", "光力科技", "至纯科技",
            "顺钠股份", "北方华创", "东方财富",
        ];
        for expected_name in required {
            assert!(
                seeds.iter().any(|e| e.name == expected_name),
                "missing required seed stock `{expected_name}`"
            );
        }

        assert!(seeds.iter().any(|e| e.board == BoardType::Main10));
        assert!(seeds.iter().any(|e| e.board == BoardType::ChiNext20));
        assert!(seeds.iter().any(|e| e.board == BoardType::Star20));
        assert!(seeds.iter().any(|e| e.board == BoardType::Bse30));
    }

    #[test]
    fn parse_eastmoney_clist_json_and_merge_with_seed() {
        let sample = r#"{
            "rc": 0,
            "data": {
                "total": 2,
                "diff": [
                    {
                        "f12": "002189",
                        "f14": "中光学",
                        "f21": 5120000000.0,
                        "f100": "光学光电子",
                        "f102": "河南板块",
                        "f103": "融资融券,深股通,央企改革,军民融合,混合现实"
                    },
                    {
                        "f12": "301588",
                        "f14": "美新科技",
                        "f21": 1450000000.0,
                        "f100": "装修建材",
                        "f102": "广东板块",
                        "f103": "新型城镇化,出海概念"
                    }
                ]
            }
        }"#;

        let parsed = parse_eastmoney_clist_json(sample).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].code, "002189");
        assert_eq!(parsed[0].province, "河南");
        assert!((parsed[0].float_mkt_cap_yi - 51.2).abs() < 0.05);
        assert!(!parsed[0].concepts.contains(&"融资融券".to_string()));
        assert!(parsed[0].concepts.contains(&"混合现实".to_string()));

        let merged = merge_with_seed_dictionary(parsed);
        assert!(merged.len() >= 43);
        let zhong = merged.iter().find(|x| x.code == "002189").unwrap();
        assert_eq!(zhong.city, "南阳");
        assert!(zhong.concepts.contains(&"汽车光电".to_string()));
        assert!(zhong.concepts.contains(&"混合现实".to_string()));
    }

    #[tokio::test]
    async fn clist_pagination_advances_across_multiple_100_row_pages_until_total() {
        let total = 235usize;
        let mut requested_pages = Vec::new();
        let all = paginate_eastmoney_clist(EASTMONEY_CLIST_MAX_PAGES, |page, pz| {
            requested_pages.push((page, pz));
            async move {
                let start = (page - 1) * 100;
                let count = total.saturating_sub(start).min(100);
                let mut rows = Vec::with_capacity(count);
                for idx in 0..count {
                    let num = start + idx + 1;
                    rows.push(format!(
                        r#"{{"f12":"{:06}","f14":"测试股{num}","f21":2500000000.0,"f100":"半导体","f102":"江苏板块","f103":"国产芯片"}}"#,
                        num
                    ));
                }
                Ok(format!(r#"{{"rc":0,"data":{{"total":{total},"diff":[{}]}}}}"#, rows.join(",")))
            }
        })
        .await
        .unwrap();

        assert_eq!(requested_pages, vec![(1, 100), (2, 100), (3, 100)]);
        assert_eq!(all.len(), 235);
        assert_eq!(all.first().unwrap().code, "000001");
        assert_eq!(all.last().unwrap().code, "000235");
    }

    #[tokio::test]
    async fn sync_and_persist_ths_concepts_respects_daily_guard_force_and_abort_preservation() {
        use crate::aggregator::IntradayPoolMeta;
        use crate::calendar::shanghai_ts_ms;
        use crate::providers::{BoxFuture, ProviderBackend, QuoteBatchResult, ThsConceptSyncReport};
        use piranha_proto::{StockTickSnapshot, TelegraphItem};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;

        struct MockThsBackend {
            calls: AtomicUsize,
            should_abort: AtomicBool,
        }

        impl ProviderBackend for MockThsBackend {
            fn probe_tdx_node<'a>(&'a self, _a: &'a str, _t: Duration) -> BoxFuture<'a, Result<u32, ProviderError>> {
                Box::pin(async { Ok(10) })
            }
            fn probe_provider<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<u32, ProviderError>> {
                Box::pin(async { Ok(10) })
            }
            fn fetch_quotes<'a>(&'a self, pid: &'a str, _a: &'a str, _c: &'a [String], _n: Option<&'a HashMap<String, String>>, _ts: i64) -> BoxFuture<'a, Result<QuoteBatchResult, ProviderError>> {
                Box::pin(async move {
                    Ok(QuoteBatchResult {
                        provider_id: pid.to_string(),
                        ticks: Vec::<StockTickSnapshot>::new(),
                        float_caps_yi: HashMap::new(),
                    })
                })
            }
            fn fetch_pools<'a>(&'a self, _p: &'a str, _d: &'a str, _c: Option<&'a str>) -> BoxFuture<'a, Result<HashMap<String, IntradayPoolMeta>, ProviderError>> {
                Box::pin(async { Ok(HashMap::new()) })
            }
            fn fetch_telegraphs<'a>(&'a self, _p: &'a str) -> BoxFuture<'a, Result<Vec<TelegraphItem>, ProviderError>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn fetch_static_dict<'a>(&'a self, _c: Option<&'a str>) -> BoxFuture<'a, Result<Vec<StaticStockDictEntry>, ProviderError>> {
                Box::pin(async { Ok(builtin_seed_dictionary()) })
            }
            fn sync_ths_concepts<'a>(
                &'a self,
                codes: &'a [String],
                _ths_cookie: Option<&'a str>,
            ) -> BoxFuture<'a, Result<ThsConceptSyncReport, ProviderError>> {
                Box::pin(async move {
                    let call_no = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if self.should_abort.load(Ordering::SeqCst) {
                        return Ok(ThsConceptSyncReport {
                            total_codes: codes.len(),
                            aborted: true,
                            abort_reason: Some("50 consecutive failures".to_string()),
                            ..Default::default()
                        });
                    }
                    let mut map = HashMap::new();
                    if codes.iter().any(|c| c == "000158") {
                        map.insert(
                            "000158".to_string(),
                            vec![format!("华为昇腾{call_no}"), "融资融券".to_string()],
                        );
                    }
                    Ok(ThsConceptSyncReport {
                        concepts_by_code: map,
                        total_codes: codes.len(),
                        attempted: codes.len(),
                        succeeded: 1,
                        ..Default::default()
                    })
                })
            }
        }

        let backend = Arc::new(MockThsBackend {
            calls: AtomicUsize::new(0),
            should_abort: AtomicBool::new(false),
        });
        let coord = ProviderCoordinator::with_backend(backend.clone(), Duration::from_secs(1));
        let storage = CoreStorage::open_in_memory().unwrap();
        let seed_subset = vec![
            seed_entry("000158", "常山北明", "计算机", "IT服务", "IT服务Ⅱ", &["东财概念"], "河北", "石家庄", 310.0),
            seed_entry("300750", "宁德时代", "电力设备", "电池", "锂电池", &["东财锂电"], "福建", "宁德", 9600.0),
        ];
        storage.save_static_dict(&seed_subset, "2026-12-02", "08:50:00").unwrap();

        let ts_day1 = shanghai_ts_ms(2026, 12, 2, 8, 52, 0, 0).unwrap();
        let out1 = sync_and_persist_ths_concepts(&coord, &storage, None, ts_day1, false)
            .await
            .unwrap();
        let ThsConceptSyncOutcome::Synced { updated_stocks, entries, .. } = out1 else {
            panic!("expected Synced outcome");
        };
        assert_eq!(updated_stocks, 1);
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            entries.iter().find(|e| e.code == "000158").unwrap().concepts,
            vec!["华为昇腾1", "融资融券"]
        );
        assert_eq!(
            entries.iter().find(|e| e.code == "300750").unwrap().concepts,
            vec!["东财锂电"]
        );

        // Second call same day with force=false skips without hitting backend
        let out2 = sync_and_persist_ths_concepts(&coord, &storage, None, ts_day1 + 60_000, false)
            .await
            .unwrap();
        assert!(matches!(out2, ThsConceptSyncOutcome::SkippedAlreadySyncedToday));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 1);

        // force=true runs again, and if aborted keeps old data untouched
        backend.should_abort.store(true, Ordering::SeqCst);
        let out3 = sync_and_persist_ths_concepts(&coord, &storage, None, ts_day1 + 120_000, true)
            .await
            .unwrap();
        assert!(matches!(out3, ThsConceptSyncOutcome::AbortedKeepExisting { .. }));
        assert_eq!(backend.calls.load(Ordering::SeqCst), 2);
        let (reloaded, status) = storage.load_static_dict().unwrap();
        assert_eq!(status.ths_concept_stock_count, 1);
        assert_eq!(
            reloaded.iter().find(|e| e.code == "000158").unwrap().concepts,
            vec!["华为昇腾1", "融资融券"]
        );
    }
}
