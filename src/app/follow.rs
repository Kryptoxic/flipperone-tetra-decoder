// The rules are ported from Rust-TETRA-Decoder 12780f6, src/app/trunk.rs.
//! Which call to follow, and where to tune.
//!
//! Every carrier in the capture is decoded at once, so most calls need nothing. The radio only moves
//! when a carrier of the cell lies outside, and then to a place where both it and the main carrier
//! are received if there is one. Only if the user allows it does the radio leave the main carrier, for the group they
//! hold or for any clear call. Nothing else in the cell is heard while it is away.

use crate::decode::call::{Call, CallId, Protection, is_same_carrier};
use crate::store::settings::Chase;

/// Half the distance between two carriers, in Hz.
pub const HALF_CHANNEL_HZ: u64 = 12_500;

/// Carriers are kept at least this far from the centre of a capture, where many receivers have
/// a spike of their own, and from each other's mirror image across it, where imperfect balance
/// of I and Q puts a faint copy.
pub const CENTRE_CLEARANCE_HZ: u64 = 30_000;

/// The centre for a single carrier is this far beside it.
const BESIDE_HZ: u64 = 31_250;

/// Most traffic carriers remembered at once. Large sites have about eight. The bound only matters
/// if misread allocations pile up.
pub const MOST_CARRIERS: usize = 8;

/// Which groups the user wants to hear.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum GroupFilter {
    /// Every call.
    #[default]
    All,
    /// These and nothing else. A call whose group is not known is none of them.
    Allow(Vec<u32>),
    /// All but these.
    Block(Vec<u32>),
}

impl GroupFilter {
    /// Whether a call to `group` is wanted.
    #[must_use]
    pub fn allows(&self, group: Option<u32>) -> bool {
        match self {
            Self::All => true,
            Self::Allow(list) => group.is_some_and(|group| list.contains(&group)),
            Self::Block(list) => group.is_none_or(|group| !list.contains(&group)),
        }
    }
}

/// What the user wants to follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Only calls that are known to be clear. Otherwise encrypted ones are followed and played too, as
    /// the noise that they are.
    pub clear_only: bool,
    /// Which groups.
    pub groups: GroupFilter,
    /// This group comes before all others.
    pub hold: Option<u32>,
    /// Move the radio so that more carriers of the cell are received together.
    pub share: bool,
    /// For whom to leave the main carrier, if a call cannot be received together with it.
    pub chase: Chase,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            clear_only: true,
            groups: GroupFilter::All,
            hold: None,
            share: true,
            chase: Chase::Off,
        }
    }
}

/// Why a call is not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// It is encrypted, or not known to be clear.
    NotClear,
    /// The user does not want this group.
    Group,
    /// It has no traffic channel.
    NoChannel,
    /// The cell has not said which band its carriers are in.
    FrequencyUnknown,
}

impl SkipReason {
    /// For the user.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotClear => "not known to be clear",
            Self::Group => "group not wanted",
            Self::NoChannel => "no channel yet",
            Self::FrequencyUnknown => "frequency not known yet",
        }
    }
}

/// The group of a call. `None` as long as it is not known to go to one.
#[must_use]
pub fn group(call: &Call) -> Option<u32> {
    call.to
        .filter(|_| call.is_group() == Some(true))
        .and_then(|to| to.ssi())
}

/// Whether a call can be followed, and at which frequency.
///
/// # Errors
///
/// The reason why not.
pub fn eligibility(call: &Call, policy: &Policy) -> Result<f64, SkipReason> {
    if policy.clear_only && call.protection() != Protection::Clear {
        return Err(SkipReason::NotClear);
    }
    if !policy.groups.allows(group(call)) {
        return Err(SkipReason::Group);
    }
    let place = call.place.ok_or(SkipReason::NoChannel)?;
    place.hz.ok_or(SkipReason::FrequencyUnknown)
}

/// Chooses the call to follow: one of the held group, then the highest priority, then the newest.
/// The order of `calls` does not matter.
#[must_use]
pub fn select<'a>(calls: impl IntoIterator<Item = &'a Call>, policy: &Policy) -> Option<&'a Call> {
    let rank = |call: &Call| {
        let is_held = policy.hold.is_some() && group(call) == policy.hold;
        (is_held, call.priority.unwrap_or(0), call.since, call.id)
    };
    calls
        .into_iter()
        .filter(|call| eligibility(call, policy).is_ok())
        .max_by_key(|call| rank(call))
}

/// Where to tune, and what is received there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunePlan {
    /// The radio's centre, in Hz.
    pub centre_hz: u64,
    /// The carrier it is about, in Hz.
    pub main_hz: u64,
    /// The other carriers, in Hz.
    pub traffic_hz: Vec<u64>,
}

impl TunePlan {
    /// One carrier alone, a little beside the centre.
    #[must_use]
    pub const fn single(hz: u64) -> Self {
        Self {
            centre_hz: hz + BESIDE_HZ,
            main_hz: hz,
            traffic_hz: Vec::new(),
        }
    }
}

/// Decides where to tune so that as many of the cell's carriers as possible are received
/// together with the main one.
#[derive(Debug, Clone)]
pub struct TunePlanner {
    main_hz: u64,
    /// Carriers that calls were sent to, oldest first.
    known_hz: Vec<u64>,
    /// The centre while the main carrier is received.
    home_hz: u64,
    usable_hz: u64,
}

impl TunePlanner {
    /// For a cell whose main carrier is at `main_hz`, and a radio that sees `usable_hz` at once. 0
    /// is for one that cannot be tuned.
    #[must_use]
    pub const fn new(main_hz: u64, usable_hz: u32) -> Self {
        Self {
            main_hz,
            known_hz: Vec::new(),
            home_hz: main_hz + BESIDE_HZ,
            usable_hz: usable_hz as u64,
        }
    }

    /// The carriers known so far, oldest first.
    #[must_use]
    pub fn known_hz(&self) -> &[u64] {
        &self.known_hz
    }

    /// Takes note of the carriers that calls are on now.
    pub fn observe(&mut self, carriers: &[u64]) {
        for &hz in carriers {
            if is_same(hz, self.main_hz) || self.known_hz.iter().any(|&known| is_same(hz, known)) {
                continue;
            }
            if self.known_hz.len() >= MOST_CARRIERS {
                let idle = |known: &u64| !carriers.iter().any(|&hz| is_same(hz, *known));
                let Some(idle) = self.known_hz.iter().position(idle) else {
                    continue;
                };
                self.known_hz.remove(idle);
            }
            self.known_hz.push(hz);
        }
    }

    /// Whether a carrier at `hz` is received cleanly from `centre_hz`.
    #[must_use]
    pub const fn receives(&self, centre_hz: u64, hz: u64) -> bool {
        let distance = centre_hz.abs_diff(hz);
        distance >= CENTRE_CLEARANCE_HZ && distance + HALF_CHANNEL_HZ <= self.usable_hz / 2
    }

    /// The plan for the main carrier and every known one that is received with it.
    #[must_use]
    pub fn home(&self) -> TunePlan {
        let is_seen = |hz: &u64| self.receives(self.home_hz, *hz);
        TunePlan {
            centre_hz: self.home_hz,
            main_hz: self.main_hz,
            traffic_hz: self.known_hz.iter().copied().filter(is_seen).collect(),
        }
    }

    /// The plan for a call at `target_hz`: from home if it can be received there, moving the
    /// radio only if it must, and otherwise by leaving the main carrier.
    pub fn plan_for(&mut self, target_hz: u64) -> TunePlan {
        if is_same(target_hz, self.main_hz) {
            return self.home();
        }
        let Some(centre_hz) = self.shared_centre(target_hz) else {
            return TunePlan::single(target_hz);
        };
        self.home_hz = centre_hz;
        let mut plan = self.home();
        if !plan.traffic_hz.iter().any(|&hz| is_same(hz, target_hz)) {
            plan.traffic_hz.push(target_hz);
        }
        plan
    }

    /// A centre from which the main carrier and `target_hz` are received, and the other known carriers too
    /// if possible. Prefers to stay.
    #[must_use]
    pub fn shared_centre(&self, target_hz: u64) -> Option<u64> {
        let pair = [self.main_hz, target_hz];
        if pair.iter().all(|&hz| self.receives(self.home_hz, hz)) {
            return Some(self.home_hz);
        }
        let all: Vec<u64> = pair.iter().chain(&self.known_hz).copied().collect();
        self.best_centre(&all).or_else(|| self.best_centre(&pair))
    }

    /// The centre nearest the middle of `carriers` from which all of them are received, clear of each
    /// other's mirror images if there is room.
    fn best_centre(&self, carriers: &[u64]) -> Option<u64> {
        const STEP_HZ: u64 = 6_250;
        const STEPS: u64 = 32;
        let middle = u64::midpoint(*carriers.iter().min()?, *carriers.iter().max()?);
        let candidates = || {
            (0..=STEPS)
                .flat_map(|step| {
                    let away = step * STEP_HZ;
                    [middle.saturating_sub(away), middle + away]
                })
                .filter(|&centre| carriers.iter().all(|&hz| self.receives(centre, hz)))
        };
        let clear_of_images = |centre: &u64| {
            carriers.iter().enumerate().all(|(index, &a)| {
                carriers[index + 1..]
                    .iter()
                    .all(|&b| is_same(a, b) || (a + b).abs_diff(2 * centre) >= CENTRE_CLEARANCE_HZ)
            })
        };
        candidates()
            .find(clear_of_images)
            .or_else(|| candidates().next())
    }
}

fn is_same(a: u64, b: u64) -> bool {
    is_same_carrier(a as f64, b as f64)
}

/// Keeps the radio where it is most useful.
#[derive(Debug, Clone)]
pub struct Follower {
    planner: TunePlanner,
    /// The call the main carrier was left for.
    away: Option<CallId>,
    /// Calls that were not there when the radio came.
    in_vain: Vec<CallId>,
    centre_hz: u64,
    /// The radio does not move any more.
    stays: bool,
}

impl Follower {
    /// Starts at the main carrier.
    #[must_use]
    pub fn new(planner: TunePlanner) -> Self {
        Self {
            centre_hz: planner.home().centre_hz,
            away: None,
            in_vain: Vec::new(),
            stays: false,
            planner,
        }
    }

    /// Where the radio should be tuned.
    #[must_use]
    pub const fn centre_hz(&self) -> u64 {
        self.centre_hz
    }

    /// Whether the main carrier is received. If not, nothing is learnt about other calls.
    #[must_use]
    pub const fn is_home(&self) -> bool {
        self.away.is_none()
    }

    /// The call the main carrier was left for.
    #[must_use]
    pub const fn away(&self) -> Option<CallId> {
        self.away
    }

    /// There is nothing at the place it went to. It comes back and does not go there again for this call.
    pub fn give_up(&mut self) {
        self.in_vain.extend(self.away);
    }

    /// Whether the main carrier may be left for this call.
    fn is_chased(&self, call: &Call, policy: &Policy) -> bool {
        let is_held = policy.hold.is_some() && group(call) == policy.hold;
        let is_wanted = match policy.chase {
            Chase::Off => false,
            Chase::Held => is_held,
            // Not for noise, even if that is played.
            Chase::Any => {
                is_held || policy.hold.is_none() && call.protection() == Protection::Clear
            }
        };
        is_wanted && eligibility(call, policy).is_ok() && !self.in_vain.contains(&call.id)
    }

    /// What it knows of the cell's carriers.
    #[must_use]
    pub const fn planner(&self) -> &TunePlanner {
        &self.planner
    }

    /// The radio refused to move and is still at `centre_hz`. It is not asked again.
    pub const fn stay(&mut self, centre_hz: u64) {
        self.centre_hz = centre_hz;
        self.stays = true;
    }

    /// Looks at the calls that are going on. Returns the new centre if the radio has to move.
    pub fn update(&mut self, calls: &[&Call], policy: &Policy) -> Option<u64> {
        let hz_of = |call: &Call| call.place?.hz.map(|hz| hz.round() as u64);
        let placed: Vec<u64> = calls.iter().filter_map(|call| hz_of(call)).collect();
        self.planner.observe(&placed);
        self.in_vain
            .retain(|id| calls.iter().any(|call| call.id == *id));
        if self.planner.usable_hz == 0 || self.stays {
            return None;
        }
        let wanted = self.wanted(calls, &placed, policy, hz_of);
        let moves = wanted != self.centre_hz;
        self.centre_hz = wanted;
        moves.then_some(wanted)
    }

    fn wanted(
        &mut self,
        calls: &[&Call],
        placed: &[u64],
        policy: &Policy,
        hz_of: impl Fn(&Call) -> Option<u64>,
    ) -> u64 {
        let is_held = |call: &Call| policy.hold.is_some() && group(call) == policy.hold;
        if let Some(id) = self.away {
            let call = calls.iter().find(|call| call.id == id);
            // It may turn out later that it cannot be heard.
            let is_worth_it = |call: &Call| self.is_chased(call, policy);
            match call.and_then(|call| hz_of(call).filter(|_| is_worth_it(call))) {
                Some(hz)
                    if !is_same(hz, self.planner.main_hz)
                        && self.planner.shared_centre(hz).is_none() =>
                {
                    return TunePlan::single(hz).centre_hz;
                }
                _ => self.away = None,
            }
        }
        let home = self.planner.home_hz;
        // The held group first. For it the radio may move away from other calls, and for others only if there is nothing
        // to hear here.
        let is_here =
            |hz: u64| is_same(hz, self.planner.main_hz) || self.planner.receives(home, hz);
        let is_quiet = !calls.iter().any(|call| {
            call.protection() == Protection::Clear
                && eligibility(call, policy).is_ok()
                && hz_of(call).is_some_and(is_here)
        });
        let is_first = |call: &&Call| is_held(call) || is_quiet && self.is_chased(call, policy);
        let chosen = select(calls.iter().copied().filter(is_first), policy);
        let may_leave = chosen.is_some_and(|call| self.is_chased(call, policy));
        if let Some((call, hz)) = chosen.and_then(|call| Some((call, hz_of(call)?)))
            && !is_same(hz, self.planner.main_hz)
            && !self.planner.receives(home, hz)
        {
            if policy.share && self.planner.shared_centre(hz).is_some() {
                return self.planner.plan_for(hz).centre_hz;
            }
            if may_leave {
                self.away = Some(call.id);
                return TunePlan::single(hz).centre_hz;
            }
        }
        if policy.share {
            // Otherwise only if everything that is received now stays so.
            for &hz in placed {
                if is_same(hz, self.planner.main_hz) || self.planner.receives(home, hz) {
                    continue;
                }
                let keeps = |centre: u64| {
                    let mut others = placed.iter().chain(&self.planner.known_hz);
                    others.all(|&other| {
                        !self.planner.receives(home, other) || self.planner.receives(centre, other)
                    })
                };
                if self.planner.shared_centre(hz).is_some_and(keeps) {
                    return self.planner.plan_for(hz).centre_hz;
                }
            }
        }
        home
    }
}
