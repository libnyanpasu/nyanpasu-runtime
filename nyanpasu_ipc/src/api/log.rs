use serde::{Deserialize, Serialize};
pub const LOG_FILES_ENDPOINT: &str = "/v1/logs/files";
pub const LOG_OPEN_ENDPOINT: &str = "/v1/logs/open";
pub const LOG_QUERY_ENDPOINT: &str = "/v1/logs/query";
pub const LOG_CLOSE_ENDPOINT: &str = "/v1/logs/close";
/// Separate paths keep the service log contract compatible. An older
/// server rejects these operations instead of opening the wrong log source.
pub const CORE_LOG_FILES_ENDPOINT: &str = "/v1/logs/core/files";
pub const CORE_LOG_OPEN_ENDPOINT: &str = "/v1/logs/core/open";
pub const CORE_LOG_QUERY_ENDPOINT: &str = "/v1/logs/core/query";
pub const CORE_LOG_CLOSE_ENDPOINT: &str = "/v1/logs/core/close";
pub const LOG_QUERY_VERSION: u32 = 1;

/// Session ownership is scoped by the authorized local IPC client instance/window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedLogRequest<T> {
    pub owner: String,
    pub request: T,
}
