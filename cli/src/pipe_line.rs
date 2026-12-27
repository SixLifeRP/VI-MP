//! The lines the launcher's page in the game is run with: between the game and `vimp ingame` (ingame.rs,
//! client/launcherline.h), and between that and the program that draws the page (launcher_page.rs). `VIMP1`, the command
//! and its fields, with tabs between them. Any other line is something a program or a library printed.

const MARK: &str = "VIMP1";

/// One message as a line, without its end.
pub(crate) fn line(cmd: &str, fields: &[&str]) -> String {
    let mut out = format!("{MARK}\t{cmd}");
    for f in fields {
        out.push('\t');
        for c in f.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                c => out.push(c),
            }
        }
    }
    out
}

/// The command and its fields, or None for a line that is not a message.
pub(crate) fn parse(text: &str) -> Option<Vec<String>> {
    let rest = text.trim_end_matches(['\r', '\n']).strip_prefix(MARK)?.strip_prefix('\t')?;
    Some(
        rest.split('\t')
            .map(|f| {
                let (mut out, mut it) = (String::new(), f.chars());
                while let Some(c) = it.next() {
                    out.push(match c {
                        '\\' => match it.next() {
                            Some('t') => '\t',
                            Some('n') => '\n',
                            Some('r') => '\r',
                            Some(c) => c,
                            None => '\\',
                        },
                        c => c,
                    });
                }
                out
            })
            .collect(),
    )
}

/// The bytes of standard base64 (nui.rs `base64`), or None when it is not.
#[cfg_attr(not(test), allow(dead_code))] // read by launcher_page.rs only
pub(crate) fn from_base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    for four in text.chunks(4) {
        let mut bits = 0u32;
        for c in four {
            let six = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return None,
            };
            bits = bits << 6 | u32::from(six);
        }
        bits <<= 6 * (4 - four.len());
        let bytes = [(bits >> 16) as u8, (bits >> 8) as u8, bits as u8];
        out.extend_from_slice(bytes.get(..four.len() - 1).filter(|b| !b.is_empty())?);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_go_and_come_whole() {
        let fields = ["203.0.113.7:7788", "Tab\there \\t and\nthere\r", "", "Lucía"];
        let said = parse(&(line("join", &fields) + "\r\n")).unwrap();
        assert_eq!(said[0], "join");
        assert_eq!(&said[1..], &fields);
        assert_eq!(parse("VIMP1\topen\n"), Some(vec!["open".to_string()]));
        // What a library prints is no message.
        assert_eq!(parse("open"), None);
        assert_eq!(parse("VIMP1open"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn base64_comes_back() {
        for n in 0..70usize {
            let bytes: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            assert_eq!(from_base64(&crate::nui::base64(&bytes)).unwrap(), bytes);
        }
        assert_eq!(from_base64("A"), None);
        assert_eq!(from_base64("AA-A"), None);
    }
}
