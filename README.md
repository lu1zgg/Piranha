<p align="center">
  <img src="docs/brand/banner.svg" alt="Piranha — A股超短极速盯盘工作台" width="100%">
</p>

# Piranha — A股超短极速盯盘工作台 (macOS / Windows + Linux Cloud Daemon)

Piranha 是一套面向 A 股超短线交易者的双模量化盯盘工作台，由三层架构组成：

- **`crates/piranha-proto`**：零 HTTP、纯二进制 `PRNH` 加密传输协议（Ed25519 服务端身份签名 + X25519 临时前向保密密钥协商 + 双向 ChaCha20-Poly1305 AEAD + Zstd 压缩 + MsgPack 编解码）。
- **`crates/piranha-core`**：共享毫秒级行情引擎（通达信 `:7709` 二进制直连 + 腾讯/新浪 HTTP 容灾、同花顺 `+` 暗线涨停池解析、360 槽零分配环形缓冲区、3 秒撤单预警状态机、90 日股性记忆与 10/30 日严重异动红线测算、6 维共振聚类与龙头角色识别、SQLite WAL + Zstd 时间机器录像）。
- **`crates/piranha-server`**：部署于广州火山云 4C4G Linux VPS 的零 WebUI 后台量化守护进程（4 字节 `PRNH` 魔数静默防扫描、Argon2id 鉴权与 IP 5 次失败封禁 30 分钟、凭据代际吊销、内核级 `ipset`/`iptables` 境外流量丢弃）。
- **`apps/piranha-desktop`**：Tauri v2 + React 19 + TypeScript 原生桌面客户端（支持云端优先 3 秒自动容灾至本机嵌入引擎、无框置顶 `MiniHUD` 悬浮窗、外部行情软件一键联动、`F4` 内置 6 模块服务端控制台）。

---

## 快速开始 (Quick Start)

### 1. 本机独立模式 (Local Standalone Mode)

无需部署云端服务器，直接在 macOS / Windows 本机启动内嵌量化引擎：

```bash
# 安装前端依赖
cd apps/piranha-desktop
npm install

# 启动 Tauri v2 桌面端开发模式（自动拉起内嵌 Rust 量化引擎）
npm run tauri dev
```

或在客户端按 `F4` 打开管理控制台，将运行模式切换为 **强制本地独立 (`LocalOnly`)**。

### 2. 广州火山云 4C4G 云端模式 (Cloud Mode)

在 Ubuntu 22.04/24.04 或 Debian 12+ 服务器上编译并安装 `piranha-server`：

```bash
# 编译 Release 守护进程
cargo build --release --bin piranha-server

# 一键安装 systemd 服务、低权限账户、中国大陆 IPv4 ipset 及 SSH 防锁死防火墙
sudo bash deploy/volcengine-gz/install-gz-vps.sh
```

安装完成后：

1. 读取自动生成的管理员初始凭据（权限 `root:piranha 0640`）：
   ```bash
   sudo cat /etc/piranha/piranha-server.env
   ```
2. 获取服务端持久化 Ed25519 公钥指纹：
   ```bash
   journalctl -u piranha-server -n 20 --no-pager
   ```
3. 打开桌面端按 `F4`，填入 `服务器IP:39527`、管理员账号、密码以及可选的 Ed25519 指纹并点击 **连接登录**；首次登录后请在面板 6 立即修改初始密码（改密后所有旧代际会话将被即时吊销）。

---

## Ed25519 服务端身份校验与指纹固定

为彻底防御公网中间人劫持（MITM），`PRNH` v1 握手强制执行 Ed25519 身份认证：

1. `piranha-server` 首次启动时生成 32 字节 Ed25519 身份密钥并持久化在 SQLite `kv_meta["server_identity_seed_hex"]`，启动日志仅输出 SHA-256 公钥指纹（`sha256:<64位十六进制>`），绝不输出私钥种子。
2. 服务端每次握手均使用 Ed25519 私钥对完整握手抄本（`PRNH-v1-handshake-sig || client_ephemeral_pub || server_ephemeral_pub || server_nonce || server_identity_pub`）签名，并将 `server_identity_pub` 绑定进双向 ChaCha20-Poly1305 密钥派生（KDF）。
3. 桌面客户端支持两种验证方式：
   - **显式指纹固定**：在 `F4` 连接栏填写 `sha256:...` 指纹，握手阶段先验签再校验指纹，不匹配立即断开且不发送登录口令。
   - **首次信任固定 (TOFU)**：留空时首次成功握手后自动将已验证的 Ed25519 指纹持久化到本地 SQLite，后续重连及 10 秒自动回切探活均强制比对已固定指纹，服务端公钥异常变更时立即拦截。

---

## 快捷键 (Keyboard Shortcuts)

| 快捷键 | 功能 |
| --- | --- |
| `F1` | 切换到 **盘口三维共振矩阵**（涨速异动 / 封单强度 / 涨停基因卡片与龙头梯队） |
| `F2` | 切换到 **监管异动监测 / 连板天梯 / 集合竞价** 复合视图 |
| `F4` | 切换到 **服务端 6 模块加密控制台**（主机遥测、数据源测速、静态基因库、时间机器、策略热更新、安全审计） |
| `Esc` | 清除当前激活的跨列共振标签过滤高亮 |

---

## 构建与测试验证 (Testing & Verification)

```bash
# 1. Rust 工作区单元测试与端到端集成测试（零警告）
RUSTFLAGS="-D warnings" cargo test --workspace
RUSTFLAGS="-D warnings" cargo test --workspace --release

# 2. Tauri v2 桌面端 Rust 宿主测试（双模 3 秒容灾、TOFU/指纹固定、外部软件联动校验）
RUSTFLAGS="-D warnings" cargo test --manifest-path apps/piranha-desktop/src-tauri/Cargo.toml

# 3. 前端 Vitest 单元测试与 TypeScript / Vite 生产构建
cd apps/piranha-desktop && npm test -- --run && npm run build

# 4. 部署脚本语法校验
bash -n deploy/volcengine-gz/install-gz-vps.sh
```
