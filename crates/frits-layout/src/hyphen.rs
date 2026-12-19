//! Hyphenation: the places a word may break, and the mark the break leaves (§CSS-TEXT-4 §6.3).
//!
//! The line breaker owns where a line breaks; this module answers the one question it asks
//! of a word: may it break here, and if so where? Two sources of those places feed the
//! answer, per §6.3.1's three values of `hyphens`. The conditional hyphen — U+00AD SOFT
//! HYPHEN, `&shy;` in a page — is the section's `manual` source, and it is never ink: it
//! is lifted out of the word whatever the value says, and becomes an opportunity only under
//! `manual` and `auto`. The dictionary is the `auto` source: Liang's algorithm over the
//! pattern table below, which is this engine's whole hyphenation resource.
//!
//! What the dictionary is, honestly: nine suffix patterns, not a language's hyphenation
//! resource. §6.3.1 conditions automatic hyphenation on knowing the content language and
//! having "an appropriate hyphenation resource" for it — one of the thousands of patterns
//! per language the TeX tradition carries — and this engine has no language tagging to
//! condition on. The nine patterns below hyphenate the common English suffixes at the places
//! English itself hyphenates them and leave every other word whole; the Log entry that
//! brought them says as much.

use frits_core::style::Hyphens;

/// The mark a hyphenation break leaves: the hyphen §6.3.2's `auto` leaves to the content
/// language's typographic conventions, and the one this engine's single dictionary writes.
/// U+2010 HYPHEN is the typographic hyphen — the character English typesets with — as
/// distinct from U+002D HYPHEN-MINUS, which a word may carry as ink of its own (§6.3's note
/// keeps the two apart: a visible hyphen is not a hyphenation opportunity, being shown
/// whether the line wraps at that point or not).
pub const HYPHEN: &str = "\u{2010}";

/// The engine's hyphenation dictionary, in the form the TeX pattern files write it: a
/// pattern is a run of letters and digits, the digit sitting where a break may fall and
/// saying how strongly. A digit before a window's first letter breaks the word before that
/// letter, so every pattern here is a suffix that may be parted from the word carrying it.
///
/// Nine patterns, each verified against the hyphenation English itself gives the words they
/// touch — `happi-ness`, `move-ment`, `care-less`, `use-ful`, `ac-tion`, `ten-sion`,
/// `friend-ship`, `child-hood`, `king-dom` — and none of them breaks a word the others do
/// not name: the short words a too-general suffix would cut (`sing`, `hood`, `dom`
/// themselves) ride whole, because a break at either end of a word is no break at all.
const PATTERNS: &[&str] = &[
    "1ness", "1ment", "1less", "1ful", "1tion", "1sion", "1ship", "1hood", "1dom",
];

/// The dictionary's break opportunities in `word`, as the byte offsets where a line may
/// break — the head of a cut holding everything before the offset, the tail everything
/// after it.
///
/// Liang's algorithm: a pattern matches a window of the word when its letters match the
/// window's letters in order, and every digit then lends its priority to the break at its
/// place. The strongest pattern wins a place, and a place whose priority is odd is an
/// opportunity. The word is matched case-insensitively — hyphenation is a property of the
/// word, not of its capitalisation — and positions at either end are never opportunities:
/// a head must hold letters, and so must the tail it leaves behind.
pub fn liang_cuts(word: &str) -> Vec<usize> {
    let chars: Vec<char> = word.chars().collect();
    let n = chars.len();
    // The priority of the break at every position, the strongest pattern winning it.
    let mut pri = vec![0u8; n + 1];
    for pat in PATTERNS {
        let mut letters: Vec<char> = Vec::new();
        // (letters before the digit, its priority) for every digit the pattern carries.
        let mut marks: Vec<(usize, u8)> = Vec::new();
        for c in pat.chars() {
            if c.is_ascii_digit() {
                marks.push((letters.len(), c as u8 - b'0'));
            } else {
                letters.push(c);
            }
        }
        let m = letters.len();
        if m > n {
            continue;
        }
        for s in 0..=(n - m) {
            let matched = letters
                .iter()
                .enumerate()
                .all(|(k, &lc)| chars[s + k].to_ascii_lowercase() == lc);
            if !matched {
                continue;
            }
            for &(lb, pr) in &marks {
                let pos = s + lb;
                if pr > pri[pos] {
                    pri[pos] = pr;
                }
            }
        }
    }
    // The algorithm works in characters; the word is cut in bytes.
    let offsets: Vec<usize> = std::iter::once(0)
        .chain(chars.iter().scan(0usize, |off, c| {
            *off += c.len_utf8();
            Some(*off)
        }))
        .collect();
    (1..n)
        .filter(|&p| pri[p] % 2 == 1)
        .map(|p| offsets[p])
        .collect()
}

/// The word as it will be drawn, and the byte offsets within it where a line may break.
///
/// The soft hyphen is lifted out whatever `hyphens` says — it is a control character for
/// line breaking and never ink — and becomes an opportunity only under [`Hyphens::Manual`]
/// and [`Hyphens::Auto`]. Under `auto` a word that carries a conditional hyphen of its own
/// is hyphenated at those alone: §6.3.1's rule that "automatic hyphenation opportunities
/// elsewhere within a word must be ignored if the word contains a conditional hyphen". A
/// word without one takes the dictionary's opportunities instead. [`Hyphens::None`] takes
/// neither. The section's permissive fallback — a portion still too long after the
/// conditional hyphens are spent, where "an automatic hyphenation opportunity may be used"
/// — is left to `overflow-wrap`, which is this engine's answer for a word that will not fit
/// whatever breaks it offers.
pub fn opportunities(word: &str, hyphens: Hyphens) -> (String, Vec<usize>) {
    let mut plain = String::with_capacity(word.len());
    let mut cuts: Vec<usize> = Vec::new();
    for c in word.chars() {
        if c == '\u{ad}' {
            if hyphens != Hyphens::None {
                cuts.push(plain.len());
            }
            continue;
        }
        plain.push(c);
    }
    // An opportunity at either end breaks nothing: the head of a cut must hold letters,
    // and so must the tail.
    cuts.retain(|c| *c > 0 && *c < plain.len());
    if hyphens == Hyphens::Auto && cuts.is_empty() {
        cuts = liang_cuts(&plain);
    }
    (plain, cuts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nine patterns hyphenate the words they were written for, at the places English
    /// hyphenates them, and leave the rest whole.
    #[test]
    fn the_dictionary_breaks_the_suffixes_it_knows() {
        assert_eq!(liang_cuts("happiness"), vec![5], "happi-ness");
        assert_eq!(liang_cuts("movement"), vec![4], "move-ment");
        assert_eq!(liang_cuts("careless"), vec![4], "care-less");
        assert_eq!(liang_cuts("useful"), vec![3], "use-ful");
        assert_eq!(liang_cuts("action"), vec![2], "ac-tion");
        assert_eq!(liang_cuts("tension"), vec![3], "ten-sion");
        assert_eq!(liang_cuts("friendship"), vec![6], "friend-ship");
        assert_eq!(liang_cuts("childhood"), vec![5], "child-hood");
        assert_eq!(liang_cuts("kingdom"), vec![4], "king-dom");
        // Capitalisation is the word's, not the dictionary's.
        assert_eq!(liang_cuts("Happiness"), vec![5]);
        // Words the patterns do not name ride whole — including the short ones a too-general
        // suffix would cut, whose only opportunity would fall at an end of the word.
        for whole in ["example", "sing", "hood", "dom", "nothing", "govern"] {
            assert!(liang_cuts(whole).is_empty(), "`{whole}` must ride whole");
        }
    }

    /// The soft hyphen is never ink, and what it becomes depends on `hyphens`.
    #[test]
    fn the_soft_hyphen_is_lifted_out_and_becomes_an_opportunity_only_where_asked() {
        // `manual`: the conditional hyphen is the word's only opportunity.
        let (word, cuts) = opportunities("ex\u{ad}ample", Hyphens::Manual);
        assert_eq!(word, "example");
        assert_eq!(cuts, vec![2]);
        // `auto` with a conditional hyphen of its own: the dictionary is ignored, the
        // section's rule.
        let (word, cuts) = opportunities("ex\u{ad}happiness", Hyphens::Auto);
        assert_eq!(word, "exhappiness");
        assert_eq!(cuts, vec![2], "the conditional hyphen beats the dictionary");
        // `auto` without one: the dictionary's opportunities.
        let (word, cuts) = opportunities("happiness", Hyphens::Auto);
        assert_eq!(word, "happiness");
        assert_eq!(cuts, vec![5]);
        // `none`: neither, and the soft hyphen is still not ink.
        let (word, cuts) = opportunities("ex\u{ad}ample", Hyphens::None);
        assert_eq!(word, "example");
        assert!(cuts.is_empty());
        // A soft hyphen at either end of a word breaks nothing there.
        let (_, cuts) = opportunities("\u{ad}example\u{ad}", Hyphens::Manual);
        assert!(cuts.is_empty());
        // Every conditional hyphen of a word is an opportunity, in order.
        let (word, cuts) = opportunities("ex\u{ad}am\u{ad}ple", Hyphens::Manual);
        assert_eq!(word, "example");
        assert_eq!(cuts, vec![2, 4]);
    }
}
