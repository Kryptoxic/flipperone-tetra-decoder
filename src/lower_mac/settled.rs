//! A value that is told again and again, and now and then wrongly.

/// What has been heard, and whether the last word contradicts it.
///
/// A block check lets one wrong block in 65 536 through, and a stronger neighbour may be heard for a
/// moment. So a single different value is only counted. Two in a row that agree are believed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled<T> {
    value: Option<T>,
    doubt: Option<T>,
    disagreements: u32,
}

impl<T> Default for Settled<T> {
    fn default() -> Self {
        Self {
            value: None,
            doubt: None,
            disagreements: 0,
        }
    }
}

impl<T: PartialEq + Clone> Settled<T> {
    /// Takes in a value that was heard. Returns whether that changed what is believed.
    pub fn observe(&mut self, seen: T) -> bool {
        if self.value.as_ref() == Some(&seen) {
            self.doubt = None;
            return false;
        }
        if self.value.is_some() {
            self.disagreements = self.disagreements.saturating_add(1);
            if self.doubt.as_ref() != Some(&seen) {
                self.doubt = Some(seen);
                return false;
            }
        }
        self.settle(seen);
        true
    }

    /// Believes `value` from now on, whatever was heard.
    pub fn settle(&mut self, value: T) {
        self.value = Some(value);
        self.doubt = None;
    }

    /// What is believed.
    #[must_use]
    pub const fn get(&self) -> Option<&T> {
        self.value.as_ref()
    }

    /// How often something else was heard than what was believed.
    #[must_use]
    pub const fn disagreements(&self) -> u32 {
        self.disagreements
    }

    /// Forgets the value, but not the count.
    pub fn forget(&mut self) {
        self.value = None;
        self.doubt = None;
    }
}
