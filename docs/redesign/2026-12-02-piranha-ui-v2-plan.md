# Piranha UI v2 — 股票为主的列表化改版 + 同花顺概念 + 抢筹金额

Status: APPROVED PLAN — implement exactly as written. Where this plan is silent, keep current behavior.
Audience: Gemini (agy) implementation agents. Reviewer: Claude.
Repo root: `/Users/louisleung/orca/projects/A股盯盘软件开发for MAC and WIN`

---

## 0. Why (user's complaints, verbatim intent)

1. 「1分钟涨速点火榜」(F1 left column) is a wall of sector chips. It must be a **scrolling list of stocks** (stock-led, not sector-led), and each row must show the **抢筹成交金额** (money traded in the velocity window).
2. A stock's 申万 sector often does not match the concept that actually drove the move. Every stock row must carry **同花顺(THS) concepts**, not only the sector.
3. The whole UI suffers from the same problem: **too many boxed chips/cards**. It is hard to read and observe. Replace with dense, aligned tables/lists.
4. 「封单硬板与撤单监控」 table (F1, the stock table under the seal panel) shows the sector **twice** (`IT服务Ⅱ · IT服务Ⅱ`) and shows **no concept**. It must show: the stock's **sector** + the **most related AND strongest-rising concept**.
5. 「连板天梯」 (F2) lacks each limit-up stock's **concepts** and **涨停动因 (limit-up reason)**.
6. 「集合竞价监控」 (F2) needs a **板块 (sector) column right after 标的**.
7. The visual design must stop looking AI-generated and read as a **professional A-share monitoring terminal** (think 同花顺/通达信/Bloomberg-grade density and discipline, but our own look).

---

## 1. Ground rules for every workstream

- Do **not** touch: `.github/`, `deploy/`, `docs/brand/`, `crates/piranha-server/src/auth.rs`, any crypto/handshake code in `crates/piranha-proto/src/wire.rs` (except nothing — wire is out of scope), `ServerAdminConsole.tsx` logic (visual token alignment only, see WS-E).
- Keep every existing security property and every existing test passing. Add tests for everything new.
- Rust: `cargo test --locked --workspace` and `RUSTFLAGS="-D warnings" cargo build --locked --workspace` must pass. No new crates unless listed here. `cargo fmt` your files.
- Desktop: `cd apps/piranha-desktop && npm test -- --run && npm run build` must pass. **No new npm dependencies** (lucide-react, tailwind v4, zustand are already there).
- Wire compatibility: messages are encoded with `rmp_serde::to_vec_named` (field-named maps). Every **new** field on a proto struct MUST have `#[serde(default)]` so an old server ↔ new client (and vice versa) still decode. Do **not** bump `PROTOCOL_VERSION`.
- TypeScript types in `apps/piranha-desktop/src/types/piranha.ts` are an exact mirror of the Rust proto. Keep them in sync field-for-field (snake_case names).
- Never fabricate market data in production code paths. Mock data lives only in `src/api/mockFixture.ts` (used in tests / browser preview).
- Commit on your own branch with clear messages. Do not push. Do not merge.

---

## 2. Data contract (single source of truth — WS-A implements, WS-C mirrors, WS-D/E consume)

### 2.1 New proto type — `crates/piranha-proto/src/market.rs`

```rust
/// One THS concept as it relates to a specific stock, with live concept-level strength.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ConceptTag {
    /// THS concept name, e.g. "人形机器人".
    pub name: String,
    /// Equal-weighted average change % of all non-ST member stocks with a valid quote this frame.
    pub change_pct: f32,
    /// Number of member stocks currently sealed at limit-up.
    pub limit_up_count: u16,
    /// True when this concept also appears in the stock's limit-up reason parts (strongest relevance signal).
    pub is_reason: bool,
}
```

### 2.2 New fields on existing structs (all `#[serde(default)]`)

| Struct | New field | Type | Meaning |
|---|---|---|---|
| `VelocityStockRow` | `window_amount_yuan` | `f64` | 成交额 traded inside the **selected velocity window** (10s/30s/1m/3m — same window as the ranking). = cumulative turnover at newest tick − cumulative turnover at the first tick at/after `now - window`. Never negative (clamp ≥0). |
| `VelocityStockRow` | `turnover_yuan` | `f64` | Day cumulative 成交额 at the newest tick. |
| `VelocityStockRow` | `lead_concepts` | `Vec<ConceptTag>` | Ranked, max 3 (rule §2.3). |
| `SealStrengthRow` | `lead_concepts` | `Vec<ConceptTag>` | Ranked, max 3. |
| `LimitUpGeneCard` | `lead_concepts` | `Vec<ConceptTag>` | Ranked, max 3. |
| `LimitUpGeneCard` | `reason_detail` | `String` | Longer THS limit-up explanation if the THS pool JSON provides one (see §4.3). Empty string otherwise. |
| `CallAuctionRow` | `industry_l3` | `String` | Same source as other rows (`materialize_static_tags`). |
| `CallAuctionRow` | `lead_concepts` | `Vec<ConceptTag>` | Ranked, max 3. |
| `StockInspectorDetail` | `concept_tags` | `Vec<ConceptTag>` | **All** of the stock's concepts, ranked by §2.3 (not capped at 3; cap 24). |
| `StaticDictStatus` | `ths_concept_stock_count` | `u32` | How many stocks have THS concepts in the dictionary. |
| `StaticDictStatus` | `ths_concept_last_sync` | `String` | `YYYY-MM-DD HH:MM:SS` of last successful THS concept sync, or `""`. |

`SealStrengthRow.reasons`, `LimitUpGeneCard.reasons` stay as they are, but **deduplicate against `industry_l3`**: a reason string equal to the stock's `industry_l3` (or to the Eastmoney pool's `hybk` industry fallback) must be dropped. This fixes the `IT服务Ⅱ · IT服务Ⅱ` duplication.

### 2.3 Concept ranking rule ("最关联且上涨幅度最大")

For a stock S with concept list C(S) (THS concepts, Eastmoney fallback — §3) and limit-up reason parts R(S) (from `resolve_reasons_for_stock`, `+`-split):

1. Drop noise concepts: anything in `StrategyConfig.stopwords`, plus the built-in list in §3.4.
2. `is_reason = true` if the concept name equals a reason part, or one contains the other (both ≥2 chars).
3. Sort: `is_reason` desc → `change_pct` desc → `limit_up_count` desc → name asc (stable, deterministic).
4. Take top 3 for row structs; top 24 for `StockInspectorDetail.concept_tags`.
5. If C(S) is empty, return an empty Vec (the UI shows the sector only). Never invent a concept from the sector name.

### 2.4 Concept strength computation (once per frame)

In `crates/piranha-core/src/aggregator.rs`, inside `build_frame` before rows are built:

- Iterate all stocks that have a valid latest quote (same validity rule the velocity code uses). Skip ST.
- For each concept `TagId` of the stock, accumulate `sum_change_pct`, `count`, and `limit_up_count` (stock currently sealed: reuse the existing sealed predicate).
- Store in a `Vec<ConceptAgg>` indexed by `TagId` (reuse a scratch buffer held on the aggregator struct to avoid per-frame allocation; clear by generation counter or `fill`).
- `change_pct = sum / count` when `count >= 3`, else treat as `0.0` and rank those concepts last within their `is_reason` tier (small concepts are noisy).
- Must not break existing performance tests (5300-stock suites). Target: < 2 ms added in release for 5300 stocks × 24 concepts. Add a test asserting it with the same budget style the existing perf tests use.

---

## 3. THS concept source (WS-B)

### 3.1 Goal
The dictionary's per-stock `concepts` must come from **同花顺 concept classification**. Eastmoney `f103` concepts are the fallback only for stocks THS did not return.

### 3.2 Endpoint discovery (do this first, record results in the PR/commit message)
Probe with `curl` (realistic desktop UA + `Referer: https://basic.10jqka.com.cn/`), for codes `600519`, `000158`, `300750`, `688981`, `830799`:

1. `https://basic.10jqka.com.cn/{code}/concept.html` — F10 concept page (GBK HTML; concept names are in the `gnContent` table, first column links).
2. `https://basic.10jqka.com.cn/api/stockph/conceptdetail/{code}/` — if it returns JSON, prefer it.
3. If both are blocked, the THS concept board index `https://q.10jqka.com.cn/gn/` + per-board member pages `https://q.10jqka.com.cn/gn/detail/code/{board_code}/page/{n}/ajax/1/` (needs the configured `ths_cookie` / `hexin-v`).

Implement the first one that works without a cookie as primary, and the cookie-based board crawl as the secondary path when `ths_cookie` is configured. If **none** works from this machine, still implement the parser for (1) against a checked-in fixture file and keep Eastmoney as the live source; state that clearly in the commit message. Never hard-code a cookie.

### 3.3 Implementation
- New module `crates/piranha-core/src/providers/ths_concepts.rs`:
  - `ThsConceptProvider { client, request_timeout }` with `async fn fetch_stock_concepts(&self, code: &str) -> Result<Vec<String>, ProviderError>` and `async fn sync_all(&self, codes: &[String], cookie: Option<&str>, progress: impl Fn(usize, usize)) -> ThsConceptSyncReport`.
  - GBK decoding: use `encoding_rs` **only if it is already in Cargo.lock**; otherwise request `charset=utf-8` variants or parse bytes defensively. Check first with `grep -n '^name = "encoding_rs"' Cargo.lock`.
  - Bounded: response size cap (reuse `read_bounded_bytes` + `MAX_HTTP_RESPONSE_BYTES`), max 40 concepts per stock, each name trimmed, ≤ `MAX_STATIC_STRING_CHARS` chars.
  - Politeness: concurrency 4, ≥150 ms between requests per worker, retry ×2 with backoff on 5xx/timeout, abort the whole sync after 50 consecutive failures (report it, keep old data).
- Cache: new SQLite table in `storage.rs`: `ths_concepts(code TEXT PRIMARY KEY, concepts_json TEXT NOT NULL, synced_at TEXT NOT NULL)`. Load into the dictionary at startup; resync at most once per trading day (after the existing static dict sync), or on the admin `TriggerStaticSync` command.
- Dictionary merge (`dictionary.rs` / `static_sync.rs` merge path): when THS concepts exist for a code, they **replace** the Eastmoney concepts for that code; otherwise keep Eastmoney. Intern via the existing `TagId` mechanism so limit-up reasons and concepts share ids (existing test `stock_dictionary_interns_tags_reasons_and_hot_reloads_stopwords` shows the pattern).
- Fill `StaticDictStatus.ths_concept_stock_count` and `ths_concept_last_sync`.
- Runs identically in the cloud server and the local embedded engine (both use piranha-core).

### 3.4 Built-in noise concepts (dropped from ranking, still stored)
`融资融券, 转融券标的, 深股通, 沪股通, 标普道琼斯A股, MSCI概念, 富时罗素概念, 富时罗素概念股, 证金持股, 汇金持股, 社保重仓, QFII重仓, 基金重仓, 预盈预增, 预亏预减, 高送转, 破净股, 低价股, 次新股, 注册制次新股, 同花顺漂亮100, 同花顺中特估100, 同花顺出海50, 央视50, 中证500成份股, 沪深300样本股, 上证50样本股, 上证180成份股, 上证380成份股, 创业板综, 专精特新`

### 3.5 Tests
- Parser tests from checked-in fixtures under `crates/piranha-core/tests/fixtures/ths/` (one per endpoint format you support).
- Merge test: THS replaces EM for covered codes; EM kept for uncovered codes; noise concepts kept in dict but excluded by §2.3 ranking.
- Storage round-trip test for the new table.

---

## 4. Rust aggregation changes (WS-A)

### 4.1 Window amount
`ring_buffer.rs` already stores cumulative `turnover_yuan` per tick. Add `fn window_amount_yuan(&self, now_ms: u64, window_secs: u16) -> f64` on the ring buffer (binary search or reverse walk; must be O(log n) or bounded by slots in window). Use it when building `VelocityStockRow` with the **effective** window (`effective_velocity_window_secs`). Tests: monotonic cumulative turnover, window boundary exact, empty/1-tick buffers return 0, counter reset (turnover decreases) returns 0 not negative.

### 4.2 lead_concepts on all row types
Implement §2.3/§2.4 as one helper, e.g. `fn rank_concepts_for_stock(dict, profile, reasons, &concept_aggs, stopwords, cap) -> Vec<ConceptTag>`, and call it for velocity rows, seal rows, limit-up cards, auction rows, and `build_stock_inspector_detail*` (cap 24 there).

### 4.3 Limit-up reason detail
In `providers/limit_pools.rs`, `IntradayPoolMeta` gets `reason_detail: String`. Today the THS parser reads `reason_type` → `reason_info` → `reason` into one string. Change to: `reasons` from `reason_type` (short, `+`-separated, as now); `reason_detail` from `reason_info` when present **and different** from `reason_type`. Update the fixture-based tests. Carry `reason_detail` through `merge_single_pool_meta` (prefer non-empty THS) into `LimitUpGeneCard.reason_detail`.

### 4.4 Dedupe sector out of reasons
In `resolve_reasons_for_stock` callers for seal rows and limit-up cards: drop reason parts equal to the stock's `industry_l3`. Add a regression test reproducing `IT服务Ⅱ` appearing in both fields.

### 4.5 Auction rows
Populate `CallAuctionRow.industry_l3` and `lead_concepts`.

### 4.6 Desktop Rust host
`apps/piranha-desktop/src-tauri` re-exports/forwards proto types; make sure it compiles and its tests pass with the new fields (`cargo test --locked --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml`).

---

## 5. Visual direction — "Piranha Terminal" (WS-C defines, WS-D/E apply)

### 5.1 Scene and stance
A short-term trader at a multi-monitor desk from 09:15 to 15:00, scanning hundreds of names per minute, often with 同花顺/通达信 open beside us. Dark ground is chosen for hours-long staring and to sit next to those terminals — not as a "tech" costume. This is an **Operate** surface: the tool disappears into the task. Density and alignment are the luxury; decoration is noise.

### 5.2 Hard rules (anti-"AI look") — reviewers will reject violations
1. **Stocks are rows, not cards.** Every stock list is a table: fixed column grid, header row, one stock per line, 24 px row height (26 px max for two-line rows in the ladder). No rounded boxes around rows or groups.
2. **No chip walls.** Sector/concept tags are plain text separated by ` · `, colored only by their numeric meaning (change % red/green). Never a bordered pill per tag. The only bordered tokens allowed: the active filter token in the filter bar, and keyboard-key hints (`F1`).
3. **Grades and roles are text, not boxes.** `S A B C` render as a single bold letter in a fixed 16 px column with color (S = up-red, A = warn-amber, B = secondary text, C = muted). Dragon roles (空间龙头 etc.) render as plain secondary text in their own column; only `空间龙头` gets up-red text.
4. **No nested boxes.** Max two levels of containment (window → panel). Panels are separated by 1 px hairlines, not gaps with rounded cards.
5. **No decorative color.** Red = up / limit-up / risk-to-act. Green = down. Amber = warning/approaching. Cool blue = focus/selection/filter only. Everything else is neutral text. No orange "badges" as decoration in the top bar.
6. **Numbers are right-aligned tabular figures** (`.mono-num`), units in the same muted color, consistent decimals per column (price 2, pct 2, 亿/万 2/0).
7. **No icons as decoration in panel titles** (remove the ⚡🔒🔥-style lucide icons in panel headers). Icons only where they are controls (external link, close filter, settings).
8. **Motion conveys state only:** a changed numeric cell flashes its background `--flash-up`/`--flash-down` for 600 ms (ease-out) when its value changes between frames; a row newly entering the velocity list flashes once. Nothing else animates. Respect `prefers-reduced-motion` (no flash, just color).
9. **No eyebrow/kicker labels** above headings, no section numbering, no gradient text, no glow, no glassmorphism, no one-sided colored bars on rows.
10. **Browser surfaces themed:** scrollbars, selection, focus ring, caret all from tokens (already partly done — keep consistent).

### 5.3 Tokens (`apps/piranha-desktop/src/styles/tokens.css` — replace the `:root` block; keep existing utility classes, update their colors to tokens)

```css
:root {
  /* ground: blue-black graphite, two neutral layers */
  --bg-canvas: #0A0C0F;
  --bg-pane: #0E1115;
  --bg-header: #12161B;      /* table header + panel title bar */
  --bg-hover: #161B22;
  --bg-selected: #1A2230;
  --line: #1E242C;           /* hairlines between rows/panels */
  --line-strong: #2A323D;

  --text-1: #E4E8EE;         /* names, values */
  --text-2: #9AA4B2;         /* secondary: sector, labels */
  --text-3: #626C7A;         /* muted: codes, units, empty */

  --up: #F0414E;             /* A股红: up, limit-up */
  --up-strong: #FF5A66;      /* sealed / S grade emphasis */
  --down: #1FB866;           /* A股绿 */
  --warn: #E5A33B;
  --focus: #4C9AFF;          /* selection, focus ring, active filter */
  --focus-soft: rgba(76,154,255,0.14);
  --flash-up: rgba(240,65,78,0.22);
  --flash-down: rgba(31,184,102,0.22);

  --row-h: 24px;
  --font-sans: 'PingFang SC', 'SF Pro Text', 'Microsoft YaHei UI', 'Segoe UI', system-ui, sans-serif;
  --font-mono: 'SF Mono', 'JetBrains Mono', 'Cascadia Mono', 'Consolas', 'Menlo', ui-monospace, monospace;
  --fs-xs: 11px; --fs-sm: 12px; --fs-md: 13px; --fs-lg: 14px;
}
```
Brand red `#E5202E` from `docs/brand/` is used **only** in the PIRANHA wordmark/logo in the top-left; never as a UI accent (so it never competes with "up" red).

Remove all hard-coded hex colors from components (`text-[#8C97A8]`, `bg-[#151920]`, …) — use `var(--…)` via Tailwind arbitrary values (`text-[var(--text-2)]`) or small utility classes added to `tokens.css`.

### 5.4 Shared primitives (WS-C creates in `apps/piranha-desktop/src/components/ui/`)
- `DataTable.tsx` — generic, column-driven, no dependencies:
  - Props: `columns: Column<T>[]` (`key`, `header`, `width` (px or `fr`), `align: 'left'|'right'|'center'`, `render(row)`, optional `sortValue(row)`), `rows: T[]`, `rowKey`, `selectedKey`, `onSelect`, `dimmed?(row)`, `matched?(row)`, `groupBy?` (renders a full-width group header row: label left, summary right, `--bg-header`, 24 px), `emptyText`, `testIdPrefix`.
  - CSS grid columns, sticky header (`--bg-header`, `--text-3`, 11 px), rows `--row-h`, hairline `--line` between rows, hover `--bg-hover`, selected `--bg-selected` + `--text-1`, keyboard: ↑/↓ move selection, Enter selects, rows are `role="row"` inside `role="grid"`; header cells `role="columnheader"`, clickable to sort when `sortValue` given (▲▼ text indicator, no icon library needed).
  - Render ≤300 rows directly; use `content-visibility: auto; contain-intrinsic-size: var(--row-h)` on rows for cheap virtualization.
- `FlashCell.tsx` — wraps a numeric value, flashes `--flash-up`/`--flash-down` on change (direction by numeric comparison), honours reduced motion.
- `PanelHeader.tsx` — 28 px, `--bg-header`, title text 13 px semibold `--text-1`, right side: count in `--text-3` mono + optional controls. No icon.
- `ConceptText.tsx` — renders `ConceptTag[]` as `人形机器人 +3.21% · 减速器 +2.10%`: name `--text-2` (or `--text-1` + underline-dotted when `is_reason`), pct colored up/down, max N items, overflow ellipsis, full list in `title` tooltip. Clicking a concept name sets the existing tag filter (`setActiveTagFilter`).
- `Grade.tsx` (`S/A/B/C` per §5.2 rule 3), `BoardTag.tsx` (`20cm`/`30cm`/`ST` as plain `--warn` text, not a box).
- Format helpers stay in `types/piranha.ts` (`formatYuan` etc.).

---

## 6. Screen specs (WS-D: F1 radar; WS-E: F2 + shell + inspector)

Column widths are guidance at 2880×1800 (1440×900 CSS px window); use `fr` for text columns so nothing overflows at 1280 px window width. All tables use `DataTable`.

### 6.1 Top bar (`TopCommandBar.tsx`) — WS-E
One 36 px row: `PIRANHA` wordmark (brand red mark + text) · tabs `盘中雷达 F1 | 天梯·竞价·监管 F2 | 云端控台 F4` (standard underline tabs, active = `--text-1` + 2 px `--focus` underline, no boxed tab) · market strip as plain `label value` pairs separated by hairline gaps: `周期 试错`, `量能 +0.0%`, `涨停 79`, `跌停 0`, `炸板率 64.1%`, `昨涨停溢价 +0.00%`, `空间 5板 常山北明`. The seesaw warning becomes `--warn` text `防御跷跷板` with no box. Right side: clock (mono) and connection status `云端·广州 10ms` as text with a 6 px status dot (green ok / amber failover / red down).

### 6.2 Filter bar (`AlertFilterStrip.tsx`) — WS-E
28 px. Left: active filter token (the one allowed bordered token): `共振聚焦: IT服务Ⅱ ×` + `Esc` hint. Seal-withdraw alerts become a single-line ticker of text items `14:20:03 常山北明 封单 −38% 21.0亿→13.0亿` (newest first, up to the width; click selects stock). Right: velocity window segmented control `10s 30s 1m 3m` (standard segmented control), checkboxes `滤除噪音词`, `过滤ST`, button `独立 MiniHUD`. **Move the "PRNH 加密长连接已建立: IP" message out of this bar** into the bottom status bar (§6.7).

### 6.3 F1 layout (`ResonanceMatrix.tsx` + `InspectorDock.tsx`) — WS-D
Four columns separated by hairlines: `涨速榜 34%` · `封单监控 30%` · `主线 20%` · `个股检视 16%` (inspector, existing component restyled by WS-E). Each column = `PanelHeader` + optional one-line **热点聚合 strip** + `DataTable`.

**(a) 涨速榜 (replaces 1分钟涨速点火墙).** Title `涨速榜 · {窗口}` (e.g. `涨速榜 · 1分钟`), right: `{n} 只`.
- 热点聚合 strip (one line, 24 px, horizontally scrollable, no wrap): top 8 concepts from `velocity_col.concepts` + `dark_themes_plus`, as plain text `人形机器人 6 · 低空经济 4 · …` (count in `--text-3`), sorted by `hit_count` desc, noise filtered by the existing toggle; clicking sets the tag filter. **Delete** the six `ClusterGroup` chip walls (申万三级 / 核心概念 / +号暗线 / 省市地域 / 双字词根 / 单字词根) from this panel.
- Table, sorted by the selected window's velocity desc (default) and sortable by header:
  | 列 | 内容 | 对齐 | 宽 |
  |---|---|---|---|
  | 名称 | `name` `--text-1` 13px; below-none (single line); board tag `20cm`/`ST` inline after name in `--warn` 11px | left | 1.2fr |
  | 涨速 | window velocity % (`--warn` when ≥ 2%, else up/down color) | right | 64 |
  | 涨幅 | `change_pct` up/down | right | 64 |
  | 抢筹额 | `formatYuan(window_amount_yuan)` `--text-1`; `--up` when ≥ 5000万 | right | 72 |
  | 成交额 | `formatYuan(turnover_yuan)` `--text-3` | right | 68 |
  | 板块 | `industry_l3` `--text-2`, ellipsis | left | 0.9fr |
  | 概念 | `ConceptText` top 2 | left | 1.6fr |
- Code (`000158`) moves into the row `title` tooltip and the inspector — not a column (the user reads names, not codes).
- Gene flags (`人气龙头`, `炸板惯犯`, …) move to the inspector only.

**(b) 封单监控 (封单硬板与撤单监控).** Header `封单监控`, right `{n} 只封板`.
- 热点聚合 strip from `seal_col` (concepts + industries), same as (a). Delete the chip walls (农业/鑫农 etc.).
- Table sorted by `seal_amount_yuan` desc:
  | 名称 | 级 | 封单 | 封流比 | 封成比 | 3s撤单 | 板块 | 概念 |
  |---|---|---|---|---|---|---|---|
  | name + board tag | `Grade` | `formatYuan` `--up` | pct 1 dec | ratio `0.00x` | signed pct, `--down` when < −10%, `--warn` −3%..−10%, else `--text-3` | `industry_l3` | `ConceptText` top 1 (the most related & strongest) |
- This kills the `IT服务Ⅱ · IT服务Ⅱ` duplication by construction (sector column + concept column, reasons not shown here).

**(c) 主线 (replaces 涨停主线·+号暗线·20cm弹性配对 chip walls).** Two stacked tables:
1. `涨停主线` — from `limit_up_col.dark_themes_plus` merged with `limit_up_col.concepts` (dedupe by name, keep higher `hit_count`): columns `主线`(name) · `涨停`(hit_count) · `龙头`(dragon_name) · `龙头涨幅` · `状态`(lifecycleLabel as text: 强势 up-red, 抢筹/点火 warn, 撤退 down, 观察 muted). Sorted by hit_count desc then lifecycle_score desc. Click row → tag filter on that theme.
2. `20cm弹性配对` — from `elastic_pairs`: `主线` · `10cm龙头` · `20cm弹性` · `涨幅` · `1分涨速`.

### 6.4 F2 — 连板天梯 (`AuctionLadderRegView.tsx` ladder sub-tab) — WS-E
Replace the card grid with **one grouped `DataTable`**, groups = board height desc (`5连板 · 2只 · 晋级率 0.0%` as group header; 首板 last).
| 名称 | 角色 | 级 | 首封 | 炸板 | 封单 | 封流比 | 流值 | 板块 | 涨停原因 | 概念 |
|---|---|---|---|---|---|---|---|---|---|---|
| name + board tag | dragon role text | Grade | `first_seal_time` HH:MM:SS | `open_count` (`--warn` when ≥3) | formatYuan `--up` | pct | `float_mkt_cap_yi` 亿 | industry_l3 | `reasons.join('+')` `--text-1`; if `reason_detail` non-empty, show it in the row `title` tooltip **and** as the second line of a 2-line row (26 px → auto, `--text-3`, 1 line ellipsis) | `ConceptText` top 2 |
`胜率` stays in the inspector, not the table. Keep the existing data-testids where tests rely on them, or update tests accordingly.

### 6.5 F2 — 集合竞价监控 — WS-E
Insert `板块` (`industry_l3`) **immediately after 标的**, and `概念` (`ConceptText` top 1) after it. `标的` shows name + muted code. Signal tags (`竞价抢筹`, `诱多撤单`, `核按钮`) become colored text (up / warn / down), not boxes.

### 6.6 F2 — 监管监控·异动铁笼 — WS-E
Already tabular; apply `DataTable`, tokens, and §5.2 rules. No behavior change.

### 6.7 Inspector (`InspectorDock.tsx`) and bottom bar (`TimeMachineBar.tsx`) — WS-E
- Inspector: header line `name code` + price + change (large, 18 px mono). Below, a key/value grid (2 columns, label `--text-3`, value right-aligned): 板块, 地域, 流值, 90日龙头次数. **涨停原因** as text. **概念** as a ranked vertical list from `concept_tags`: `name ........ +3.21%  涨停4` (is_reason names in `--text-1`), max 12 visible + "全部 24" expander. 五档盘口 and 分时 chart keep their logic, restyle to tokens (no rounded inner cards — use hairline-separated sections). External-terminal buttons (`通达信 / 同花顺 / 东方财富`) are a standard small button group.
- Bottom bar: time machine controls (existing), plus at the far left the connection line moved from the filter bar: `PRNH 已加密 · 101.96.227.15:39527` in `--text-3` 11 px.

### 6.8 MiniHUD and Admin console — WS-E
Tokens only (colors, fonts, hairlines). No layout change in `ServerAdminConsole.tsx` except replacing hex colors with tokens and removing decorative icons from section titles. Show the new `ths_concept_stock_count` / `ths_concept_last_sync` in the existing static-dictionary status block.

---

## 7. Workstreams, branches and order

Each workstream runs as a **separate agent in its own git worktree** off `main` at the plan commit. Branch names are fixed.

| WS | Branch | Scope (files it may edit) | Depends on |
|---|---|---|---|
| **A** Rust aggregation | `ui-v2/ws-a-data` | `crates/piranha-proto/src/market.rs`, `crates/piranha-core/src/{aggregator.rs,ring_buffer.rs,runtime.rs}`, `crates/piranha-core/src/providers/limit_pools.rs`, their tests, `apps/piranha-desktop/src-tauri/**` (compile fixes only) | — |
| **B** THS concepts | `ui-v2/ws-b-ths` | `crates/piranha-core/src/providers/{ths_concepts.rs (new),mod.rs,static_sync.rs}`, `crates/piranha-core/src/{dictionary.rs,storage.rs}`, `crates/piranha-proto/src/admin.rs` (StaticDictStatus fields only), `crates/piranha-core/tests/fixtures/ths/**`, `crates/piranha-server/src/**` (only to wire the sync call) | — |
| **C** Frontend foundation | `ui-v2/ws-c-foundation` | `apps/piranha-desktop/src/types/piranha.ts`, `src/styles/tokens.css`, `src/components/ui/**` (new), `src/api/mockFixture.ts` (add the new fields with realistic values for every row type), `src/__tests__/**` (primitive tests) | contract §2 only |
| **D** F1 radar | `ui-v2/ws-d-radar` | `src/components/ResonanceMatrix.tsx`, F1 tests | C merged |
| **E** F2 + shell | `ui-v2/ws-e-shell` | `src/components/{AuctionLadderRegView,InspectorDock,TopCommandBar,AlertFilterStrip,TimeMachineBar,ServerAdminConsole}.tsx`, `src/windows/{MainWorkstation,MiniHudWindow}.tsx`, F2/shell tests | C merged |

Order: **Phase 1** A ∥ B ∥ C → merge (A, B, C; conflicts in `market.rs`/`admin.rs` are additive) → **Phase 2** D ∥ E branch from the merged result → merge → **Phase 3** Claude review, fixes, full test run.

### Definition of done per workstream
- Only files in your scope changed (`git diff --stat main...HEAD`).
- All tests listed in §1 pass on your branch; new tests added for new behavior.
- For D/E: run `npm run dev` (Vite at http://localhost:5173 serves the mock fixture in the browser) and take full-window screenshots at 1440×900 and 1280×800 of every tab you changed into `docs/redesign/shots/<ws>/`. Check every §5.2 rule against your screenshots before finishing.
- Final message: list of commits, test results (paste the summary lines), screenshots paths, and anything you could not do and why.
