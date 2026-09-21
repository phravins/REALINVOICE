//! Reports as CSV, rendered from the same structs the screen renders.
//!
//! Built here rather than in the frontend for one reason: a file an owner hands to their
//! accountant must carry the same numbers they were looking at when they pressed Export.
//! A second formatter in JavaScript would be a second chance to round differently, and
//! the disagreement would surface in somebody's return.
//!
//! Amounts are written to two decimals, unquoted and ungrouped — `18892.80`, not
//! `₹18,892.80` — because a spreadsheet has to read these as numbers. Text is quoted
//! whenever it could otherwise break the row.

use crate::models::{GstSummary, SalesRegister, TopItem};

/// Escapes one field for CSV.
///
/// A customer called `Sharma & Co, Chennai` and a credit note reason containing a comma
/// are both ordinary, so this is not optional. Doubling the quote is what RFC 4180 asks
/// for and what every spreadsheet expects.
fn field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// An amount, plain enough for a spreadsheet to add up.
fn money(value: f64) -> String {
    format!("{value:.2}")
}

/// A quantity. Three decimals, trailing zeros trimmed, so `4` stays `4`.
fn qty(value: f64) -> String {
    let text = format!("{value:.3}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn row(cells: &[String]) -> String {
    let mut line = cells.join(",");
    line.push('\n');
    line
}

fn period(from: &Option<String>, to: &Option<String>) -> String {
    match (from, to) {
        (Some(f), Some(t)) if f == t => f.clone(),
        (Some(f), Some(t)) => format!("{f} to {t}"),
        (Some(f), None) => format!("{f} onwards"),
        (None, Some(t)) => format!("up to {t}"),
        (None, None) => "all time".to_string(),
    }
}

/// The daily sales register.
///
/// Three blocks in one file — invoices, credit notes, totals — separated by blank lines.
/// One file rather than three because an owner emails one attachment, and a spreadsheet
/// opens blocks like this without complaint.
pub fn sales_register_csv(register: &SalesRegister) -> String {
    let mut out = String::new();
    out.push_str(&row(&[
        field("RealInvoice — Daily Sales Register"),
        field(&period(&register.from, &register.to)),
    ]));
    out.push('\n');

    out.push_str(&row(&[
        "Invoice No".into(),
        "Date".into(),
        "Customer".into(),
        "Gross Subtotal".into(),
        "Discount".into(),
        "Taxable Value".into(),
        "CGST".into(),
        "SGST".into(),
        "IGST".into(),
        "Total Tax".into(),
        "Grand Total".into(),
        "Credited".into(),
        "Net Total".into(),
        "Payment".into(),
        "Status".into(),
        "Paid".into(),
        "Due".into(),
    ]));
    for invoice in &register.invoices {
        out.push_str(&row(&[
            field(&invoice.invoice_no),
            field(&invoice.date),
            field(&invoice.customer_name),
            money(invoice.gross_subtotal),
            money(invoice.discount_amount),
            money(invoice.taxable_value),
            money(invoice.cgst),
            money(invoice.sgst),
            money(invoice.igst),
            money(invoice.tax_total),
            money(invoice.grand_total),
            money(invoice.credited_total),
            money(invoice.net_total),
            field(&invoice.payment_type),
            field(invoice.payment_status.as_str()),
            money(invoice.amount_paid),
            money(invoice.amount_due),
        ]));
    }

    out.push('\n');
    out.push_str(&row(&[
        "Credit Note No".into(),
        "Date".into(),
        "Customer".into(),
        "Against Invoice".into(),
        "Reason".into(),
        "Taxable Value".into(),
        "CGST".into(),
        "SGST".into(),
        "IGST".into(),
        "Total Tax".into(),
        "Grand Total".into(),
    ]));
    for note in &register.credit_notes {
        out.push_str(&row(&[
            field(&note.credit_note_no),
            field(&note.date),
            field(&note.customer_name),
            field(&note.original_invoice_no),
            field(&note.reason),
            money(note.taxable_value),
            money(note.cgst),
            money(note.sgst),
            money(note.igst),
            money(note.tax_total),
            money(note.grand_total),
        ]));
    }

    let totals = &register.totals;
    out.push('\n');
    out.push_str(&row(&["Totals".into(), "Amount".into()]));
    out.push_str(&row(&["Invoices".into(), totals.invoice_count.to_string()]));
    out.push_str(&row(&["Credit notes".into(), totals.credit_note_count.to_string()]));
    out.push_str(&row(&["Gross Sales".into(), money(totals.gross_sales)]));
    out.push_str(&row(&["Total Discounts".into(), money(totals.total_discounts)]));
    out.push_str(&row(&["Taxable Value".into(), money(totals.taxable_value)]));
    out.push_str(&row(&["CGST".into(), money(totals.cgst)]));
    out.push_str(&row(&["SGST".into(), money(totals.sgst)]));
    out.push_str(&row(&["IGST".into(), money(totals.igst)]));
    out.push_str(&row(&["Total Tax".into(), money(totals.total_tax)]));
    out.push_str(&row(&["Invoiced Total".into(), money(totals.gross_total)]));
    out.push_str(&row(&["Less Credit Notes".into(), money(totals.credited_total)]));
    out.push_str(&row(&["Net Sales".into(), money(totals.net_sales)]));
    // Spelled out, because this is the pair most often misread as one number.
    out.push_str(&row(&[
        field("Total Collected (money received in period, any invoice)"),
        money(totals.collected),
    ]));
    out.push_str(&row(&[
        field("  of which against earlier invoices"),
        money(totals.collected_against_earlier),
    ]));
    out.push_str(&row(&["Outstanding Created".into(), money(totals.outstanding_created)]));
    out
}

/// The GST summary, shaped for handing to an accountant.
pub fn gst_summary_csv(summary: &GstSummary) -> String {
    let mut out = String::new();
    out.push_str(&row(&[
        field("RealInvoice — GST Summary"),
        field(&period(&summary.from, &summary.to)),
    ]));
    out.push('\n');

    let mut block = |title: &str, rows: &[crate::models::GstRateRow]| {
        out.push_str(&row(&[field(title)]));
        out.push_str(&row(&[
            "Tax Rate %".into(),
            "Taxable Value".into(),
            "CGST".into(),
            "SGST".into(),
            "IGST".into(),
            "Total Tax".into(),
        ]));
        for r in rows {
            out.push_str(&row(&[
                format!("{:.2}", r.tax_rate),
                money(r.taxable_value),
                money(r.cgst),
                money(r.sgst),
                money(r.igst),
                money(r.tax_total),
            ]));
        }
        out.push('\n');
    };

    block("Sales", &summary.sales);
    block("Credit notes issued", &summary.credits);
    block("Net (sales less credit notes) — the figure to file", &summary.net);

    out.push_str(&row(&[field("Totals")]));
    out.push_str(&row(&[
        "".into(),
        "Taxable Value".into(),
        "CGST".into(),
        "SGST".into(),
        "IGST".into(),
        "Total Tax".into(),
    ]));
    for (label, totals) in [
        ("Sales", &summary.sales_total),
        ("Credit notes", &summary.credits_total),
        ("Net", &summary.net_total),
    ] {
        out.push_str(&row(&[
            field(label),
            money(totals.taxable_value),
            money(totals.cgst),
            money(totals.sgst),
            money(totals.igst),
            money(totals.tax_total),
        ]));
    }

    // The GSTR-1-shaped block. Grouped by place of supply, GSTIN and rate, which is the
    // realistic minimum an accountant needs; it is a prep report, not a filing tool.
    out.push('\n');
    out.push_str(&row(&[field(
        "By place of supply (sales only — GSTR-1 reports credit notes separately)",
    )]));
    out.push_str(&row(&[
        "Place of Supply".into(),
        "GSTIN".into(),
        "Tax Rate %".into(),
        "Taxable Value".into(),
        "CGST".into(),
        "SGST".into(),
        "IGST".into(),
    ]));
    for place in &summary.by_place {
        out.push_str(&row(&[
            field(&place.place_of_supply),
            // Blank rather than "None": an unregistered buyer is a B2C sale, and the
            // word would read as a GSTIN nobody can look up.
            field(place.gstin.as_deref().unwrap_or("")),
            format!("{:.2}", place.tax_rate),
            money(place.taxable_value),
            money(place.cgst),
            money(place.sgst),
            money(place.igst),
        ]));
    }
    out
}

/// The top-sellers list.
pub fn top_items_csv(items: &[TopItem], from: &Option<String>, to: &Option<String>) -> String {
    let mut out = String::new();
    out.push_str(&row(&[field("RealInvoice — Top Selling Items"), field(&period(from, to))]));
    out.push('\n');
    out.push_str(&row(&[
        "Item Code".into(),
        "Description".into(),
        "Qty Sold (net)".into(),
        "Qty Returned".into(),
        "Revenue (net of discounts and returns)".into(),
        "Revenue Returned".into(),
        "In Stock".into(),
        "Low Stock".into(),
    ]));
    for item in items {
        out.push_str(&row(&[
            field(&item.item_code),
            field(&item.description),
            qty(item.qty),
            qty(item.credited_qty),
            money(item.revenue),
            money(item.credited_revenue),
            // Blank for an item nobody counts, which is not the same as zero on the shelf.
            item.stock_quantity.map(qty).unwrap_or_default(),
            if item.low_stock { "yes".into() } else { String::new() },
        ]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_with_a_comma_or_a_quote_survives() {
        assert_eq!(field("Sharma & Co"), "Sharma & Co");
        assert_eq!(field("Sharma & Co, Chennai"), "\"Sharma & Co, Chennai\"");
        assert_eq!(field("The \"good\" one"), "\"The \"\"good\"\" one\"");
        assert_eq!(field("two\nlines"), "\"two\nlines\"");
    }

    #[test]
    fn amounts_are_plain_numbers_a_spreadsheet_can_add() {
        // No rupee sign, no thousands separator: this column gets summed.
        assert_eq!(money(18892.8), "18892.80");
        assert_eq!(money(-3658.0), "-3658.00");
        assert_eq!(money(0.0), "0.00");
    }

    #[test]
    fn quantities_keep_their_precision_without_trailing_noise() {
        assert_eq!(qty(4.0), "4");
        assert_eq!(qty(4.5), "4.5");
        assert_eq!(qty(0.125), "0.125");
        assert_eq!(qty(0.0), "0");
    }

    #[test]
    fn a_period_reads_as_a_person_would_say_it() {
        let day = Some("2026-09-21".to_string());
        assert_eq!(period(&day, &day), "2026-09-21");
        assert_eq!(period(&day, &Some("2026-09-30".into())), "2026-09-21 to 2026-09-30");
        assert_eq!(period(&None, &None), "all time");
    }
}
