//! What can happen in a network, as scripts. The tests know what must come out of each, and
//! `tools/iqgen` writes them as recordings.

use super::coding::{Cell, MainCarrier};
use super::messages::{
    Channel, Resource, To, block, call, checked_data, mac_end, mac_frag, mobility, short, udata,
};
use super::network::{Payload, Site};
use super::script::{Script, at};

/// The main carrier, number 3608 in the band of 300 MHz with an offset of 12.5 kHz.
pub const MAIN_HZ: u64 = 390_212_500;
/// The other carrier of the cell, number 3620.
pub const SECOND_HZ: u64 = 390_512_500;
/// The main carrier of the neighbour, number 3630.
pub const NEIGHBOUR_HZ: u64 = 390_762_500;

pub const MAIN: u64 = 3608;
pub const SECOND: u64 = 3620;
const NEIGHBOUR: u64 = 3630;

/// A story with its carriers.
pub struct Story {
    /// What to call it.
    pub name: &'static str,
    /// What happens.
    pub about: &'static str,
    /// How long it is, in slots.
    pub slots: usize,
    /// Who is on the air.
    pub carriers: Vec<Script>,
}

fn cell(colour: u8) -> Cell {
    Cell {
        mcc: 901,
        mnc: 9999,
        colour,
    }
}

fn carrier(colour: u8, main_hz: u64, hz: u64) -> Script {
    let site = Site {
        cell: cell(colour),
        main: MainCarrier::at(main_hz),
        location_area: 99 + u16::from(colour),
        first: 0,
        traffic: [0; 4],
        encrypts: false,
        security: None,
    };
    Script::new(site, hz)
}

/// The main carrier of the first cell, with nothing happening.
pub fn main_carrier() -> Script {
    carrier(1, MAIN_HZ, MAIN_HZ)
}

/// The other carrier of the first cell.
pub fn second_carrier() -> Script {
    carrier(1, MAIN_HZ, SECOND_HZ)
}

/// D-SETUP for a group with its channel, twice as is usual.
pub fn set_up(
    script: &mut Script,
    slot: usize,
    (number, group, from): (u64, u64, u64),
    channel: Channel,
    marker: u8,
) {
    let pdu = Resource::to(To::SsiMarker(group, marker.into()))
        .sent_to(channel)
        .whole(&udata(&call::setup(number, from, false)));
    script.say(slot, std::slice::from_ref(&pdu));
    script.say(slot + 4, &[pdu]);
}

/// A message to a group or radio without a channel.
pub fn tell(script: &mut Script, slot: usize, to: u64, message: &[u8]) {
    script.say(slot, &[Resource::to(To::Ssi(to)).whole(&udata(message))]);
}

/// A group call with three talkers.
pub fn talkers() -> Story {
    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10).marker(at(5, 3, 3), 0);
    tell(&mut main, at(2, 5, 3), 4711, &call::ceased(212));
    tell(&mut main, at(2, 9, 3), 4711, &call::granted(212, 1_234_570));
    tell(&mut main, at(3, 5, 3), 4711, &call::ceased(212));
    // The next one is told that it may talk, and the others who it is.
    let grant = Resource::to(To::Ssi(4711)).whole(&udata(&call::granted(212, 1_234_571)));
    main.say(at(3, 9, 3), std::slice::from_ref(&grant));
    main.say(at(3, 11, 3), &[grant]);
    tell(&mut main, at(5, 1, 3), 4711, &call::release(212, 13));
    tell(&mut main, at(5, 2, 3), 4711, &call::release(212, 13));
    Story {
        name: "talkers",
        about: "a group call with three talkers",
        slots: at(6, 9, 1),
        carriers: vec![main],
    }
}

/// A call that is moved to another carrier.
pub fn moved() -> Story {
    let (mut main, mut second) = (main_carrier(), second_carrier());
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10).marker(at(3, 3, 3), 0);
    let there = Resource::to(To::SsiMarker(4711, 20)).sent_to(Channel::slot(2, SECOND));
    // Too long for half a slot, so it takes both.
    let sdu = udata(&call::granted(212, 1_234_570));
    let (first, rest) = there.first_part(&sdu, 124);
    let last = block(&[mac_end(rest, None)], 124);
    main.put(at(3, 1, 3), Payload::Halves(first, Some(last)));
    second.marker(at(3, 3, 2), 20).marker(at(5, 3, 2), 0);
    second.carry_on(at(3, 3, 2), at(1, 4, 3));
    tell(&mut second, at(5, 1, 2), 4711, &call::release(212, 13));
    Story {
        name: "moved",
        about: "a call that is moved to a second carrier",
        slots: at(6, 9, 1),
        carriers: vec![main, second],
    }
}

/// A call of twelve seconds in which nothing disturbs the speech. For listening to it.
pub fn speech() -> Story {
    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10).marker(at(13, 4, 3), 0);
    tell(&mut main, at(13, 5, 1), 4711, &call::release(212, 13));
    Story {
        name: "speech",
        about: "a call of twelve seconds in which nothing disturbs the speech",
        slots: at(14, 1, 1),
        carriers: vec![main],
    }
}

/// A call that is already going on.
pub fn late() -> Story {
    let mut main = main_carrier();
    main.marker(at(0, 1, 3), 15).marker(at(5, 3, 3), 0);
    tell(
        &mut main,
        at(2, 18, 3),
        4711,
        &call::granted(212, 1_234_570),
    );
    let setup = Resource::to(To::SsiMarker(4711, 15)).sent_to(Channel::slot(3, MAIN));
    main.say(
        at(3, 2, 1),
        &[setup.whole(&udata(&call::setup(212, 1_234_567, false)))],
    );
    tell(&mut main, at(5, 1, 3), 4711, &call::release(212, 13));
    Story {
        name: "late",
        about: "a call that was going on before we came",
        slots: at(6, 9, 1),
        carriers: vec![main],
    }
}

/// The text of [`messages`].
pub const TEXT: &str = "This text is made up, and long enough to need three blocks.";

/// Text in pieces, a status, a location, and a radio that registers.
pub fn messages() -> Story {
    let mut main = main_carrier();
    let accept = mobility::accept(1_234_567, &[mobility::group(4711, true)]);
    tell(&mut main, at(1, 1, 1), 1_234_567, &accept);
    tell(&mut main, at(1, 2, 1), 1_234_567, &mobility::command(1));
    let text = call::short_data(1_234_570, &short::text(5, TEXT));
    let sdu = checked_data(1, &text);
    // The network sends it twice, to make sure.
    for start in [at(1, 5, 1), at(1, 9, 1)] {
        let (first, rest) = Resource::to(To::Ssi(4711)).first_part(&sdu, 268);
        let (middle, last) = mac_frag(rest, 268);
        main.put(start, Payload::Full(first));
        main.put(start + 4, Payload::Full(middle));
        main.say(start + 8, &[mac_end(last, None)]);
    }
    let status = Resource::to(To::Ssi(4711)).whole(&udata(&call::status(1_234_567, 32_770)));
    let place = call::short_data(1_234_567, &short::location(1_258_291, 4_893_355));
    main.say(at(2, 5, 1), &[status]);
    tell(&mut main, at(2, 6, 1), 1_234_570, &place);
    Story {
        name: "messages",
        about: "a text in three pieces, a status, a location and a registration",
        slots: at(3, 9, 1),
        carriers: vec![main],
    }
}

/// Two cells that use the same number for different calls.
pub fn twins() -> Story {
    let mut main = main_carrier();
    let mut other = carrier(2, NEIGHBOUR_HZ, NEIGHBOUR_HZ);
    let calls = [
        (&mut main, 4711, MAIN, 1_234_567),
        (&mut other, 4712, NEIGHBOUR, 1_234_580),
    ];
    for (script, group, number, from) in calls {
        let here = Channel::slot(3, number);
        set_up(script, at(1, 2, 1), (212, group, from), here, 10);
        script.marker(at(1, 4, 3), 10);
    }
    // One ends, the other goes on for a while.
    tell(&mut main, at(3, 1, 3), 4711, &call::release(212, 13));
    main.marker(at(3, 3, 3), 0);
    tell(&mut other, at(4, 1, 3), 4712, &call::release(212, 13));
    other.marker(at(4, 3, 3), 0);
    Story {
        name: "twins",
        about: "two cells that use the same call identifier",
        slots: at(5, 9, 1),
        carriers: vec![main, other],
    }
}

/// A call of which everything is encrypted.
pub fn encrypted() -> Story {
    let mut main = main_carrier();
    // Made-up bits in place of what a cipher would give.
    let noise = |count: usize, seed: usize| -> Vec<u8> {
        (0..count)
            .map(|i| ((i * i + seed * i) / 7 % 2) as u8)
            .collect()
    };
    let hidden = Resource::to(To::SsiMarker(0x12_3456, 12)).encrypted();
    main.say(at(1, 2, 1), &[hidden.clone().whole(&noise(80, 3))]);
    main.marker(at(1, 4, 3), 12).marker(at(4, 3, 3), 0);
    let hidden = Resource::to(To::Ssi(0x12_3456)).encrypted();
    main.say(at(2, 5, 3), &[hidden.whole(&noise(50, 4))]);
    main.say(at(4, 1, 3), &[hidden.whole(&noise(30, 5))]);
    Story {
        name: "encrypted",
        about: "a call that the air interface encrypts",
        slots: at(5, 9, 1),
        carriers: vec![main],
    }
}

/// Four calls at once on the second carrier. It has no control channel, which is on the main one.
pub fn full() -> Story {
    let (mut main, mut second) = (main_carrier(), second_carrier());
    for slot in 1..=4 {
        let number = slot as u64;
        let who = (211 + number, 4710 + number, 1_234_560 + number);
        let marker = 19 + slot as u8;
        let here = Channel::slot(slot, SECOND);
        set_up(&mut main, at(1, 4 * slot - 2, 1), who, here, marker);
        second
            .marker(at(2, 1, slot), marker)
            .marker(at(5, 1, slot), 0);
    }
    Story {
        name: "full",
        about: "four calls at once on one carrier",
        slots: at(6, 9, 1),
        carriers: vec![main, second],
    }
}

/// As [`encrypted`], in a cell that tells what it uses: class 3 in its broadcast, and the algorithm
/// with this KSG number to a radio that registers.
pub fn named_cipher(ksg: u64) -> Story {
    let mut story = encrypted();
    let main = &mut story.carriers[0];
    main.site.encrypts = true;
    // Radios without encryption are allowed, class 3.
    main.site.security = Some(0b0110_0000);
    tell(main, at(1, 11, 1), 1_234_567, &mobility::command(ksg));
    Story {
        name: "cipher",
        about: "an encrypted call in a cell that names its cipher",
        ..story
    }
}

/// A call that the radios encrypt themselves. The network sees everything but the speech.
pub fn end_to_end() -> Story {
    let mut main = main_carrier();
    let pdu = Resource::to(To::SsiMarker(4711, 10))
        .sent_to(Channel::slot(3, MAIN))
        .whole(&udata(&call::setup(212, 1_234_567, true)));
    main.say(at(1, 2, 1), std::slice::from_ref(&pdu));
    main.say(at(1, 3, 1), &[pdu]);
    main.marker(at(1, 4, 3), 10).marker(at(4, 3, 3), 0);
    tell(&mut main, at(4, 1, 3), 4711, &call::release(212, 13));
    Story {
        name: "end-to-end",
        about: "a call that the radios encrypt themselves",
        slots: at(5, 9, 1),
        carriers: vec![main],
    }
}

/// A call whose release does not arrive.
pub fn unreleased() -> Story {
    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10).marker(at(3, 3, 3), 0);
    tell(&mut main, at(3, 1, 3), 4711, &call::release(212, 13));
    main.damage(at(3, 1, 3));
    Story {
        name: "unreleased",
        about: "a call whose release is lost to noise",
        slots: at(5, 9, 1),
        carriers: vec![main],
    }
}

/// A timeslot that the next call gets at once.
pub fn reused() -> Story {
    let mut main = main_carrier();
    let here = Channel::slot(3, MAIN);
    set_up(&mut main, at(1, 2, 1), (212, 4711, 1_234_567), here, 10);
    main.marker(at(1, 4, 3), 10);
    tell(&mut main, at(3, 1, 3), 4711, &call::release(212, 13));
    main.damage(at(3, 1, 3));
    set_up(&mut main, at(3, 2, 1), (213, 4712, 1_234_580), here, 11);
    main.marker(at(3, 3, 3), 11).marker(at(5, 3, 3), 0);
    tell(&mut main, at(5, 1, 3), 4712, &call::release(213, 13));
    Story {
        name: "reused",
        about: "a timeslot that is given to the next call at once",
        slots: at(6, 9, 1),
        carriers: vec![main],
    }
}

/// All of them.
pub fn all() -> Vec<Story> {
    vec![
        talkers(),
        moved(),
        late(),
        messages(),
        twins(),
        full(),
        encrypted(),
        named_cipher(1),
        end_to_end(),
        unreleased(),
        reused(),
        speech(),
    ]
}

/// A whole block with one PDU, for tests that send something of their own.
pub fn alone(pdu: Vec<u8>) -> Payload {
    Payload::Full(block(&[pdu], 268))
}
