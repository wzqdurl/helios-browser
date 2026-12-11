use thiserror::Error;

use crate::model::{ContainerId, PaneId, SpaceId, TabId};

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("space not found: {0}")]
    SpaceNotFound(SpaceId),

    #[error("container not found: {0}")]
    ContainerNotFound(ContainerId),

    #[error("tab not found: {0}")]
    TabNotFound(TabId),

    #[error("pane not found: {0}")]
    PaneNotFound(PaneId),

    #[error("invalid split ratio {0}: must be within [0.1, 0.9]")]
    InvalidSplitRatio(f32),

    #[error("container {0} still has {1} active tab(s)")]
    ContainerInUse(ContainerId, usize),

    #[error("invalid url: {0}")]
    InvalidUrl(String),

    #[error("browser engine error: {0}")]
    BrowserEngine(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("shield error: {0}")]
    Shield(String),
}
