use thiserror::Error;

#[derive(Error, Debug)]
pub enum PluginError {
    #[error("collection failed: {0}")]
    Collect(String),
    #[error("enrichment failed: {0}")]
    Enrich(String),
    #[error("action failed: {0}")]
    Action(String),
    #[error("unsupported on this platform")]
    Unsupported,
}
