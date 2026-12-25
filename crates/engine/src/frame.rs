//! Where a page in a page meets the picture around it.

use crate::dom::NodeId;
use crate::layout::{Layout, Scrolls};
use std::sync::{Arc, Mutex, PoisonError};

/// The page in a frame as it is to be drawn.
#[derive(Clone)]
pub struct Shot {
    pub layout: Arc<Layout>,
    pub scroll: f32,
    pub scrolls: Scrolls,
    /// The link under the mouse.
    pub hover: Option<NodeId>,
    /// What is selected.
    pub marks: Vec<crate::paint::Mark>,
}

#[derive(Clone, Default)]
pub enum Shown {
    #[default]
    Nothing,
    Local(Arc<Shot>),
    /// Another process draws it; only its place stays free. The page there may
    /// let what is below shine through.
    Remote(u64, bool),
}

/// The place of a frame. The layout and the page inside both have it.
pub struct Surface {
    /// Tells it apart from all other frames of the process.
    pub number: u64,
    shown: Mutex<Shown>,
}

impl std::fmt::Debug for Surface {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "frame {}", self.number)
    }
}

impl Surface {
    pub fn new(number: u64) -> Surface {
        Surface { number, shown: Mutex::default() }
    }

    pub fn show(&self, s: Shown) {
        *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = s;
    }

    pub fn shown(&self) -> Shown {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
