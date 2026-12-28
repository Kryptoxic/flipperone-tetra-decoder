//! Channel coding, clauses 8.2.3 to 8.2.5 and 8.3.1, and the broadcast PDUs that identify a cell.

/// Bits that go into the convolutional code, the four tail bits included.
pub const CODED: usize = 144;
/// Bits on air.
pub const ON_AIR: usize = 216;

/// The four outputs of the mother code for one input bit. `state` holds the four bits before it,
/// the latest in the lowest place.
pub fn mother(bit: u8, state: u8) -> [u8; 4] {
    let d = |n: u8| state >> (n - 1) & 1;
    [
        bit ^ d(1) ^ d(4),
        bit ^ d(2) ^ d(3) ^ d(4),
        bit ^ d(1) ^ d(2) ^ d(4),
        bit ^ d(1) ^ d(3) ^ d(4),
    ]
}

/// Which outputs of the mother code are sent, of each eight, counted from 0: rate 2/3.
pub const KEPT: [usize; 3] = [0, 1, 4];

/// Where bit `i` of the code, from 0, is sent, from 0: the block interleaver (216, 101).
pub fn interleaved(i: usize) -> usize {
    (101 * (i + 1)) % ON_AIR
}

/// Codes and interleaves 140 bits. The tail is added here.
pub fn encode_half_slot(bits: &[u8]) -> Vec<u8> {
    assert_eq!(bits.len(), CODED - 4);
    let mut state = 0;
    let mut all = Vec::with_capacity(4 * CODED);
    for bit in bits.iter().copied().chain([0; 4]) {
        all.extend(mother(bit, state));
        state = (state << 1 | bit) & 15;
    }
    let mut sent = vec![0; ON_AIR];
    let kept = all.chunks(8).flat_map(|eight| KEPT.map(|k| eight[k]));
    for (i, bit) in kept.enumerate() {
        sent[interleaved(i)] = bit;
    }
    sent
}

/// Undoes [`encode_half_slot`] by trying every path, the likeliest first (Viterbi). `soft` is
/// positive for 0. Returns the 140 bits.
pub fn decode_half_slot(soft: &[f32]) -> Vec<u8> {
    assert_eq!(soft.len(), ON_AIR);
    // Nothing is known about the bits that were not sent.
    let mut all = vec![0.0; 4 * CODED];
    for i in 0..ON_AIR {
        all[i / 3 * 8 + KEPT[i % 3]] = soft[interleaved(i)];
    }
    let mut best = [f32::NEG_INFINITY; 16];
    best[0] = 0.0;
    let mut from = Vec::with_capacity(CODED);
    for received in all.chunks(4) {
        let mut next = [f32::NEG_INFINITY; 16];
        let mut choice = [0_u8; 16];
        for state in 0..16_u8 {
            for bit in 0..2 {
                let gain: f32 = mother(bit, state)
                    .iter()
                    .zip(received)
                    .map(|(sent, value)| if *sent == 0 { *value } else { -value })
                    .sum();
                let to = usize::from((state << 1 | bit) & 15);
                let total = best[usize::from(state)] + gain;
                if total > next[to] {
                    next[to] = total;
                    choice[to] = state;
                }
            }
        }
        best = next;
        from.push(choice);
    }
    let mut state = 0_u8;
    let mut bits: Vec<u8> = from
        .iter()
        .rev()
        .map(|choice| {
            let bit = state & 1;
            state = choice[usize::from(state)];
            bit
        })
        .collect();
    bits.reverse();
    bits.truncate(CODED - 4);
    bits
}

/// What a synchronisation burst says about the cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Country, 10 bits.
    pub mcc: u16,
    /// Network, 14 bits.
    pub mnc: u16,
    /// Colour code, 6 bits.
    pub colour: u8,
}

/// The sixteen check bits of clause 8.2.3.3.
pub fn check_bits(bits: &[u8]) -> [u8; 16] {
    let mut register = 0xFFFF_u16;
    for bit in bits {
        let out = (register >> 15) as u8 ^ bit;
        register <<= 1;
        if out == 1 {
            // X^12 + X^5 + 1
            register ^= 0x1021;
        }
    }
    std::array::from_fn(|i| (!register >> (15 - i) & 1) as u8)
}

/// `count` bits of the scrambling sequence of clause 8.2.5.2 for the extended colour code `e`.
fn scrambling(e: &[u8; 30], count: usize) -> Vec<u8> {
    const TAPS: [usize; 14] = [1, 2, 4, 5, 7, 8, 10, 11, 12, 16, 22, 23, 26, 32];
    // p(-31) to p(0).
    let mut p = vec![1, 1];
    p.extend(e.iter().rev());
    for _ in 0..count {
        p.push(TAPS.iter().fold(0, |sum, tap| sum ^ p[p.len() - tap]));
    }
    p.split_off(32)
}

/// Block check, convolutional code, interleaver (K, a) and scrambling of one block.
pub fn encode_block(bits: &[u8], k: usize, a: usize, e: &[u8; 30]) -> Vec<u8> {
    let mut bits = bits.to_vec();
    bits.extend(check_bits(&bits));
    bits.extend([0; 4]);
    assert_eq!(bits.len() * 3 / 2, k);
    let mut state = 0;
    let mut all = Vec::with_capacity(4 * bits.len());
    for bit in bits {
        all.extend(mother(bit, state));
        state = (state << 1 | bit) & 15;
    }
    let mut sent = vec![0; k];
    let kept = all.chunks(8).flat_map(|eight| KEPT.map(|i| eight[i]));
    for (i, bit) in kept.enumerate() {
        sent[(a * (i + 1)) % k] = bit;
    }
    scramble(&sent, e)
}

/// Scrambles, or the other way round.
pub fn scramble(bits: &[u8], e: &[u8; 30]) -> Vec<u8> {
    let sequence = scrambling(e, bits.len());
    bits.iter().zip(sequence).map(|(a, b)| a ^ b).collect()
}

impl Cell {
    /// The extended colour code of clause 8.2.5.2.
    pub fn extended_colour_code(self) -> [u8; 30] {
        let all =
            usize::from(self.mcc) << 20 | usize::from(self.mnc) << 6 | usize::from(self.colour);
        std::array::from_fn(|i| (all >> (29 - i) & 1) as u8)
    }

    /// 124 bits on a half slot: SCH/HD, BNCH or STCH.
    pub fn half_slot(self, bits: &[u8]) -> Vec<u8> {
        encode_block(bits, 216, 101, &self.extended_colour_code())
    }

    /// 268 bits on a full slot: SCH/F.
    pub fn full_slot(self, bits: &[u8]) -> Vec<u8> {
        encode_block(bits, 432, 103, &self.extended_colour_code())
    }

    /// The broadcast block with an ACCESS-ASSIGN PDU, table 21.82: header and two fields.
    pub fn access_assign(self, header: u8, field1: u8, field2: u8) -> Vec<u8> {
        let mut bits = Vec::with_capacity(14);
        put(&mut bits, header.into(), 2);
        put(&mut bits, field1.into(), 6);
        put(&mut bits, field2.into(), 6);
        scramble(&reed_muller(&bits), &self.extended_colour_code())
    }
}

/// Appends the lowest `len` bits of `value`, the highest first.
pub fn put(bits: &mut Vec<u8>, value: usize, len: usize) {
    bits.extend((0..len).rev().map(|i| (value >> i & 1) as u8));
}

/// The right part of the generator matrix of the (30,14) code, equation 8.13.
pub const PARITY: [&str; 14] = [
    "1001101101100000",
    "0010110111100000",
    "1111110000100000",
    "1110000000111100",
    "1001100000111010",
    "0101010000110110",
    "0010110000101110",
    "1111111111011111",
    "1000001100111001",
    "0100001010110101",
    "0010000110101101",
    "0001001001110011",
    "0000100101101011",
    "0000010011100111",
];

/// The (30,14) code of clause 8.2.3.2: the data, then their sixteen parity bits.
pub fn reed_muller(data: &[u8]) -> Vec<u8> {
    assert_eq!(data.len(), PARITY.len());
    let parity = (0..16).map(|column| {
        data.iter().zip(PARITY).fold(0, |sum, (bit, row)| {
            sum ^ (bit & (row.as_bytes()[column] - b'0'))
        })
    });
    data.iter().copied().chain(parity).collect()
}

/// The SYNC PDU of table 21.76 with the D-MLE-SYNC PDU of table 18.17. Timeslot, frame and
/// multiframe count from 1.
pub fn sync_pdu(cell: Cell, timeslot: usize, frame: usize, multiframe: usize) -> Vec<u8> {
    let bits = &mut Vec::with_capacity(60);
    // System code: EN 300 392-2 from V3.1.1 on.
    put(bits, 3, 4);
    put(bits, usize::from(cell.colour), 6);
    put(bits, timeslot - 1, 2);
    put(bits, frame, 5);
    put(bits, multiframe, 6);
    // Sharing mode continuous, no reserved frames, no DTX, no frame 18 extension, reserved bit.
    put(bits, 0, 2 + 3 + 1 + 1 + 1);
    put(bits, usize::from(cell.mcc), 10);
    put(bits, usize::from(cell.mnc), 14);
    // No neighbour cells announced, load unknown, no late entry.
    put(bits, 0, 2 + 2 + 1);
    assert_eq!(bits.len(), 60);
    std::mem::take(bits)
}

/// The 120 bits of the synchronisation block, clause 8.3.1.2. Its colour code is all zeros, so
/// that anyone can read it.
pub fn sync_block(pdu: &[u8]) -> Vec<u8> {
    encode_block(pdu, 120, 11, &[0; 30])
}

/// Where a cell's main carrier is, as SYSINFO says it: 390.2125 MHz is band 3, carrier 3608,
/// offset 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MainCarrier {
    /// Hundreds of MHz.
    pub band: u8,
    /// 25 kHz steps from there.
    pub carrier: u16,
    /// 0, +6.25, -6.25 or +12.5 kHz.
    pub offset: u8,
}

impl MainCarrier {
    /// The channel at `hz`, which must be a multiple of 6.25 kHz.
    pub fn at(hz: u64) -> Self {
        assert!(hz.is_multiple_of(6_250));
        let (steps, rest) = (hz / 25_000, hz % 25_000 / 6_250);
        // 18.75 kHz above one step is 6.25 kHz below the next.
        let (steps, offset) = [(steps, 0), (steps, 1), (steps, 3), (steps + 1, 2)][rest as usize];
        Self {
            band: (steps / 4_000) as u8,
            carrier: (steps % 4_000) as u16,
            offset,
        }
    }
}

/// The SYSINFO PDU of table 21.65 with the D-MLE-SYSINFO PDU of table 18.19.
pub fn sysinfo_pdu(main: MainCarrier, location_area: u16, hyperframe: u16) -> Vec<u8> {
    let bits = &mut Vec::with_capacity(124);
    // Broadcast PDU, SYSINFO.
    put(bits, 0b1000, 4);
    put(bits, main.carrier.into(), 12);
    put(bits, main.band.into(), 4);
    put(bits, main.offset.into(), 2);
    // Duplex spacing 10 MHz, not reversed.
    put(bits, 0, 3 + 1);
    // No secondary control channels, 30 dBm, -105 dBm, -43 dBm, time-out after 720 slots.
    put(bits, 0, 2);
    put(bits, 4, 3);
    put(bits, 4, 4);
    put(bits, 5, 4);
    put(bits, 5, 4);
    // A hyperframe number follows.
    put(bits, 0, 1);
    put(bits, hyperframe.into(), 16);
    // Default access definition, all of it "allowed", "immediate".
    put(bits, 2, 2);
    put(bits, 0, 20);
    // The MLE's part: every subscriber class; registration, system wide services, voice.
    put(bits, location_area.into(), 14);
    put(bits, 0xFFFF, 16);
    put(bits, 0b1100_0110_0000, 12);
    assert_eq!(bits.len(), 124);
    std::mem::take(bits)
}

/// A block that says nothing: the null PDU, 16 bits, of clause 21.4.3.1, and `rest` behind it, which
/// a receiver must not look at.
pub fn null_pdu(rest: &[u8]) -> Vec<u8> {
    // MAC-RESOURCE, no fill bits, not random access, length 2 octets, address type 0.
    let mut bits = Vec::with_capacity(16 + rest.len());
    put(&mut bits, 0b10 << 3, 16);
    bits.extend(rest);
    bits
}
