//! GST split and invoice totals.
//!
//! One rule drives everything: compare the buyer's place of supply against the seller's
//! home state. Same state is an intra-state sale, and the item's GST rate is split evenly
//! into CGST and SGST. Different states is an inter-state sale, and the whole rate is
//! charged as IGST.

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::models::DiscountType;

/// Seller's home state until the company profile names one. Tamil Nadu.
pub const DEFAULT_HOME_STATE: &str = "TN";

/// Rounds money to paise, half away from zero, the way a printed invoice rounds.
pub fn round_money(amount: f64) -> f64 {
    (amount * 100.0).round() / 100.0
}

/// True when the sale is intra-state and therefore CGST + SGST rather than IGST.
///
/// Compared by GST state code, so the abbreviations in common use for one state (OD and
/// OR, TS and TG, UK and UT, CG and CT, DN and DD) agree: an office that writes the
/// seller as `OR` and a till that stored the buyer as `OD` are still in one state. Text
/// that is not a known abbreviation falls back to a case- and space-insensitive match,
/// so "tn", "TN " and "TN" agree as they always have.
pub fn is_intra_state(home_state: &str, place_of_supply: &str) -> bool {
    match (state_gst_code(home_state), state_gst_code(place_of_supply)) {
        (Some(a), Some(b)) => a == b,
        _ => home_state.trim().eq_ignore_ascii_case(place_of_supply.trim()),
    }
}

/// The three GST buckets. Exactly one of (cgst, sgst) or igst is ever non-zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TaxSplit {
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
}

impl TaxSplit {
    pub fn total(&self) -> f64 {
        round_money(self.cgst + self.sgst + self.igst)
    }
}

/// A line reduced to just what the tax maths needs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TaxableLine {
    pub qty: f64,
    pub rate: f64,
    /// Total GST percentage for the item, e.g. 18.0.
    pub tax_rate: f64,
}

impl TaxableLine {
    /// Taxable value of the line, before GST.
    pub fn line_total(&self) -> f64 {
        round_money(self.qty * self.rate)
    }
}

/// Splits the tax on one taxable value.
pub fn split_line_tax(taxable_value: f64, tax_rate: f64, intra_state: bool) -> TaxSplit {
    let tax = taxable_value * tax_rate / 100.0;
    if intra_state {
        let half = round_money(tax / 2.0);
        TaxSplit { cgst: half, sgst: half, igst: 0.0 }
    } else {
        TaxSplit { cgst: 0.0, sgst: 0.0, igst: round_money(tax) }
    }
}

/// Everything that goes on the totals block of an invoice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct InvoiceTotals {
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
}

/// Totals an invoice with no discounts. Tax is split per line and then summed, so lines
/// at different GST rates on one invoice each get their own correct split.
///
/// This is [`compute_discounted_totals`] with nothing to discount, rather than a second
/// implementation of the same arithmetic — an undiscounted bill and a discounted one
/// cannot drift apart, because there is only one of them. It cannot fail: every
/// validation in that function is about a discount, and there are none here.
pub fn compute_totals(
    lines: &[TaxableLine],
    home_state: &str,
    place_of_supply: &str,
) -> InvoiceTotals {
    let plain: Vec<DiscountedLine> =
        lines.iter().map(|l| DiscountedLine::plain(l.qty, l.rate, l.tax_rate)).collect();

    let totals =
        compute_discounted_totals(&plain, DiscountType::None, 0.0, home_state, place_of_supply)
            .expect("an invoice with no discounts has nothing that can fail validation");

    InvoiceTotals {
        subtotal: totals.subtotal,
        cgst: totals.cgst,
        sgst: totals.sgst,
        igst: totals.igst,
        grand_total: totals.grand_total,
    }
}

// ------------------------------------------------------------------ discounts

/// One line as billed, before any of the maths has been done to it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DiscountedLine {
    pub qty: f64,
    /// The price-list-resolved rate. Discounts come off this, never the other way round.
    pub rate: f64,
    pub tax_rate: f64,
    pub discount_type: DiscountType,
    pub discount_value: f64,
}

impl DiscountedLine {
    pub fn plain(qty: f64, rate: f64, tax_rate: f64) -> Self {
        DiscountedLine {
            qty,
            rate,
            tax_rate,
            discount_type: DiscountType::None,
            discount_value: 0.0,
        }
    }

    /// `qty * rate`, before any discount. The "what it would have cost" figure.
    pub fn line_gross(&self) -> f64 {
        round_money(self.qty * self.rate)
    }
}

/// What one line came to once every discount had been taken off it. Every field here is
/// stored on the invoice line as-is; nothing recomputes them afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PricedLine {
    pub line_gross: f64,
    /// This line's own discount, in rupees.
    pub discount_amount: f64,
    /// This line's share of the invoice-level discount, in rupees.
    pub invoice_discount_share: f64,
    /// `line_gross - discount_amount - invoice_discount_share`. What tax was charged on.
    pub taxable_value: f64,
    pub tax_rate: f64,
    pub tax: TaxSplit,
}

/// An invoice's totals with the discount working shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DiscountedTotals {
    /// Sum of every line's `qty * rate`, before any discount.
    pub pre_discount_subtotal: f64,
    /// Line-level discounts only.
    pub line_discount_total: f64,
    /// The invoice-level discount, in rupees, however it was expressed.
    pub invoice_discount_amount: f64,
    /// Both of the above. The single figure the summary panel shows.
    pub discount_amount: f64,
    /// The taxable value: what is left after every discount, and what tax was charged on.
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    pub lines: Vec<PricedLine>,
}

/// Rupees off, from a type and a value, applied to `base`.
///
/// Refuses a discount larger than what it is being taken off. A bill cannot go negative,
/// and a shop that means to give something away enters its price as zero rather than
/// discounting it by more than it costs.
fn discount_amount(kind: DiscountType, value: f64, base: f64, what: &str) -> Result<f64> {
    if matches!(kind, DiscountType::None) {
        return Ok(0.0);
    }
    if !value.is_finite() || value < 0.0 {
        return Err(CoreError::Invalid(format!("{what} discount must be 0 or more")));
    }

    let amount = match kind {
        DiscountType::None => 0.0,
        DiscountType::Percentage => {
            if value > 100.0 {
                return Err(CoreError::Invalid(format!(
                    "{what} discount cannot be more than 100%, got {value}%"
                )));
            }
            round_money(base * value / 100.0)
        }
        DiscountType::Flat => round_money(value),
    };

    if amount > base + MONEY_EPSILON {
        return Err(CoreError::Invalid(format!(
            "{what} discount of {amount:.2} is more than the {base:.2} it comes off"
        )));
    }
    Ok(amount.min(base))
}

/// Tolerance for comparing two money figures that should be equal. Half a paisa: closer
/// than that and the difference cannot survive being rounded onto an invoice.
pub const MONEY_EPSILON: f64 = 0.005;

/// Totals an invoice with discounts, in the order GST requires.
///
/// Per line: `qty * rate`, less that line's own discount, less its share of the
/// invoice-level discount — and *then* tax, on what is left. Tax is never computed on a
/// price the customer was not charged.
///
/// # Why the invoice-level discount is apportioned across lines
///
/// It would be simpler to take the invoice discount off the subtotal as one deduction and
/// tax the result. That only works if every line on the bill carries the same GST rate,
/// and this catalogue ships items at 5%, 18% and 28% — a single discounted subtotal has no
/// one rate to be taxed at, so the simple version would have to pick one and would be
/// wrong on every mixed-rate bill.
///
/// So the discount is split across the lines in proportion to what each contributes to the
/// subtotal *after* line discounts — which is the amount the invoice discount is actually
/// being calculated on — and each line is then taxed at its own rate on its own reduced
/// base. The share is stored per line, so the tax on any line can be re-derived from that
/// line alone by an auditor who never sees this function.
///
/// Rounding each share to paise leaves a residue of a paisa or two, which is put on the
/// last line that has anything to discount. The shares therefore sum to exactly the
/// invoice discount, rather than to a figure that is nearly it: an invoice whose parts do
/// not add up to its total is worse than one whose last line absorbs a paisa.
pub fn compute_discounted_totals(
    lines: &[DiscountedLine],
    invoice_discount_type: DiscountType,
    invoice_discount_value: f64,
    home_state: &str,
    place_of_supply: &str,
) -> Result<DiscountedTotals> {
    let intra_state = is_intra_state(home_state, place_of_supply);

    // (a) and (b): gross, then each line's own discount.
    let mut gross = Vec::with_capacity(lines.len());
    let mut own_discount = Vec::with_capacity(lines.len());
    let mut after_line_discount = Vec::with_capacity(lines.len());

    for line in lines {
        let line_gross = line.line_gross();
        let discount =
            discount_amount(line.discount_type, line.discount_value, line_gross, "a line")?;
        gross.push(line_gross);
        own_discount.push(discount);
        after_line_discount.push(round_money(line_gross - discount));
    }

    // (e) and (f): the invoice discount comes off the already-line-discounted subtotal,
    // not off the original.
    let pre_discount_subtotal = round_money(gross.iter().sum::<f64>());
    let line_discount_total = round_money(own_discount.iter().sum::<f64>());
    let after_line_total = round_money(after_line_discount.iter().sum::<f64>());
    let invoice_discount = discount_amount(
        invoice_discount_type,
        invoice_discount_value,
        after_line_total,
        "an invoice",
    )?;

    let shares = apportion(invoice_discount, &after_line_discount, after_line_total);

    // (c), (d) and (g): tax per line on what is left, then sum.
    let mut priced = Vec::with_capacity(lines.len());
    let mut totals = DiscountedTotals {
        pre_discount_subtotal,
        line_discount_total,
        invoice_discount_amount: invoice_discount,
        discount_amount: round_money(line_discount_total + invoice_discount),
        ..Default::default()
    };

    for (index, line) in lines.iter().enumerate() {
        let share = shares[index];
        let taxable_value = round_money(after_line_discount[index] - share);
        let tax = split_line_tax(taxable_value, line.tax_rate, intra_state);

        totals.subtotal += taxable_value;
        totals.cgst += tax.cgst;
        totals.sgst += tax.sgst;
        totals.igst += tax.igst;

        priced.push(PricedLine {
            line_gross: gross[index],
            discount_amount: own_discount[index],
            invoice_discount_share: share,
            taxable_value,
            tax_rate: line.tax_rate,
            tax,
        });
    }

    totals.subtotal = round_money(totals.subtotal);
    totals.cgst = round_money(totals.cgst);
    totals.sgst = round_money(totals.sgst);
    totals.igst = round_money(totals.igst);
    totals.grand_total = round_money(totals.subtotal + totals.cgst + totals.sgst + totals.igst);
    totals.lines = priced;
    Ok(totals)
}

/// Splits `amount` across `weights` in proportion, to the paisa, summing to exactly
/// `amount`. The rounding residue lands on the last weight that is not zero.
fn apportion(amount: f64, weights: &[f64], total_weight: f64) -> Vec<f64> {
    if amount <= 0.0 || total_weight <= 0.0 {
        return vec![0.0; weights.len()];
    }

    let mut shares: Vec<f64> =
        weights.iter().map(|w| round_money(amount * w / total_weight)).collect();

    let residue = round_money(amount - shares.iter().sum::<f64>());
    if residue != 0.0 {
        if let Some(last) = weights.iter().rposition(|w| *w > 0.0) {
            shares[last] = round_money(shares[last] + residue);
        }
    }
    shares
}

/* ======================================================= states, HSN and GSTIN
 *
 * The same rules the back office applies (`RealinvoiceCloud.Gst.States` and the item
 * changeset), restated here so a till standing alone refuses what the office would.
 */

/// The two-letter abbreviations a till stores a state as, with each state's two-digit
/// GST code. Where two abbreviations are in common use (OD/OR, TS/TG, UK/UT, CG/CT,
/// DN/DD) both are read, exactly as the back office reads them.
#[rustfmt::skip]
const STATE_CODES: &[(&str, &str)] = &[
    ("JK", "01"), ("HP", "02"), ("PB", "03"), ("CH", "04"), ("UK", "05"), ("UT", "05"),
    ("HR", "06"), ("DL", "07"), ("RJ", "08"), ("UP", "09"), ("BR", "10"), ("SK", "11"),
    ("AR", "12"), ("NL", "13"), ("MN", "14"), ("MZ", "15"), ("TR", "16"), ("ML", "17"),
    ("AS", "18"), ("WB", "19"), ("JH", "20"), ("OD", "21"), ("OR", "21"), ("CG", "22"),
    ("CT", "22"), ("MP", "23"), ("GJ", "24"), ("DN", "26"), ("DD", "26"), ("MH", "27"),
    ("KA", "29"), ("GA", "30"), ("LD", "31"), ("KL", "32"), ("TN", "33"), ("PY", "34"),
    ("AN", "35"), ("TS", "36"), ("TG", "36"), ("AP", "37"), ("LA", "38"), ("OT", "97"),
];

/// The GST state code for a two-letter abbreviation (`"TN"` → `"33"`), or `None` for
/// anything that is not one. Case and padding are ignored.
pub fn state_gst_code(abbreviation: &str) -> Option<&'static str> {
    let wanted = abbreviation.trim().to_ascii_uppercase();
    STATE_CODES.iter().find(|(abbr, _)| *abbr == wanted).map(|(_, code)| *code)
}

/// An HSN or SAC code as typed, made ready to store.
///
/// Whitespace anywhere is dropped (`"7214 10"` is `"721410"`) and a blank box means no
/// code. What is left must be 4, 6 or 8 digits: the lengths the GST rules print, and the
/// back office's own check, so a code a till accepts is one the office will too.
pub fn normalise_hsn_sac(code: Option<&str>) -> Result<Option<String>> {
    let Some(code) = code else { return Ok(None) };
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.is_empty() {
        return Ok(None);
    }
    if !matches!(code.len(), 4 | 6 | 8) || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(CoreError::Invalid(format!("HSN/SAC {code} must be 4, 6 or 8 digits")));
    }
    Ok(Some(code))
}

/// The check character a GSTIN's first fourteen characters call for.
///
/// GSTN's mod-36 checksum, as the back office computes it (`Gst.Gstin.check_character`):
/// each character's value in `0-9A-Z`, doubled at odd positions, its two base-36 digits
/// summed. A single mistyped character, the commonest way a GSTIN goes wrong, fails it.
pub fn gstin_check_character(gstin: &str) -> Option<char> {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let head = gstin.as_bytes().get(..14)?;
    let sum: u32 = head
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let value = ALPHABET.iter().position(|a| a == c).unwrap_or(0) as u32;
            let product = value * if i % 2 == 0 { 1 } else { 2 };
            product / 36 + product % 36
        })
        .sum();
    Some(ALPHABET[((36 - sum % 36) % 36) as usize] as char)
}

/// Checks a GSTIN as the back office does: its shape, its check character, and that it
/// belongs to `state`.
///
/// Fifteen characters: the two-digit state code, the ten-character PAN, an entity
/// number (1-9 or A-Z), `Z`, and the check character. The first two digits have to be
/// the seller's own state, because a GSTIN is issued per state and one from elsewhere on
/// a bill is wrong in a way the buyer's input-tax claim will find.
pub fn validate_gstin(gstin: &str, state: &str) -> Result<()> {
    let g = gstin.as_bytes();
    let pan_ok = g.len() == 15
        && g[2..7].iter().all(u8::is_ascii_uppercase)
        && g[7..11].iter().all(u8::is_ascii_digit)
        && g[11].is_ascii_uppercase();
    let shape_ok = pan_ok
        && g[0..2].iter().all(u8::is_ascii_digit)
        && (g[12].is_ascii_uppercase() || (b'1'..=b'9').contains(&g[12]))
        && g[13] == b'Z'
        && (g[14].is_ascii_uppercase() || g[14].is_ascii_digit());
    if !shape_ok {
        return Err(CoreError::Invalid(format!("{gstin} is not a valid GSTIN")));
    }
    if gstin_check_character(gstin) != Some(g[14] as char) {
        return Err(CoreError::Invalid(format!(
            "{gstin} is not a valid GSTIN (check digit does not match)"
        )));
    }
    match state_gst_code(state) {
        Some(code) if code.as_bytes() == &g[0..2] => Ok(()),
        _ => Err(CoreError::Invalid(format!(
            "GSTIN {gstin} is not registered in {}",
            state.trim().to_ascii_uppercase()
        ))),
    }
}

/// The PAN inside a GSTIN: characters 3 to 12.
pub fn pan_from_gstin(gstin: &str) -> Option<String> {
    gstin.get(2..12).map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(qty: f64, rate: f64, tax_rate: f64) -> TaxableLine {
        TaxableLine { qty, rate, tax_rate }
    }

    /// The worked example from the spec: a Tamil Nadu seller billing a Tamil Nadu buyer
    /// 1,05,000.00 at 18% pays 9,450 CGST + 9,450 SGST for a 1,23,900.00 grand total.
    #[test]
    fn intra_state_tamil_nadu_splits_into_cgst_and_sgst() {
        let totals = compute_totals(&[line(1.0, 105_000.0, 18.0)], "TN", "TN");

        assert_eq!(totals.subtotal, 105_000.00);
        assert_eq!(totals.cgst, 9_450.00);
        assert_eq!(totals.sgst, 9_450.00);
        assert_eq!(totals.igst, 0.0);
        assert_eq!(totals.grand_total, 123_900.00);
    }

    #[test]
    fn inter_state_charges_igst_at_the_full_rate() {
        let totals = compute_totals(&[line(1.0, 105_000.0, 18.0)], "TN", "KA");

        assert_eq!(totals.subtotal, 105_000.00);
        assert_eq!(totals.cgst, 0.0);
        assert_eq!(totals.sgst, 0.0);
        assert_eq!(totals.igst, 18_900.00);
        assert_eq!(totals.grand_total, 123_900.00);
    }

    /// Same money either way — only the buckets it lands in change.
    #[test]
    fn intra_and_inter_state_grand_totals_agree() {
        let lines = [line(3.0, 1_250.0, 12.0), line(2.0, 480.0, 5.0)];
        let intra = compute_totals(&lines, "TN", "TN");
        let inter = compute_totals(&lines, "TN", "MH");

        assert_eq!(intra.grand_total, inter.grand_total);
        assert_eq!(intra.cgst + intra.sgst, inter.igst);
    }

    #[test]
    fn mixed_rate_lines_are_taxed_per_line() {
        // 2 x 1,000 @ 18% -> 180 CGST + 180 SGST; 1 x 500 @ 5% -> 12.50 each.
        let totals = compute_totals(&[line(2.0, 1_000.0, 18.0), line(1.0, 500.0, 5.0)], "TN", "TN");

        assert_eq!(totals.subtotal, 2_500.00);
        assert_eq!(totals.cgst, 192.50);
        assert_eq!(totals.sgst, 192.50);
        assert_eq!(totals.grand_total, 2_885.00);
    }

    #[test]
    fn state_comparison_ignores_case_and_padding() {
        assert!(is_intra_state("TN", "tn"));
        assert!(is_intra_state("TN", " TN "));
        assert!(!is_intra_state("TN", "KA"));
    }

    #[test]
    fn line_totals_and_tax_round_to_paise() {
        // 3 x 33.335 = 100.005 -> 100.01, and 18% of that halves to 9.00 each.
        let l = line(3.0, 33.335, 18.0);
        assert_eq!(l.line_total(), 100.01);

        let split = split_line_tax(l.line_total(), l.tax_rate, true);
        assert_eq!(split.cgst, 9.00);
        assert_eq!(split.sgst, 9.00);
    }

    #[test]
    fn zero_rated_lines_add_no_tax() {
        let totals = compute_totals(&[line(4.0, 25.0, 0.0)], "TN", "TN");
        assert_eq!(totals.subtotal, 100.00);
        assert_eq!(totals.grand_total, 100.00);
        assert_eq!(totals.cgst, 0.0);
    }

    #[test]
    fn an_empty_invoice_totals_zero() {
        assert_eq!(compute_totals(&[], "TN", "TN"), InvoiceTotals::default());
    }

    // ------------------------------------------------------------- discounts

    fn disc(qty: f64, rate: f64, tax_rate: f64, kind: DiscountType, value: f64) -> DiscountedLine {
        DiscountedLine { qty, rate, tax_rate, discount_type: kind, discount_value: value }
    }

    /// The worked example, hand-calculated before the code was written.
    ///
    /// ```text
    ///   L1  1 x 45,000.00 @ 18%, no discount     gross 45,000.00
    ///   L2  5 x 12,000.00 @ 18%, 10% off         gross 60,000.00, less 6,000.00 = 54,000.00
    ///   invoice: flat 1,000.00 off
    ///
    ///   pre-discount subtotal   45,000.00 + 60,000.00           = 105,000.00
    ///   after line discounts    45,000.00 + 54,000.00           =  99,000.00
    ///   invoice discount apportioned over that 99,000.00:
    ///       L1  1,000.00 x 45,000/99,000 = 454.5454...          =     454.55
    ///       L2  1,000.00 x 54,000/99,000 = 545.4545...          =     545.45
    ///                                                   (sums to 1,000.00 exactly)
    ///   taxable   L1  45,000.00 - 454.55                        =  44,545.45
    ///             L2  54,000.00 - 545.45                        =  53,454.55
    ///                                                       total =  98,000.00
    ///   tax at 18% intra-state, 9% each side, per line:
    ///             L1  44,545.45 x 9% = 4,009.0905              ->  4,009.09
    ///             L2  53,454.55 x 9% = 4,810.9095              ->  4,810.91
    ///                                              CGST = SGST =   8,820.00
    ///   grand total  98,000.00 + 8,820.00 + 8,820.00            = 115,640.00
    /// ```
    #[test]
    fn the_worked_discount_example_matches_the_hand_calculation() {
        let totals = compute_discounted_totals(
            &[
                disc(1.0, 45_000.0, 18.0, DiscountType::None, 0.0),
                disc(5.0, 12_000.0, 18.0, DiscountType::Percentage, 10.0),
            ],
            DiscountType::Flat,
            1_000.0,
            "TN",
            "TN",
        )
        .unwrap();

        assert_eq!(totals.pre_discount_subtotal, 105_000.00);
        assert_eq!(totals.line_discount_total, 6_000.00);
        assert_eq!(totals.invoice_discount_amount, 1_000.00);
        assert_eq!(totals.discount_amount, 7_000.00);
        assert_eq!(totals.subtotal, 98_000.00);
        assert_eq!(totals.cgst, 8_820.00);
        assert_eq!(totals.sgst, 8_820.00);
        assert_eq!(totals.igst, 0.0);
        assert_eq!(totals.grand_total, 115_640.00);

        // And the per-line working the invoice will store.
        assert_eq!(totals.lines[0].line_gross, 45_000.00);
        assert_eq!(totals.lines[0].discount_amount, 0.0);
        assert_eq!(totals.lines[0].invoice_discount_share, 454.55);
        assert_eq!(totals.lines[0].taxable_value, 44_545.45);
        assert_eq!(totals.lines[0].tax.cgst, 4_009.09);

        assert_eq!(totals.lines[1].line_gross, 60_000.00);
        assert_eq!(totals.lines[1].discount_amount, 6_000.00);
        assert_eq!(totals.lines[1].invoice_discount_share, 545.45);
        assert_eq!(totals.lines[1].taxable_value, 53_454.55);
        assert_eq!(totals.lines[1].tax.cgst, 4_810.91);
    }

    /// Mixed GST rates, a flat line discount and a percentage invoice discount, also hand
    /// calculated. This is the case a single subtotal-level deduction gets wrong: there is
    /// no one rate to tax 69,479.16 at.
    ///
    /// ```text
    ///   L1  3 x    410.00 @ 28%, 7.5% off   1,230.00 -    92.25 =  1,137.75
    ///   L2  7 x  4,800.00 @  5%, flat 333  33,600.00 -   333.00 = 33,267.00
    ///   L3  1 x 45,000.00 @ 18%, none      45,000.00           = 45,000.00
    ///   pre-discount subtotal                                   = 79,830.00
    ///   after line discounts                                    = 79,404.75
    ///   invoice 12.5% of 79,404.75 = 9,925.59375               ->  9,925.59
    ///       L1  9,925.59 x  1,137.75/79,404.75 =   142.2186    ->    142.22
    ///       L2  9,925.59 x 33,267.00/79,404.75 = 4,158.3676    ->  4,158.37
    ///       L3  9,925.59 x 45,000.00/79,404.75 = 5,625.0035    ->  5,625.00
    ///   taxable   L1     995.53   L2  29,108.63   L3  39,375.00 = 69,479.16
    ///   tax       L1  @28%:    995.53 x 14%   =   139.3742     ->    139.37
    ///             L2  @ 5%: 29,108.63 x 2.5%  =   727.7158     ->    727.72
    ///             L3  @18%: 39,375.00 x 9%    = 3,543.75       ->  3,543.75
    ///                                              CGST = SGST =  4,410.84
    ///   grand total  69,479.16 + 4,410.84 + 4,410.84           = 78,300.84
    /// ```
    #[test]
    fn mixed_tax_rates_are_each_discounted_and_taxed_on_their_own_base() {
        let totals = compute_discounted_totals(
            &[
                disc(3.0, 410.0, 28.0, DiscountType::Percentage, 7.5),
                disc(7.0, 4_800.0, 5.0, DiscountType::Flat, 333.0),
                disc(1.0, 45_000.0, 18.0, DiscountType::None, 0.0),
            ],
            DiscountType::Percentage,
            12.5,
            "TN",
            "TN",
        )
        .unwrap();

        assert_eq!(totals.pre_discount_subtotal, 79_830.00);
        assert_eq!(totals.line_discount_total, 425.25);
        assert_eq!(totals.invoice_discount_amount, 9_925.59);
        assert_eq!(totals.discount_amount, 10_350.84);
        assert_eq!(totals.subtotal, 69_479.16);
        assert_eq!(totals.cgst, 4_410.84);
        assert_eq!(totals.sgst, 4_410.84);
        assert_eq!(totals.grand_total, 78_300.84);

        let shares: Vec<f64> = totals.lines.iter().map(|l| l.invoice_discount_share).collect();
        assert_eq!(shares, vec![142.22, 4_158.37, 5_625.00]);
        let taxables: Vec<f64> = totals.lines.iter().map(|l| l.taxable_value).collect();
        assert_eq!(taxables, vec![995.53, 29_108.63, 39_375.00]);
    }

    /// Whatever the rounding does to the individual shares, they add up to the discount.
    #[test]
    fn apportioned_shares_always_sum_to_the_invoice_discount() {
        // Three equal lines and 10.00 off: 3.333... each, which cannot be split evenly.
        let totals = compute_discounted_totals(
            &[
                disc(1.0, 100.0, 18.0, DiscountType::None, 0.0),
                disc(1.0, 100.0, 18.0, DiscountType::None, 0.0),
                disc(1.0, 100.0, 18.0, DiscountType::None, 0.0),
            ],
            DiscountType::Flat,
            10.0,
            "TN",
            "TN",
        )
        .unwrap();

        let shares: Vec<f64> = totals.lines.iter().map(|l| l.invoice_discount_share).collect();
        assert_eq!(shares, vec![3.33, 3.33, 3.34], "the residue lands on the last line");
        assert_eq!(round_money(shares.iter().sum::<f64>()), 10.00);
        assert_eq!(totals.subtotal, 290.00);
    }

    /// The invoice discount comes off the already-line-discounted subtotal, not the
    /// original. 10% of 900 is 90, not 10% of 1,000.
    #[test]
    fn the_invoice_discount_applies_after_line_discounts_not_before() {
        let totals = compute_discounted_totals(
            &[disc(1.0, 1_000.0, 18.0, DiscountType::Percentage, 10.0)],
            DiscountType::Percentage,
            10.0,
            "TN",
            "TN",
        )
        .unwrap();

        assert_eq!(totals.pre_discount_subtotal, 1_000.00);
        assert_eq!(totals.line_discount_total, 100.00);
        assert_eq!(totals.invoice_discount_amount, 90.00, "10% of 900, not of 1,000");
        assert_eq!(totals.subtotal, 810.00);
        assert_eq!(totals.cgst, 72.90);
        assert_eq!(totals.grand_total, 955.80);
    }

    /// Tax is charged on what was charged, never on the sticker price.
    #[test]
    fn tax_is_computed_on_the_discounted_value_not_the_gross() {
        let discounted = compute_discounted_totals(
            &[disc(1.0, 1_000.0, 18.0, DiscountType::Percentage, 50.0)],
            DiscountType::None,
            0.0,
            "TN",
            "TN",
        )
        .unwrap();
        let undiscounted = compute_totals(&[line(1.0, 1_000.0, 18.0)], "TN", "TN");

        assert_eq!(discounted.subtotal, 500.00);
        assert_eq!(discounted.cgst, 45.00, "9% of 500, not of 1,000");
        assert_eq!(undiscounted.cgst, 90.00);
        assert_eq!(discounted.grand_total, 590.00);
    }

    /// Inter-state discounting lands in the IGST bucket and comes to the same money.
    #[test]
    fn a_discounted_inter_state_bill_agrees_with_the_intra_state_one() {
        let lines = [
            disc(2.0, 1_250.0, 12.0, DiscountType::Percentage, 5.0),
            disc(3.0, 480.0, 5.0, DiscountType::Flat, 40.0),
        ];
        let intra =
            compute_discounted_totals(&lines, DiscountType::Flat, 100.0, "TN", "TN").unwrap();
        let inter =
            compute_discounted_totals(&lines, DiscountType::Flat, 100.0, "TN", "MH").unwrap();

        assert_eq!(intra.subtotal, inter.subtotal);
        assert_eq!(intra.grand_total, inter.grand_total);
        assert_eq!(round_money(intra.cgst + intra.sgst), inter.igst);
        assert_eq!(intra.igst, 0.0);
        assert_eq!(inter.cgst, 0.0);
    }

    #[test]
    fn a_discount_cannot_exceed_what_it_comes_off() {
        // More rupees off than the line costs.
        assert!(compute_discounted_totals(
            &[disc(1.0, 100.0, 18.0, DiscountType::Flat, 150.0)],
            DiscountType::None,
            0.0,
            "TN",
            "TN"
        )
        .is_err());

        // More than 100%.
        assert!(compute_discounted_totals(
            &[disc(1.0, 100.0, 18.0, DiscountType::Percentage, 120.0)],
            DiscountType::None,
            0.0,
            "TN",
            "TN"
        )
        .is_err());

        // Negative, which is a surcharge wearing a discount's clothes.
        assert!(compute_discounted_totals(
            &[disc(1.0, 100.0, 18.0, DiscountType::Flat, -10.0)],
            DiscountType::None,
            0.0,
            "TN",
            "TN"
        )
        .is_err());

        // And an invoice discount bigger than the already-discounted subtotal.
        assert!(compute_discounted_totals(
            &[disc(1.0, 100.0, 18.0, DiscountType::Percentage, 50.0)],
            DiscountType::Flat,
            60.0,
            "TN",
            "TN"
        )
        .is_err());
    }

    /// Everything free is allowed; everything free and then some is not.
    #[test]
    fn a_hundred_percent_discount_bills_and_taxes_nothing() {
        let totals = compute_discounted_totals(
            &[disc(1.0, 100.0, 18.0, DiscountType::Percentage, 100.0)],
            DiscountType::None,
            0.0,
            "TN",
            "TN",
        )
        .unwrap();

        assert_eq!(totals.pre_discount_subtotal, 100.00);
        assert_eq!(totals.discount_amount, 100.00);
        assert_eq!(totals.subtotal, 0.0);
        assert_eq!(totals.cgst, 0.0);
        assert_eq!(totals.grand_total, 0.0);
    }

    /// With no discounts at all the new path must agree with the old figures exactly.
    #[test]
    fn an_undiscounted_bill_totals_the_same_as_it_always_did() {
        let plain = [line(1.0, 45_000.0, 18.0), line(5.0, 12_000.0, 18.0)];
        let discounted: Vec<DiscountedLine> =
            plain.iter().map(|l| DiscountedLine::plain(l.qty, l.rate, l.tax_rate)).collect();

        let old = compute_totals(&plain, "TN", "TN");
        let new =
            compute_discounted_totals(&discounted, DiscountType::None, 0.0, "TN", "TN").unwrap();

        assert_eq!(old.subtotal, 105_000.00);
        assert_eq!(old.grand_total, 123_900.00);
        assert_eq!(new.subtotal, old.subtotal);
        assert_eq!(new.cgst, old.cgst);
        assert_eq!(new.grand_total, old.grand_total);
        assert_eq!(new.pre_discount_subtotal, new.subtotal, "nothing was taken off");
        assert_eq!(new.discount_amount, 0.0);
    }

    #[test]
    fn hsn_codes_are_four_six_or_eight_digits() {
        assert_eq!(normalise_hsn_sac(None).unwrap(), None);
        assert_eq!(normalise_hsn_sac(Some("  ")).unwrap(), None);
        assert_eq!(normalise_hsn_sac(Some("7214 10")).unwrap().as_deref(), Some("721410"));
        assert_eq!(normalise_hsn_sac(Some("2523")).unwrap().as_deref(), Some("2523"));
        assert_eq!(normalise_hsn_sac(Some("99733100")).unwrap().as_deref(), Some("99733100"));
        for bad in ["252", "25231", "2523A1", "123456789"] {
            assert!(normalise_hsn_sac(Some(bad)).is_err(), "{bad} should be refused");
        }
    }

    #[test]
    fn a_gstin_must_belong_to_the_sellers_state() {
        assert!(validate_gstin("33AABCU9603R1ZU", "TN").is_ok());
        assert!(validate_gstin("33AABCU9603R1ZU", " tn ").is_ok());
        assert!(validate_gstin("29AACCN5678K1ZS", "KA").is_ok());
        assert!(validate_gstin("29AACCN5678K1ZS", "TN").is_err());
        assert!(validate_gstin("33AABCU9603R1Z", "TN").is_err());
        assert!(validate_gstin("33aabcu9603r1zm", "TN").is_err());
        assert_eq!(pan_from_gstin("33AABCU9603R1ZU").as_deref(), Some("AABCU9603R"));
        assert_eq!(state_gst_code("od"), Some("21"));
        assert_eq!(state_gst_code("XX"), None);
    }

    #[test]
    fn a_gstin_s_check_character_is_checked_as_the_office_checks_it() {
        // Valid ones, check characters from the office's own algorithm.
        for g in ["33AABCU9603R1ZU", "29AACCN5678K1ZS", "33AAGCK9021P1Z7"] {
            assert_eq!(gstin_check_character(g), g.chars().last(), "{g}");
        }
        // One character mistyped: the check fails.
        let err = validate_gstin("33AABCU9603R1ZM", "TN").unwrap_err().to_string();
        assert!(err.contains("check digit"), "{err}");
        let err = validate_gstin("33AABCU9608R1ZU", "TN").unwrap_err().to_string();
        assert!(err.contains("check digit"), "{err}");
        // The entity number is never 0.
        assert!(validate_gstin("33AABCU9603R0ZU", "TN").is_err());
    }

    #[test]
    fn one_state_under_two_abbreviations_is_still_one_state() {
        assert!(is_intra_state("OR", "OD"));
        assert!(is_intra_state("TG", "ts"));
        assert!(is_intra_state("UT", "UK"));
        assert!(!is_intra_state("OD", "WB"));
    }
}
