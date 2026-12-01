# Piranha Brand Assets

本目录包含 **Piranha**（A股超短线极速盯盘工作台）的官方视觉与品牌资产，全部为纯矢量手写 SVG（无内嵌位图、无外部字体或网络依赖）。

## 设计理念

- **锋利与速度**：以食人鱼（Piranha）极具辨识度的前突下颚、锯齿咬合、背鳍刀锋与窄距猎手眼部为核心轮廓，通过极简几何切面呈现毫秒级盯盘的精准与果断。
- **A股上涨意象**：主色调取自 A 股涨停红（`#E5202E`），锯齿咬合缝隙与背脊折线融入 K 线拉升与闪电折角意向；深色底板直接对齐桌面端主画布 `#0B0D10`。
- **小尺寸可读性**：所有主体切面与负空间咬合通道均按粗粒度几何网格构建，在 `16×16px` 尺寸下依然保持清晰轮廓与牙齿剪影。

---

## 色彩规范（Color Palette）

| 角色 | 名称 | Hex | 用途 |
| :--- | :--- | :--- | :--- |
| 主品牌色 | Piranha Red | `#E5202E` | 图形主面、核心视觉焦点、状态强调 |
| 深暗红 | Deep Crimson | `#8B0A14` | 下颚装甲、腹鳍与尾鳍暗部切面 |
| 亮红高光 | Surge Highlight | `#FF4D5A` | 背鳍锋刃、额脊速度线、K线拉升点缀 |
| 主画布背景 | Canvas Graphite | `#0B0D10` | App Icon 底板、Banner 与社交预览图背景（与 `tokens.css` `--bg-canvas` 一致） |
| 面板底色 | Pane Surface | `#101318` | 标签胶囊与次级卡片填充（`--bg-pane`） |
| 细线边框 | Subtle Border | `#212731` | 图标描边、分割线、参考网格（`--border-subtle`） |
| 主文本 | Primary Text | `#E6EBF2` | 深底字标与主标题（`--text-primary`） |
| 次文本 | Secondary Text | `#8C97A8` | 副标题与技术说明（`--text-secondary`） |

---

## 资产清单（Asset Manifest）

| 文件 | 尺寸 / `viewBox` | 背景 | 用途 |
| :--- | :--- | :--- | :--- |
| `logo-mark.svg` | `512 × 512` | 透明 | 纯图形标志，适用于深/浅色任意底面、文档插图及衍生图标生成 |
| `logo-mark-dark-bg.svg` | `512 × 512` | `#0B0D10` 圆角方形 | 桌面端 App Icon、Launchpad / 任务栏图标源文件 |
| `logo-horizontal.svg` | `760 × 200` | `#0B0D10` 圆角横牌 | 图形 + 定制矢量路径字标 `PIRANHA` 横排锁定版（零外部字体依赖） |
| `banner.svg` | `1280 × 320` | `#0B0D10` | GitHub 仓库顶部 `README.md` 头图 |
| `social-preview.svg` | `1280 × 640` | `#0B0D10` | Social preview 矢量源文件 |
| `social-preview.png` | `1280 × 640` | `#0B0D10` | 上传到 GitHub `Settings -> Social preview`（GitHub 仅接受位图） |
| `banner.png` | `1280 × 320` | `#0B0D10` | Banner 位图版（用于不支持 SVG 的平台） |
| `app-icon-1024.png` | `1024 × 1024` | 透明 + 圆角底板 | App Icon 位图母版；`apps/piranha-desktop/src-tauri/icons/icon.png` 由此缩放生成 |

---

## Logo 使用规范（Usage Guidelines）

- **安全留白（Clearspace）**：标志四周建议保留不少于图形宽度 **10%** 的净空区域；App Icon 版（`logo-mark-dark-bg.svg`）已内置约 7%–14% 视觉安全边距。
- **最小尺寸（Minimum Size）**：网页 favicon / 工具栏最小可使用至 `16 × 16px`；印刷或矢量字标横排建议不低于 `120px` 宽。
- **禁止行为（Don'ts）**：
  - 请勿拉伸变形、旋转角度或更改三阶红色切面的相对明度关系。
  - 请勿为标志添加投影、外发光、描边或复杂渐变滤镜。
  - 请勿在未经留白的杂色/高饱和背景上直接使用无底板版 `logo-mark.svg`（深色或复杂场景优先使用 `logo-mark-dark-bg.svg`）。

---

## 在 GitHub 中引用

在仓库根目录 `README.md` 顶部引用头图：

```markdown
<p align="center">
  <img src="docs/brand/banner.svg" alt="Piranha — A股超短极速盯盘工作台" width="100%" />
</p>
```

在 GitHub 仓库 `Settings -> General -> Social preview` 中，可将 `docs/brand/social-preview.svg`（或导出为 1280×640 PNG 后）上传作为社交分享预览图。
