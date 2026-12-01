//! The tray tooltip: one line per direction in the order the icon shows them (input above
//! output). A tooltip holds 127 UTF-16 units, so long device names are shortened to make room
//! for both lines instead of letting the second one fall off the end.

/// What a tray tooltip can hold, in UTF-16 units.
const LIMIT: usize = 127;

const ELLIPSIS: u16 = 0x2026;

fn len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text` as UTF-16 units, at most [`LIMIT`] of them.
pub fn units(text: &str) -> Vec<u16> {
    cut(text, LIMIT)
}

/// At most `max` units of `text`: longer text is cut on a character and ends in an ellipsis.
fn cut(text: &str, max: usize) -> Vec<u16> {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max {
        return units;
    }
    let mut out = Vec::with_capacity(max);
    for ch in text.chars() {
        let mut buf = [0u16; 2];
        let encoded = ch.encode_utf16(&mut buf);
        if out.len() + encoded.len() >= max {
            break;
        }
        out.extend_from_slice(encoded);
    }
    if max > 0 {
        out.push(ELLIPSIS);
    }
    out
}

/// Splits `budget` between `wants`: whoever needs less than an equal share gets all of it and
/// the rest is divided between the others.
fn share(budget: usize, wants: &[usize]) -> Vec<usize> {
    let mut grants = vec![0; wants.len()];
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&i| wants[i]);
    let mut left = budget;
    for (k, &i) in order.iter().enumerate() {
        grants[i] = wants[i].min(left / (wants.len() - k));
        left -= grants[i];
    }
    grants
}

/// One line of the tooltip. Only the device name is ever shortened.
pub struct Line {
    /// For example `Input: `.
    pub head: String,
    pub label: String,
    /// For example ` — 49%`.
    pub tail: String,
}

/// The tooltip text: `lines` one below the other, each name shortened so that all of them fit,
/// then every note that still fits.
pub fn compose(lines: &[Line], notes: &[String]) -> String {
    let fixed: usize = lines
        .iter()
        .map(|l| len(&l.head) + len(&l.tail))
        .sum::<usize>()
        + lines.len().saturating_sub(1);
    let wants: Vec<usize> = lines.iter().map(|l| len(&l.label)).collect();
    let grants = share(LIMIT.saturating_sub(fixed), &wants);
    let mut text = lines
        .iter()
        .zip(grants)
        .map(|(l, room)| {
            let label = String::from_utf16_lossy(&cut(&l.label, room));
            format!("{}{label}{}", l.head, l.tail)
        })
        .collect::<Vec<_>>()
        .join("\n");
    for note in notes {
        let longer = format!("{text}\n{note}");
        if len(&longer) <= LIMIT {
            text = longer;
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(head: &str, label: &str, tail: &str) -> Line {
        Line {
            head: head.into(),
            label: label.into(),
            tail: tail.into(),
        }
    }

    #[test]
    fn short_tips_are_kept() {
        let units = units("Output: Laptop \u{2014} 50%");
        assert_eq!(
            String::from_utf16(&units).unwrap(),
            "Output: Laptop \u{2014} 50%"
        );
    }

    #[test]
    fn long_tips_end_in_an_ellipsis_and_never_split_a_character() {
        let tip = "\u{1F3A7}".repeat(100);
        let units = units(&tip);
        assert!(units.len() <= 127);
        assert_eq!(*units.last().unwrap(), 0x2026);
        assert!(String::from_utf16(&units).is_ok());
    }

    #[test]
    fn room_is_shared_out_fairly() {
        assert_eq!(share(63, &[60, 30]), vec![33, 30]);
        assert_eq!(share(63, &[60, 70]), vec![31, 32]);
        assert_eq!(share(100, &[10, 20]), vec![10, 20]);
        assert_eq!(share(0, &[5, 5]), vec![0, 0]);
    }

    #[test]
    fn two_short_lines_are_left_alone() {
        let lines = [
            line("Input: ", "Webcam", " \u{2014} 49%"),
            line("Output: ", "Laptop", " \u{2014} 32%"),
        ];
        assert_eq!(
            compose(&lines, &[]),
            "Input: Webcam \u{2014} 49%\nOutput: Laptop \u{2014} 32%"
        );
    }

    #[test]
    fn both_lines_survive_long_device_names() {
        let long = "Surface Omnisonic Speakers (2- Surface High Definition Audio)";
        let lines = [
            line("Input: ", long, " \u{2014} 100%"),
            line("Output: ", long, " \u{2014} 100%"),
        ];
        let text = compose(&lines, &[]);
        assert!(len(&text) <= LIMIT, "{} units", len(&text));
        let parts: Vec<&str> = text.split('\n').collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].starts_with("Input: Surface"));
        assert!(parts[0].ends_with("\u{2026} \u{2014} 100%"));
        assert!(parts[1].starts_with("Output: Surface"));
        assert!(parts[1].ends_with("\u{2026} \u{2014} 100%"));
    }

    #[test]
    fn a_short_name_leaves_room_for_a_long_one() {
        let long = "x".repeat(200);
        let lines = [line("Input: ", "Cam", ""), line("Output: ", &long, "")];
        let text = compose(&lines, &[]);
        assert!(text.starts_with("Input: Cam\nOutput: x"));
        assert_eq!(len(&text), LIMIT);
        assert!(text.ends_with('\u{2026}'));
    }

    #[test]
    fn notes_are_added_only_while_they_fit() {
        let lines = [
            line("Input: ", "Webcam", ""),
            line("Output: ", "Laptop", ""),
        ];
        let short = "Calls: Buds".to_string();
        let huge = "Calls: ".to_string() + &"y".repeat(150);
        let text = compose(&lines, &[huge.clone(), short.clone()]);
        assert_eq!(text, "Input: Webcam\nOutput: Laptop\nCalls: Buds");
        assert_eq!(compose(&lines, &[huge]), "Input: Webcam\nOutput: Laptop");
    }
}
