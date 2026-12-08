#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("invalid manifest: {0}")]
    Manifest(String),
    #[error("plugin {plugin} needs plugin API {required}, host provides {host}")]
    Incompatible { plugin: String, required: String, host: String },
    #[error("plugin {plugin} registers {capability} without declaring permission {permission}")]
    PermissionMissing { plugin: String, capability: &'static str, permission: &'static str },
    #[error("duplicate id: {0}")]
    Duplicate(String),
    #[error("plugin {0} panicked")]
    Panicked(String),
    #[error("plugin process: {0}")]
    Process(String),
    #[error("plugin did not answer within {0:?}")]
    Timeout(std::time::Duration),
    #[error("plugin protocol error: {0}")]
    Protocol(String),
    #[error("{0}")]
    Failed(String),
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = PluginError> = std::result::Result<T, E>;
