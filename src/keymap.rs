//! Characters to ADB key codes of a US keyboard, for scripted typing.

/// Key code and whether Shift is needed.
pub fn from_char(c: char) -> Option<(u8, bool)> {
    const PLAIN: &str = "asdfhgzxcv\0bqweryt123465=97-80]ou[ip\0lj'k;\\,/nm.";
    const SHIFT: &str = "ASDFHGZXCV\0BQWERYT!@#$^%+(&_*)}OU{IP\0LJ\"K:|<?NM>";
    if c == '\0' {
        return None;
    }
    match c {
        '\n' => return Some((0x24, false)),
        '\t' => return Some((0x30, false)),
        ' ' => return Some((0x31, false)),
        '`' => return Some((0x32, false)),
        '~' => return Some((0x32, true)),
        '\x08' => return Some((0x33, false)),
        '\x1b' => return Some((0x35, false)),
        _ => {}
    }
    if let Some(i) = PLAIN.chars().position(|p| p == c) {
        return Some((i as u8, false));
    }
    SHIFT.chars().position(|p| p == c).map(|i| (i as u8, true))
}

#[cfg(test)]
mod tests {
    use super::from_char;

    #[test]
    fn known_codes() {
        assert_eq!(from_char('a'), Some((0x00, false)));
        assert_eq!(from_char('Q'), Some((0x0C, true)));
        assert_eq!(from_char('1'), Some((0x12, false)));
        assert_eq!(from_char('l'), Some((0x25, false)));
        assert_eq!(from_char('.'), Some((0x2F, false)));
    }
}
