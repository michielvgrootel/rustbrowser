//! The line break opportunities a word carries, per §CSS-TEXT-3 §5.1 (`word-break`).
//!
//! `word-break: normal` — the default — lets a line break between two characters wherever the
//! Unicode Line Breaking Algorithm (UAX #14) allows one. That is what makes CJK wrap at all: a
//! sentence written with no spaces between its words is one run to the tokenizer, and between two
//! ideographs UAX #14 allows a break, so the run is not one unbreakable atom but a line of
//! characters a line may be set from. `keep-all` forbids exactly those letter-to-letter breaks,
//! so the same run stays whole. `break-all` and the deprecated `break-word` are not dealt with
//! here: the breaker cuts those at every character of its own accord (§5.1), so there is nothing
//! for the line-breaking algorithm to add.
//!
//! The algorithm is not reimplemented. This module calls `unicode-linebreak`, the reference Rust
//! implementation of UAX #14, which the engine already carries as a dependency of `cosmic-text`;
//! re-implementing its rule set and class tables by hand would be more code and less correct.
//! What the module adds is the `word-break` gate and the offset convention the breaker wants:
//! byte offsets into the word at which a line may break, with the end of the word left out —
//! that end is where the next atom begins, not a break inside this one.
//!
//! UAX #14's own prohibitive rules come with the crate: a line does not break before a closing
//! punctuation mark or after an opening one, nor between a letter and the combining mark that
//! follows it. What is *not* modelled, and is named as such, is the `line-break` property's
//! tailoring of those rules (§6.2, whose `strict` and `loose` values widen or narrow the kinsoku
//! sets), `text-spacing-trim`, and the scripts that need lexical resources to break correctly
//! rather than by rule alone.

use frits_core::style::WordBreak;
use unicode_linebreak::{linebreaks, BreakOpportunity};

/// The places a line may break inside `word`, as byte offsets into it, under `word_break`.
///
/// Only `normal` reaches in here: it returns every UAX #14 opportunity that falls inside the
/// word, so the breaker may set a line from any of them. The other values return none —
/// `keep-all` because the letter-to-letter breaks UAX #14 would offer are exactly what it
/// forbids, `break-all` and `break-word` because the breaker cuts those at every character
/// without asking the algorithm where.
pub fn opportunities(word: &str, word_break: WordBreak) -> Vec<usize> {
    if word_break != WordBreak::Normal {
        return Vec::new();
    }
    let end = word.len();
    linebreaks(word)
        .filter(|(offset, opportunity)| {
            *offset < end
                && matches!(
                    opportunity,
                    BreakOpportunity::Allowed | BreakOpportunity::Mandatory
                )
        })
        .map(|(offset, _)| offset)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of CJK carries a break between every two of its characters: that is the whole
    /// reason this module exists, and the property the breaker leans on to set CJK at all.
    #[test]
    fn cjk_breaks_between_every_character_under_normal() {
        let word = "中文测试";
        let lb = opportunities(word, WordBreak::Normal);
        // Four characters, three gaps between them — and none at the end, which is where the
        // next atom begins rather than a break inside this word.
        assert_eq!(
            lb,
            vec![
                "中".len(),
                "中".len() + "文".len(),
                "中".len() + "文".len() + "测".len()
            ],
            "a CJK run should offer a break between every two characters, got {lb:?}"
        );
    }

    /// `keep-all` forbids the letter-to-letter breaks UAX #14 would offer, so the same run that
    /// breaks freely under `normal` carries nowhere to break under `keep-all`.
    #[test]
    fn keep_all_forbids_the_letter_to_letter_breaks() {
        let word = "中文测试";
        assert!(
            opportunities(word, WordBreak::KeepAll).is_empty(),
            "keep-all must offer no break inside a CJK run"
        );
    }

    /// `break-all` and `break-word` are the breaker's to cut at every character; the algorithm
    /// has nothing to add, so they carry no opportunities of their own.
    #[test]
    fn break_all_and_break_word_carry_no_opportunities_here() {
        let word = "中文测试";
        assert!(opportunities(word, WordBreak::BreakAll).is_empty());
        assert!(opportunities(word, WordBreak::BreakWord).is_empty());
    }

    /// A Latin word carries no break between its letters under `normal` — UAX #14 offers none
    /// between two alphabetic characters — so Latin keeps wrapping at spaces and hyphens alone,
    /// exactly as it did before this module existed.
    #[test]
    fn latin_word_carries_no_break_between_its_letters() {
        assert!(
            opportunities("hello", WordBreak::Normal).is_empty(),
            "a Latin word must not break between its letters"
        );
        // What UAX #14 does offer inside a Latin run is a break after a hyphen, which is where
        // `well-known` may be set.
        assert_eq!(
            opportunities("well-known", WordBreak::Normal),
            vec!["well-".len()],
            "a break after the hyphen is a UAX #14 opportunity"
        );
    }

    /// UAX #14's prohibitive rules come with the crate: a line does not break before a closing
    /// punctuation mark. The ideograph and the closing mark that follows it are not a break.
    #[test]
    fn no_break_before_a_closing_punctuation_mark() {
        // 。 U+3002 is a closing punctuation mark; UAX #14 forbids a break before it, so the run
        // 汉。 offers no break between the two.
        assert!(
            opportunities("汉。", WordBreak::Normal).is_empty(),
            "a break before a closing punctuation mark is forbidden by UAX #14"
        );
    }
}
