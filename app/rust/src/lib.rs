pub mod ai;
pub mod api;
pub mod cache;
pub mod catalog_context;
pub mod db;
pub mod decode;
pub mod document;
pub mod downloader;
pub mod eh_import;
pub mod eh_match;
pub mod eh_subscription;
pub mod eh_tag_translation;
mod frb_generated;
pub mod perf;
pub mod rchpkg;
pub mod reader;
pub mod remote_scan;
pub mod scrape_projection;
pub mod scraper;
pub mod source;
pub mod sync;

/// 测试隔离契约（仅 `#[cfg(test)]` 构建）。
///
/// 详见模块文档：它提供命名空间、进入时清扫 + 校验、套件级基线不变量、
/// 库身份守卫四层保护，防止 lib 单测把数据写进用户的真实数据库。
#[cfg(test)]
mod test_globals;

pub mod util;
