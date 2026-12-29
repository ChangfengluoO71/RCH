# RCH

**RCH — Local-first Comic Reader & Library Manager**

一个基于 **Flutter + Rust** 构建的跨平台漫画阅读与个人漫画库管理器。

RCH 不只是一个“打开漫画文件”的阅读器，而是希望把**本地漫画、NAS、远程网盘、阅读记录、标签、元数据、缓存和多设备同步**统一到一个 Local-first 的漫画库系统中。

支持 **Windows 与 Android**，核心能力由 Rust 实现，Flutter 负责跨平台 UI。桌面与平板提供自适应布局；平板竖屏使用手机模板、横屏使用电脑模板，阅读器支持折轴/双页适配与 Windows 全屏。

---

## 📑 目录

* [✨ 核心亮点](#-核心亮点)
* [🧠 离线智能刮削](#-离线智能刮削)
* [🏷️ E 站元数据导入](docs/user-guide.md#e-site-import)
* [🚀 快速开始](#-快速开始)
* [⬇️ 下载](#️-下载)
* [📖 用户手册](#-用户手册)
* [📚 功能概览](#-功能概览)
* [🏗️ 技术架构](#️-技术架构)
* [🔄 多设备同步](#-多设备同步)
* [🔐 数据与隐私](#-数据与隐私)
* [🛠️ 开发](#️-开发)
* [📚 项目文档](#-项目文档)
* [🗺️ Roadmap](#️-roadmap)
* [🤝 贡献](#-贡献)
* [📄 License](#-license)

---

## 🖼️ 界面预览

> 以下均为应用实际界面截图；部分截图来自测试库或早期版本，仅用于展示布局与交互。

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/v0.6.0/library-wall-pdf.jpg" width="320" alt="本地漫画库与封面墙"><br>
      <sub>本地漫画库 · 封面墙与阅读进度</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/v0.6.0/library-wall-epub.jpg" width="320" alt="EPUB 漫画库"><br>
      <sub>多格式书架 · EPUB / PDF / CBZ 等</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/v0.6.0/book-detail.jpg" width="300" alt="漫画详情页"><br>
      <sub>漫画详情 · 元数据、开始阅读与自定义封面</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/v0.7.1/phone-source-settings.jpg" width="300" alt="手机端书源设置"><br>
      <sub>手机设置 · 书源与采集（卡片分组与精简文案）</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/v0.7.1/tablet-portrait-settings.jpg" width="300" alt="平板竖屏设置"><br>
      <sub>平板竖屏 · 手机模板与设置子页</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/v0.7.1/tablet-landscape.jpg" width="420" alt="平板横屏电脑模板"><br>
      <sub>平板横屏 · 电脑模板（常驻书库侧栏 + 宽内容区）</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/images/v0.7.1/windows-settings.jpg" width="420" alt="Windows 设置页"><br>
      <sub>Windows 桌面 · 标题栏跟随主题 + 卡片式设置</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/images/v0.6.0/settings.jpg" width="300" alt="按类别折叠的设置页"><br>
      <sub>设置分类 · 八个分类独立子页</sub>
    </td>
  </tr>
</table>

---

## ✨ 核心亮点

* 📚 **多格式漫画阅读** — ZIP / CBZ、EPUB、CB7 / 7Z、CBT / TAR、PDF、CBR / RAR、MOBI / AZW / AZW3、图片文件夹
* ⚡ **压缩包按需读取** — 无需提前完整解压，大型漫画可以直接打开阅读
* 🖼️ **本地漫画库** — 自动扫描漫画目录、生成封面、统计阅读数据
* 📖 **多种阅读模式** — 日漫、美漫、条漫，支持双页模式、缩放、拖动、旋转和阅读进度记忆
* 🤖 **AI 2× 超分** — Windows 端 Real-ESRGAN 端侧推理，支持单页与整本后台超分
* 🏷️ **标签与元数据管理** — 作者、系列、类别、状态、自定义标签、收藏（置顶书签角标）、已读状态、阅读记录
* 🧠 **离线智能刮削** — 只使用目录快照解析作品名、作者、章节和资源属性，Ready 结果自动进入元数据与标签
* 🏷️ **E 站元数据导入** — 唯一作品名命中才自动导入；多个候选或未命中时预览确认，已有字段不会被覆盖
* ☁️ **多源远程书架** — WebDAV / SMB / SFTP / FTP / S3 / 百度网盘 / 115 / 夸克网盘 / 移动云盘
* 🌊 **Streaming-first** — 支持 Range 的远程源可以边下边读，不支持时自动回退到整本下载
* 💾 **本地缓存** — 页面、整本下载、封面、AI 超分等缓存独立管理
* 🔄 **多设备同步** — 基于 WebDAV 的状态同步与三方合并
* 🔌 **EH 订阅与自动化** — 按搜索语法、评分、标题标记和分龄下载数筛选并保存 Torrent，显示扫描进度；115 Cookie Web BT 写入仍是实验功能，Daily 默认关闭；历史 P0 研究记录不再作为运行时代码门禁
* 🎲 **随机阅读** — 「最近阅读」栏提供「随机一本」（右上角常显，历史标题行也有文字按钮）；读到最后一页延迟 3 秒提示，可直接换一本或退出到当前漫画详情页
* 🔒 **Local-first** — 漫画文件保留在用户自己的存储中，RCH 不提供自己的云端漫画存储服务

---

## 🚀 快速开始

### 普通用户

直接前往：

**[⬇️ GitHub Releases](https://github.com/ChangfengluoO71/RCH/releases)**

下载对应平台的安装包。

安装完成后，建议第一次使用按照以下顺序进行：

```text
安装 RCH
  ↓
添加本地漫画目录
  ↓
确认可以正常阅读
  ↓
根据需要添加远程书源
  ↓
配置缓存与阅读策略
  ↓
在右上角任务进度条展开后运行一次“智能刮削（重新刮削）”（可选，仅做离线目录识别；E 站在线导入见[用户手册](docs/user-guide.md#e-site-import)）
  ↓
需要多设备时再开启同步
```

完整的安装、配置、阅读、远程书源、同步和故障排查流程，请直接阅读：

> 📖 **[RCH 用户手册](docs/user-guide.md)**

---

## ⬇️ 下载

最新版本请前往：

**[GitHub Releases](https://github.com/ChangfengluoO71/RCH/releases)**

当前稳定版本：

**v0.7.8**

> **当前项目状态：** [实现、自动化测试、真实设备/Provider 验收和已发布版本的核验入口](docs/project/CURRENT_STATE.md)。

| 平台                  | 文件                          | 说明                           |
| ------------------- | --------------------------- | ---------------------------- |
| Windows 10 / 11 x64 | `RCH-0.7.8-windows-x64.exe` | Windows 桌面版                  |
| Android arm64-v8a   | `app-arm64-v8a-release.apk` | Android 64 位（推荐）            |
| Android armeabi-v7a | `app-armeabi-v7a-release.apk` | Android 32 位                 |
| Android x86_64      | `app-x86_64-release.apk`    | Android x86 模拟器 / 通用        |

### v0.7.8 更新重点

- **远程大书源扫描逐页收口**：未完成目录页改为独立进度表/页表逐页事务持久化，末页统一合并整目录条目、分类与指纹；断点续扫、暂停与取消边界收敛，旧库升级不丢完整行、不发布半截目录。
- **云端索引去重**：115/夸克等 opaque 云端源不再写入原始 provider ID 影子行，启动时幂等清理已有重复；跨书源搜索只返回可阅读漫画，修复排序歧义与空标题回退，并隐藏不适用的旧离线索引入口。
- **全新跨书源搜索**：手机首页搜索框直达搜索态，空输入只显示本地历史，`#标签` 为可删 token，结果页显示真实总数、封面卡片、错误重试与自动分页；宽屏居中双列卡片，常驻搜索框空输入聚焦时弹出历史浮层（回填、单条删除、清空、点击外部收起）。
- **Windows 退出行为可选**：`设置 → 外观与布局` 可选择退出到托盘或直接退出，首次关闭主窗口弹窗选择并记住；退出到托盘后后台扫描/封面任务继续，托盘左键/双击恢复，右键菜单可显示主窗口或退出 RCH（仍保留活动任务保护）。
- **继承 v0.7.6**：添加书源即自动扫描、浅层优先 BFS、首次扫描渐进索引、扫描预览与启动续扫；继续包含 115 登录设备/风控提醒：固定设备使用，不要频繁重登或换设备，多设备同步不含 Cookie。

完整说明见[版本更新说明](docs/releases/release_notes_v0.7.8.md)。

### Windows

下载安装包后直接运行。

如果 Windows SmartScreen 弹出提示，可以选择：

`更多信息 → 仍要运行`

安装完成后可以在：

`设置 → 关于与更新`

检查当前版本。

### Android

直接安装 APK。

如果系统提示禁止安装未知来源应用，请在 Android 设置中允许对应安装权限。

现代 Android 设备优先选择：

`arm64-v8a`

---

### 国内下载较慢

RCH 提供下载通道与镜像切换功能。

安装后进入：

`设置 → 关于与更新 → 下载通道`

可以选择可用镜像，也可以填写自定义镜像前缀。

应用会自动更新镜像列表，并在下载失败时尝试切换通道。

---

## 📖 用户手册

**RCH 的完整操作说明统一维护在 [`docs/user-guide.md`](docs/user-guide.md)。**

用户手册不是开发文档，而是面向普通用户的完整使用说明。

其中包括：

| 内容      | 说明                         |
| ------- | -------------------------- |
| 安装与首次启动 | Windows / Android 安装、第一次使用 |
| 本地漫画    | 添加目录、压缩包、文件夹漫画             |
| 阅读器     | 阅读模式、双页、缩放、旋转、进度           |
| 标签与管理   | 标签、收藏、搜索、排序、已读状态            |
| 智能刮削     | 离线目录解析、自动入库、标签投影、重新刮削       |
| E 站导入     | 在线候选检索、唯一标题自动导入、歧义预览       |
| 远程书源    | WebDAV / SMB / SFTP / FTP / S3 |
| 网盘书源    | 百度网盘 / 115 / 夸克 / 移动云盘       |
| 远程阅读    | 流式 / 整本下载 / 自动策略           |
| 缓存      | 页面、下载、封面、AI 超分缓存           |
| AI 超分   | Real-ESRGAN 2× 使用方式        |
| 多设备同步   | WebDAV 同步与设备配置             |
| 离线索引    | 云端书架离线浏览                   |
| 数据迁移    | 数据目录与缓存迁移                  |
| 版本升级    | 升级注意事项与同步重置                |
| FAQ     | 常见错误与故障排查                  |
| 隐私安全    | Cookie / Token / 本地数据库注意事项 |

### 推荐阅读路径

第一次使用：

**[开始使用](docs/user-guide.md#1-开始使用)** → **[添加本地漫画](docs/user-guide.md#2-添加本地漫画)** → **[阅读漫画](docs/user-guide.md#3-阅读漫画)**

使用 NAS / 服务器：

**[WebDAV](docs/user-guide.md#51-webdav)** · **[SMB](docs/user-guide.md#52-smb)** · **[SFTP](docs/user-guide.md#53-sftp)** · **[FTP](docs/user-guide.md#58-ftp)** · **[S3](docs/user-guide.md#59-s3)**

使用网盘：

**[百度网盘](docs/user-guide.md#54-百度网盘)** · **[115 网盘](docs/user-guide.md#55-115-网盘)** · **[夸克网盘](docs/user-guide.md#56-夸克网盘)** · **[移动云盘](docs/user-guide.md#510-移动云盘)**

Windows + Android：

**[多设备同步](docs/user-guide.md#9-多设备同步)** → **[离线索引](docs/user-guide.md#10-离线索引)**

使用离线刮削：

**[智能刮削](docs/user-guide.md#45-离线智能刮削与自动化)** → **漫画详情页核对** → **标签管理检查**

遇到问题：

**[常见问题](docs/user-guide.md#13-常见问题)**

> **普通用户只需要阅读 [`docs/user-guide.md`](docs/user-guide.md)。**
>
> README 负责介绍项目；用户手册负责回答“具体怎么用”。

---

## 📚 功能概览

### 打开即读，多种格式

RCH 支持：

```text
ZIP / CBZ
EPUB
CB7 / 7Z
CBT / TAR
PDF
CBR / RAR
MOBI / AZW / AZW3
图片文件夹
```

对于 ZIP / CBZ / EPUB / PDF / MOBI 等格式，RCH 只读取打开所需的目录（或页表），页面内容按需读取，
不在打开时完整解压或下载整个文件；MOBI 第二次打开会复用已缓存的页表。

因此，大型漫画压缩包与远程大文件都可以直接进入阅读。

---

### 阅读器

> v0.6.0：默认使用流式阅读，点开即可阅读，流式不可用时自动回退整本下载。
> 新增「阅读渲染宽度」设置：省流 1080 / 标准 1600 / 跟随屏幕。详见[用户手册](docs/user-guide.md)。

支持三种主要阅读模式：

* 日漫：右翻
* 美漫：左翻
* 条漫：纵向滚动

同时支持：

* 双页模式
* 首页单独显示
* 缩放
* 拖动
* 页面旋转
* 单页旋转状态记忆
* 鼠标 / 触控板
* 键盘操作
* Android 触控操作

阅读进度会持续保存，重新打开漫画时可以恢复到上次阅读位置。

阅读器还会预取前后页面，并通过本地磁盘缓存减少重复读取。

---

### 漫画库

本地目录中的漫画可以自动扫描并生成海报墙。

<p align="center">
  <img src="docs/images/v0.6.0/library-wall-pdf.jpg" width="300" alt="海报墙：PDF 漫画，显示封面、文件名与体积">
  <img src="docs/images/v0.6.0/library-wall-epub.jpg" width="300" alt="海报墙：EPUB 漫画，显示封面、文件名与体积">
</p>

<p align="center"><sub>海报墙显示封面、文件名与体积；顶部显示扫描与封面进度（可用 / 等待 / 进行中 / 失败）</sub></p>

点开任意一本进入漫画详情页：开始阅读、自定义封面、标记已读。

<p align="center">
  <img src="docs/images/v0.6.0/book-detail.jpg" width="300" alt="漫画详情页：封面、开始阅读、自定义封面、已读">
</p>

包含图片的文件夹可以直接被识别为漫画。

如果目录中存在：

```text
ComicInfo.xml
metadata.json
```

RCH 会尝试读取其中的标题、作者、系列、类别等信息。

本地漫画还支持后台自动转换为 CBZ；如果不希望转换，可以在设置中关闭。

---

### 标签与管理

支持：

* 作者
* 系列
* 类别
* 状态
* AI 超分
* 自定义标签
* 收藏（置顶保留标签，封面书签角标，批量加入/取消收藏）
* 已读状态
* 阅读次数
* 阅读时间

同时支持：

* 关键词搜索
* 标签筛选
* 多条件组合筛选
* 数字感知排序
* 加入时间排序
* 批量标记
* 文件夹递归操作
* **阅读统计**（最多阅读的漫画 / 系列 / 标签 / 作者 / 类别 Top10，点击直达详情或对应标签）
* **清理失效漫画数据**（在线核对远程书源 + 墓碑判定：远程删除/本地删除的漫画连同记录、元数据、标签与缓存一并清理；「清空全部缓存」可分别确认是否清空最近阅读记录与阅读统计）

---

### 🧠 离线智能刮削

RCH 提供不依赖在线元数据 Provider 的通用目录刮削流程：

```text
本地文件 / 已索引的远程文件
        ↓
文件名 + 父级/祖先目录 + 同目录序列
        ↓
离线 proposal
        ↓
Ready 且无冲突
        ↓
作品元数据 + 用户可见标签 + 同步脏标记
```

刮削只读取本地 catalog/index 中已有的文字和目录关系，不打开漫画内容，不读取压缩包/页面/封面，也不为了补上下文访问远程书源。远程漫画必须先存在于本地索引中，才能使用已有文件名和目录快照参与刮削。

识别结果会优先显示在漫画详情页；作者、系列和稳定资源属性也会进入标签管理。刮削不会自动定时执行，运行入口在右上角任务进度条的详细条目里（**智能刮削（重新刮削）**）；调整文件夹或目录结构后可手动运行。

---

### 🏷️ E 站元数据导入

E 站导入与上面的离线目录刮削是两条独立流程。它在 `设置 → 书源与采集 → E 站自动刮削` 中配置书源和文件夹，运行按钮位于右上角任务进度条的详细条目里：作品名唯一命中时才自动导入；`Ambiguous` 与 `Unmatched` 结果进入预览并保持零写入，用户确认后再应用导入计划。

导入只新增带来源前缀的标签；`author`、`series`、`summary` 等已有值不会被覆盖，空字段才可补齐。卷 / 话号能解析时会随作品信息显示。完整操作与边界见[用户手册](docs/user-guide.md#e-site-import)。

---

### AI 2× Super Resolution

Windows 端支持 Real-ESRGAN 2× 端侧超分。

支持：

* 单页即时超分
* 整本漫画后台超分
* 多任务队列
* 调整任务顺序
* 取消任务
* 队列持久化
* 原版 / 超分版切换

超分结果保存为独立缓存，不会覆盖原始漫画。

---

### 设置

设置分为八个分类子页：**阅读 / 书源与采集 / EH 订阅与自动化 / 网络 / 缓存与存储 / 同步与备份 / 外观与布局 / 关于与更新**。手机端为卡片列表进入子页，桌面/平板横屏为可展开分类；详情统一为卡片分组。

<p align="center">
  <img src="docs/images/v0.7.1/tablet-portrait-settings.jpg" width="300" alt="设置详情：卡片分组与对齐控件">
</p>

常见去处：

| 操作 | 位置 |
| --- | --- |
| 调整渲染清晰度或省流量 | 阅读 → **阅读渲染宽度**（省流 1080 / 标准 1600 / 跟随屏幕） |
| 阅读完成后自动清理整本包 | 书源与采集 → 远程书源 → **阅读完成后删除整包（封面缓存保留）** |
| 查看缓存占用与清理 | 缓存与存储 → **缓存管理** |
| 添加或编辑远程书源 | 书源与采集 |
| 配置 EH 网络 / 代理 | 网络 → **EH 网络** |
| 开启后台自动同步 | 同步与备份 → **自动同步**（默认关闭） |
| 检查更新 / 下载并安装新版本 | 关于与更新 |

---

### 远程书架

> v0.6.0：远程书源支持海报墙与扫描，书架顶部显示扫描进度与封面进度（可用 / 等待 / 进行中 / 失败）。
> 封面显示「获取失败」时，在该书源页面点「刷新」会重新排队失败的封面。
> 115、夸克与移动云盘书源均支持扫码登录，保存的凭据在启动时自动重连；115 与夸克显示真实文件名，移动云盘支持选择文件夹后自动回填根文件夹 ID。
>
> **首次扫描提醒**：保存云端书源后会立即自动开始扫描（复用添加时的验证会话，不再重连一次）；首次扫描按浅层优先遍历，并在首次建立索引时逐目录页写入正式索引，已发现的书目可立即用于随机一本、搜索和书源列表；完整扫描在后台继续，中断后下次启动自动续扫。
>
> **115 登录提醒**：115 换设备登录会顶掉旧会话，频繁多端登录、反复扫码或频繁重连可能触发风控/验证码/临时限制。建议固定一台设备登录，只在提示失效时重新扫码一次；多设备同步不包含 115 Cookie。详见[用户手册](docs/user-guide.md#55-115-网盘)。

添加书源时可扫码获取 Cookie（115 无需申请 APP ID），根文件夹 ID 可用「选择文件夹」自动填入：

<p align="center">
  <img src="docs/images/v0.6.0/add-source-115.jpg" width="300" alt="添加书源：115 网盘，扫码获取 Cookie 与自动填根文件夹 ID">
</p>

RCH 使用 Provider 抽象统一接入不同存储来源。

当前支持：

| 来源     | 能力                 |
| ------ | ------------------ |
| 本地目录   | 浏览 / 阅读 / 缓存       |
| WebDAV | 浏览 / Range 流式 / 下载 |
| SMB    | NAS / Windows 共享 / 只读 SMB2/3 |
| SFTP   | SSH 远程文件 / 主机密钥指纹 / 密码或私钥 |
| FTP    | 明文 FTP / Range 随机读 |
| S3     | path-style S3 / SigV4 / Range 随机读 |
| 百度网盘   | 官方 API / OAuth     |
| 115 网盘 | 扫码 Cookie / 官方 APP ID |
| 夸克网盘   | 扫码 Cookie          |
| 移动云盘   | 扫码登录 / 选择文件夹 / 只读个人云 |

详细配置方法全部放在：

**[用户手册 → 添加远程书源](docs/user-guide.md#5-添加远程书源)**

---

### Remote Reading

远程漫画提供三种全局打开策略：

```text
自动（默认）
  ↓
优先流式：打开即可阅读
  ↓ 流式不可用时
回退整本下载
```

也可以显式指定：

```text
优先下载整本     # 需要离线阅读或网络较慢时
直接流式         # 不做整本下载，始终按需读取
```

当远程服务支持 HTTP Range 时，可以边下载边阅读；不支持时回退整本下载并进入本地缓存。

---

## 🔄 多设备同步

RCH 的同步目标是同步**漫画库状态**，而不是同步漫画文件本体。

当前可同步：

* 书源
* 漫画元数据
* 标题与封面裁剪
* 标签
* 阅读记录
* 阅读进度
* 设置
* 离线索引

默认不同步：

* 漫画文件本体
* 书源密码
* Cookie 等敏感凭据

同步基于 WebDAV 存储状态文件，并使用三方合并处理多设备修改。

典型结构：

```text
                    WebDAV
                  Sync Store
                       │
             ┌─────────┴─────────┐
             ▼                   ▼
          Windows              Android
             │                   │
          Local DB            Local DB
             │                   │
          Local Cache         Local Cache
```

这意味着：

> **同步的是“我的漫画库状态”，而不是“把漫画文件复制到另一台设备”。**

### 配置同步

进入：

`设置 → 同步与备份`

填写相同的：

* WebDAV 地址
* WebDAV 账号
* WebDAV 密码
* 远程目录

然后为每台设备设置不同的设备名称。自动同步默认关闭；需要后台同步时在 `设置 → 同步与备份` 手动打开「自动同步」。

完整配置与升级注意事项：

**[用户手册 → 多设备同步](docs/user-guide.md#9-多设备同步)**

---

## 🗂️ 离线索引

离线索引是远程书源目录树的本地快照。

它保存：

* 路径
* 文件名
* 文件大小

因此，即使暂时没有网络，也可以继续浏览已经建立索引的远程目录。

云端书源通常会在以下操作过程中逐渐建立离线索引：

* 浏览目录
* 阅读漫画
* 缓存漫画
* 添加标签

也可以手动执行：

`生成离线索引`

或者：

`全量重建索引`

离线智能刮削使用的就是这份本地快照。它不会因为缺少封面、章节或元数据而自动刷新远程目录；需要新的文件名或父级关系时，应先按你的意图在线浏览/重建索引，再点击“重新刮削”。

离线索引还可以随多设备同步传播到其他设备。

详细说明：

**[用户手册 → 离线索引](docs/user-guide.md#10-离线索引)**

---

## 💾 缓存与数据管理

RCH 将不同缓存分类管理，包括：

* 页面缓存
* 整本下载
* 封面缩略图

> v0.6.0：整本下载缓存上限为 2 GiB，超出后自动删除最旧的整本包，并保留最新在读的；
> 设置中可开启「阅读完成后自动删除整包」。整本缓存与封面缓存相互独立，清理其一不影响另一个。
* AI 超分结果
* 临时文件

进入缓存管理页面，可以查看空间占用并分别清理。

缓存目录可以迁移。

因此，如果系统盘空间不足，可以将整个 RCH 数据根目录迁移到更大的磁盘。

缓存删除不会影响远程源中的原始漫画，也不会删除本地原文件。

---

## 🔐 数据与隐私

RCH 没有自己的账号体系。

阅读记录、标签、元数据、应用设置等主要数据保存在本地 SQLite。

RCH 不提供自己的漫画云存储，因此：

**漫画文件仍然由用户自己管理。**

远程书源只负责访问用户配置的：

* NAS
* WebDAV
* SFTP
* SMB
* FTP
* S3
* 百度网盘
* 115 网盘
* 夸克网盘
* 移动云盘

离线智能刮削只读取本机索引；E 站导入和可选 EH 订阅会访问用户配置的第三方站点。E 站导入会发送用于检索的作品标题，EH 订阅会按用户配置的规则发起搜索；这两项都不会上传漫画文件到 RCH 自己的服务器。

部分远程书源需要 Cookie、refresh token 或用户名密码。

这些凭证属于敏感信息。

因此：

**不要公开上传 RCH 数据库，也不要在 Issue、日志或截图中泄露 Cookie / Token。**

详细说明：

**[用户手册 → 隐私与安全](docs/user-guide.md#14-隐私与安全)**

---

## 🏗️ 技术架构

RCH 采用 Flutter + Rust 的跨平台架构。

```text
┌──────────────────────────────────────┐
│              Flutter UI              │
│                                      │
│  Library · Reader · Search · Tags    │
│  Settings · Sync · AI Tasks         │
└──────────────────┬───────────────────┘
                   │
          flutter_rust_bridge
                   │
┌──────────────────▼───────────────────┐
│              Rust Core               │
│                                      │
│  Archive Parsing                     │
│  File / Network I/O                  │
│  Library Index                       │
│  Metadata                            │
│  Cache                               │
│  Remote Providers                    │
│  Synchronization                     │
└───────────────┬──────────────────────┘
                │
        ┌───────┴────────┐
        ▼                ▼
 Local Storage       Remote Sources
        │                │
      SQLite       WebDAV / SMB / SFTP
      Cache        FTP / S3 / Cloud
```

Flutter 负责：

* UI
* 用户交互
* 页面状态
* 阅读器界面

Rust 负责：

* 文件访问
* 压缩包解析
* 网络 I/O
* Remote Provider
* 本地索引
* 缓存
* 数据处理
* 同步相关核心逻辑

两者通过 `flutter_rust_bridge` 进行连接。

这种架构让 UI 层与复杂的文件、网络和数据访问逻辑保持相对独立。

---

## 🧠 设计原则

### Local-first

本地数据库是应用主要工作状态。

网络不可用时，已经建立的本地数据仍然可以继续使用。

### Provider-based

不同来源通过统一 Provider 抽象进入阅读器。

```text
Local
WebDAV
SMB
SFTP
FTP
S3
Cloud
  ↓
Provider
  ↓
Unified Reader
```

阅读器不需要关心漫画来自哪里。

### Streaming-first

支持随机读取时，优先使用 Range / Streaming。

无法进行随机读取时，再退回整本下载。

### Cache-aware

远程数据与本地缓存分离。

缓存可以清理，但不会改变原始漫画来源。

### Metadata over File Copy

RCH 尽量管理：

```text
Metadata
Tags
Progress
History
Index
Cache
```

而不是复制：

```text
Original Comic Files
```

---

## 🛠️ 开发

### 环境要求

开发 RCH 需要：

* Flutter SDK
* Dart SDK
* Rust toolchain
* Android SDK / NDK
* Visual Studio / Build Tools
* `flutter_rust_bridge_codegen`

完整环境配置：

**[开发环境](docs/development/setup.md)**

---

### Clone

```bash
git clone https://github.com/ChangfengluoO71/RCH.git
cd RCH
cd app
```

运行 Windows：

```bash
flutter run -d windows
```

运行 Android：

```bash
flutter run -d <android-device>
```

构建 Android Debug APK：

```bash
flutter build apk --debug
```

---

## 📚 项目文档

RCH 的用户、开发和项目文档统一位于 `docs/`。

| 文档                             | 用途                                      |
| ------------------------------ | --------------------------------------- |
| **[用户手册](docs/user-guide.md)**      | 普通用户使用 RCH 的完整指南                        |
| **[开发环境](docs/development/setup.md)**           | Flutter / Rust / Android / Windows 开发环境 |
| **[更新日志](docs/project/CHANGELOG.md)**       | 各版本功能、修复与变化                             |
| **[贡献指南](CONTRIBUTING.md)**    | Issue / Pull Request / 开发规范             |
| **[行为准则](CODE_OF_CONDUCT.md)** | 社区行为规范                                  |
| **[`docs/`](docs/)**           | 项目设计、架构及其他技术文档                          |
| **[AGENTS.md](AGENTS.md)**     | 项目开发与 Agent 协作约定                        |
| **[Agent 快速索引](docs/project/AGENT_GUIDE.md)** | Agent/模型快速导航与验收口径 |

### 推荐阅读顺序

普通用户：

**[用户手册](docs/user-guide.md)**

准备开发：

**[开发环境](docs/development/setup.md)** → **[`docs/`](docs/)** → **[贡献指南](CONTRIBUTING.md)**

想了解版本变化：

**[更新日志](docs/project/CHANGELOG.md)**

---

## 🗺️ Roadmap

RCH 仍在持续开发中。

后续重点方向包括：

* 更完善的漫画元数据管理
* 更强的搜索与筛选
* 更丰富的远程 Provider
* 更完善的同步与冲突处理
* 更完善的缓存与索引策略
* 更完整的自动化测试
* Android 端更多 AI 能力
* 大型漫画库性能优化
* 阅读器交互体验持续改进

Roadmap 会根据实际开发进度调整。

---

## 🤝 贡献

欢迎提交：

* Bug Report
* Feature Request
* Pull Request
* Documentation Improvement

提交 Issue 前，请先确认是否已经存在相同或相近的问题。

开发环境与项目结构请先阅读：

**[开发环境](docs/development/setup.md)**

贡献规范请阅读：

**[CONTRIBUTING.md](CONTRIBUTING.md)**

---

## ⚠️ Disclaimer

RCH 是一个通用的漫画阅读与个人媒体库管理工具。

RCH 不提供漫画内容，也不负责用户通过第三方服务访问的内容。

用户应确保自己拥有访问、下载和阅读相关内容所需的合法权利，并遵守所在地区法律法规以及相关服务提供商的使用条款。

---

## 📄 License

RCH 使用 **MIT License**。

完整许可证：

[LICENSE](LICENSE)

---

## ⭐ Support the Project

如果 RCH 对你有帮助，可以给项目一个 Star。

GitHub：

https://github.com/ChangfengluoO71/RCH

---

**RCH**

> Local-first.
> Read anywhere.
> Keep your library yours.
