//! From the slots of calls to the loudspeaker and to files.
//!
//! This is the only place where traffic becomes sound, and it asks [`verdict`] about every
//! slot before it does. What is encrypted is played only if the user asked for it, as noise, and is never written
//! to a file.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::clock::Local;
use super::follow::{Policy, group};
use super::live::Report;
use super::policy::{Verdict, verdict};
use super::select::{Candidate, select};
use crate::audio::play::{self, Player};
use crate::audio::record::{self, About, Frames, Recording};
use crate::decode::call::{Call, CallId};
use crate::decode::carrier::Heard;
use crate::decode::session::{CarrierKey, Session, SlotUse};
use crate::error::{Result, TetraEarError};
use crate::lower_mac::Bits;
use crate::lower_mac::channels::Usage;
use crate::lower_mac::downlink::Channel;
use crate::voice::program::{self, Source, SpeechDecoder};
use crate::voice::slots::{Frame, Slot, SlotDecoder};

/// So many calls are decoded at once. A large site has about 30 traffic slots.
const MOST_VOICES: usize = 32;

/// Encrypted speech decodes to noise near full scale. It is played at a quarter of that.
const NOISE_DIVISOR: i16 = 4;

/// A speech decoder that did not work is tried again after this time. The user may have installed it.
const AGAIN_AFTER: Duration = Duration::from_secs(10);

/// The file of the speech decoder: what `TETRA_SPEECH` names, or `tetra-speech` among the app's files.
#[must_use]
pub fn program() -> Option<PathBuf> {
    let named = std::env::var_os("TETRA_SPEECH").filter(|path| !path.is_empty());
    named.map(PathBuf::from).or_else(|| {
        let dir = crate::store::log::data_dir().ok()?;
        Some(dir.join(program::NAME))
    })
}

/// Keeps a speech decoder ready for the next call, and knows if there is none.
#[derive(Debug)]
struct Bench {
    source: Source,
    spare: Option<Box<dyn SpeechDecoder>>,
    fault: Option<String>,
    again_at: Duration,
}

impl Bench {
    fn look(&mut self, at: Duration, out: &mut Vec<Report>) {
        if self.spare.is_some() || (self.fault.is_some() && at < self.again_at) {
            return;
        }
        match self.source.start() {
            Ok(decoder) => {
                self.spare = Some(decoder);
                if self.fault.take().is_some() {
                    out.push(Report::Decoder(None));
                }
            }
            Err(error) => self.failed(at, &error, out),
        }
    }

    fn failed(&mut self, at: Duration, error: &TetraEarError, out: &mut Vec<Report>) {
        let why = match error {
            TetraEarError::Voice(why) => why.clone(),
            other => other.to_string(),
        };
        self.again_at = at + AGAIN_AFTER;
        if self.fault.as_ref() != Some(&why) {
            out.push(Report::Decoder(Some(why.clone())));
        }
        self.fault = Some(why);
    }

    fn take(&mut self, at: Duration, out: &mut Vec<Report>) -> Option<Box<dyn SpeechDecoder>> {
        self.look(at, out);
        self.spare.take()
    }
}

/// Decoding of one call.
#[derive(Debug)]
struct Voice {
    call: CallId,
    decoder: SlotDecoder,
    /// When a good frame last came.
    last_speech: Duration,
    recording: Option<Recording>,
}

/// Decodes the calls that may be heard, plays one of them and records what is wanted.
#[derive(Debug)]
pub struct Speech {
    bench: Bench,
    voices: Vec<Voice>,
    heard: Option<CallId>,
    player: Option<Player>,
    /// Only its calls are heard.
    network: Option<(u16, u16)>,
    output: play::State,
    record: Option<record::Settings>,
    /// When the capture began. `None` if it is a recording, which was made who knows when.
    started: Option<SystemTime>,
}

impl Speech {
    /// Silent, and records nothing.
    #[must_use]
    pub const fn new(source: Source) -> Self {
        Self {
            bench: Bench {
                source,
                spare: None,
                fault: None,
                again_at: Duration::ZERO,
            },
            voices: Vec::new(),
            heard: None,
            player: None,
            network: None,
            output: play::State::Idle,
            record: None,
            started: None,
        }
    }

    /// The capture begins now.
    pub fn starts_now(&mut self) {
        self.started = Some(SystemTime::now());
    }

    /// Plays from now on, or no more.
    ///
    /// # Errors
    ///
    /// If there can be no thread for it.
    pub fn play(&mut self, settings: Option<play::Settings>) -> Result<()> {
        let Some(settings) = settings else {
            self.player = None;
            return Ok(());
        };
        if let Some(player) = &mut self.player {
            let same = play::Settings {
                volume: settings.volume,
                ..player.settings().clone()
            };
            if same == settings {
                player.set_volume(settings.volume);
                return Ok(());
            }
        }
        self.player = Some(Player::start(settings)?);
        Ok(())
    }

    /// Records from now on, or no more.
    pub fn record(&mut self, settings: Option<record::Settings>, out: &mut Vec<Report>) {
        if settings != self.record {
            for voice in &mut self.voices {
                finish(voice.recording.take(), out);
            }
            self.record = settings;
        }
    }

    /// Only calls of this network are heard from now on, or of any.
    pub const fn only(&mut self, network: Option<(u16, u16)>) {
        self.network = network;
    }

    /// The call that is heard.
    #[must_use]
    pub const fn heard(&self) -> Option<CallId> {
        self.heard
    }

    /// Waits for the loudspeaker. For recordings, which come as fast as they can be read.
    pub fn keep_pace(&self) {
        if let Some(player) = &self.player {
            player.wait_for_room();
        }
    }

    /// Waits until everything is played, at the end of a recording.
    pub fn finish_playing(&self) {
        if let Some(player) = &self.player {
            player.finish();
        }
    }

    /// Takes a block, after `session` has taken it.
    pub fn hear(
        &mut self,
        at: Duration,
        session: &Session,
        carrier: CarrierKey,
        heard: &Heard,
        policy: &Policy,
        out: &mut Vec<Report>,
    ) {
        if self.player.is_none() && self.record.is_none() {
            return;
        }
        let block = &heard.decoded.block;
        let soft = match &block.type4_bits {
            Bits::Soft(values) => values.as_slice(),
            Bits::Hard(_) => &[],
        };
        let slot = match heard.decoded.channel {
            Channel::Traffic => Slot::Full(soft),
            Channel::HalfTraffic => Slot::Half(soft),
            Channel::Stch if block.blk_num == 2 => Slot::Missing,
            _ => return,
        };
        let used = session.slot(carrier, heard.time.slot_number);
        let SlotUse::Traffic {
            marker,
            call: Some(id),
        } = used
        else {
            return;
        };
        // A new marker is believed the second time. Until then this is nobody's.
        if !heard.time_known || heard.usage() != Some(Usage::Traffic(marker)) {
            return;
        }
        let Some(call) = session.calls().find(|call| call.id == id) else {
            return;
        };
        let verdict = verdict_in(session, call);
        if !self.may_be_heard(verdict, policy) {
            self.silence(id, out);
            return;
        }
        // Speech takes one slot. More are for data.
        if call.place.is_none_or(|place| place.slots.count_ones() != 1) {
            return;
        }
        let index = match self.voices.iter().position(|voice| voice.call == id) {
            Some(index) => index,
            None if self.voices.len() < MOST_VOICES => {
                let Some(decoder) = self.bench.take(at, out) else {
                    return;
                };
                self.voices.push(Voice {
                    call: id,
                    decoder: SlotDecoder::new(decoder),
                    last_speech: at,
                    recording: None,
                });
                self.voices.len() - 1
            }
            None => return,
        };
        let voice = &mut self.voices[index];
        if !verdict.is_clear() {
            finish(voice.recording.take(), out);
        }
        let mut sound = match voice.decoder.decode(slot) {
            Ok(sound) => sound,
            Err(error) => {
                // The next slot gets the spare one. If there is none, there is something wrong with all.
                if self.bench.spare.is_none() {
                    self.bench.failed(at, &error, out);
                }
                self.silence(id, out);
                return;
            }
        };
        if sound.frames.contains(&Frame::Good) {
            voice.last_speech = at;
        }
        self.choose(at, session, policy, out);
        if self.heard == Some(id)
            && let Some(player) = &self.player
        {
            if !verdict.is_clear() {
                sound.pcm.iter_mut().for_each(|s| *s /= NOISE_DIVISOR);
            }
            player.push(&sound.pcm);
        }
        if verdict.is_clear()
            && let Err(error) = self.write(at, index, call, &sound.pcm, count(sound.frames), out)
        {
            self.give_up(&error.to_string(), out);
        }
    }

    /// Looks after calls that ended. To be called now and then.
    pub fn tick(
        &mut self,
        at: Duration,
        session: &Session,
        policy: &Policy,
        out: &mut Vec<Report>,
    ) {
        let mut index = 0;
        while index < self.voices.len() {
            let id = self.voices[index].call;
            let call = session.calls().find(|call| call.id == id);
            match call.map(|call| self.may_be_heard(verdict_in(session, call), policy)) {
                Some(true) => index += 1,
                Some(false) => self.silence(id, out),
                None => {
                    let voice = self.voices.remove(index);
                    finish(voice.recording, out);
                }
            }
        }
        if self.player.is_some() || self.record.is_some() {
            self.bench.look(at, out);
            self.choose(at, session, policy, out);
        } else if self.heard.take().is_some() {
            // Sound and recording were switched off.
            out.push(Report::Hearing(None));
        }
        let output = self.player.as_ref().map(Player::state).unwrap_or_default();
        if output != self.output {
            self.output = output.clone();
            out.push(Report::Output(output));
        }
    }

    /// Noise is of use only to somebody who listens.
    const fn may_be_heard(&self, verdict: Verdict, policy: &Policy) -> bool {
        verdict.may_be_heard(policy.clear_only || self.player.is_none())
    }

    /// A call turned out to be none that may be heard.
    fn silence(&mut self, id: CallId, out: &mut Vec<Report>) {
        if let Some(index) = self.voices.iter().position(|voice| voice.call == id) {
            let voice = self.voices.remove(index);
            finish(voice.recording, out);
        }
        if self.heard == Some(id) {
            self.heard = None;
            if let Some(player) = &self.player {
                player.cut();
            }
            out.push(Report::Hearing(None));
        }
    }

    fn choose(&mut self, at: Duration, session: &Session, policy: &Policy, out: &mut Vec<Report>) {
        let candidates: Vec<_> = session
            .calls()
            // Without a decoder, those that have none are not heard.
            .filter(|call| {
                self.bench.fault.is_none() || self.voices.iter().any(|v| v.call == call.id)
            })
            .filter(|call| {
                self.network
                    .is_none_or(|network| call.cell.network() == network)
            })
            .map(|call| {
                let voice = self.voices.iter().find(|voice| voice.call == call.id);
                Candidate {
                    call,
                    verdict: verdict_in(session, call),
                    last_speech: voice.map_or(call.since, |voice| voice.last_speech),
                }
            })
            .collect();
        let policy = Policy {
            clear_only: policy.clear_only || self.player.is_none(),
            ..policy.clone()
        };
        let chosen = select(at, &candidates, self.heard, &policy);
        if chosen != self.heard {
            if let Some(player) = &self.player {
                player.end();
            }
            self.heard = chosen;
            out.push(Report::Hearing(chosen));
        }
    }

    fn write(
        &mut self,
        at: Duration,
        index: usize,
        call: &Call,
        pcm: &[i16],
        frames: Frames,
        out: &mut Vec<Report>,
    ) -> Result<()> {
        let Some(settings) = &self.record else {
            return Ok(());
        };
        if !settings.every_call && self.heard != Some(call.id) {
            return Ok(());
        }
        let open = self.voices.iter().filter(|v| v.recording.is_some()).count();
        let voice = &mut self.voices[index];
        let to = call.to.and_then(|to| to.ssi());
        let called = to.filter(|_| call.is_group() == Some(false));
        let caller = call.caller.map(|caller| caller.ssi);
        let recording = match &mut voice.recording {
            Some(recording) => recording,
            None if open >= settings.at_once => return Ok(()),
            none => {
                let (stamp, started) = stamp(self.started, at);
                let about = About {
                    started,
                    mcc: call.cell.mcc,
                    mnc: call.cell.mnc,
                    colour_code: call.cell.colour_code,
                    frequency_hz: call.place.and_then(|p| p.hz).map(|hz| hz.round() as u64),
                    timeslot: call.place.map_or(0, |place| place.first_slot()),
                    group: group(call),
                    called,
                    caller,
                    ..About::default()
                };
                none.insert(Recording::create(settings, &stamp, about)?)
            }
        };
        recording.learn(group(call), called, caller);
        if call.talker.is_some() || recording.is_new() {
            recording.talker(call.talker.map(|talker| talker.ssi));
        }
        if let Err(error) = recording.write(pcm, frames) {
            // What is there is still good.
            finish(voice.recording.take(), out);
            return Err(error);
        }
        Ok(())
    }

    fn give_up(&mut self, why: &str, out: &mut Vec<Report>) {
        self.record = None;
        for voice in &mut self.voices {
            finish(voice.recording.take(), out);
        }
        out.push(Report::RecordingStopped(why.to_owned()));
    }
}

fn verdict_in(session: &Session, call: &Call) -> Verdict {
    let cell = session.cells().find(|cell| cell.identity == call.cell);
    verdict(call, cell)
}

fn count(frames: [Frame; 2]) -> Frames {
    let of = |kind| frames.iter().filter(|frame| **frame == kind).count() as u64;
    Frames {
        good: of(Frame::Good),
        bad: of(Frame::Bad),
        lost: of(Frame::Lost),
    }
}

/// The time for the name of a file, and for its description.
fn stamp(started: Option<SystemTime>, at: Duration) -> (String, String) {
    let Some(started) = started else {
        let at = at.as_secs();
        let (h, m, s) = (at / 3_600, at / 60 % 60, at % 60);
        return (
            format!("{h:02}{m:02}{s:02}"),
            format!("{h:02}:{m:02}:{s:02}"),
        );
    };
    let Local {
        date: (year, month, day),
        time: (h, m, s),
    } = Local::at(started + at);
    (
        format!("{year:04}-{month:02}-{day:02}_{h:02}{m:02}{s:02}"),
        format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}"),
    )
}

fn finish(recording: Option<Recording>, out: &mut Vec<Report>) {
    match recording.map(Recording::finish) {
        Some(Ok(Some((path, length)))) => out.push(Report::Recorded { path, length }),
        Some(Err(error)) => out.push(Report::RecordingStopped(error.to_string())),
        Some(Ok(None)) | None => {}
    }
}
