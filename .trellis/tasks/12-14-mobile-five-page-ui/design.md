# 设计说明：五页移动端信息架构

## 设计原则

- 只在 isCompact(context) 紧凑分支重组布局；桌面仍走现有侧栏与高密度内容区。
- 复用既有 LibraryStore、TagRepository、SourceTreePanel 和设置控件；不改变数据契约、搜索/统计语义或 Rust FFI。
- Material 3 组件通过 ThemeData / ColorScheme 着色；统一间距与点击热区，避免新增硬编码色。
- “真实状态优先”：空、加载、无结果、失败分别表达；只呈现模型确有的数据。
- 尽量只维护一个内容/业务实现，按屏宽切换布局，不复制完整业务页面。

## 当前结构与改造边界

HomePage._buildCompactShell 当前将 AppBar、五栏 NavigationBar、全局 _buildSearchHeader 与 _buildContent 组合；桌面 _buildSidebar 也使用 _buildSearchHeader。近期/统计/设置内容各自还输出正文标题，因此手机上重复。搜索控制器 _textSearch、标签筛选 _tags 和 _globalMode 目前跨页面共享。移除常驻栏时必须保留跨书源搜索：在“最近阅读”AppBar 的搜索入口提供明确的范围选择“筛选最近阅读 / 跨书源搜索”，复用 _onSearch、现有 #标签解析、_buildGlobalResults、GlobalSearchResults.includeRemote 语义；不得只留下局部筛选。书源浏览继续使用 SourceBrowser 原搜索。标签页另用标签专属搜索状态，不把漫画的 #标签筛选混入。统计和设置不显示漫画全局筛选入口。桌面搜索路径保持原样，避免一个页面的条件泄漏到另一个页面。

五页现有数据与组件：
- 最近阅读来自 LibraryStore.instance.recent；最近/历史列表已有封面、打开/详情等行为可复用。
- 统计可用 mostRead、tagStats()、元数据聚合结果，现有可靠指标主要是阅读次数；不要将截图示意中的页数、时长、趋势当成已存在数据。
- 标签页同时监听 LibraryStore 与 TagRepository，已有元数据分组、数量、详情、重命名/删除。
- 书源首页使用 SourceTreePanel，书源详情/浏览由 SourceBrowser 承担；现有来源连接与扫描状态需继续沿用。
- 设置项目前按 ExpansionTile 类别组织。手机改为首页分类入口/子页；分类内复用原有控件和设置保存逻辑。

## 页面草图（文字结构）

### 最近阅读
AppBar：标题 + 搜索图标 + 随机阅读动作（遵循现有可用条件）。搜索动作显式选择“筛选最近阅读”或“跨书源搜索”；跨源模式复用现有全库查询和远程搜索开关，不因隐藏全局栏而丢失功能。
正文：继续阅读（最近记录、封面、标题、可读进度字段若已提供、主“继续阅读”入口）→ 阅读历史网格/列表。
空态：有可读索引漫画时提供随机阅读；没有时提供“添加书源”。搜索按需展开，显示当前范围、激活条件和清除入口。
不引入未存在的阅读进度百分比；若已有记录不能证明“继续到哪一页”，只显示最近打开记录。

### 阅读统计
AppBar 单标题 + 仅在统计页提供的可选搜索/筛选入口（如该页确有对应业务）。
轻量横向 TabBar/ChoiceChip 表达漫画、系列、标签、作者、类别；列表显示现有 Top 数据与阅读次数。
空数据时解释统计尚无记录，并提供前往书源的入口。摘要卡、趋势图不在本轮默认范围；未来只有找到稳定数据源并经确认后再纳入。

### 标签管理
标题 + 标签专属搜索/排序动作（只搜索标签本身）。
优先紧凑的可换行 Chip/网格或轻量列表，标签关联数量清晰；增加“名称升序 / 关联漫画数降序”排序切换，数量相同按名称稳定排序；命名空间分组沿用实际模型，组内排序一致。选择标签进入现有标签详情流程；上下文操作不小于 48dp。
空标签与搜索无结果采用不同状态，并提供清除搜索/返回书源等下一步。

### 书源
标题 + 溢出菜单（刷新/本地导入等低频操作）+ 明显的“添加书源”FAB/主按钮。
当前 SourceTreePanel 的书源行只展示名称和 comicCount，不能假定它已有连接/扫描状态。新增紧凑端状态适配器：静态状态从 SourceAvailabilityDto 映射（status 仅有 read / needs_network / index_only；同时读取 canBrowseOffline、requiresNetwork、hasCredentials、hasLocalResource、comicCount、offlineIndexCount）；不得把“有凭据”直接写成“已连接”。运行扫描状态从 RemoteScanCoordinator.viewStateFor(sourceId) 的 RemoteScanViewState 映射，复用 RemoteScanStatusPanel 的 status、mode、processed/total、errorCode 等文案/语义。仅对 needsRemoteScanStatusFor(source) 显示扫描摘要；null 使用 remoteScanIdleMessageFor 的来源级等待/未启用说明，未识别值显示“状态未知”，不默认为可用或失败。来源详情仍保留完整扫描控制。
空态提供添加/导入入口；真实错误不得伪装为空列表。进入来源后的 SourceBrowser 及桌面来源侧栏不在本轮重排范围内；若实现发现首页操作必须触达详情页，先提交范围变更评审。

### 设置
设置首页按现有类别分组，显示类别名称、图标和必要的真实副文案；点入子页，子页使用系统返回/页面返回。类别内完整复用现有设置小组件，保存与值不变。
分组按当前代码已有“阅读、书源与采集、EH 订阅与自动化、网络、缓存与存储、同步与备份、外观与布局、关于与更新”组织；不强行按建议截图增加不存在的设置类别。

## 导航、状态与响应式

- 五栏底部导航保留；详情/设置子页通过页面栈进入，返回时回到原 tab 与滚动位置。
- 紧凑端的搜索展开状态和条件按页面保存/清理；跨页面切换不误用全局搜索条件。桌面共享搜索状态/行为不改。
- 约 600dp 紧凑断点沿用项目 isCompact；横屏/分屏按同一断点与系统字体缩放验证。
- SafeArea、键盘 Insets、底部系统手势区由 Scaffold/现有边界统一处理；工具操作用标准 Material 3 IconButton/FAB/PopupMenuButton。

## 风险与待验证

- 最近阅读的“继续阅读”细节取决于已有 ReadRecord 字段；实施前核对可用进度字段，否则降级为打开最近漫画。
- 统计维度的显示价值可能因数据库没有记录而呈空；不得用展示样本填充。
- 书源状态 DTO 的枚举和 remote scan 状态更新可能不同步；适配器需对未知值显式降级，不可用静态 DTO 覆盖实时扫描状态。
- SourceTreePanel 当前偏桌面侧栏且未显示扫描状态；手机列表需要验证 DTO/ValueListenable 映射、空/错误态，但不改来源连接逻辑。
- 设置首页/子页可能影响原来在多分类展开时的浏览方式；要通过导航测试确保设置值不丢失。
- MuMu 没有实际书源/标签/阅读历史；列表态采用隔离 widget fixtures，不向模拟器用户数据写入伪数据。

