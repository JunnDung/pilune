//! SteelSeries Arctis Nova receiver status. Protocol reference:
//! https://github.com/Sapd/HeadsetControl/tree/master/lib/devices

use super::{ANSWER, Port, Shape};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout { Five, SevenSteps, SevenPercent }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Receiver {
    pub name: &'static str,
    layout: Layout,
    output: u16,
}

impl Receiver {
    pub(super) fn identify(pid: u16, shape: Shape) -> Option<Self> {
        if !matches!(shape, Shape { page: 0xffc0, usage: 1, input: 6..=129, output: 2..=129 }) {
            return None;
        }
        use Layout::*;
        let (name, layout) = match pid {
            0x2232 => ("SteelSeries Arctis Nova 5/5P", Five),
            0x2253 => ("SteelSeries Arctis Nova 5X", Five),
            0x2202 | 0x223a | 0x227a => ("SteelSeries Arctis Nova 7", SevenSteps),
            0x2206 | 0x22a4 => ("SteelSeries Arctis Nova 7X", SevenSteps),
            0x220a => ("SteelSeries Arctis Nova 7P", SevenSteps),
            0x22a1 | 0x227e | 0x22a9 => ("SteelSeries Arctis Nova 7", SevenPercent),
            0x2258 | 0x229e | 0x22ad | 0x22a5 => ("SteelSeries Arctis Nova 7X", SevenPercent),
            0x22a7 | 0x2298 => ("SteelSeries Arctis Nova 7P", SevenPercent),
            _ => return None,
        };
        Some(Self { name, layout, output: shape.output })
    }

    pub(super) fn read(self, port: &Port) -> Option<(u8, bool)> {
        // Windows expects the full output report including the zero report ID.
        let mut status = vec![0; usize::from(self.output)];
        status[1] = 0xb0;
        port.ask_fresh(&status, ANSWER, |frame| self.parse(frame)).flatten()
    }

    // Ignore unrelated input. An offline status ends the query without a reading.
    fn parse(self, frame: &[u8]) -> Option<Option<(u8, bool)>> {
        let data = frame.strip_prefix(&[0]).unwrap_or(frame);
        match (self.layout, data) {
            (Layout::Five, [0xb0, 2, _, _, _, ..]) => Some(None),
            (Layout::Five, [0xb0, _, _, level @ 0..=100, state, ..]) => Some(Some((*level, *state == 1))),
            (Layout::SevenSteps | Layout::SevenPercent, [0xb0, _, _, 0, ..]) => Some(None),
            (Layout::SevenSteps, [0xb0, _, level @ 0..=4, state, ..]) => Some(Some((*level * 25, matches!(state, 1 | 2)))),
            (Layout::SevenPercent, [0xb0, _, level @ 0..=100, state, ..]) => Some(Some((*level, matches!(state, 1 | 2)))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Talk, vendor_battery};

    const SHAPE: Shape = Shape { page: 0xffc0, usage: 1, input: 65, output: 65 };

    #[test]
    fn only_known_nova_control_collections_are_queried() {
        let detect = |path, pid, shape| vendor_battery(path, 0x1038, pid, shape, 0);
        let path = r"\\?\hid#vid_1038&pid_2232&mi_03#test";
        assert!(matches!(detect(path, 0x2232, SHAPE), Some(Talk::Nova(_))));
        assert_eq!(detect(path, 0xffff, SHAPE), None);
        assert_eq!(detect(path, 0x2232, Shape { usage: 2, ..SHAPE }), None);
        assert_eq!(detect(path, 0x2232, Shape { output: 0, ..SHAPE }), None);
        assert_eq!(detect(r"\\?\hid#vid_1038&pid_2232&mi_04#test", 0x2232, SHAPE), None);
    }

    #[test]
    fn nova_five_checks_report_lengths_and_full_charge_boundary() {
        for (input, output) in [(5, 65), (130, 65), (65, 1), (65, 130)] {
            assert!(Receiver::identify(0x2232, Shape { input, output, ..SHAPE }).is_none());
        }
        for (input, output) in [(6, 2), (129, 129)] {
            let rx = Receiver::identify(0x2232, Shape { input, output, ..SHAPE }).unwrap();
            let mut frame = vec![0; usize::from(input)];
            frame[..6].copy_from_slice(&[0, 0xb0, 1, 3, 100, 3]);
            assert_eq!(rx.parse(&frame), Some(Some((100, false))));
            frame[4] = 101;
            assert_eq!(rx.parse(&frame), None);
        }
    }

    #[test]
    fn nova_five_rejects_unrelated_invalid_and_offline_reports() {
        for pid in [0x2232, 0x2253] {
            let rx = Receiver::identify(pid, SHAPE).unwrap();
            assert_eq!(rx.parse(&[0, 0xb0, 1, 3, 64, 1]), Some(Some((64, true))));
            assert_eq!(rx.parse(&[0xb0, 1, 3, 0, 3]), Some(Some((0, false))));
            assert_eq!(rx.parse(&[0xb0, 2, 0, 80, 1]), Some(None));
            assert_eq!(rx.parse(&[0xb0, 1, 3, 255, 1]), None);
            assert_eq!(rx.parse(&[0x20, 1, 3, 64, 1]), None);
            assert_eq!(rx.parse(&[0xb0, 1]), None);
        }
    }

    #[test]
    fn nova_seven_treats_steps_and_percentages_differently() {
        let old = Receiver::identify(0x220a, SHAPE).unwrap();
        let new = Receiver::identify(0x22a7, SHAPE).unwrap();
        assert_eq!(old.parse(&[0xb0, 0, 3, 3]), Some(Some((75, false))));
        assert_eq!(new.parse(&[0xb0, 0, 3, 2]), Some(Some((3, true))));
        assert_eq!(old.parse(&[0xb0, 0, 5, 3]), None);
        assert_eq!(new.parse(&[0xb0, 0, 84, 0]), Some(None));
    }
}
