//! Keyword highlighting: link and protocol states, and addresses, picked out of device output
//! as it is drawn. Only text the device left in the default color is touched, so a device's
//! own colors always win.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Up, connected, established.
    Good,
    /// Down, failed, err-disabled.
    Bad,
    /// Administratively down, standby, blocking.
    Warn,
    /// IPv4 and IPv6 addresses.
    Address,
    /// MAC addresses.
    Hardware,
}

/// Longest first, so "administratively down" is one warning rather than "down".
const WORDS: [(&str, Tone); 27] = [
    ("administratively down", Tone::Warn),
    ("admin down", Tone::Warn),
    ("err-disabled", Tone::Bad),
    ("unreachable", Tone::Bad),
    ("established", Tone::Good),
    ("notconnect", Tone::Bad),
    ("forwarding", Tone::Good),
    ("connected", Tone::Good),
    ("disabled", Tone::Warn),
    ("shutdown", Tone::Warn),
    ("blocking", Tone::Warn),
    ("inactive", Tone::Warn),
    ("critical", Tone::Bad),
    ("failure", Tone::Bad),
    ("invalid", Tone::Bad),
    ("warning", Tone::Warn),
    ("standby", Tone::Warn),
    ("failed", Tone::Bad),
    ("denied", Tone::Bad),
    ("alarm", Tone::Bad),
    ("error", Tone::Bad),
    ("down", Tone::Bad),
    ("fail", Tone::Bad),
    ("deny", Tone::Bad),
    ("full", Tone::Good),
    ("up", Tone::Good),
    ("ok", Tone::Good),
];

/// Part of a word, for deciding where one starts and ends. A hyphen counts, so "shut-down"
/// is not "down".
fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// The user's own highlight words (not the built-in list), lower case, for watching output.
pub fn watched_words(keywords: &linecon_config::Keywords) -> Vec<String> {
    keywords
        .added
        .iter()
        .map(|k| k.word.trim().to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Where the escape-sequence stripper stopped at the end of the last read, so a sequence cut
/// in two by the network does not leak its tail into the text.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Esc {
    #[default]
    None,
    /// After ESC.
    Start,
    /// After ESC and a byte such as `(`, which takes one more, as in choosing a character set.
    Intermediate,
    /// Inside a control sequence, which ends at a byte in @ to ~.
    Csi,
    /// Inside a string sequence, which ends at a bell or ST.
    Str,
    /// After ESC inside a string sequence: the next byte ends it.
    StrEnd,
}

/// What the watch keeps between reads.
#[derive(Debug, Default)]
pub struct WatchCarry {
    /// The end of the text already looked at, lower case, as long as the longest watched word.
    tail: Vec<char>,
    esc: Esc,
}

/// The text of some device output without its escape sequences, so a coloured word still
/// reads as one word.
fn plain_text(data: &[u8], esc: &mut Esc) -> String {
    let text = String::from_utf8_lossy(data);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        *esc = match *esc {
            Esc::None if c == '\x1b' => Esc::Start,
            Esc::None => {
                out.push(c);
                Esc::None
            }
            Esc::Start => match c {
                '[' => Esc::Csi,
                ']' | 'P' | '_' | '^' => Esc::Str,
                ' '..='/' => Esc::Intermediate,
                // A two-byte sequence such as ESC c.
                _ => Esc::None,
            },
            Esc::Intermediate if (' '..='/').contains(&c) => Esc::Intermediate,
            Esc::Intermediate => Esc::None,
            Esc::Csi if ('@'..='~').contains(&c) => Esc::None,
            Esc::Csi => Esc::Csi,
            Esc::Str => match c {
                '\x07' => Esc::None,
                '\x1b' => Esc::StrEnd,
                _ => Esc::Str,
            },
            Esc::StrEnd => Esc::None,
        };
    }
    out
}

/// Whether device output has one of `words` (lower case) as a whole word or phrase. `carry`
/// holds the end of the last output, so a word or phrase split between two reads is still
/// found, and one already reported is not reported again.
pub fn output_has_word(data: &[u8], words: &[String], carry: &mut WatchCarry) -> bool {
    let mut lower = std::mem::take(&mut carry.tail);
    let seen = lower.len();
    lower.extend(plain_text(data, &mut carry.esc).to_lowercase().chars());
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    carry.tail = lower[lower.len().saturating_sub(longest)..].to_vec();
    words.iter().any(|word| {
        let w: Vec<char> = word.chars().collect();
        lower.windows(w.len()).enumerate().any(|(i, run)| {
            // A match that ends in text already looked at has been answered.
            i + w.len() > seen
                && run == w.as_slice()
                && (i == 0 || !in_word(lower[i - 1]) || !in_word(w[0]))
                && lower
                    .get(i + w.len())
                    .is_none_or(|c| !in_word(*c) || !in_word(w[w.len() - 1]))
        })
    })
}

/// The words and addresses to colour, from the built-in list and what the user changed.
pub struct Matcher {
    /// Longest first, in lower case.
    words: Vec<(Vec<char>, Tone)>,
    ips: bool,
    macs: bool,
}

impl Matcher {
    pub fn new(keywords: &linecon_config::Keywords) -> Self {
        let custom: Vec<(String, Tone)> = keywords
            .added
            .iter()
            .map(|k| (k.word.trim().to_lowercase(), group_tone(k.group)))
            .filter(|(word, _)| !word.is_empty())
            .collect();
        let off = |word: &str| keywords.off.iter().any(|o| o.eq_ignore_ascii_case(word));
        let mut words: Vec<(Vec<char>, Tone)> = WORDS
            .iter()
            .filter(|(w, _)| !off(w) && !custom.iter().any(|(c, _)| c == w))
            .map(|(w, t)| (w.chars().collect(), *t))
            .chain(custom.iter().map(|(w, t)| (w.chars().collect(), *t)))
            .collect();
        // Longest first, so a phrase wins over the words in it.
        words.sort_by_key(|(w, _)| std::cmp::Reverse(w.len()));
        Self {
            words,
            ips: !keywords.no_ip,
            macs: !keywords.no_mac,
        }
    }
}

fn group_tone(group: linecon_config::KeywordGroup) -> Tone {
    match group {
        linecon_config::KeywordGroup::Good => Tone::Good,
        linecon_config::KeywordGroup::Warn => Tone::Warn,
        linecon_config::KeywordGroup::Bad => Tone::Bad,
    }
}

/// The built-in words of one group, for the settings window to list.
pub fn built_in(group: linecon_config::KeywordGroup) -> impl Iterator<Item = &'static str> {
    WORDS
        .iter()
        .filter(move |(_, t)| *t == group_tone(group))
        .map(|(w, _)| *w)
}

/// The color a tone is drawn in: the theme's own ANSI color, moved toward black on a light
/// theme or white on a dark one only as far as it takes to reach 4.5 to 1 against the
/// background. The hue stays, and a color that already reads is left alone. This is only for
/// the colors linecon adds; a device's own colors are never touched.
pub fn color(theme: &crate::themes::Theme, tone: Tone) -> crate::themes::Rgb8 {
    let own = theme.ansi[match tone {
        Tone::Good => 2,
        Tone::Bad => 1,
        Tone::Warn => 3,
        Tone::Address => 6,
        Tone::Hardware => 5,
    }];
    let background = crate::style::color(theme.background);
    let own32 = crate::style::color(own);
    if crate::style::contrast(own32, background) >= 4.5 {
        return own;
    }
    let c = crate::style::readable(own32, &[background], 4.5, theme.light);
    crate::themes::Rgb8(c.r(), c.g(), c.b())
}

/// The tone of each column of a row of the screen, one entry per column.
pub fn row_tones(row: &[char], matcher: &Matcher) -> Vec<Option<Tone>> {
    let mut tones = vec![None; row.len()];
    let lower: Vec<char> = row.iter().flat_map(|c| c.to_lowercase().take(1)).collect();
    addresses(row, &mut tones, matcher);
    for (word, tone) in &matcher.words {
        let tone = *tone;
        let mut start = 0;
        while start + word.len() <= lower.len() {
            let end = start + word.len();
            let matches = lower[start..end] == word[..]
                && (start == 0 || !in_word(lower[start - 1]))
                && (end == lower.len() || !in_word(lower[end]))
                && tones[start..end].iter().all(Option::is_none);
            if matches {
                tones[start..end].fill(Some(tone));
                start = end;
            } else {
                start += 1;
            }
        }
    }
    tones
}

/// Marks IPv4, IPv6 and MAC addresses, with an IPv4 prefix length if one follows.
fn addresses(row: &[char], tones: &mut [Option<Tone>], matcher: &Matcher) {
    let token_char = |c: char| c.is_ascii_hexdigit() || matches!(c, '.' | ':' | '/' | '-');
    let mut start = 0;
    while start < row.len() {
        if !token_char(row[start])
            || (start > 0 && in_word(row[start - 1]) && row[start - 1] != '-')
        {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < row.len() && token_char(row[end]) {
            end += 1;
        }
        // Trailing punctuation belongs to the sentence, not the address.
        let mut trimmed = end;
        while trimmed > start && matches!(row[trimmed - 1], '.' | ':' | '-' | '/') {
            trimmed -= 1;
        }
        let followed_by_word = end < row.len() && in_word(row[end]);
        let token: String = row[start..trimmed].iter().collect();
        if !followed_by_word {
            let wanted = |tone: &Tone| match tone {
                Tone::Hardware => matcher.macs,
                _ => matcher.ips,
            };
            if let Some(tone) = classify(&token).filter(wanted) {
                tones[start..trimmed].fill(Some(tone));
            }
        }
        start = end.max(start + 1);
    }
}

fn classify(token: &str) -> Option<Tone> {
    if is_mac(token) {
        return Some(Tone::Hardware);
    }
    let address = token.split_once('/').map_or(token, |(a, prefix)| {
        if prefix.chars().all(|c| c.is_ascii_digit()) && !prefix.is_empty() && prefix.len() <= 3 {
            a
        } else {
            token
        }
    });
    if address.contains('.') && address.parse::<std::net::Ipv4Addr>().is_ok() {
        return Some(Tone::Address);
    }
    // Times like 12:34:56 are not IPv6, and neither is a bare "::".
    let groups = address.split(':').filter(|g| !g.is_empty()).count();
    if (address.contains("::") || groups == 8)
        && groups >= 2
        && address.parse::<std::net::Ipv6Addr>().is_ok()
    {
        return Some(Tone::Address);
    }
    None
}

/// 00:1a:2b:3c:4d:5e, 00-1a-2b-3c-4d-5e, or Cisco's 001a.2b3c.4d5e.
fn is_mac(token: &str) -> bool {
    let hex_groups = |sep: char, count: usize, width: usize| {
        let groups: Vec<&str> = token.split(sep).collect();
        groups.len() == count
            && groups
                .iter()
                .all(|g| g.len() == width && g.chars().all(|c| c.is_ascii_hexdigit()))
    };
    hex_groups(':', 6, 2) || hex_groups('-', 6, 2) || hex_groups('.', 3, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watching_finds_whole_words_through_colour_and_splits() {
        let words = vec!["panic".to_string(), "link down".to_string()];
        let mut carry = WatchCarry::default();
        let mut has = |t: &[u8]| output_has_word(t, &words, &mut carry);
        assert!(has(b"kernel PANIC: oops\r\n"));
        assert!(!has(b"panicked and the panicky\r\n"));
        assert!(has(b"\x1b[31mpanic\x1b[0m"));
        assert!(has(b"the Link Down event\r\n"));
        // A word split between two reads.
        assert!(!has(b"pan"));
        assert!(has(b"ic now"));
    }

    #[test]
    fn an_escape_sequence_cut_between_reads_does_not_leak_into_the_text() {
        let words = vec!["31m".to_string(), "title".to_string()];
        let mut carry = WatchCarry::default();
        let mut has = |t: &[u8]| output_has_word(t, &words, &mut carry);
        // A colour code split after its bracket: "31m" must not read as a word.
        assert!(!has(b"ok \x1b["));
        assert!(!has(b"31m red \x1b[0m"));
        // A window title cut short, and its tail.
        assert!(!has(b"\x1b]0;a title"));
        assert!(!has(b" in a title\x07done"));
        assert!(has(b" the title"));
    }

    #[test]
    fn a_word_is_reported_once_however_the_output_is_cut() {
        let words = vec!["panic".to_string()];
        let mut carry = WatchCarry::default();
        let mut has = |t: &[u8]| output_has_word(t, &words, &mut carry);
        assert!(has(b"kernel panic"));
        assert!(!has(b"\r\n"));
        assert!(!has(b"router# "));
        assert!(has(b"panic"));
    }

    #[test]
    fn a_phrase_or_address_cut_between_reads_is_still_found() {
        let words = vec!["link down".to_string(), "10.0.0.1".to_string()];
        let mut carry = WatchCarry::default();
        let mut has = |t: &[u8]| output_has_word(t, &words, &mut carry);
        assert!(!has(b"Gi0/1: link "));
        assert!(has(b"down\r\n"));
        assert!(!has(b"from 10.0."));
        assert!(has(b"0.1 port 22"));
        // A longer word cut in two does not turn into the watched one.
        assert!(!has(b" up"));
        assert!(!has(b"link down"));
    }

    #[test]
    fn a_character_set_escape_leaves_nothing_in_the_text() {
        let words = vec!["panic".to_string()];
        let mut carry = WatchCarry::default();
        let mut has = |t: &[u8]| output_has_word(t, &words, &mut carry);
        assert!(has(b"\x1b(Bpanic\x1b(B\x1b[m\r\n"));
        assert!(!has(b"\x1b("));
        assert!(has(b"Bpanic\r\n"));
    }

    /// Highlighted words are the ones meant to stand out, so each tone reaches 4.5 to 1
    /// against the background on every bundled theme.
    #[test]
    fn every_tone_is_readable_on_every_bundled_theme() {
        let tones = [
            Tone::Good,
            Tone::Bad,
            Tone::Warn,
            Tone::Address,
            Tone::Hardware,
        ];
        for theme in crate::themes::builtin() {
            let bg = crate::style::color(theme.background);
            for tone in tones {
                let fg = crate::style::color(color(&theme, tone));
                let ratio = crate::style::contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{} {tone:?}: {ratio:.2} to 1 against the background",
                    theme.name
                );
            }
        }
    }

    /// The theme's own colour is kept when it already reads, so the hue stays.
    #[test]
    fn a_tone_that_already_reads_keeps_the_themes_color() {
        let dark = crate::themes::builtin()
            .into_iter()
            .find(|t| !t.light)
            .unwrap();
        let bg = crate::style::color(dark.background);
        for (tone, index) in [(Tone::Good, 2), (Tone::Bad, 1)] {
            let own = crate::style::color(dark.ansi[index]);
            if crate::style::contrast(own, bg) >= 4.5 {
                assert_eq!(color(&dark, tone), dark.ansi[index]);
            }
        }
    }

    /// The highlighted pieces of a line, as text and tone.
    fn picked(line: &str) -> Vec<(String, Tone)> {
        picked_with(line, &linecon_config::Keywords::default())
    }

    fn picked_with(line: &str, keywords: &linecon_config::Keywords) -> Vec<(String, Tone)> {
        let matcher = Matcher::new(keywords);
        let row: Vec<char> = line.chars().collect();
        let tones = row_tones(&row, &matcher);
        let mut out: Vec<(String, Tone)> = Vec::new();
        let mut last = None;
        for (c, tone) in row.iter().zip(&tones) {
            match (tone, last) {
                (Some(t), Some(l)) if *t == l => out.last_mut().unwrap().0.push(*c),
                (Some(t), _) => out.push((c.to_string(), *t)),
                _ => {}
            }
            last = *tone;
        }
        out
    }

    fn texts(line: &str) -> Vec<String> {
        picked(line).into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn interface_states() {
        assert_eq!(
            picked("GigabitEthernet1/0/1   10.20.0.2   YES NVRAM  up                    up"),
            [
                ("10.20.0.2".to_string(), Tone::Address),
                ("up".to_string(), Tone::Good),
                ("up".to_string(), Tone::Good)
            ]
        );
        assert_eq!(
            picked("Gi1/0/3  unassigned  YES unset  administratively down down"),
            [
                ("administratively down".to_string(), Tone::Warn),
                ("down".to_string(), Tone::Bad)
            ]
        );
        assert_eq!(
            picked("Gi1/0/9 is err-disabled"),
            [("err-disabled".to_string(), Tone::Bad)]
        );
    }

    #[test]
    fn only_whole_words() {
        assert!(texts("upload update setup shut-down downstream").is_empty());
        assert_eq!(texts("Line protocol is UP."), ["UP"]);
    }

    #[test]
    fn addresses_and_not_things_that_look_like_them() {
        assert_eq!(
            texts("route 192.168.1.0/24 via 10.0.0.1."),
            ["192.168.1.0/24", "10.0.0.1"]
        );
        assert_eq!(
            texts("neighbor 2001:db8::1 and fe80::1%eth0"),
            ["2001:db8::1", "fe80::1"]
        );
        assert_eq!(
            picked("0011.2233.4455 and 00:11:22:33:44:55"),
            [
                ("0011.2233.4455".to_string(), Tone::Hardware),
                ("00:11:22:33:44:55".to_string(), Tone::Hardware)
            ]
        );
        // Times, versions and counters stay as they are.
        assert!(texts("uptime 12:34:56, version 15.2.4, 999.1.1.1, ::").is_empty());
        assert!(texts("Version 17.09.04a").is_empty());
    }

    fn keywords(
        off: &[&str],
        added: &[(&str, linecon_config::KeywordGroup)],
    ) -> linecon_config::Keywords {
        linecon_config::Keywords {
            off: off.iter().map(|w| w.to_string()).collect(),
            added: added
                .iter()
                .map(|(word, group)| linecon_config::CustomKeyword {
                    word: word.to_string(),
                    group: *group,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_word_added_is_coloured_in_its_group() {
        use linecon_config::KeywordGroup;
        let k = keywords(&[], &[("flapping", KeywordGroup::Warn)]);
        assert_eq!(
            picked_with("Gi1/0/1 is flapping", &k),
            [("flapping".to_string(), Tone::Warn)]
        );
        // A phrase counts as one, and capitals do not matter.
        let k = keywords(&[], &[("Line Protocol Is Down", KeywordGroup::Bad)]);
        assert_eq!(
            picked_with("line protocol is down", &k),
            [("line protocol is down".to_string(), Tone::Bad)]
        );
    }

    #[test]
    fn a_built_in_word_can_be_switched_off() {
        let k = keywords(&["up"], &[]);
        assert_eq!(
            picked_with("Gi1/0/1 is up, line protocol is down", &k),
            [("down".to_string(), Tone::Bad)]
        );
    }

    #[test]
    fn a_word_added_wins_over_the_built_in_one() {
        use linecon_config::KeywordGroup;
        let k = keywords(&[], &[("down", KeywordGroup::Warn)]);
        assert_eq!(
            picked_with("line protocol is down", &k),
            [("down".to_string(), Tone::Warn)]
        );
    }

    #[test]
    fn addresses_can_be_left_alone_one_kind_at_a_time() {
        let line = "10.0.0.1 at 0011.2233.4455";
        let k = linecon_config::Keywords {
            no_ip: true,
            ..Default::default()
        };
        assert_eq!(
            picked_with(line, &k),
            [("0011.2233.4455".to_string(), Tone::Hardware)]
        );
        let k = linecon_config::Keywords {
            no_mac: true,
            ..Default::default()
        };
        assert_eq!(
            picked_with(line, &k),
            [("10.0.0.1".to_string(), Tone::Address)]
        );
    }
}
