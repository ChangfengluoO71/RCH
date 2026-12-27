## 1. 交互与范围

- **详情页收藏**：在漫画详情页新增「收藏 / 已收藏」按钮（书签图标，放在「开始阅读」「自定义封面」「已读」附近）。点击即时切换并持久化；返回海报墙、标签管理时状态立即同步。
- **海报墙标记**：参考你给的图，封面左上角叠加圆角小方块 + 白色书签图标（绿色底、白色 `bookmark`，约 24dp，距封面边缘 8dp，`IgnorePointer` 不挡点击/长按）。标记只依赖收藏状态，不依赖封面是否加载成功。
- **长按入口**：沿用现有逻辑——手机长按封面弹出「是否进入漫画详细页」，进入详情页后点收藏；桌面右键菜单同样进详情。详情页是唯一的单本收藏入口。
- **批量选择**：书源海报墙已有的选择模式（复选框 + 全选/取消全选/批量打标签）里新增「加入收藏」；建议同时提供「取消收藏」（幂等，按所选书目状态批量切换）。文件夹选择沿用现有批量标签的递归展开逻辑 `collectBatchTagTargets`。
- **标签管理**：固定把「收藏」置顶为最特殊的一行（书签图标、强调色、`收藏 (N 本 · M 次阅读)`），排在「作者/类别/系列/AI超分/状态」之前；不可重命名、不可删除；搜索时仅当关键词匹配才显示；点击进入收藏详情海报墙，卡片同样带书签角标；无收藏时显示空状态。普通标签列表不再重复显示「收藏」。

## 2. 数据模型：复用现有标签（推荐）

推荐把收藏实现为**保留标签 `收藏`**，直接写入现有 `tags` + `book_tags` 表，不新增表、不改同步协议：

- 复用 `TagRepository` / `LibraryStore.tagStats` / `recordsByTag`（它对没有阅读记录的 `book_key` 也能生成虚拟 `ReadRecord` 并显示，未读收藏也能在标签管理里看到）。
- `tags` 和 `book_tags` 已在 Rust 同步引擎里（`ENTITY_TAGS` / `ENTITY_BOOK_TAGS`，集合并集 + 墓碑 + LWW）；收藏天然跨设备同步，不需要新增同步实体。
- 现有 `已读` 就是保留标签先例：`LibraryStore.batchTag` 对 `已读` 特判不写 `BookMeta.tags`。收藏也按同样方式处理——只建立 `book_tags` 关联，不写 `meta.tags`，避免详情页普通标签区重复显示、避免被刮削/导入覆盖。
- 标签 id 就是名称小写/trim（`_tagId`），`收藏` 的 id 稳定；若老数据里本来就有名为「收藏」的用户标签，自动视为收藏数据（不丢用户已有标记）。
- 旧 JSON / SQLite `book_metas.tags` 里的「收藏」在 `TagRepository.load` 时本来就会转成 tag link，无需特殊迁移；只需保证 `TagRepository.ensure('收藏')` 与保留名保护。

### 为什么不建议单独做 `is_favorite` 字段/新表

- 新表需要新增同步实体和 Rust schema/sync 合并规则，跨设备收藏要再走一轮协议；而用户明确希望它在标签管理里以“特殊标签”形式存在。
- 复用标签同时得到：标签筛选题材、标签详情页、标签统计、批量标签、同步、删除清理等既有能力；额外成本集中在“保留名保护 + 置顶 UI + 角标 + 批量开关”。

## 3. 代码落点

### 3.1 TagRepository / LibraryStore

- `TagRepository` 增加常量 `kFavoriteTagName = '收藏'`、`favoriteTagId`，以及：
  - `Set<String> get favoriteBookKeys`（按现有 `bookKeysForTag` 或缓存集合，供墙面一次构建，避免每张 card 查库）；
  - `setFavorite(bookKey, bool)` / `linkFavorite` / `unlinkFavorite`（内存更新 + `persistBookLinks` 或 `saveToDisk`，确保 SQLite + JSON 都落盘）；
  - `linkMany` / 新增 `unlinkMany` 支持批量。
- 保留名保护：
  - `rename` / `delete` 拒绝或忽略 `收藏`（Tag manager 不提供入口，`LibraryStore.renameTag/deleteTag` 也加保护，防止其他入口误改）；`all()` 补全列表中过滤「收藏」，不再把它当普通标签建议。
  - `TagRepository.isVisibleInTagManager` 对 `收藏` 返回 true；标签管理构建时把它从 `normalTags` 中剔除，单独置顶渲染。
- 批量收藏：复用 `LibraryStore.batchTag` 的索引 + 分块落库 + 进度回调基础设施，增加 `batchFavorite(src, targets, {bool favorited = true})`（或给 `batchTag` 增加 `link` 方向）：
  - 跳过 `BookMeta.tags` 写入；只写 `tags/book_tags`；
  - 取消收藏走 `dbUnlinkTag` / 增量 diff；
  - 复用 `ForegroundWorkCoordinator` 进度与失败分块处理，成功后清空选择并提示成功/跳过/失败数。
- 清理：确认删除书源（`removeSourceWithCleanup` 已有 `removeBookTagsByPrefix`）和删除/墓碑书（`delete_book_data_on` / `cleanup_deleted_index_entry_on`）都会移除 `book_tags`；若现有路径对某个删除场景漏删，补一条按 book_key 清理收藏关联的语句。

### 3.2 漫画详情页

- `book_detail_page.dart` 读取 `TagRepository.favoriteBookKeys.contains(bookKey)`；
- 在左侧按钮列（`开始阅读` / `自定义封面` / `已读` 同一宽度 220）加入 `OutlinedButton.icon`：未收藏 `Icons.bookmark_border`「收藏」，已收藏 `Icons.bookmark`「已收藏」（主色/绿色高亮）；
- 点击调用 `setFavorite` 并 `setState`，持久化方式和「已读」一致；可选在 AppBar 也放一个书签按钮（手机单手更顺手）。
- 详情页普通标签 chips 过滤掉 `收藏`，避免和收藏按钮重复、避免误点删除。

### 3.3 海报墙书签角标

- `ComicCard` 增加 `bool isFavorite = false`；封面区域包 `Stack`，`Positioned(left: 8, top: 8)` 画圆角方块+白色书签（`IgnorePointer`，在 `ComicCover` 上层但在 `InkWell` 命中层下/不遮挡点击）。
- `_ComicFolderCoverCard` 同样支持 `isFavorite`（文件夹漫画/ImageFolder 也能收藏）。
- 应用范围：
  - 书源海报墙（`source_browser.dart` 的 `ComicCard` 与 `_ComicFolderCoverCard`）
  - 标签详情海报墙、首页最近阅读/历史海报卡片（`home_page.dart`）
  - 全局搜索结果海报卡片（`global_search.dart`）
  - 普通列表布局可只在标题前加一个小书签图标（不改变行高）。
- 页面监听 `TagRepository`：在页面级 `Listenable.merge([LibraryStore.instance, TagRepository.instance])` 或 `ListenableBuilder` 中一次计算 `favoriteKeys` 并向下传递 `isFavorite`，避免每张卡各自监听/查询。详情页返回后墙面立即刷新角标。

### 3.4 批量选择

- `source_browser.dart` 选择模式工具条（`批量打标签` 旁）增加「加入收藏」；如加取消收藏，按钮文案随所选状态显示，或在批量菜单里提供两项。
- 选择「加入收藏」时沿用 `collectBatchTagTargets` 展开文件夹、检查非空、后台索引未读目标，然后调用 `batchFavorite(favorited: true)`；进度弹窗与批量标签一致。
- 成功后清空选择退出选择模式；有失败则保留选择便于重试，并提示成功/跳过/失败数。
- 若所选全部已收藏，「加入收藏」可提示已全部收藏（幂等不报错）。

### 3.5 标签管理

- 在 `_buildTagManager` 的列表最上方插入固定 `收藏` 行（位于 `orderedGroups` 之前），使用绿色书签图标/强调色，副标题或标题显示 `收藏 (N 本 · M 次阅读)`；仅搜索词为空或匹配「收藏」时显示。
- 该行点击后复用 `_detailTag = '收藏'` 的详情视图；不显示重命名/删除菜单；`normalTags` 过滤掉它。
- 标签详情海报墙卡片传入 `isFavorite: true`（收藏详情内全部带角标），标题显示「收藏」；未读收藏同样显示。
- 删除/重命名保护：UI 不提供入口，Store 层也拦截 `收藏`；同步合并按现有标签规则，不去重改名。
- 搜索/筛选：现有 `selectedTags` 交集逻辑直接支持 `收藏`，`allTags()` 需包含收藏标签（即使 0 本也建议可在标签管理置顶看到；`recordsByTag` 返回空即可）。
- 清空收藏：不提供“删除标签=清空收藏”的普通删除；如用户需要批量取消，用批量选择「取消收藏」。

## 4. 需要补充考虑的边界

1. **同名旧标签**：用户/刮削已有「收藏」标签时直接合并为收藏；旧 `meta.tags` 中的「收藏」被保留但 detail 普通标签区隐藏；重命名/删除入口禁用。若担心用户已有同名普通标签，可在方案里接受合并（推荐）或迁移时改名——建议合并，避免两条收藏。
2. **同步**：收藏随 tags/book_tags 同步；不同设备并发收藏/取消按现有 LWW/墓碑规则。收藏标签不可被本机删除，但同步端若旧版本删除过该 tag，需要 `TagRepository.load/loadFromSqlite` 后在内存中自动重新 `ensure('收藏')`（不丢其它 links），并下次保存回 SQLite/JSON。
3. **删除清理**：删书源、删单本/墓碑时必须清 `book_tags`，避免标签统计和收藏详情残留幽灵项；补相应回归测试。
4. **未读/无记录的书**：`recordsByTag` 已构造虚拟 `ReadRecord`；收藏详情显示标题用 `library_index` 文件名兜底（无记录时），打开详情/阅读路径用 bookmark key 拆分 + `resolveLiveAssetPath`，和现有标签详情一致；若 source 不存在则跳过并显示空状态。
5. **folder/container 选择**：`collectBatchTagTargets` 会把文件夹展开成漫画文件；收藏也按同一语义加到展开后的书目（不是给普通文件夹打标）。ImageFolder/container 本身作为漫画卡片时按 `bookPath` 收藏。
6. **性能**：`favoriteBookKeys` 一次读取/缓存，墙面只传 bool；不要在 `ComicCard.build` 里调用 `bookKeysForTag`（O(n) 扫描）或建监听。大库下 TagRepository 只需在一个 revision 上更新一次 notify。
7. **其它入口**：EH 导入/刮削/标签自动补全不得自动添加或移除收藏；`metaTags`/`metaFields` 不包含收藏；`batchTag` 的 `已读` 特判扩展为 `已读|收藏` 不写 `meta.tags`。
8. **视觉/主题**：角标使用固定绿色（与截图一致）或主题 primary，暗色/浅色都要对比可读；小卡片、文件夹卡、加载中/占位封面都要显示角标；不改变原有点击/长按/悬停热区。
9. **大数据/备份**：JSON 导出/导入和 SQLite 迁移继续携带 tags/book_tags，收藏无需额外字段；远程书源删除/重连不影响收藏 link；封面缓存重建不影响收藏标记。

## 5. 验证计划

- Dart/Rust 单测：
  - `TagRepository` 收藏 link/unlink、`favoriteBookKeys`、保留名 rename/delete 保护、旧同名标签合并、0 收藏置顶数据；
  - `batchFavorite` add/remove、重复收藏幂等、失败保留选择、未读目标索引；
  - `recordsByTag('收藏')` 返回未读/远程书；删书/删源后无收藏残留；
  - 同步 snapshot/merge 包含收藏 tag/link。
- Widget 测试：详情页切换收藏后返回海报墙角标出现/消失；批量选择加入/取消收藏；标签管理置顶行不可重命名/删除，点击进入收藏海报墙且未读收藏可见；角标不拦截点击/长按。
- 真机/截图：手机海报墙左上角书签角标；详情页按钮；标签管理置顶行；收藏详情页。
- 回归：Rust 隔离 lib 全量 + Flutter 全量 + analyze + Windows/Android debug 构建。

## 6. 建议默认 + 待确认

1. 批量选择是否同时加「取消收藏」？建议加（成本低、语义完整）；如果只做「加入收藏」，取消只能逐本进详情。
2. 标签管理里没有收藏时是否仍显示置顶「收藏 (0 本)」？建议始终显示，位置稳定且容易发现。
3. 角标颜色固定绿色（按截图）还是跟随主题色？建议固定绿色并保证深浅色对比。
4. 墙面角标先覆盖书源海报墙 + 标签详情 + 首页最近/历史 + 全局搜索；列表布局加小图标，是否也要覆盖 Windows 宽屏列表/统计页？
