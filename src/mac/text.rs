//! Text as it is sent in short messages: EN 300 392-2 clause 29.5.4.

use super::bits::octets;

/// Text, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Text {
    /// Readable. Characters that would control a terminal are replaced.
    Plain(String),
    /// Written in an alphabet that is not known here. The number is that of table 29.29.
    Unknown {
        /// Which alphabet.
        coding: u8,
        /// What was sent.
        octets: Vec<u8>,
    },
}

/// Reads text in one of the alphabets of table 29.29. Bits after the last whole octet, or the last
/// whole character, are left out.
#[must_use]
pub fn read(coding: u8, bits: &[u8]) -> Text {
    let octets = octets(bits);
    let text = match coding {
        0 => gsm(&octets),
        1 => octets.iter().map(|&octet| char::from(octet)).collect(),
        2..=13 => {
            let upper: Vec<char> = LATIN[usize::from(coding) - 2].chars().collect();
            octets
                .iter()
                .map(|&octet| match octet {
                    0xA0.. => upper.get(usize::from(octet) - 0xA0).copied(),
                    _ => Some(char::from(octet)),
                })
                .map(|found| found.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        26 => {
            let units = octets
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_be_bytes(pair));
            char::decode_utf16(units)
                .map(|found| found.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect()
        }
        _ => return Text::Unknown { coding, octets },
    };
    Text::Plain(harmless(&text))
}

/// Line ends stay. All other control characters go, and so do the marks that turn the direction of
/// writing around: a message must not be able to change how the lines around it look.
fn harmless(text: &str) -> String {
    let harmful = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    text.replace("\r\n", "\n")
        .trim_end_matches(['\r', '\0'])
        .replace('\r', "\n")
        .replace(harmful, "\u{FFFD}")
}

/// Seven bits for each character, packed into octets from the lowest bit: tables 29.31 to 29.34.
fn gsm(octets: &[u8]) -> String {
    let mut text = String::new();
    let mut escaped = false;
    let (mut held, mut count) = (0_u32, 0);
    for &octet in octets {
        held |= u32::from(octet) << count;
        count += 8;
        while count >= 7 {
            let code = (held & 0x7F) as usize;
            held >>= 7;
            count -= 7;
            if std::mem::take(&mut escaped) {
                // ETSI TS 100 900 clause 6.2.1.1. An unknown one is shown as the plain character.
                let extended = GSM_EXTENSION.iter().find(|(name, _)| *name == code);
                text.push(extended.map_or_else(|| basic(code), |&(_, c)| c));
            } else if code == ESCAPE {
                escaped = true;
            } else {
                text.push(basic(code));
            }
        }
    }
    // Seven zeros that fill the last octet look like an "@": note 1 of table 29.33.
    if octets.len().is_multiple_of(7) && octets.last().is_some_and(|&last| last < 2) {
        text.pop();
    }
    text
}

fn basic(code: usize) -> char {
    GSM.chars().nth(code).unwrap_or(char::REPLACEMENT_CHARACTER)
}

const ESCAPE: usize = 0x1B;

/// Table 29.39.
const GSM: &str = "@£$¥èéùìòÇ\nØø\rÅåΔ_ΦΓΛΩΠΨΣΘΞ\u{1B}ÆæßÉ !\"#¤%&'()*+,-./0123456789:;<=>?\
    ¡ABCDEFGHIJKLMNOPQRSTUVWXYZÄÖÑÜ§¿abcdefghijklmnopqrstuvwxyzäöñüà";

const GSM_EXTENSION: [(usize, char); 9] = [
    (0x14, '^'),
    (0x28, '{'),
    (0x29, '}'),
    (0x2F, '\\'),
    (0x3C, '['),
    (0x3D, '~'),
    (0x3E, ']'),
    (0x40, '|'),
    (0x65, '€'),
];

/// The characters 0xA0 to 0xFF of ISO 8859, parts 2 to 10 and 13 to 15, which are the codings 2 to
/// 13. U+FFFD where a part defines none.
const LATIN: [&str; 12] = [
    // Part 2.
    "\u{A0}Ą˘Ł¤ĽŚ§¨ŠŞŤŹ\u{AD}ŽŻ\
     °ą˛ł´ľśˇ¸šşťź˝žż\
     ŔÁÂĂÄĹĆÇČÉĘËĚÍÎĎ\
     ĐŃŇÓÔŐÖ×ŘŮÚŰÜÝŢß\
     ŕáâăäĺćçčéęëěíîď\
     đńňóôőö÷řůúűüýţ˙",
    // Part 3.
    "\u{A0}Ħ˘£¤\u{FFFD}Ĥ§¨İŞĞĴ\u{AD}\u{FFFD}Ż\
     °ħ²³´µĥ·¸ışğĵ½\u{FFFD}ż\
     ÀÁÂ\u{FFFD}ÄĊĈÇÈÉÊËÌÍÎÏ\
     \u{FFFD}ÑÒÓÔĠÖ×ĜÙÚÛÜŬŜß\
     àáâ\u{FFFD}äċĉçèéêëìíîï\
     \u{FFFD}ñòóôġö÷ĝùúûüŭŝ˙",
    // Part 4.
    "\u{A0}ĄĸŖ¤ĨĻ§¨ŠĒĢŦ\u{AD}Ž¯\
     °ą˛ŗ´ĩļˇ¸šēģŧŊžŋ\
     ĀÁÂÃÄÅÆĮČÉĘËĖÍÎĪ\
     ĐŅŌĶÔÕÖ×ØŲÚÛÜŨŪß\
     āáâãäåæįčéęëėíîī\
     đņōķôõö÷øųúûüũū˙",
    // Part 5.
    "\u{A0}ЁЂЃЄЅІЇЈЉЊЋЌ\u{AD}ЎЏ\
     АБВГДЕЖЗИЙКЛМНОП\
     РСТУФХЦЧШЩЪЫЬЭЮЯ\
     абвгдежзийклмноп\
     рстуфхцчшщъыьэюя\
     №ёђѓєѕіїјљњћќ§ўџ",
    // Part 6.
    "\u{A0}\u{FFFD}\u{FFFD}\u{FFFD}¤\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{60C}\u{AD}\u{FFFD}\u{FFFD}\
     \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{61B}\u{FFFD}\u{FFFD}\u{FFFD}\u{61F}\
     \u{FFFD}\u{621}\u{622}\u{623}\u{624}\u{625}\u{626}\u{627}\u{628}\u{629}\u{62A}\u{62B}\u{62C}\u{62D}\u{62E}\u{62F}\
     \u{630}\u{631}\u{632}\u{633}\u{634}\u{635}\u{636}\u{637}\u{638}\u{639}\u{63A}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\
     \u{640}\u{641}\u{642}\u{643}\u{644}\u{645}\u{646}\u{647}\u{648}\u{649}\u{64A}\u{64B}\u{64C}\u{64D}\u{64E}\u{64F}\
     \u{650}\u{651}\u{652}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}",
    // Part 7.
    "\u{A0}‘’£€₯¦§¨©ͺ«¬\u{AD}\u{FFFD}―\
     °±²³΄΅Ά·ΈΉΊ»Ό½ΎΏ\
     ΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟ\
     ΠΡ\u{FFFD}ΣΤΥΦΧΨΩΪΫάέήί\
     ΰαβγδεζηθικλμνξο\
     πρςστυφχψωϊϋόύώ\u{FFFD}",
    // Part 8.
    "\u{A0}\u{FFFD}¢£¤¥¦§¨©×«¬\u{AD}®¯\
     °±²³´µ¶·¸¹÷»¼½¾\u{FFFD}\
     \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\
     \u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}‗\
     \u{5D0}\u{5D1}\u{5D2}\u{5D3}\u{5D4}\u{5D5}\u{5D6}\u{5D7}\u{5D8}\u{5D9}\u{5DA}\u{5DB}\u{5DC}\u{5DD}\u{5DE}\u{5DF}\
     \u{5E0}\u{5E1}\u{5E2}\u{5E3}\u{5E4}\u{5E5}\u{5E6}\u{5E7}\u{5E8}\u{5E9}\u{5EA}\u{FFFD}\u{FFFD}\u{200E}\u{200F}\u{FFFD}",
    // Part 9.
    "\u{A0}¡¢£¤¥¦§¨©ª«¬\u{AD}®¯\
     °±²³´µ¶·¸¹º»¼½¾¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ĞÑÒÓÔÕÖ×ØÙÚÛÜİŞß\
     àáâãäåæçèéêëìíîï\
     ğñòóôõö÷øùúûüışÿ",
    // Part 10.
    "\u{A0}ĄĒĢĪĨĶ§ĻĐŠŦŽ\u{AD}ŪŊ\
     °ąēģīĩķ·ļđšŧž―ūŋ\
     ĀÁÂÃÄÅÆĮČÉĘËĖÍÎÏ\
     ÐŅŌÓÔÕÖŨØŲÚÛÜÝÞß\
     āáâãäåæįčéęëėíîï\
     ðņōóôõöũøųúûüýþĸ",
    // Part 13.
    "\u{A0}”¢£¤„¦§Ø©Ŗ«¬\u{AD}®Æ\
     °±²³“µ¶·ø¹ŗ»¼½¾æ\
     ĄĮĀĆÄÅĘĒČÉŹĖĢĶĪĻ\
     ŠŃŅÓŌÕÖ×ŲŁŚŪÜŻŽß\
     ąįāćäåęēčéźėģķīļ\
     šńņóōõö÷ųłśūüżž’",
    // Part 14.
    "\u{A0}Ḃḃ£ĊċḊ§Ẁ©ẂḋỲ\u{AD}®Ÿ\
     ḞḟĠġṀṁ¶ṖẁṗẃṠỳẄẅṡ\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ŴÑÒÓÔÕÖṪØÙÚÛÜÝŶß\
     àáâãäåæçèéêëìíîï\
     ŵñòóôõöṫøùúûüýŷÿ",
    // Part 15.
    "\u{A0}¡¢£€¥Š§š©ª«¬\u{AD}®¯\
     °±²³Žµ¶·ž¹º»ŒœŸ¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞß\
     àáâãäåæçèéêëìíîï\
     ðñòóôõö÷øùúûüýþÿ",
];
