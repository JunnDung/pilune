//! Battery-only commands for known USB mouse collections. See THIRD-PARTY-NOTICES.md for captures.

use super::{ANSWER, Port, Shape};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Protocol {
    Aerox(u8),
    Rival,
    Alienware,
    HyperSpeed,
    DeathAdder,
}

pub(super) fn identify(vid: u16, pid: u16, interface: &str, shape: Shape, feature: u16) -> Option<(&'static str, Protocol)> {
    use Protocol::*;
    match (vid, interface, shape, feature) {
        (0x1038, mi, Shape { page: 0xFFC0, usage: 1, input: 65, output: 65 }, _) => Some(match (mi, pid) {
            ("03", 0x1838 | 0x183A) => ("SteelSeries Aerox 3 Wireless", Aerox(if pid == 0x1838 { 0xD2 } else { 0x92 })),
            ("03", 0x1852 | 0x1854) => ("SteelSeries Aerox 5 Wireless", Aerox(if pid == 0x1852 { 0xD2 } else { 0x92 })),
            ("03", 0x1858 | 0x185A) => ("SteelSeries Aerox 9 Wireless", Aerox(if pid == 0x1858 { 0xD2 } else { 0x92 })),
            ("03", 0x1830) => ("SteelSeries Rival 3 Wireless", Rival),
            ("03", 0x1872) => ("SteelSeries Rival 3 Wireless Gen 2", Rival),
            ("00", 0x1726 | 0x172B) => ("SteelSeries Rival 650 Wireless", Rival),
            _ => return None,
        }),
        (0x0461, "02", Shape { page: 0xFF00, usage: 1, input: 65, output: 65 }, 0)
            if matches!(pid, 0x4EC0 | 0x4E9D) => Some(("Alienware AW610M", Alienware)),
        (0x1532, "00", Shape { page: 1, usage: 2, .. }, 91) => Some(match pid {
            0x00B4 => ("Razer Naga V2 HyperSpeed", HyperSpeed),
            0x00B8 => ("Razer Viper V3 HyperSpeed", HyperSpeed),
            0x00B6 | 0x00B7 => ("Razer DeathAdder V3 Pro", DeathAdder),
            _ => return None,
        }),
        _ => None,
    }
}

impl Protocol {
    pub(super) fn feature_only(self) -> bool {
        matches!(self, Self::HyperSpeed | Self::DeathAdder)
    }

    pub(super) fn read(self, port: &Port) -> Option<(u8, bool)> {
        // Windows includes report ID zero before the 64-byte payload.
        let mut request = [0; 65];
        match self {
            Self::Aerox(cmd) => {
                request[1] = cmd;
                port.ask_fresh(&request, ANSWER, |f| {
                    if f.len() != 65 || f[..2] != [0, cmd] { return None; }
                    // Codes 1 through 21 represent 0% through 100% in five-point increments.
                    let code = f[2] & 0x7F;
                    (1..=21).contains(&code).then(|| ((code - 1) * 5, f[2] & 0x80 != 0))
                })
            }
            Self::Rival => {
                request[1..3].copy_from_slice(&[0xAA, 1]);
                port.ask_fresh(&request, ANSWER, |f| {
                    // No opcode echo. Reject empty, unpadded and unrelated reports from GG.
                    if f.len() != 65 || f[0] != 0 || f[4..].iter().any(|&b| b != 0) { return None; }
                    ((1..=100).contains(&f[1]) && f[3] <= 1).then(|| (f[1], f[3] == 1))
                })
            }
            Self::Alienware => {
                request[1..3].copy_from_slice(&[0xC0, 0x0A]);
                port.ask_fresh(&request, ANSWER, |f| {
                    // A pending 03 can precede the actual 04 reply by several hundred milliseconds.
                    (f.len() == 65 && f.starts_with(&[0, 0xC0, 0x0A, 4, 0, 1, 0x46])
                        && f[7] <= 1 && (1..=100).contains(&f[11])).then(|| (f[11], f[7] == 1))
                })
            }
            Self::HyperSpeed | Self::DeathAdder => {
                let raw = razer_status(port, 0x80)?;
                let percent = ((u16::from(raw) * 100 + 127) / 255) as u8;
                // The two replaceable-battery mice only support the level query.
                Some((percent, self == Self::DeathAdder && razer_status(port, 0x84) == Some(1)))
            }
        }
    }
}

fn razer_status(port: &Port, command: u8) -> Option<u8> {
    let checksum = |f: &[u8]| f[3..89].iter().fold(0u8, |sum, byte| sum ^ byte);
    let mut request = [0; 91];
    request[2..9].copy_from_slice(&[0x1F, 0, 0, 0, 2, 7, command]);
    request[89] = checksum(&request);
    // Synapse shares this mailbox. Read again only for the same transaction.
    port.feature(&request, Duration::from_millis(55), 3, |f| {
        (f.len() == 91 && f[..2] == [0, 2] && f[2..9] == request[2..9]
            && f[9] == 0 && f[89] == checksum(f) && f[90] == 0).then(|| f[10])
    })
}
