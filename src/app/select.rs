//! Which call is heard. At most one is.

use std::time::Duration;

use super::follow::{Policy, group};
use super::policy::Verdict;
use crate::decode::call::{Call, CallId, Reception};

/// A call whose talker has been silent for this long makes room for another.
pub const PATIENCE: Duration = Duration::from_secs(3);

/// A call to choose from.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    /// The call.
    pub call: &'a Call,
    /// Whether it may be heard.
    pub verdict: Verdict,
    /// When speech last came from it. The beginning of the call if there was none yet.
    pub last_speech: Duration,
}

/// Chooses at the time `now`: a call of the held group, then the one that is being heard as long as
/// somebody talks, then the newest in which somebody does. Words come before noise. The order of `candidates` does not matter.
#[must_use]
pub fn select(
    now: Duration,
    candidates: &[Candidate<'_>],
    current: Option<CallId>,
    policy: &Policy,
) -> Option<CallId> {
    let can_be_heard = |one: &&Candidate<'_>| {
        let place = one.call.place;
        one.verdict.may_be_heard(policy.clear_only)
            && policy.groups.allows(group(one.call))
            && place.is_some_and(|place| place.reception == Reception::Within)
    };
    let rank = |one: &&Candidate<'_>| {
        let is_held = policy.hold.is_some() && group(one.call) == policy.hold;
        let is_talking = now.saturating_sub(one.last_speech) < PATIENCE;
        let is_clear = one.verdict.is_clear();
        let is_current = Some(one.call.id) == current;
        (
            is_held,
            is_talking,
            is_clear,
            is_current,
            one.call.since,
            one.call.id,
        )
    };
    candidates
        .iter()
        .filter(can_be_heard)
        .max_by_key(rank)
        .map(|one| one.call.id)
}
