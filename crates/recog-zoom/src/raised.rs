//! The speaker by the order of the tiles, for a Zoom that does not word the speaker mark.
//!
//! Since Zoom Workplace 7.2.5 a tile's description carries `active speaker` only while
//! VoiceOver is on (`docs/zoom-app.md`, "How the tree is read"). The speaker's tile is
//! still raised above the others, which makes it the last one in the tree. The order
//! of a first look says nothing, since some tile is always last, so only a tile seen
//! moving there counts.

/// The tile last seen being raised above the others.
#[derive(Debug, Clone, Default)]
pub(crate) struct RaisedTile {
    order: Vec<Option<String>>,
    raised: Option<String>,
}

impl RaisedTile {
    /// Take the names of the tiles on screen in tree order, `None` for a tile that
    /// names nobody.
    pub(crate) fn observe(&mut self, order: Vec<Option<String>>) {
        let Some(last) = order.last().cloned() else {
            // The tiles are out of reach for a moment, as with the window on another Space.
            return;
        };
        if same_tiles(&order, &self.order) {
            if self.order.last() != Some(&last) {
                self.raised = last;
            }
        } else if self.raised != last {
            // A tile that came or went reorders the rest without anyone speaking.
            self.raised = None;
        }
        self.order = order;
    }

    pub(crate) fn name(&self) -> Option<&str> {
        self.raised.as_deref()
    }
}

fn same_tiles(left: &[Option<String>], right: &[Option<String>]) -> bool {
    let sorted = |order: &[Option<String>]| {
        let mut names = order.to_vec();
        names.sort();
        names
    };
    sorted(left) == sorted(right)
}
