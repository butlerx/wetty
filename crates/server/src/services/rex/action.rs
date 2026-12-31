//! What a browser may ask of a workspace.

use rex::api::types;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::RexError;
use super::ownership::valid_id;
use super::view::{find_block, find_window, same_layer};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Horizontal,
    Vertical,
}

impl From<Direction> for types::Direction {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Horizontal => Self::Horizontal,
            Direction::Vertical => Self::Vertical,
        }
    }
}

/// Deliberately closed vocabulary: no raw method names, layouts, options or claims.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceAction {
    NewWindow {
        label: Option<String>,
    },
    SetLabel {
        label: String,
    },
    SetWindowLabel {
        window_id: String,
        label: String,
    },
    CloseWindow {
        window_id: String,
    },
    NewSplit {
        block_id: String,
        direction: Direction,
    },
    CloseBlock {
        block_id: String,
    },
    FocusBlock {
        block_id: String,
    },
    ZoomBlock {
        block_id: String,
        zoom: bool,
    },
    FocusWindow {
        window_id: String,
    },
    MoveWindow {
        window_id: String,
        before_window_id: Option<String>,
    },
    ResizePane {
        before_block_id: String,
        after_block_id: String,
        direction: Direction,
        ratio: f64,
    },
}

impl WorkspaceAction {
    /// Checks the closed workspace action vocabulary.
    ///
    /// # Errors
    /// Returns [`RexError::Invalid`] for invalid identifiers, labels, or split ratios.
    pub fn validate(&self) -> Result<(), RexError> {
        match self {
            Self::NewWindow { label } => validate_label(label.as_deref()),
            Self::SetLabel { label } => validate_label(Some(label)),
            Self::SetWindowLabel { window_id, label } => {
                validate_id(window_id)?;
                validate_label(Some(label))
            }
            Self::CloseWindow { window_id } | Self::FocusWindow { window_id } => {
                validate_id(window_id)
            }
            Self::NewSplit { block_id, .. }
            | Self::CloseBlock { block_id }
            | Self::FocusBlock { block_id }
            | Self::ZoomBlock { block_id, .. } => validate_id(block_id),
            Self::MoveWindow {
                window_id,
                before_window_id,
            } => {
                validate_id(window_id)?;
                if let Some(before) = before_window_id {
                    validate_id(before)?;
                    if before == window_id {
                        return Err(RexError::Invalid);
                    }
                }
                Ok(())
            }
            Self::ResizePane {
                before_block_id,
                after_block_id,
                ratio,
                ..
            } => {
                validate_id(before_block_id)?;
                validate_id(after_block_id)?;
                if before_block_id == after_block_id
                    || !ratio.is_finite()
                    || *ratio <= 0.0
                    || *ratio >= 1.0
                {
                    return Err(RexError::Invalid);
                }
                Ok(())
            }
        }
    }

    pub(super) fn require_resources(&self, view: &Value) -> Result<(), RexError> {
        match self {
            Self::SetWindowLabel { window_id, .. }
            | Self::CloseWindow { window_id }
            | Self::FocusWindow { window_id } => {
                find_window(view, window_id)?;
            }
            Self::NewSplit { block_id, .. }
            | Self::CloseBlock { block_id }
            | Self::FocusBlock { block_id }
            | Self::ZoomBlock { block_id, .. } => {
                find_block(view, block_id)?;
            }
            Self::MoveWindow {
                window_id,
                before_window_id,
            } => {
                find_window(view, window_id)?;
                if let Some(before) = before_window_id {
                    find_window(view, before)?;
                }
            }
            Self::ResizePane {
                before_block_id,
                after_block_id,
                ..
            } => {
                find_block(view, before_block_id)?;
                find_block(view, after_block_id)?;
                // Two blocks in different windows/layers cannot bound a pane.
                if !same_layer(view, before_block_id, after_block_id) {
                    return Err(RexError::Invalid);
                }
            }
            Self::NewWindow { .. } | Self::SetLabel { .. } => {}
        }
        Ok(())
    }
}

pub(super) fn validate_id(id: &str) -> Result<(), RexError> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(RexError::Invalid)
    }
}

/// Checks labels before forwarding them to Rex.
///
/// # Errors
/// Returns [`RexError::Invalid`] for overlong labels or control characters.
pub fn validate_label(label: Option<&str>) -> Result<(), RexError> {
    if label.is_some_and(|label| label.chars().count() > 128 || label.chars().any(char::is_control))
    {
        Err(RexError::Invalid)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn actions_reject_arbitrary_rpc_and_invalid_values() {
        assert!(
            serde_json::from_value::<WorkspaceAction>(json!({"type":"own_block","block_id":"b"}))
                .is_err()
        );
        assert!(
            serde_json::from_value::<WorkspaceAction>(json!({"type":"new_window","layout":{}}))
                .is_err()
        );
        assert!(validate_label(Some(&"x".repeat(129))).is_err());
        assert!(validate_label(Some("secret\nlabel")).is_err());
        let action = WorkspaceAction::ResizePane {
            before_block_id: "b".into(),
            after_block_id: "c".into(),
            direction: Direction::Horizontal,
            ratio: f64::NAN,
        };
        assert!(action.validate().is_err());
    }

    #[test]
    fn an_action_may_only_name_resources_in_the_view() {
        let view = json!({"windows":[{"window_id":"w","layers":[]}]});
        let focus = |window_id: &str| WorkspaceAction::FocusWindow {
            window_id: window_id.into(),
        };
        assert!(focus("w").require_resources(&view).is_ok());
        assert!(
            focus("other-session-window")
                .require_resources(&view)
                .is_err()
        );
    }
}
