//! Telling Rex's two kinds of terminal output apart.

use bytes::Bytes;

/// Detect Rex's Ghostty snapshot before exposing any native bytes to xterm.
#[derive(Default)]
pub(super) enum SnapshotMode {
    #[default]
    Detect,
    Prefix(Vec<u8>),
    Ansi,
    Ghostty,
}

impl SnapshotMode {
    pub fn output(&mut self, next: Bytes) -> Option<Bytes> {
        const MAGIC: &[u8] = b"GHOSTSNP";
        match self {
            Self::Ghostty => None,
            Self::Ansi => Some(next),
            Self::Detect | Self::Prefix(_) => {
                let mut prefix = match std::mem::take(self) {
                    Self::Prefix(prefix) => prefix,
                    _ => Vec::new(),
                };
                if prefix.is_empty() && next.len() >= MAGIC.len() {
                    if next.starts_with(MAGIC) {
                        *self = Self::Ghostty;
                        None
                    } else {
                        *self = Self::Ansi;
                        Some(next)
                    }
                } else {
                    prefix.extend_from_slice(&next);
                    if prefix.len() >= MAGIC.len() && prefix.starts_with(MAGIC) {
                        *self = Self::Ghostty;
                        None
                    } else if prefix.len() < MAGIC.len() && MAGIC.starts_with(&prefix) {
                        *self = Self::Prefix(prefix);
                        None
                    } else {
                        *self = Self::Ansi;
                        Some(Bytes::from(prefix))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghostty_magic_is_detected_across_chunks_without_emitting_binary_snapshot_bytes() {
        let mut mode = SnapshotMode::default();
        assert!(mode.output(Bytes::from_static(b"GHO")).is_none());
        assert!(
            mode.output(Bytes::from_static(b"STSNP\0binary snapshot"))
                .is_none()
        );
        assert!(matches!(mode, SnapshotMode::Ghostty));
        assert!(
            mode.output(Bytes::from_static(b"live output is a change notification"))
                .is_none()
        );
        let mut ansi = SnapshotMode::default();
        assert_eq!(
            ansi.output(Bytes::from_static(b"screen")),
            Some(Bytes::from_static(b"screen"))
        );
        assert!(matches!(ansi, SnapshotMode::Ansi));
    }
}
