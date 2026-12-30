//! US ANSI/QWERTY character map shared by PS/2 and USB HID.
//! Raw physical identities remain unshifted; text interprets modifier state.
use super::KeyModifiers;

pub fn set1_base(raw: u16) -> Option<u8> {
    Some(match raw {
        0x02..=0x0b => b"1234567890"[(raw - 2) as usize],
        0x0c => b'-', 0x0d => b'=',
        0x10..=0x19 => b"qwertyuiop"[(raw - 0x10) as usize],
        0x1a => b'[', 0x1b => b']',
        0x1e..=0x26 => b"asdfghjkl"[(raw - 0x1e) as usize],
        0x27 => b';', 0x28 => b'\'', 0x29 => b'`', 0x2b => b'\\',
        0x2c..=0x32 => b"zxcvbnm"[(raw - 0x2c) as usize],
        0x33 => b',', 0x34 => b'.', 0x35 => b'/', 0x39 => b' ',
        0x37 => b'*', 0x4a => b'-', 0x4e => b'+', 0x135 => b'/',
        0x47 => b'7', 0x48 => b'8', 0x49 => b'9',
        0x4b => b'4', 0x4c => b'5', 0x4d => b'6',
        0x4f => b'1', 0x50 => b'2', 0x51 => b'3', 0x52 => b'0', 0x53 => b'.',
        _ => return None,
    })
}

pub fn hid_base(usage: u8) -> Option<u8> {
    Some(match usage {
        0x04..=0x1d => b'a' + usage - 0x04,
        0x1e..=0x27 => b"1234567890"[(usage - 0x1e) as usize],
        0x2c => b' ', 0x2d => b'-', 0x2e => b'=', 0x2f => b'[', 0x30 => b']',
        0x31 | 0x32 | 0x64 => b'\\', 0x33 => b';', 0x34 => b'\'', 0x35 => b'`',
        0x36 => b',', 0x37 => b'.', 0x38 => b'/',
        0x54 => b'/', 0x55 => b'*', 0x56 => b'-', 0x57 => b'+',
        0x59..=0x62 => b"1234567890"[(usage - 0x59) as usize],
        0x63 => b'.', 0x67 => b'=',
        _ => return None,
    })
}

pub fn set1_keypad(raw: u16) -> bool {
    matches!(raw, 0x37 | 0x47..=0x53 | 0x135)
}
pub fn hid_keypad(usage: u8) -> bool {
    matches!(usage, 0x54..=0x57 | 0x59..=0x63 | 0x67)
}

/// PC keypad digits are enabled by NumLock XOR Shift. Operators are always
/// literal. Non-keypad keys use normal US shift/caps and ASCII control codes.
fn text(base: u8, keypad: bool, m: KeyModifiers) -> Option<u8> {
    if keypad {
        return if (base.is_ascii_digit() || base == b'.') && !(m.num_lock ^ m.shift()) {
            None
        } else { Some(base) };
    }
    let shifted = m.shift();
    if m.ctrl {
        return match base {
            b'a'..=b'z' => Some(base - b'a' + 1),
            b' ' | b'2' => Some(0),
            b'[' => Some(27), b'\\' => Some(28), b']' => Some(29),
            b'6' => Some(30), b'-' => Some(31),
            b'/' if shifted => Some(127),
            _ => None,
        };
    }
    if base.is_ascii_lowercase() {
        return Some(if shifted ^ m.caps_lock { base.to_ascii_uppercase() } else { base });
    }
    if !shifted { return Some(base); }
    Some(match base {
        b'1'..=b'9' => b"!@#$%^&*("[(base - b'1') as usize],
        b'0' => b')', b'-' => b'_', b'=' => b'+',
        b'[' => b'{', b']' => b'}', b'\\' => b'|',
        b';' => b':', b'\'' => b'"', b'`' => b'~',
        b',' => b'<', b'.' => b'>', b'/' => b'?',
        _ => base,
    })
}

pub fn set1_text(raw: u16, m: KeyModifiers) -> Option<u8> {
    text(set1_base(raw)?, set1_keypad(raw), m)
}
pub fn hid_text(usage: u8, m: KeyModifiers) -> Option<u8> {
    match usage {
        0x28 | 0x58 => Some(b'\n'), 0x2a => Some(8), 0x2b => Some(b'\t'),
        _ => text(hid_base(usage)?, hid_keypad(usage), m),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ansi_printable_keys_match_between_transports() {
        let pairs = [(0x1e,0x04,b'a',b'A'),(0x02,0x1e,b'1',b'!'),
            (0x1a,0x2f,b'[',b'{'),(0x1b,0x30,b']',b'}'),
            (0x29,0x35,b'`',b'~'),(0x2b,0x31,b'\\',b'|'),
            (0x28,0x34,b'\'',b'"'),(0x35,0x38,b'/',b'?'),
            (0x27,0x33,b';',b':'),(0x33,0x36,b',',b'<'),
            (0x34,0x37,b'.',b'>'),(0x0c,0x2d,b'-',b'_'),(0x0d,0x2e,b'=',b'+')];
        for (raw,usage,normal,shift) in pairs {
            let m=KeyModifiers::empty();
            assert_eq!(set1_base(raw),Some(normal));assert_eq!(hid_base(usage),Some(normal));
            let m=KeyModifiers{left_shift:true,..m};
            assert_eq!(set1_text(raw,m),Some(shift));assert_eq!(hid_text(usage,m),Some(shift));
        }
        assert_eq!(set1_base(0x11a),None); // extended codes do not alias punctuation
    }
    #[test]
    fn locks_control_and_keypad() {
        let m=KeyModifiers{caps_lock:true,..KeyModifiers::empty()};
        assert_eq!(set1_text(0x1e,m),Some(b'A'));
        assert_eq!(hid_text(0x1e,m),Some(b'1'));
        let m=KeyModifiers{right_shift:true,..m};
        assert_eq!(hid_text(0x04,m),Some(b'a'));
        let m=KeyModifiers{ctrl:true,..KeyModifiers::empty()};
        assert_eq!(set1_text(0x2e,m),Some(3));
        assert_eq!(hid_text(0x06,m),Some(3));
        assert_eq!(set1_text(0x1a,m),Some(27));
        assert_eq!(hid_text(0x31,m),Some(28));
        assert_eq!(set1_text(0x47,KeyModifiers::empty()),None);
        let m=KeyModifiers{num_lock:true,..KeyModifiers::empty()};
        assert_eq!(set1_text(0x47,m),Some(b'7'));assert_eq!(hid_text(0x5f,m),Some(b'7'));
        assert_eq!(hid_text(0x54,m),Some(b'/'));
    }
}
