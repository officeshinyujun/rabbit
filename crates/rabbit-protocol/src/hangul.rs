//! macOS file names often arrive with Hangul decomposed into jamo (NFD),
//! which neither matches what the IME types nor renders as syllables.

/// Join decomposed Hangul jamo into syllables; everything else is kept.
pub fn compose_hangul(s: &str) -> String {
    let mut out: Vec<char> = Vec::with_capacity(s.len());
    for c in s.chars() {
        match out.last().copied().and_then(|last| join(last, c)) {
            Some(joined) => *out.last_mut().expect("joined with it") = joined,
            None => out.push(c),
        }
    }
    out.into_iter().collect()
}

/// Lead + vowel, or open syllable + tail (Unicode §3.12).
fn join(a: char, b: char) -> Option<char> {
    let (a, b) = (u32::from(a), u32::from(b));
    let syllable = if (0x1100..=0x1112).contains(&a) && (0x1161..=0x1175).contains(&b) {
        0xAC00 + ((a - 0x1100) * 21 + (b - 0x1161)) * 28
    } else if (0xAC00..=0xD7A3).contains(&a)
        && (a - 0xAC00).is_multiple_of(28)
        && (0x11A8..=0x11C2).contains(&b)
    {
        a + (b - 0x11A7)
    } else {
        return None;
    };
    char::from_u32(syllable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_jamo_and_keeps_the_rest() {
        let decomposed = "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}-app";
        assert_eq!(compose_hangul(decomposed), "한글-app");
        assert_eq!(compose_hangul("한글 ㄱ a"), "한글 ㄱ a");
    }
}
