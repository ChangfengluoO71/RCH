# 实施计划（方案已复核，P0/P1 代码片按阶段完成；最终设备验收待进行）

## 门禁与边界

1. PRD、设计和验收点已由 Reviewer 复核；用户已明确批准开始实施，任务已转入 in_progress。
2. 后续页面/阶段仍按验收点逐片实现和验证；不把阶段授权扩展为修改数据库、搜索语义或桌面 UI。
3. 开始前记录 D:\Projects\RCH-linger 工作树状态，逐文件核对已有修改归属；共享目录里不得覆盖或格式化无关改动。优先限制差异在 app/lib/ui/home_page.dart、需要新增的紧凑端小组件和相应 widget tests；避免改 app/lib/ui/source_browser.dart、Rust、数据库或生成绑定，除非评审批准范围调整。
4. 以 Android/MuMu 为移动端验收目标，桌面布局/行为必须回归。MuMu 当前无漫画、标签、来源、阅读记录；不得写入演示数据，填充状态使用隔离 widget fixtures。
5. 搜索过滤、来源连接/扫描状态、设置保存等业务语义不变；每阶段审查变更与测试证据后再合并阶段结果。

## 阶段

### 0. 实施前确认
- 核实 PRD 的五页范围和 P0/P1 优先级。
- 对“继续阅读”展示字段、书源首页可移动操作、设置分类子页导航做最小源码核验。
- 明确是否把 P2/P3 候选排除在本轮；本方案默认排除。
- 记录基线及现有 dirty files，确认本任务的文件白名单。

### 1. P0：紧凑端壳与搜索/标题
- 重组 compact AppBar/body/actions；隐藏无关的常驻全局搜索条。
- 移除紧凑端重复正文标题；桌面原有搜索和标题表现不变。
- 在最近阅读提供“筛选最近阅读 / 跨书源搜索”范围入口；复用 _onSearch、#标签解析、_buildGlobalResults、GlobalSearchResults 与 includeRemote 设置。标签页使用独立标签搜索；统计和设置不显示漫画搜索栏；书源浏览原有源内搜索不变。
- 有激活条件时明确显示范围、文本/标签条件和清除行为；保留页面筛选与滚动状态。
- 统一边距、按钮 hit target、SafeArea 与键盘/字体缩放。
- 测试：五页标题唯一、设置不显示全局栏、局部/全源搜索切换、query 和标签条件透传、远程开关与结果一致、清除/返回、紧凑/宽屏分支。

### 2. P1：最近阅读与统计
- 最近页：继续阅读主入口、历史列表、随机动作和三种空状态；只用实际可用记录字段。
- 统计页：五个现有维度改轻量横向导航；真实阅读次数列表与空状态；不加未支持指标。
- 为数据/空态/切维度/点击阅读写 widget tests。

### 3. P1：标签与书源
- 标签：专属搜索、关联数、现有元数据分组、标签详情/菜单；增加名称升序与关联漫画数降序两种排序，数量相同按名称稳定排序；空标签与无结果分开。
- 书源：把现有 SourceTreePanel 适配为手机主内容；添加作为主操作，其余低频动作收纳。新增状态适配器：SourceAvailabilityDto 静态映射 status（read / needs_network / index_only）、canBrowseOffline、requiresNetwork、hasCredentials、hasLocalResource、comicCount、offlineIndexCount；实时扫描映射 RemoteScanCoordinator.viewStateFor(sourceId) 的 RemoteScanViewState，并复用 RemoteScanStatusPanel/remoteScanIdleMessageFor 文案语义；未知状态单独显示，不把凭据等同在线连接，不让静态状态遮盖扫描状态。
- 覆盖标签排序、详情和无结果；书源 DTO 各状态、运行/失败/空状态、未知枚举及菜单动作；不改源连接协议。

### 4. P1：设置分层
- 手机端设置首页只负责类别入口；分类子页复用既有设置控件和保存逻辑。
- 保持当前分类和设置项，不改默认值/存储模型；返回后设置 tab、滚动位置与值正确。
- 覆盖每类可达性、push/pop、设置值往返；桌面保留原有设置布局。

### 5. 回归与验收
- 执行新增定向 widget tests、app 相关测试、flutter analyze；再按项目门禁执行 Flutter 全量测试。
- MuMu 逐页核对空态、交互热区、导航和安全区；模拟填充态用测试夹具，不向当前安装应用导入虚构数据。
- 做宽屏/桌面侧栏、常驻搜索、来源选择、设置控件回归。
- Reviewer 只读检查最终 diff、桌面不变范围和测试结果；处理 findings 后再提交验收证据。
- 提供五页前后截图/检查表和测试摘要；不在未获提交授权时提交或清理共享工作树。

## 验证清单

- [x] P0 小屏：标题唯一、无全局常驻误导筛选；最近页可到达全源搜索且与旧查询/标签/远程开关语义一致；标签仅搜标签；条件可清除。
- [x] P1 最近：有历史、无历史但有可读漫画、无可读漫画；目录未加载和筛选无结果也有独立状态。
- [x] P1 统计：五维度切换、有数据与空数据，只显示现有指标。
- [x] P1 标签：有标签、无标签、搜索无结果；按名称/漫画数量排序和稳定 tie-break；详情、重命名/删除菜单可达。
- [x] P1 书源：DTO 静态状态及字段、RemoteScanViewState 运行/失败/未知状态映射；空态、添加对话框、刷新与 48dp 热区验证（本地导入入口按后续需求移除，由 v0.7.1 记录覆盖）。
- [x] P1 设置：八类及原控件可达，设置值更新/重开、返回后 Tab 与滚动位置保持；桌面仍为原折叠布局。
- [x] 桌面：宽窄布局、侧栏搜索与来源操作热区回归；Reviewer 核对 SourceTree 与设置桌面分支未变。
- [x] 360dp/1.3 字体及安全区、键盘 inset、最低 48dp 热区由定向 Widget 测试覆盖。
- [x] 定向回归、Flutter 全量测试、flutter analyze；各 P0/P1 代码切片均获 Reviewer PASS。
- [x] MuMu 上用本轮代码逐页检查空态、导航与交互并交付最终截图；获授权后热重启当前调试应用，五页全部切换验收，设置阅读子页可进出；截图已保存到本轮验收目录。
- [x] Reviewer 对合并后的最终差异与验收证据做总复核；搜索并发 finding 修复后 follow-up PASS。

## 执行记录

### 2026-12-14：P0 紧凑端壳与搜索

- 已收到用户明确授权，开始 P0；本轮未扩展到 P1 页面重构。
- 已在 `home_page.dart` 完成按页搜索入口、最近页本地/跨书源范围、独立标签搜索、重复标题隐藏、统一紧凑边距与 48dp 操作热区；紧凑端切换 Tab 后保留搜索条件和滚动位置。`global_search.dart`、`source_tree.dart` 仅增加紧凑端滚动存储键。
- 新增 `compact_home_search_test.dart`：覆盖紧凑/宽屏搜索入口与标题、query/tag/includeRemote 透传、清除、跨 Tab 搜索/滚动恢复、书源操作热区及安全区/键盘 inset/字体缩放；定向测试 6/6 通过。宽窄布局回归 1/1 通过。
- 最终验证：`flutter analyze` 无问题；`flutter test --no-pub` 554 passed、1 skipped；`git diff --check` 无空白错误。两项 EH FFI smoke 最初因测试指定路径的 DLL 陈旧而失败；以当前 Rust 源重建并更新 ignored DLL 后，两项单测通过，最终全量重跑通过。
- 状态：Reviewer 已对 P0 指定差异给出 PASS；P0 实现和自动化验证完成，未提交、未清理共享工作树改动。

### 2026-12-14：P1 最近阅读与统计

- 最近页紧凑布局将时间最新的真实 ReadRecord 放入续读卡，显示现有 lastPage / readCount，并从后续历史网格中排除该记录；继续入口沿用 openBook 和现有来源可读性判定。随机阅读移入顶部工具区。
- 最近页空态分开处理：书库目录未知、无阅读记录但 DTO 显示有本机可读索引、无可读漫画、当前筛选无结果；相应入口分别为查看书源、随机阅读、添加书源、清除筛选。可读性只依据已加载 SourceAvailabilityDto 的 comicCount、hasLocalSource 与已知 status，不把凭据或仅远端索引误当成可读。
- 统计紧凑端改为横向 ChoiceChip，保留漫画/系列/标签/作者/类别五维；显示仍由现有 mostRead、tagStats 与元数据聚合提供的阅读次数，无时长、页数或趋势等新增指标。桌面继续使用原 SegmentedButton。
- 新增 mobile_recent_stats_test.dart，仅用可恢复的内存 fixtures；覆盖续读/历史去重、四类最近页状态、筛选清除、统计空态与五维真数据、48dp 热区、小屏/安全区/1.3 字体缩放和桌面分支。测试先于实现运行，特性缺口导致预期失败；实现后定向测试 9/9 通过。
- 验证：紧凑搜索回归 6/6、宽窄布局 1/1、Flutter 全量测试 563 passed / 1 skipped、flutter analyze 无问题；目标差异 git diff --check 无空白错误（仅报告 home_page.dart 的 LF/CRLF 提示）。
- Reviewer 已对最近阅读/统计切片给出 PASS；该阶段实现与自动化验证完成。标签/书源、设置和最终 MuMu 验收随后按阶段继续；未提交，保留共享工作树其余改动。

### 2026-12-14：P1 标签与书源

- 紧凑标签页加入名称升序/关联漫画数降序排序，数量相同按名称稳定排序；搜索无结果与真实空标签分开展示并可清除，原元数据分组、详情、重命名和删除流程沿用。
- SourceTree 紧凑端状态由 SourceAvailabilityDto 与 RemoteScanCoordinator 分层渲染：read/needs_network/index_only、离线索引计数、资源不可用、凭据未验证与未知态有明确文案；运行、失败、空闲和未知实时扫描复用 RemoteScanStatusPanel/idle helper。桌面仍保持原书名/数量副标题。
- `mobile_tags_sources_test.dart` 7 项通过：标签排序、空态、详情/重命名/删除入口；书源 DTO、空列表/添加/次级操作热区、运行/失败/未知扫描状态。
- Reviewer 对标签/书源切片给出 PASS；后续补充测试未改生产代码。

### 2026-12-14：P1 设置分层

- 紧凑设置首页改为八类入口，点击 push 分类子页；子页复用原设置控件和 updateSettings/saveToDisk 回调，并监听 LibraryStore 更新。pop 回到原设置 Tab；PageStorageKey 保持首页/子页滚动位置。桌面继续原 ExpansionTile 折叠布局。
- `mobile_settings_navigation_test.dart` 4 项通过：八类入口可达、设置值更新并重开、pop 后 Tab/滚动和值保持、360dp 与 1.3 字体无溢出，以及桌面分支。
- Reviewer 对设置切片给出 PASS；未改默认值、存储模型或已有控件顺序。

### 2026-12-14：P1 全量门禁与设备验收待办

- P0/P1 及跨源搜索并发回归 28/28 通过；Flutter 全量测试 575 passed / 1 skipped；`flutter analyze --no-pub` 无问题。未提交，也未清理共享工作树改动。
- MuMu 替换授权已收到；热重启当前调试运行后检查五页空态、导航及设置子页 push/pop，截图见本节收口记录。没有向设备添加虚构数据。
- GlobalSearchResults 在途查询竞态已用 generation 保护和 Completer 回归修复；Reviewer follow-up 已 PASS。
- 结论：P0/P1 及搜索竞态的自动化和 MuMu 五页实机验收均已收口；未提交、未清理共享工作树。 

### 2026-12-14：整合复核 P2 搜索请求竞态

- Reviewer 的最终整合复核指出：query/tag/includeRemote 在 searchBooks 请求中变化时，原 `_loading` guard 会丢弃新请求，旧响应仍可能覆盖当前结果。逻辑此前已存在于 HEAD，但本轮紧凑搜索入口会触发，纳入本轮修复。
- `GlobalSearchResults` 为测试注入可控搜索回调；每次请求带递增 generation。清空类的新查询即使旧请求仍运行也会启动；过期响应、错误处理及 finally 均不得覆盖最新状态；分页加载仍防重复。标签比较与参数顺序稳定化。
- 新增 `global_search_request_race_test.dart`：使用 Completer 挂起旧 query，随后改变 query/tag/includeRemote；验证 latest 查询启动、旧响应不显示，最终只显示新结果。此项与紧凑搜索回归合计 7/7 通过；五页及并发相关定向回归 28/28，全量 Flutter 575 passed / 1 skipped，`flutter analyze --no-pub` 无问题。
- Reviewer follow-up PASS；MuMu 实机五页检查已完成并交付截图。未提交或清理任何共享工作树内容。



### 2026-12-14：MuMu 实机验收与复核收口

- 收到用户授权后，在现有 Flutter 调试运行上热重启以同步当前代码；逐一切换最近、统计、标签、书源、设置五页。确认当前空库、无标签及书源空态正常，没有导入虚构数据；设置「阅读」分类可 push，顶部返回可回到分类导航。
- 五页截图：`01-recent.png`、`02-stats.png`、`03-tags.png`、`04-sources.png`、`05-settings.png`，随最终消息交付。
- 首次 attach 时记录到 `ScrollPosition.restoreScrollOffset` 的 bool→double 类型异常；授权热重启后继续遍历五页和设置子页均未复现，后续 Flutter attach 日志无新错误。原因未证实，保留为一次性观察，不宣称已定位根因。
- Reviewer 已复核请求 generation 修复并给出 PASS；本轮五页及并发定向回归 28/28，Flutter 全量 575 passed / 1 skipped，`flutter analyze --no-pub` clean。实现和其他共享工作树改动均未提交、未清理。

### 2026-12-21：v0.7.1 收口补充

- 手机海报墙默认列数改为 3（`mobile_poster_columns_test.dart` 通过）。
- 书源页移除“导入本地漫画/添加漫画”按钮及 `_importLocalComics`；`compact_home_search_test.dart`、`mobile_tags_sources_test.dart` 已更新为断言入口不存在并保留刷新、添加书源 48dp 热区。
- 标签管理元数据分组改用独立 `PageStorageBucket` 与 `compact-tags-v2` 键；新增“标签分组展开与滚动跨页返回不触发 PageStorage 类型异常”回归（修前失败、修后通过）。
- 书源刷新在目录树加载失败时显示失败提示，且书源树改为显示“书源加载失败，请点击刷新重试”，不再无限转圈（更新 `home_page_refresh_catalog_failure_test.dart`）。
- 桌面/平板宽屏海报标题对齐（`comic_card_wide_caption_test.dart`），E 站实时标签刮削与常驻选项（`eh_subscription_panel_regression_test.dart`、`eh_import_button_test.dart`）。
- 本轮定向测试全过；未新增 MuMu/桌面完整实机验收记录。
