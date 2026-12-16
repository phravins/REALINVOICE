//! Document numbering: `RI-YYYY-NNNN` for invoices, `CN-YYYY-NNNN` for credit notes,
//! `Q-YYYY-NNNN` for quotations, each sequential within an Indian financial year.
//!
//! # Series tags, and why a number carries one
//!
//! Every node counts from the highest number in its OWN database. Two nodes that have
//! never spoken therefore both issue `RI-2026-0001`, and go on agreeing forever — the
//! second node's bills are refused by sync as a collision, so its numbers never reach
//! the first node to push its counter along. A shop with a till and a back office cannot
//! bill from both.
//!
//! So a node may be given a **series tag**, which goes between the prefix and the year:
//! `RI-A-2026-0001`. Rule 46(b) of the CGST Rules allows an invoice number "in one or
//! multiple series", and the tag is what names the series — it belongs with the prefix,
//! not glued to the sequence, because `RI-A` is the series and `0001` is its first
//! document.
//!
//! The same rule (and Rule 53, for credit notes) caps the number at **sixteen
//! characters**. `MAX_SERIES_TAG` keeps the first ten thousand inside it:
//! `RI-XXX-2026-9999` is exactly sixteen. Past 9,999 the sequence grows a digit, so how
//! many documents a series can number in a year depends on its tag
//! ([`series_capacity`]): 9,999 with three characters, 99,999 with two, 9,99,999 with
//! one, and 9,99,99,999 with none. A series that is full refuses the next number rather
//! than print a seventeenth character; a shorter tag starts a new series.
//!
//! An empty tag produces the old format byte for byte, and that is the whole of the
//! compatibility story. Numbers already issued are on printed invoices and in filed
//! returns, so nothing is ever renumbered: the untagged series belongs to whoever has no
//! tag, and only a *second* node needs to be given one.
//!
//! The financial year runs 1 April to 31 March, and `YYYY` is the year it *starts* in:
//! 2026-09-11 and 2027-02-11 both sit in FY 2026 and share one counter, which resets to
//! 0001 on 2027-04-01.
//!
//! The series are **separate counters**, as GST expects: an invoice and a credit note
//! raised the same afternoon are `RI-2026-0007` and `CN-2026-0001`. They share the
//! formatting and the financial-year rule so a change to any of them lands in one place.

use chrono::{Datelike, NaiveDate};

use crate::error::{CoreError, Result};

/// Financial year a date belongs to, named by its starting year.
pub fn financial_year(date: NaiveDate) -> i32 {
    if date.month() >= 4 {
        date.year()
    } else {
        date.year() - 1
    }
}

/// The longest a series tag may be.
///
/// Three, so that the longest number this module can produce — `RI-XXX-2026-0001` — is
/// exactly the sixteen characters Rule 46(b) allows. A fourth character would make every
/// invoice from a tagged node non-compliant, which is not a thing to discover at filing
/// time, so it is a hard limit rather than a guideline.
pub const MAX_SERIES_TAG: usize = 3;

/// Checks a series tag, returning it in the form it will be stored and printed in.
///
/// Upper case, because the tag is read off paper and typed back in by people, and `a`
/// and `A` must not be two series. Letters and digits only: the format is delimited by
/// hyphens, so a tag containing one would produce a number that cannot be read back.
///
/// The empty tag is valid and means "no tag" — a node that has not been given one, which
/// is every node that exists today.
pub fn check_series_tag(tag: &str) -> Result<String> {
    let tag = tag.trim().to_ascii_uppercase();
    if tag.is_empty() {
        return Ok(tag);
    }
    if tag.chars().count() > MAX_SERIES_TAG {
        return Err(CoreError::Invalid(format!(
            "a series tag can be at most {MAX_SERIES_TAG} characters, and {tag:?} is {} \u{2014} \
             a longer one would push the invoice number past the sixteen characters GST allows",
            tag.chars().count()
        )));
    }
    if !tag.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return Err(CoreError::Invalid(format!(
            "a series tag can only use letters and digits, and {tag:?} does not \u{2014} a hyphen \
             or a space would produce a number nothing can read back"
        )));
    }
    Ok(tag)
}

/// The prefix on an invoice number.
pub const INVOICE_PREFIX: &str = "RI";

/// The prefix on a credit note number. A different series, not a variant of the same one.
pub const CREDIT_NOTE_PREFIX: &str = "CN";

/// The prefix on a quotation number.
///
/// A third separate counter. A quote is an offer, not a tax document, and a number that
/// could be mistaken for an invoice number is a number somebody will eventually pay
/// against — or file a return on.
pub const QUOTE_PREFIX: &str = "Q";

/// The most characters GST allows a tax invoice or credit note number: Rule 46(b) and
/// Rule 53, "not exceeding sixteen characters".
pub const MAX_TAX_DOCUMENT_NO: usize = 16;

/// Whether a series numbers tax documents, and so is held to sixteen characters. A
/// quotation is an offer, not a tax document, and is not.
fn is_tax_document(prefix: &str) -> bool {
    prefix == INVOICE_PREFIX || prefix == CREDIT_NOTE_PREFIX
}

/// The most documents `prefix`'s series can number in one financial year with `tag`, and
/// stay within sixteen characters. Everything but the sequence is fixed (`RI-`, the tag
/// and its hyphen, `2026-`), so what is left is how many digits the sequence may grow to.
pub fn series_capacity(prefix: &str, tag: &str) -> u32 {
    if !is_tax_document(prefix) {
        return u32::MAX;
    }
    let tag_part = if tag.is_empty() { 0 } else { tag.chars().count() + 1 };
    let fixed = prefix.chars().count() + 1 + tag_part + "2026-".len();
    let digits = MAX_TAX_DOCUMENT_NO.saturating_sub(fixed).min(9) as u32;
    10u32.pow(digits).saturating_sub(1)
}

/// `n` with Indian digit grouping: 9,999 / 99,999 / 9,99,999. How the shop reads numbers.
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    if digits.len() <= 3 {
        return digits;
    }
    let (head, last3) = digits.split_at(digits.len() - 3);
    let mut pairs: Vec<&str> = Vec::new();
    let mut rest = head;
    while rest.len() > 2 {
        let (front, pair) = rest.split_at(rest.len() - 2);
        pairs.push(pair);
        rest = front;
    }
    pairs.push(rest);
    pairs.reverse();
    format!("{},{last3}", pairs.join(","))
}

/// Formats a sequence number for a financial year, in `tag`'s series.
pub fn format_invoice_no(tag: &str, fy: i32, sequence: u32) -> String {
    format_document_no(INVOICE_PREFIX, tag, fy, sequence)
}

/// Formats a credit note number.
pub fn format_credit_note_no(tag: &str, fy: i32, sequence: u32) -> String {
    format_document_no(CREDIT_NOTE_PREFIX, tag, fy, sequence)
}

/// Formats a quotation number.
pub fn format_quote_no(tag: &str, fy: i32, sequence: u32) -> String {
    format_document_no(QUOTE_PREFIX, tag, fy, sequence)
}

/// `PREFIX-YYYY-NNNN`, or `PREFIX-TAG-YYYY-NNNN` where the node has a series tag.
pub fn format_document_no(prefix: &str, tag: &str, fy: i32, sequence: u32) -> String {
    if tag.is_empty() {
        format!("{prefix}-{fy}-{sequence:04}")
    } else {
        format!("{prefix}-{tag}-{fy}-{sequence:04}")
    }
}

/// The `LIKE` pattern matching exactly one series' numbers in one financial year.
///
/// Needed because a node continues ITS OWN series and no other. Asking the database for
/// the highest `RI-%` would hand a tagged node the untagged node's count, and the two
/// would walk over each other's numbers from then on.
///
/// Both forms are literal up to the sequence, so they cannot match each other: the
/// untagged pattern `RI-2026-%` requires `2026` immediately after `RI-`, which
/// `RI-A-2026-0001` does not have.
pub fn series_like(prefix: &str, tag: &str, fy: i32) -> String {
    if tag.is_empty() {
        format!("{prefix}-{fy}-%")
    } else {
        format!("{prefix}-{tag}-{fy}-%")
    }
}

/// Pulls the sequence back out of an invoice number, for continuing a series.
/// Returns `None` for anything that isn't one of ours or isn't in `fy`.
pub fn parse_sequence(tag: &str, invoice_no: &str, fy: i32) -> Option<u32> {
    parse_document_sequence(INVOICE_PREFIX, tag, invoice_no, fy)
}

/// As [`parse_sequence`], for any series. The prefix must match: a credit note number
/// handed to the invoice series is not a number with the wrong year, it is the wrong
/// document, and treating it as one would merge two counters that must stay apart.
pub fn parse_document_sequence(prefix: &str, tag: &str, number: &str, fy: i32) -> Option<u32> {
    let rest = number.strip_prefix(prefix)?.strip_prefix('-')?;
    // The tag is stripped rather than guessed at. Reading it as "whatever sits before the
    // year" would mean deciding, for `RI-202-2026-0001`, which of two number-shaped
    // segments is the year — and a node must not continue a series that is not its own,
    // so the answer has to come from the caller and not from the string.
    let rest = if tag.is_empty() { rest } else { rest.strip_prefix(tag)?.strip_prefix('-')? };
    let (year, seq) = rest.split_once('-')?;
    if year.parse::<i32>().ok()? != fy {
        return None;
    }
    seq.parse::<u32>().ok()
}

/// The next number in `fy`, given the highest already issued in it.
pub fn next_invoice_no(tag: &str, fy: i32, highest_existing: Option<&str>) -> Result<String> {
    next_document_no(INVOICE_PREFIX, tag, fy, highest_existing)
}

/// The next credit note number in `fy`.
pub fn next_credit_note_no(tag: &str, fy: i32, highest_existing: Option<&str>) -> Result<String> {
    next_document_no(CREDIT_NOTE_PREFIX, tag, fy, highest_existing)
}

/// The next quotation number in `fy`.
pub fn next_quote_no(tag: &str, fy: i32, highest_existing: Option<&str>) -> Result<String> {
    next_document_no(QUOTE_PREFIX, tag, fy, highest_existing)
}

/// The next number in a series.
pub fn next_document_no(
    prefix: &str,
    tag: &str,
    fy: i32,
    highest_existing: Option<&str>,
) -> Result<String> {
    let last = match highest_existing {
        Some(no) => parse_document_sequence(prefix, tag, no, fy)
            .ok_or_else(|| CoreError::Invalid(format!("unparseable document number: {no}")))?,
        None => 0,
    };
    let next = last
        .checked_add(1)
        .ok_or_else(|| CoreError::Invalid(format!("{prefix} sequence exhausted for FY {fy}")))?;

    // Refused rather than printed: a seventeen-character invoice number is wrong on paper
    // and in the return, and nothing can renumber it afterwards. A full series is
    // closed, not broken, and the way on is a new one.
    let capacity = series_capacity(prefix, tag);
    if next > capacity {
        let series = format_document_no(prefix, tag, fy, 0);
        let series = series.trim_end_matches("-0000");
        return Err(CoreError::Invalid(format!(
            "the {series} series has used all {} numbers it has this financial year \u{2014} \
             one more would be longer than the sixteen characters GST allows. Give this till \
             a shorter series tag in Settings \u{203a} Sync: that starts a new series, which \
             GST permits, and billing carries on.",
            grouped(capacity)
        )));
    }
    Ok(format_document_no(prefix, tag, fy, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn financial_year_starts_in_april() {
        assert_eq!(financial_year(d(2026, 4, 1)), 2026);
        assert_eq!(financial_year(d(2026, 9, 11)), 2026);
        assert_eq!(financial_year(d(2027, 3, 31)), 2026);
        assert_eq!(financial_year(d(2027, 4, 1)), 2027);
        assert_eq!(financial_year(d(2026, 1, 15)), 2025);
    }

    #[test]
    fn numbers_are_zero_padded_to_four_digits() {
        assert_eq!(format_invoice_no("", 2026, 1), "RI-2026-0001");
        assert_eq!(format_invoice_no("", 2026, 42), "RI-2026-0042");
        assert_eq!(format_invoice_no("", 2026, 10_000), "RI-2026-10000");
    }

    #[test]
    fn the_series_continues_from_the_highest_issued() {
        assert_eq!(next_invoice_no("", 2026, None).unwrap(), "RI-2026-0001");
        assert_eq!(next_invoice_no("", 2026, Some("RI-2026-0001")).unwrap(), "RI-2026-0002");
        assert_eq!(next_invoice_no("", 2026, Some("RI-2026-0999")).unwrap(), "RI-2026-1000");
    }

    #[test]
    fn a_new_financial_year_restarts_at_one() {
        // Nothing issued in FY 2027 yet, even though FY 2026 got to 0500.
        assert_eq!(next_invoice_no("", 2027, None).unwrap(), "RI-2027-0001");
        assert_eq!(parse_sequence("", "RI-2026-0500", 2027), None);
    }

    #[test]
    fn foreign_numbers_are_rejected() {
        assert_eq!(parse_sequence("", "INV/2026/1", 2026), None);
        assert_eq!(parse_sequence("", "RI-2026-abcd", 2026), None);
        assert!(next_invoice_no("", 2026, Some("INV/2026/1")).is_err());
    }

    #[test]
    fn credit_notes_run_their_own_series() {
        // Separate counters, as GST expects: the first credit note of a year is 0001
        // however many invoices came before it.
        assert_eq!(next_credit_note_no("", 2026, None).unwrap(), "CN-2026-0001");
        assert_eq!(next_credit_note_no("", 2026, Some("CN-2026-0007")).unwrap(), "CN-2026-0008");
        assert_eq!(format_credit_note_no("", 2026, 42), "CN-2026-0042");

        // And the series do not read each other's numbers. An invoice number offered to
        // the credit note series is the wrong document, not a number to continue from.
        assert!(parse_document_sequence("CN", "", "RI-2026-0007", 2026).is_none());
        assert!(parse_document_sequence("RI", "", "CN-2026-0007", 2026).is_none());
        assert!(next_credit_note_no("", 2026, Some("RI-2026-0007")).is_err());
        assert!(next_invoice_no("", 2026, Some("CN-2026-0007")).is_err());

        // The year still has to match, in either series.
        assert!(parse_document_sequence("CN", "", "CN-2025-0007", 2026).is_none());
    }

    /* ------------------------------------------------------------- series tags */

    #[test]
    fn a_node_without_a_tag_numbers_exactly_as_it_always_did() {
        // The whole compatibility story. Numbers already issued are on printed invoices
        // and in filed returns, so the untagged shape has to be byte-for-byte what it
        // was before tags existed.
        assert_eq!(format_invoice_no("", 2026, 7), "RI-2026-0007");
        assert_eq!(format_credit_note_no("", 2026, 7), "CN-2026-0007");
        assert_eq!(format_quote_no("", 2026, 7), "Q-2026-0007");
        assert_eq!(next_invoice_no("", 2026, Some("RI-2026-0041")).unwrap(), "RI-2026-0042");
    }

    #[test]
    fn a_tagged_node_runs_a_series_of_its_own() {
        assert_eq!(format_invoice_no("A", 2026, 1), "RI-A-2026-0001");
        assert_eq!(next_invoice_no("A", 2026, None).unwrap(), "RI-A-2026-0001");
        assert_eq!(next_invoice_no("A", 2026, Some("RI-A-2026-0041")).unwrap(), "RI-A-2026-0042");
    }

    #[test]
    fn a_node_will_not_continue_a_series_that_is_not_its_own() {
        // The failure this prevents: node B reads node A's highest number, continues
        // from it, and the two walk over each other's numbers from then on. B's series
        // is B's, and A's number is not a number B can count from.
        assert_eq!(parse_sequence("B", "RI-A-2026-0041", 2026), None);
        assert!(next_invoice_no("B", 2026, Some("RI-A-2026-0041")).is_err());

        // In both directions: untagged is a series too, not a wildcard.
        assert_eq!(parse_sequence("", "RI-A-2026-0041", 2026), None);
        assert_eq!(parse_sequence("A", "RI-2026-0041", 2026), None);
    }

    #[test]
    fn a_numeric_tag_is_not_mistaken_for_the_year() {
        // `RI-202-2026-0001` has two number-shaped segments. Reading the tag as
        // "whatever sits before the year" would have to guess which; the tag comes from
        // the caller instead, so there is nothing to guess.
        assert_eq!(parse_sequence("202", "RI-202-2026-0001", 2026), Some(1));
        assert_eq!(parse_sequence("202", "RI-202-2025-0001", 2026), None, "wrong year");
        assert_eq!(format_invoice_no("202", 2026, 1), "RI-202-2026-0001");
    }

    #[test]
    fn the_longest_number_a_tag_can_produce_is_the_sixteen_gst_allows() {
        // Rule 46(b) caps the serial number at sixteen characters. This is the boundary
        // `MAX_SERIES_TAG` was chosen against.
        let longest = format_invoice_no("XYZ", 2026, 9999);
        assert_eq!(longest, "RI-XYZ-2026-9999");
        assert_eq!(longest.chars().count(), 16);
        assert_eq!(format_credit_note_no("XYZ", 2026, 9999).chars().count(), 16);
    }

    #[test]
    fn how_many_a_series_holds_depends_on_its_tag() {
        assert_eq!(series_capacity(INVOICE_PREFIX, "XYZ"), 9_999);
        assert_eq!(series_capacity(INVOICE_PREFIX, "XY"), 99_999);
        assert_eq!(series_capacity(INVOICE_PREFIX, "X"), 999_999);
        assert_eq!(series_capacity(INVOICE_PREFIX, ""), 99_999_999);
        assert_eq!(series_capacity(CREDIT_NOTE_PREFIX, "XYZ"), 9_999);
        // An offer is not a tax document.
        assert_eq!(series_capacity(QUOTE_PREFIX, "XYZ"), u32::MAX);

        // And each capacity is exactly the last number that fits.
        for tag in ["XYZ", "XY", "X", ""] {
            let last = format_invoice_no(tag, 2026, series_capacity(INVOICE_PREFIX, tag));
            assert_eq!(last.chars().count(), MAX_TAX_DOCUMENT_NO, "{last}");
        }
    }

    #[test]
    fn past_9999_the_sequence_grows_a_digit_while_it_still_fits() {
        assert_eq!(next_invoice_no("", 2026, Some("RI-2026-9999")).unwrap(), "RI-2026-10000");
        assert_eq!(
            next_invoice_no("XY", 2026, Some("RI-XY-2026-9999")).unwrap(),
            "RI-XY-2026-10000"
        );
        assert_eq!(
            next_quote_no("XYZ", 2026, Some("Q-XYZ-2026-9999")).unwrap(),
            "Q-XYZ-2026-10000"
        );
    }

    #[test]
    fn a_full_series_refuses_the_next_number_and_says_what_to_do() {
        let err = next_invoice_no("XYZ", 2026, Some("RI-XYZ-2026-9999")).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("RI-XYZ-2026"), "{message}");
        assert!(message.contains("9,999"), "{message}");
        assert!(message.contains("shorter series tag"), "{message}");
        assert!(next_credit_note_no("XYZ", 2026, Some("CN-XYZ-2026-9999")).is_err());
        assert!(next_invoice_no("XY", 2026, Some("RI-XY-2026-99999")).is_err());
    }

    #[test]
    fn capacities_read_the_way_the_shop_writes_them() {
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(9_999), "9,999");
        assert_eq!(grouped(99_999), "99,999");
        assert_eq!(grouped(999_999), "9,99,999");
        assert_eq!(grouped(99_999_999), "9,99,99,999");
    }

    #[test]
    fn a_tag_is_checked_before_it_can_reach_a_number() {
        assert_eq!(check_series_tag("a").unwrap(), "A", "stored upper case");
        assert_eq!(check_series_tag("  b2 ").unwrap(), "B2", "trimmed");
        assert_eq!(check_series_tag("").unwrap(), "", "no tag is a valid answer");
        assert_eq!(check_series_tag("   ").unwrap(), "", "and so is only spaces");

        // Too long: the next character would cost GST compliance.
        assert!(check_series_tag("ABCD").is_err());
        // A hyphen would produce a number that cannot be read back.
        assert!(check_series_tag("A-B").is_err());
        assert!(check_series_tag("A B").is_err());
        assert!(check_series_tag("A/B").is_err());
    }

    #[test]
    fn a_series_pattern_matches_its_own_numbers_and_no_others() {
        assert_eq!(series_like("RI", "", 2026), "RI-2026-%");
        assert_eq!(series_like("RI", "A", 2026), "RI-A-2026-%");

        // The property that matters: neither pattern can match the other's numbers, so
        // asking the database for "my highest" cannot return somebody else's.
        let untagged = series_like("RI", "", 2026).replace('%', "0001");
        let tagged = series_like("RI", "A", 2026).replace('%', "0001");
        assert_eq!(untagged, "RI-2026-0001");
        assert_eq!(tagged, "RI-A-2026-0001");
        assert!(!tagged.starts_with("RI-2026-"));
        assert!(!untagged.starts_with("RI-A-2026-"));
    }
}
