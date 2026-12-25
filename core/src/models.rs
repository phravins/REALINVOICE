use serde::{Deserialize, Serialize};

/// Who is signed in at the counter.
///
/// Deliberately carries no `password_hash`: this struct crosses into the frontend, and a
/// hash that never leaves the database cannot leak from a UI bug.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub created_at: String,
}

/// Two roles for now. `Owner` is the account seeded on first run; `Cashier` is everyone
/// else. Nothing branches on this yet beyond display — permissions come with the user
/// management screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Cashier,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Cashier => "cashier",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "owner" => Some(Role::Owner),
            "cashier" => Some(Role::Cashier),
            _ => None,
        }
    }
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A user to create. The password is passed separately to [`crate::Db::create_user`] so
/// it is never a field on something that might be logged or serialized.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewUser {
    pub username: String,
    pub display_name: String,
    pub role: Role,
}

/// A buyer. `place_of_supply` is the two-letter state code (e.g. "TN") and decides
/// whether a sale is intra-state (CGST + SGST) or inter-state (IGST).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub gstin: Option<String>,
    pub place_of_supply: String,
    pub mobile: String,
    /// Which price list this buyer is billed from. `None` means whichever list is
    /// currently default — not "no pricing", and deliberately not a copy of today's
    /// default id, so a shop that renames or re-points its default does not leave every
    /// existing customer pinned to the old one.
    #[serde(default)]
    pub price_list_id: Option<i64>,
    /// How much this buyer may owe at once. `None` means nobody has set one, which is
    /// not the same as zero — a shop that has never thought about credit limits should
    /// not have every credit sale refused.
    #[serde(default)]
    pub credit_limit: Option<f64>,
    /// The billing address, printed under "Bill to": a tax invoice has to carry the
    /// recipient's address. `None` where nobody has entered one.
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewCustomer {
    pub name: String,
    pub gstin: Option<String>,
    pub place_of_supply: String,
    pub mobile: String,
    #[serde(default)]
    pub price_list_id: Option<i64>,
    #[serde(default)]
    pub credit_limit: Option<f64>,
    /// See [`Customer::address`]. Blank is stored as `None`.
    #[serde(default)]
    pub address: Option<String>,
}

/// A sellable line item. `tax_rate` is the total GST percentage (e.g. 18.0), which the
/// GST module splits in half for intra-state sales.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    pub item_code: String,
    pub description: String,
    /// The item's **base** rate, and the fallback for any price list with no entry for
    /// it. This is not necessarily what a given customer is billed — see
    /// [`crate::Db::resolve_rate`], which is the only thing billing should ask.
    pub rate: f64,
    pub tax_rate: f64,
    pub uom: String,
    /// Billed once from the billing screen rather than kept in the price list. Hidden
    /// from the Inventory list and from the item picker, and tagged on the invoice so it
    /// is clear at a glance which lines came from the catalogue.
    #[serde(default)]
    pub custom: bool,
    /// Whether this item's quantity is counted at all. Off by default: a catalogue is
    /// mostly things that cannot run out, and a delivery charge with a low-stock warning
    /// on it teaches an owner to ignore low-stock warnings.
    #[serde(default)]
    pub is_stock_tracked: bool,
    /// How many are on the shelf, or `None` for an item nobody counts.
    ///
    /// A running total of [`StockMovement::quantity_change`], never set by hand — see
    /// `Db::adjust_stock` for the one path that corrects it, which still writes a
    /// movement explaining itself.
    #[serde(default)]
    pub stock_quantity: Option<f64>,
    /// At or below this, the item is low. `None` means no reorder point was set, which is
    /// not a reorder point of zero: zero says "tell me when it is gone", `None` says
    /// "do not tell me".
    #[serde(default)]
    pub low_stock_threshold: Option<f64>,
    /// What is printed on the product — an EAN-13, a UPC-A, or a code the shop printed
    /// itself for something that arrived unmarked.
    ///
    /// Not a second `item_code`. The SKU is the shop's name for the thing; this is the
    /// manufacturer's, and most items have neither the same one nor any at all.
    #[serde(default)]
    pub barcode: Option<String>,
    /// The HSN code of a good or the SAC code of a service: 4, 6 or 8 digits, or `None`
    /// where nobody has said. Printed on every line it is billed on, because a registered
    /// seller's tax invoice has to carry it.
    #[serde(default)]
    pub hsn_sac: Option<String>,
}

impl Item {
    /// Whether a sale of this item should move stock.
    ///
    /// The `custom` half is not belt and braces. A one-off item is created per bill and
    /// never restocked, so counting it would leave a trail of items at −1 that no
    /// purchase will ever bring back up.
    pub fn tracks_stock(&self) -> bool {
        self.is_stock_tracked && !self.custom
    }

    /// Whether this item is at or below its reorder point.
    pub fn is_low_stock(&self) -> bool {
        match (self.tracks_stock(), self.stock_quantity, self.low_stock_threshold) {
            (true, Some(qty), Some(threshold)) => qty <= threshold,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewItem {
    pub item_code: String,
    pub description: String,
    pub rate: f64,
    pub tax_rate: f64,
    pub uom: String,
    #[serde(default)]
    pub custom: bool,
    #[serde(default)]
    pub is_stock_tracked: bool,
    #[serde(default)]
    pub low_stock_threshold: Option<f64>,
    #[serde(default)]
    pub barcode: Option<String>,
    /// See [`Item::hsn_sac`]. Blank is stored as `None`.
    #[serde(default)]
    pub hsn_sac: Option<String>,
}

impl NewItem {
    /// A catalogue item with stock tracking off, which is most of them.
    pub fn untracked(
        item_code: impl Into<String>,
        description: impl Into<String>,
        rate: f64,
        tax_rate: f64,
        uom: impl Into<String>,
    ) -> Self {
        Self {
            item_code: item_code.into(),
            description: description.into(),
            rate,
            tax_rate,
            uom: uom.into(),
            custom: false,
            is_stock_tracked: false,
            low_stock_threshold: None,
            barcode: None,
            hsn_sac: None,
        }
    }

    /// The same item, under an HSN or SAC code.
    pub fn with_hsn(mut self, code: impl Into<String>) -> Self {
        self.hsn_sac = Some(code.into());
        self
    }
}

/// How a discount is expressed.
///
/// There is no "after tax" variant, and that is a deliberate omission rather than a gap.
/// A discount known and disclosed when the sale happens is a trade discount: it reduces
/// the taxable value, and GST is charged on what was actually charged. A discount handed
/// over after the invoice is a legally distinct thing that generally cannot reduce GST
/// liability retrospectively. Offering both as a toggle would let a shop pick the wrong
/// one by accident, so this type only expresses the correct one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiscountType {
    #[default]
    None,
    /// `value` is a percentage of the amount being discounted, e.g. 10.0 for 10%.
    Percentage,
    /// `value` is rupees off, e.g. 500.0.
    Flat,
}

impl DiscountType {
    pub fn as_str(self) -> &'static str {
        match self {
            DiscountType::None => "none",
            DiscountType::Percentage => "percentage",
            DiscountType::Flat => "flat",
        }
    }

    /// Anything unrecognised reads as no discount. A row whose type could not be parsed
    /// must not silently become a percentage.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "none" => Some(DiscountType::None),
            "percentage" => Some(DiscountType::Percentage),
            "flat" => Some(DiscountType::Flat),
            _ => None,
        }
    }
}

impl std::fmt::Display for DiscountType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where an invoice stands, from its `amount_due`.
///
/// Stored as well as derived so the history list can filter and sort on it without
/// recomputing every row. An invoice settled entirely by credit notes reads as `Paid`:
/// nothing is owed, which is what this field answers, even though no money arrived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentStatus {
    #[default]
    Unpaid,
    PartiallyPaid,
    Paid,
}

impl PaymentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            PaymentStatus::Unpaid => "unpaid",
            PaymentStatus::PartiallyPaid => "partially_paid",
            PaymentStatus::Paid => "paid",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "unpaid" => Some(PaymentStatus::Unpaid),
            "partially_paid" => Some(PaymentStatus::PartiallyPaid),
            "paid" => Some(PaymentStatus::Paid),
            _ => None,
        }
    }

    /// Serde default for rows that predate the field. Everything billed before the
    /// ledger existed was settled at the counter.
    pub fn default_paid() -> Self {
        PaymentStatus::Paid
    }
}

impl std::fmt::Display for PaymentStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Money actually received. Separate from the invoice because it is a separate event:
/// it can arrive weeks later, in parts, or against no particular bill at all.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payment {
    pub id: i64,
    pub customer_id: i64,
    /// `None` for a payment against the account rather than one bill.
    pub invoice_id: Option<i64>,
    pub amount: f64,
    pub payment_method: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub notes: Option<String>,
    pub sync_status: String,
    pub created_at: String,
    pub created_by_user_id: Option<i64>,
}

/// A payment as the Record Payment form supplies it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewPayment {
    pub customer_id: i64,
    /// The invoice to settle, or `None` to credit the account generally.
    #[serde(default)]
    pub invoice_id: Option<i64>,
    pub amount: f64,
    pub payment_method: String,
    /// Defaults to today when absent.
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// From the session, never the caller.
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
}

/// What one `record_payment` call actually did.
///
/// A payment bigger than the invoice it was aimed at becomes two rows: the part that
/// settles the bill, and the rest as account credit. Both are returned so the screen can
/// say so rather than leaving somebody to work out where their money went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedPayment {
    /// The row applied to the invoice, if one was.
    pub applied: Option<Payment>,
    /// The row left on account — the overflow, or the whole payment when no invoice was
    /// named.
    pub on_account: Option<Payment>,
    /// The customer's balance after both.
    pub balance: f64,
}

/// One line of a customer's ledger. Invoices, payments and credit notes interleaved by
/// date, oldest first, with the balance after each.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub kind: LedgerEntryKind,
    /// The row's id in its own table, for linking through to it.
    pub id: i64,
    /// `YYYY-MM-DD`.
    pub date: String,
    /// `RI-2026-0001`, `CN-2026-0001`, or the payment method.
    pub reference: String,
    pub description: String,
    /// What this added to the balance: positive for an invoice, negative for a payment
    /// or a credit note.
    pub change: f64,
    /// The running balance after this entry.
    pub balance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerEntryKind {
    Invoice,
    Payment,
    CreditNote,
}

/// A customer's ledger: who they are, what they owe, and how they got there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomerLedger {
    pub customer: Customer,
    /// Positive means they owe the shop; negative means the shop holds their money.
    pub balance: f64,
    pub billed_total: f64,
    pub paid_total: f64,
    pub credited_total: f64,
    pub entries: Vec<LedgerEntry>,
    /// Invoices with something still owing, oldest first — what a payment can be
    /// applied to.
    pub open_invoices: Vec<Invoice>,
}

/// A customer as the Customers list shows them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomerSummary {
    pub customer: Customer,
    pub outstanding: f64,
    pub invoice_count: i64,
    /// The most recent invoice date, if they have ever been billed.
    pub last_billed: Option<String>,
}

/// What the Customers list is filtered and ordered by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CustomerFilter {
    /// Substring matched against name, GSTIN or mobile, as the web searches.
    #[serde(default)]
    pub text: Option<String>,
    /// Only customers who owe something.
    #[serde(default)]
    pub owing_only: bool,
    #[serde(default)]
    pub sort: CustomerSort,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomerSort {
    #[default]
    Name,
    /// Most owed first — the view a shop owner actually opens.
    OutstandingDesc,
    OutstandingAsc,
}

/// Whether a credit sale fits inside a customer's limit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CreditCheck {
    /// What they owe before this sale.
    pub balance: f64,
    /// What the sale would add.
    pub amount: f64,
    /// Their limit, or `None` if nobody has set one.
    pub credit_limit: Option<f64>,
    /// True when the sale would take them past it.
    pub over_limit: bool,
}

/// A named set of prices — "Retail", "Wholesale", "VIP".
///
/// Exactly one list is the default at any time, enforced by a partial unique index rather
/// than by convention. The default is what a customer with no list of their own is billed
/// from, and what the billing screen assumes before anyone is attached.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceList {
    pub id: i64,
    pub name: String,
    pub is_default: bool,
    pub created_at: String,
}

/// One item's rate on one list. Absent rather than zero when a list does not price an
/// item: a missing entry falls back to the item's base rate, where a zero would mean the
/// shop is giving it away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemPrice {
    pub item_id: i64,
    pub price_list_id: i64,
    pub rate: f64,
}

/// What the item edit form draws: every list, and this item's rate on it if it has one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemPriceRow {
    pub price_list: PriceList,
    /// `None` where the list has no entry and the base rate applies.
    pub rate: Option<f64>,
}

/// The answer to "what does this customer pay for this item".
///
/// Carries where the number came from as well as the number itself, so a screen can say
/// "this is the Wholesale rate" rather than leaving a cashier to wonder why the total
/// differs from the sticker price.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResolvedRate {
    pub item_id: i64,
    pub price_list_id: i64,
    pub rate: f64,
    /// False when the list had no entry for this item and its base rate was used.
    pub from_price_list: bool,
}

/// A catalogue item with its rate already resolved for one price list.
///
/// The picker shows these rather than bare [`Item`]s so the rate on screen is the rate
/// that will be billed, not the base rate that may or may not be.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PricedItem {
    pub item: Item,
    pub rate: f64,
    pub from_price_list: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Invoice {
    pub id: i64,
    pub invoice_no: String,
    /// ISO-8601 date, `YYYY-MM-DD`.
    pub date: String,
    pub customer_id: i64,
    /// What the bill would have come to before any discount: the sum of every line's
    /// `qty * rate`. Stored rather than derived, so a later rate change cannot move it.
    #[serde(default)]
    pub pre_discount_subtotal: f64,
    /// Line discounts plus the invoice discount, in rupees.
    #[serde(default)]
    pub discount_amount: f64,
    #[serde(default)]
    pub invoice_discount_type: DiscountType,
    #[serde(default)]
    pub invoice_discount_value: f64,
    /// The invoice-level discount alone, in rupees.
    #[serde(default)]
    pub invoice_discount_amount: f64,
    /// **The taxable value** — what is left after every discount, and what CGST/SGST/IGST
    /// were charged on. Equal to `pre_discount_subtotal` when nothing was discounted.
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    pub payment_type: String,
    /// Received against this invoice so far. Maintained by
    /// [`crate::Db::refresh_invoice_balance`], never written on its own.
    #[serde(default)]
    pub amount_paid: f64,
    /// `grand_total - amount_paid - credit notes`. What is still owed on this bill.
    #[serde(default)]
    pub amount_due: f64,
    #[serde(default = "PaymentStatus::default_paid")]
    pub payment_status: PaymentStatus,
    pub sync_status: String,
    /// Local wall-clock time the invoice was raised, `YYYY-MM-DD HH:MM:SS`. Local rather
    /// than UTC so it agrees with `date`, which is the counter's own day.
    pub created_at: String,
    /// The signed-in user who billed it. `None` for invoices raised before sign-in
    /// existed.
    pub created_by_user_id: Option<i64>,
    /// When the back office cancelled this bill, if it did (pulled as an
    /// `invoice_cancellations` row). A cancelled bill stays on record but counts towards
    /// no figure — not sales, not GST, not what the customer owes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
    /// When the bill falls due, `YYYY-MM-DD`. `None` means the day it was raised.
    #[serde(default)]
    pub due_date: Option<String>,
    /// The buyer's reference or purchase order number.
    #[serde(default)]
    pub reference_no: Option<String>,
    /// Free text printed on the bill.
    #[serde(default)]
    pub notes: Option<String>,
    /// Tax on this supply is payable by the buyer under reverse charge.
    #[serde(default)]
    pub reverse_charge: bool,
}

/// The invoice header beyond who, what and how they paid: the web's payment terms, due
/// date, reference / PO, notes and reverse charge. Passed beside a [`NewInvoice`] rather
/// than inside it, and all optional — [`InvoiceTerms::default`] is a bill without them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvoiceTerms {
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub reference_no: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub reverse_charge: bool,
}

/// An invoice as the history list shows it: the invoice plus who it was billed to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceSummary {
    pub invoice: Invoice,
    pub customer_name: String,
    pub customer_mobile: String,
    pub line_count: i64,
    /// Display name of whoever billed it, when it was attributed.
    pub created_by: Option<String>,
    /// What credit notes against it have taken back, tax included, and how many there
    /// are: the web's Credits column. Zero and none for an invoice never corrected.
    #[serde(default)]
    pub credited_total: f64,
    #[serde(default)]
    pub credit_note_count: i64,
}

/// A saved invoice with everything needed to display or reprint it, with no further
/// lookups. Read-only: invoices are append-only once saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceDetail {
    pub invoice: Invoice,
    pub customer: Customer,
    pub lines: Vec<InvoiceDetailLine>,
    /// The user who billed it, if the invoice was attributed.
    pub created_by: Option<User>,
}

/// A stored line with its item's code and description resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceDetailLine {
    pub line: InvoiceLine,
    pub item_code: String,
    pub description: String,
    pub uom: String,
    /// True for a one-off item typed straight onto the bill. Carried through so a
    /// reprint and the history view can mark the line the same way the billing card
    /// did — the code on a one-off is a synthetic key, not something to read out.
    #[serde(default)]
    pub custom: bool,
}

/// What the history pane filters by. Every field is optional; an empty filter lists
/// everything, newest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InvoiceFilter {
    /// Inclusive lower bound on `invoices.date`, `YYYY-MM-DD`.
    #[serde(default)]
    pub from: Option<String>,
    /// Inclusive upper bound on `invoices.date`.
    #[serde(default)]
    pub to: Option<String>,
    /// Substring matched against customer name or invoice number.
    #[serde(default)]
    pub text: Option<String>,
    /// The web's "Any credits" filter: `"credited"` keeps invoices a credit note has
    /// corrected, `"uncredited"` the rest. Anything else, or none, keeps both.
    #[serde(default)]
    pub credited: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceLine {
    pub id: i64,
    pub invoice_id: i64,
    pub item_id: i64,
    pub qty: f64,
    pub rate: f64,
    pub tax_rate: f64,
    /// `qty * rate`, before any discount. Unchanged in meaning from before discounts
    /// existed, which is why every historical line is still correct.
    pub line_total: f64,
    #[serde(default)]
    pub discount_type: DiscountType,
    #[serde(default)]
    pub discount_value: f64,
    /// This line's own discount, in rupees.
    #[serde(default)]
    pub discount_amount: f64,
    /// This line's apportioned share of the invoice-level discount, in rupees. Part of
    /// the tax base, so it is stored per line rather than left to be re-derived.
    #[serde(default)]
    pub invoice_discount_share: f64,
    /// `line_total - discount_amount - invoice_discount_share`: what tax was charged on.
    #[serde(default)]
    pub taxable_value: f64,
    /// The HSN or SAC code the line was billed under, copied from the item when the line
    /// was written. A copy and not a lookup: the item's code can be corrected later, and
    /// an issued invoice must go on saying what it said.
    #[serde(default)]
    pub hsn_sac: Option<String>,
}

impl InvoiceLine {
    /// What this line actually cost, tax included. Derived from the stored taxable value
    /// and nothing else, so it says the same thing in ten years' time.
    pub fn charged(&self, intra_state: bool) -> f64 {
        let tax = crate::gst::split_line_tax(self.taxable_value, self.tax_rate, intra_state);
        crate::gst::round_money(self.taxable_value + tax.total())
    }
}

/// A line as supplied by a caller, before it has an id. `rate` and `tax_rate` are
/// optional: left out, they are taken from the item master.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewInvoiceLine {
    pub item_id: i64,
    pub qty: f64,
    #[serde(default)]
    pub rate: Option<f64>,
    #[serde(default)]
    pub tax_rate: Option<f64>,
    /// A trade discount on this line, off `qty * rate` before tax.
    #[serde(default)]
    pub discount_type: DiscountType,
    #[serde(default)]
    pub discount_value: f64,
}

/// What a caller hands to [`crate::Db::create_invoice`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewInvoice {
    pub customer_id: i64,
    /// Defaults to today when absent.
    #[serde(default)]
    pub date: Option<String>,
    pub payment_type: String,
    /// A trade discount on the whole bill, applied to the subtotal that is left *after*
    /// every line discount — so 10% off is 10% of what the lines already came down to.
    #[serde(default)]
    pub invoice_discount_type: DiscountType,
    #[serde(default)]
    pub invoice_discount_value: f64,
    /// Who billed it, from the active session. `None` only where no one is signed in,
    /// which the desktop app never allows.
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
    #[serde(default)]
    pub lines: Vec<NewInvoiceLine>,
}

/// One row of the outbound queue. Written inside the same transaction as the change it
/// describes; nothing drains it yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncQueueRow {
    pub id: i64,
    pub table_name: String,
    pub row_id: i64,
    /// The row's global identity, which is what the far end keys on. `None` only for
    /// entries queued before 014 and already sent.
    pub uid: Option<String>,
    pub op: String,
    pub payload_json: String,
    pub created_at: String,
    /// The logical clock this write sits at. See `sync::Stamp`.
    pub updated_at_ms: i64,
    /// Which node wrote it. The merge's tie-break, and the echo check.
    pub origin_node: String,
    pub synced_at: Option<String>,
}

/// Insert vs. update, as recorded in `sync_queue.op`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncOp {
    Insert,
    Update,
    /// Only ever written for a catalogue row, and only when nothing in the ledger refers
    /// to it. See `sync::merge`.
    Delete,
}

impl SyncOp {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncOp::Insert => "insert",
            SyncOp::Update => "update",
            SyncOp::Delete => "delete",
        }
    }
}

/// What the Inventory pane filters the catalogue by.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemFilter {
    /// Substring matched against item code or description.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    /// Only items at or below their reorder point — the "what do I need to buy" view.
    #[serde(default)]
    pub low_stock_only: bool,
}

/// A date range for the Analytics pane. Both bounds are inclusive `YYYY-MM-DD`, and
/// either may be open.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DateRange {
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
}

/// Everything billed in a range, added up.
///
/// Computed in SQL, like every other figure in this product. No total in this app is ever
/// reached by adding numbers up in JavaScript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SalesSummary {
    pub invoice_count: i64,
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    /// `cgst + sgst + igst` — what has to be remitted, whichever way it split.
    pub tax_total: f64,
    pub grand_total: f64,

    /// Credit notes issued in the same range.
    ///
    /// Kept beside the gross figures rather than folded into them, because both are real:
    /// what was billed is what the invoices say, and what was earned is what is left after
    /// corrections. A report that showed only one would be answering a different question
    /// from the one asked.
    pub credit_note_count: i64,
    pub credited_subtotal: f64,
    pub credited_tax: f64,
    pub credited_total: f64,

    /// What the shop actually earned: billed less credited. This is the figure to file a
    /// return against, and the one the Analytics pane leads with.
    pub net_subtotal: f64,
    pub net_tax: f64,
    pub net_total: f64,
}

/// One day's billing, for the chart across the top of Analytics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyTotal {
    pub date: String,
    pub invoice_count: i64,
    pub cgst_sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    /// Credited on the same day. A day with a large return can net negative, which is
    /// true and worth seeing rather than clamping to zero.
    pub credited_total: f64,
    pub net_total: f64,
}

/// What sold, by revenue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopItem {
    pub item_id: i64,
    pub item_code: String,
    pub description: String,
    /// Quantity billed less quantity credited back.
    pub qty: f64,
    /// Revenue net of credits, which is what "what sold" means once returns exist.
    ///
    /// Taxable value, not `line_total`: what the shop actually earned on this item after
    /// its own discount and its share of any bill-level discount, before tax. Tax is the
    /// government's, not revenue.
    pub revenue: f64,
    pub credited_qty: f64,
    pub credited_revenue: f64,
    /// What is on the shelf now, for a tracked item. `None` for one nobody counts.
    ///
    /// Carried here so "my best seller is nearly out" is one glance rather than two
    /// screens.
    #[serde(default)]
    pub stock_quantity: Option<f64>,
    #[serde(default)]
    pub low_stock: bool,
    /// The item master's HSN/SAC code, shown beside it as the web's dashboard does.
    #[serde(default)]
    pub hsn_sac: Option<String>,
}

/// How a top-sellers list is ranked.
///
/// Both orders are real and they disagree: a cheap thing sold by the sack tops one, an
/// expensive thing sold twice tops the other. Picking one for the owner would answer a
/// question they did not ask.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopItemSort {
    #[default]
    Revenue,
    Quantity,
}

/// How customers paid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaymentMix {
    pub payment_type: String,
    pub invoice_count: i64,
    /// Net of credit notes against invoices taken that way.
    pub grand_total: f64,
}

/// One slice of the period's billing, net of the credit notes against it: a customer on
/// the dashboard's Top customers, or B2B/B2C on its registration donut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetShare {
    pub label: String,
    /// The customer, for a Top customers row; `None` for a registration slice.
    #[serde(default)]
    pub customer_id: Option<i64>,
    pub gross: f64,
    pub credited: f64,
    pub net: f64,
    pub invoice_count: i64,
}

/// The dashboard's owner questions and breakdowns that the sales summary does not answer.
///
/// The web's dashboard asks these of its own ledger; these are the same questions asked
/// of the till's, with the same definitions:
///
/// * `received` — money that arrived in the period: counter sales and receipts alike,
///   which on a till are both rows in `payments`.
/// * `pending` — what customers owe today, whatever the period.
/// * `cgst`/`sgst`/`igst` — output tax charged less tax reversed by credit notes, per
///   component, so the Output GST bar shows the net rather than the gross.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DashboardFigures {
    pub received: f64,
    pub pending: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub registration: Vec<NetShare>,
    pub top_customers: Vec<NetShare>,
}

/// How far past its due date an amount owed is: the web's ageing buckets, shared by
/// its receivables and payables.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgeingBucket {
    /// Not yet due.
    #[default]
    Current,
    /// 1–30 days overdue.
    D30,
    /// 31–60 days.
    D60,
    /// 61–90 days.
    D90,
    /// Over 90 days.
    Over90,
}

impl AgeingBucket {
    /// The bucket for an amount `days` past due (0 when not yet due).
    pub fn for_days(days: i64) -> Self {
        match days {
            d if d <= 0 => AgeingBucket::Current,
            1..=30 => AgeingBucket::D30,
            31..=60 => AgeingBucket::D60,
            61..=90 => AgeingBucket::D90,
            _ => AgeingBucket::Over90,
        }
    }
}

/// Amounts owed, summed per ageing bucket, and their total.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Ageing {
    pub current: f64,
    pub d30: f64,
    pub d60: f64,
    pub d90: f64,
    pub over90: f64,
    pub total: f64,
}

impl Ageing {
    fn add(&mut self, bucket: AgeingBucket, amount: f64) {
        let slot = match bucket {
            AgeingBucket::Current => &mut self.current,
            AgeingBucket::D30 => &mut self.d30,
            AgeingBucket::D60 => &mut self.d60,
            AgeingBucket::D90 => &mut self.d90,
            AgeingBucket::Over90 => &mut self.over90,
        };
        *slot = crate::gst::round_money(*slot + amount);
        self.total = crate::gst::round_money(self.total + amount);
    }
}

/// One invoice a customer still owes on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenReceivable {
    pub invoice_id: i64,
    pub invoice_no: String,
    pub customer_id: i64,
    pub customer_name: String,
    pub date: String,
    /// When it fell due: the invoice's own due date, else the day it was raised — the
    /// web's rule for a customer with no credit days.
    pub due: String,
    pub outstanding: f64,
    pub days_overdue: i64,
    pub bucket: AgeingBucket,
}

/// One customer's open invoices, aged.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomerAgeing {
    pub customer_id: i64,
    pub customer_name: String,
    pub open_count: i64,
    pub ageing: Ageing,
}

/// The web's Receivables report: who has to pay, aged by how late it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Receivables {
    pub as_of: String,
    pub ageing: Ageing,
    /// Largest total first.
    pub by_customer: Vec<CustomerAgeing>,
    /// Oldest due first.
    pub open: Vec<OpenReceivable>,
}

impl Receivables {
    /// Builds the report from open items, adding each into its bucket.
    pub fn from_open(as_of: String, open: Vec<OpenReceivable>) -> Self {
        let mut ageing = Ageing::default();
        let mut by_customer: Vec<CustomerAgeing> = Vec::new();
        for row in &open {
            ageing.add(row.bucket, row.outstanding);
            match by_customer.iter_mut().find(|c| c.customer_id == row.customer_id) {
                Some(c) => {
                    c.open_count += 1;
                    c.ageing.add(row.bucket, row.outstanding);
                }
                None => {
                    let mut a = Ageing::default();
                    a.add(row.bucket, row.outstanding);
                    by_customer.push(CustomerAgeing {
                        customer_id: row.customer_id,
                        customer_name: row.customer_name.clone(),
                        open_count: 1,
                        ageing: a,
                    });
                }
            }
        }
        by_customer.sort_by(|a, b| {
            b.ageing
                .total
                .partial_cmp(&a.ageing.total)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.customer_name.cmp(&b.customer_name))
        });
        Receivables { as_of, ageing, by_customer, open }
    }
}

/// What a sign-in attempt came to.
///
/// A locked-out attempt is deliberately its own answer rather than an error: the screen
/// has to say something different, and a caller that cannot tell the two apart would show
/// "wrong password" to somebody whose password is right.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LoginOutcome {
    /// Credentials matched.
    Ok(User),
    /// No such user, or the wrong password. One answer for both, so the screen cannot be
    /// used to find out which accounts exist.
    Invalid,
    /// Too many recent failures for this username. The password was not checked.
    LockedOut(Lockout),
}

/// How long a username is shut out for, and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lockout {
    /// Failed attempts inside the window.
    pub failures: i64,
    /// How many more are allowed before a lockout, which is zero here by definition.
    /// Present so the screen can warn on the way to a lockout as well as after one.
    pub remaining: i64,
    /// Seconds until the oldest failure ages out and an attempt is allowed again.
    pub retry_after_seconds: i64,
}

/// One recorded sign-in attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoginAttempt {
    pub id: i64,
    pub username: String,
    pub attempted_at: String,
    pub success: bool,
    /// Turned away by the lockout without the password being checked. Logged, but not
    /// counted towards the limit.
    pub refused: bool,
}

// ------------------------------------------------------------------ credit notes

/// A correction against an invoice. The invoice itself is never touched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditNote {
    pub id: i64,
    pub credit_note_no: String,
    pub original_invoice_id: i64,
    pub date: String,
    pub reason: String,
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    pub sync_status: String,
    pub created_at: String,
    pub created_by_user_id: Option<i64>,
}

/// One credited line, tied to the invoice line it reverses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditNoteLine {
    pub id: i64,
    pub credit_note_id: i64,
    pub invoice_line_id: i64,
    pub item_id: i64,
    pub qty: f64,
    pub rate: f64,
    pub tax_rate: f64,
    pub line_total: f64,
}

/// What a caller asks for. Attribution is filled from the session by the runtime, never
/// taken from the payload — the same rule invoices follow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewCreditNote {
    pub original_invoice_id: i64,
    /// Free text, required. Core refuses a blank one.
    pub reason: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
    pub lines: Vec<NewCreditNoteLine>,
}

/// One line to credit, by invoice line and quantity. A line credited at zero is simply
/// left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewCreditNoteLine {
    pub invoice_line_id: i64,
    pub qty: f64,
}

/// A credit note with its lines, for display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditNoteDetail {
    pub credit_note: CreditNote,
    pub lines: Vec<CreditNoteLine>,
    /// Who issued it, if the record still names a user on this machine.
    pub created_by: Option<User>,
}

/// How much of one invoice line has already been credited, and how much is left.
///
/// What the form is built from and what the validation checks against: a line can be
/// credited across several notes, and the sum of them must never exceed what was billed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreditableLine {
    pub invoice_line_id: i64,
    pub item_id: i64,
    pub item_code: String,
    pub description: String,
    /// The rate the line was billed at, before any discount. What the customer's copy
    /// shows in the Rate column.
    pub rate: f64,
    /// What each unit actually cost once every discount had come off:
    /// `taxable_value / billed_qty`. **This is what a credit is priced at** — refunding
    /// the sticker price on a discounted line would hand back money that was never taken.
    #[serde(default)]
    pub effective_rate: f64,
    pub tax_rate: f64,
    pub uom: String,
    /// Quantity on the original invoice line.
    pub billed_qty: f64,
    /// Already credited by earlier notes against this invoice.
    pub credited_qty: f64,
    /// `billed_qty - credited_qty`. Zero means this line is fully reversed already.
    pub creditable_qty: f64,
}

/// An invoice, what has been credited against it, and what that leaves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvoiceNet {
    /// Total of every credit note against this invoice.
    pub credited_total: f64,
    pub credited_subtotal: f64,
    pub credited_tax: f64,
    /// The invoice's grand total less everything credited. Never below zero, because core
    /// refuses to credit more than was billed.
    pub net_total: f64,
    pub note_count: i64,
}

/// What `clear_demo_data` did.
///
/// The "kept" counts are the point: a demo row that has been billed is left in place, and
/// the screen says so rather than claiming a clean sweep.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DemoDataCleared {
    pub items_removed: usize,
    /// Demo items left because an invoice or credit note still refers to them.
    pub items_kept: usize,
    pub customers_removed: usize,
    /// Demo customers left because they have been billed.
    pub customers_kept: usize,
}

/* ------------------------------------------------------------------------- stock */

/// Why a quantity changed.
///
/// Stored as a string rather than an integer so a movement row is readable in a database
/// browser at 9pm when a count does not add up, which is the only time anyone opens one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementType {
    /// Billed to a customer. Negative.
    Sale,
    /// Received from a supplier. Positive.
    Purchase,
    /// Came back through a credit note. Positive.
    CreditReturn,
    /// A counted correction — damage, loss, a miscount. Either sign, and the only kind
    /// with no document behind it, which is why it is the only kind that demands a note.
    Adjustment,
}

impl MovementType {
    pub fn as_str(&self) -> &'static str {
        match self {
            MovementType::Sale => "sale",
            MovementType::Purchase => "purchase",
            MovementType::CreditReturn => "credit_return",
            MovementType::Adjustment => "adjustment",
        }
    }

    /// Named `parse` rather than `from_str` to match [`DiscountType`] and
    /// [`PaymentStatus`], and to stay clear of the `FromStr` trait method it would
    /// otherwise shadow.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "sale" => Some(MovementType::Sale),
            "purchase" => Some(MovementType::Purchase),
            "credit_return" => Some(MovementType::CreditReturn),
            "adjustment" => Some(MovementType::Adjustment),
            _ => None,
        }
    }
}

/// One reason a quantity changed. Written once, never edited.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StockMovement {
    pub id: i64,
    pub item_id: i64,
    pub movement_type: MovementType,
    /// Signed: negative took stock off the shelf, positive put it back.
    pub quantity_change: f64,
    /// The invoice, purchase or credit note behind it, read according to
    /// `movement_type`. `None` for an adjustment.
    pub reference_id: Option<i64>,
    pub notes: Option<String>,
    pub sync_status: String,
    pub created_at: String,
    pub created_by_user_id: Option<i64>,
}

/// A movement with the running total after it, for the per-item history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StockLedgerEntry {
    pub movement: StockMovement,
    /// What the item stood at once this movement had been applied.
    pub balance: f64,
    /// The document number — `RI-2026-0001`, `CN-2026-0001`, a supplier's bill — rather
    /// than the bare id, which tells a shopkeeper nothing.
    pub reference_label: Option<String>,
}

/// What a shop bought, from whom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Purchase {
    pub id: i64,
    pub supplier_name: String,
    pub date: String,
    pub invoice_ref: Option<String>,
    pub total_amount: f64,
    pub sync_status: String,
    pub created_at: String,
    pub created_by_user_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurchaseLine {
    pub id: i64,
    pub purchase_id: i64,
    pub item_id: i64,
    pub quantity: f64,
    /// What was paid per unit. Never the selling rate, and never written back to one.
    pub cost_price: f64,
    pub line_total: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PurchaseDetail {
    pub purchase: Purchase,
    pub lines: Vec<PurchaseLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewPurchase {
    pub supplier_name: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub invoice_ref: Option<String>,
    pub lines: Vec<NewPurchaseLine>,
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewPurchaseLine {
    pub item_id: i64,
    pub quantity: f64,
    pub cost_price: f64,
}

/// The answer to "can I sell this many", which is advice and not permission.
///
/// A shop sells what is on the shelf, not what the database believes is on the shelf, and
/// those differ constantly — a delivery signed for but not entered, a miscount, a return
/// nobody logged. Refusing the sale would make the counter's job harder without making the
/// number truer, so this warns and the sale proceeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StockWarning {
    pub item_id: i64,
    pub item_code: String,
    pub description: String,
    /// What the books say is there.
    pub available: f64,
    /// What is being billed.
    pub requested: f64,
}

/// A correction to a counted quantity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewStockAdjustment {
    pub item_id: i64,
    /// The quantity the shelf actually holds — a counted figure, not a delta. Somebody
    /// standing in a storeroom counts 37; asking them to work out that this means −3
    /// is asking them to do arithmetic they have no reason to get right.
    pub counted_quantity: f64,
    /// Required. An adjustment with no document behind it and no stated reason is the one
    /// an auditor asks about and nobody can answer.
    pub reason: String,
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
}

/* -------------------------------------------------------------------- quotations */

/// Where a quotation stands.
///
/// `Expired` is derived from `valid_until` rather than set by anybody, but it is *stored*
/// once observed — see `Db::expire_quotations`. A status that only existed as a
/// computation would have to be recomputed identically everywhere, and the one place that
/// forgot would offer to convert a dead quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuoteStatus {
    /// Still being worked on, and the only state in which it can be edited.
    Draft,
    /// Given to the customer. Nothing functional changes; it is how a counter tells the
    /// quotes it is waiting on from the ones it has not finished.
    Sent,
    /// Became an invoice. Terminal.
    Converted,
    /// The customer said no. Terminal.
    Rejected,
    /// `valid_until` passed while it was still open. Terminal until somebody extends it.
    Expired,
}

impl QuoteStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            QuoteStatus::Draft => "draft",
            QuoteStatus::Sent => "sent",
            QuoteStatus::Converted => "converted",
            QuoteStatus::Rejected => "rejected",
            QuoteStatus::Expired => "expired",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(QuoteStatus::Draft),
            "sent" => Some(QuoteStatus::Sent),
            "converted" => Some(QuoteStatus::Converted),
            "rejected" => Some(QuoteStatus::Rejected),
            "expired" => Some(QuoteStatus::Expired),
            _ => None,
        }
    }

    /// Whether the offer is still live — the two states a quote can leave under its own
    /// steam. The others are where a quote stops.
    pub fn is_open(self) -> bool {
        matches!(self, QuoteStatus::Draft | QuoteStatus::Sent)
    }

    /// Whether its lines, customer and dates may still be changed.
    ///
    /// A draft, because it is still being written — and an expired one, because extending
    /// the offer is how a lapsed quote comes back and that is an edit like any other.
    ///
    /// Not a sent one: the customer is holding a piece of paper, and editing the row
    /// behind it would leave the two disagreeing with nothing to say which is real. An
    /// expired quote escapes that objection because the paper is void on its own face —
    /// it says what date it lapsed on — so rewriting it contradicts nothing.
    ///
    /// Never a converted or rejected one. Those are finished.
    pub fn is_editable(self) -> bool {
        matches!(self, QuoteStatus::Draft | QuoteStatus::Expired)
    }
}

/// An offer: what a sale would come to, priced by the same code that prices a real one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quotation {
    pub id: i64,
    pub quote_no: String,
    pub date: String,
    /// `None` means the offer does not lapse.
    pub valid_until: Option<String>,
    /// `None` until somebody is named. A quote may be priced before there is a customer;
    /// an invoice may not.
    pub customer_id: Option<i64>,
    pub status: QuoteStatus,
    pub pre_discount_subtotal: f64,
    pub discount_amount: f64,
    pub invoice_discount_type: DiscountType,
    pub invoice_discount_value: f64,
    pub invoice_discount_amount: f64,
    /// The **taxable** value, after every discount — same meaning as on an invoice.
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    /// The invoice this became, once it did.
    pub converted_invoice_id: Option<i64>,
    pub notes: Option<String>,
    pub sync_status: String,
    pub created_at: String,
    pub updated_at: String,
    pub created_by_user_id: Option<i64>,
}

/// One quoted line, carrying every frozen figure an invoice line carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotationLine {
    pub id: i64,
    pub quotation_id: i64,
    pub item_id: i64,
    pub qty: f64,
    /// The rate as quoted. Frozen — a quote whose price could move is not a quote.
    pub rate: f64,
    pub tax_rate: f64,
    pub line_total: f64,
    pub discount_type: DiscountType,
    pub discount_value: f64,
    pub discount_amount: f64,
    pub invoice_discount_share: f64,
    pub taxable_value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotationDetail {
    pub quotation: Quotation,
    pub lines: Vec<QuotationLine>,
    pub customer: Option<Customer>,
    /// The catalogue rows the lines point at, so a screen can name what was quoted
    /// without a round trip per line. A line stores an `item_id`, not a description —
    /// the description is the catalogue's and may since have been corrected.
    pub items: Vec<Item>,
}

/// A quotation for the list screen, with the customer's name already joined on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotationSummary {
    pub quotation: Quotation,
    /// `None` for a quote raised before anybody was named.
    pub customer_name: Option<String>,
}

/// What a caller hands to `Db::create_quotation` or `Db::update_quotation`.
///
/// Deliberately the same shape as [`NewInvoice`] minus `payment_type`: nothing has been
/// paid, because nothing has been sold. The lines are [`NewInvoiceLine`]s so the pricing
/// path is literally the same code, not a parallel one that agrees today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewQuotation {
    #[serde(default)]
    pub customer_id: Option<i64>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    /// Only used when no customer is attached, exactly as on the billing screen: it
    /// decides the CGST/SGST-versus-IGST split so the figures are not blank until
    /// somebody is named.
    #[serde(default)]
    pub place_of_supply: Option<String>,
    #[serde(default)]
    pub invoice_discount_type: DiscountType,
    #[serde(default)]
    pub invoice_discount_value: f64,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
    #[serde(default)]
    pub lines: Vec<NewInvoiceLine>,
}

/// One line whose price has moved since the quote was drafted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceChange {
    pub quotation_line_id: i64,
    pub item_id: i64,
    pub item_code: String,
    pub description: String,
    /// What the customer was told.
    pub quoted_rate: f64,
    /// What the price list says today.
    pub current_rate: f64,
}

/// What to do about one line whose price has moved.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LinePriceChoice {
    pub quotation_line_id: i64,
    /// `true` bills what was quoted; `false` bills today's rate. There is no default —
    /// see `Db::convert_quotation`, which refuses to guess.
    pub keep_quoted_rate: bool,
}

/// How a conversion should handle prices that have moved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConvertQuotation {
    pub quotation_id: i64,
    pub payment_type: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub created_by_user_id: Option<i64>,
    /// One entry per line whose price has moved. A conversion with drift and no choices
    /// is refused rather than resolved silently.
    #[serde(default)]
    pub price_choices: Vec<LinePriceChoice>,
}

/// The list screen's filter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotationFilter {
    #[serde(default)]
    pub status: Option<QuoteStatus>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    /// Matched against the customer's name and against the quote number.
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/* --------------------------------------------------------------------- reports */

/// One invoice on the daily sales register.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterInvoice {
    pub id: i64,
    pub invoice_no: String,
    pub date: String,
    pub customer_name: String,
    /// Before any discount.
    pub gross_subtotal: f64,
    pub discount_amount: f64,
    /// The taxable value: after every discount, before tax.
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub tax_total: f64,
    pub grand_total: f64,
    /// What this invoice has been credited since, in total — including credit notes dated
    /// outside the range being reported, because the figure means "how much of this bill
    /// came back", not "how much came back this week".
    pub credited_total: f64,
    /// `grand_total - credited_total`.
    pub net_total: f64,
    pub payment_type: String,
    pub payment_status: PaymentStatus,
    pub amount_paid: f64,
    pub amount_due: f64,
}

/// One credit note on the daily sales register, named against the bill it reverses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterCreditNote {
    pub id: i64,
    pub credit_note_no: String,
    pub date: String,
    pub customer_name: String,
    /// The invoice this corrects — shown, because a credit note on its own says nothing.
    pub original_invoice_no: String,
    pub reason: String,
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub tax_total: f64,
    pub grand_total: f64,
}

/// The figures at the foot of the register.
///
/// `net_sales` and `collected` are deliberately separate and will usually differ. Net
/// sales is what was billed in the period less what was credited in it; collected is
/// money that actually arrived in the period, which includes payments against bills from
/// any earlier day and excludes credit sales made today. Showing one number for both is
/// the single most misleading thing a sales report can do.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RegisterTotals {
    pub invoice_count: i64,
    pub credit_note_count: i64,
    /// Every invoice's pre-discount subtotal, summed.
    pub gross_sales: f64,
    pub total_discounts: f64,
    /// Taxable value billed, after discounts, before credit notes.
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub total_tax: f64,
    /// Invoice grand totals, before credit notes.
    pub gross_total: f64,
    /// Credit notes issued in the period, at their full value.
    pub credited_total: f64,
    pub credited_tax: f64,
    /// `gross_total - credited_total`. The number that means "business done".
    pub net_sales: f64,
    /// Money received in the period, from `payments`, whatever it was against.
    pub collected: f64,
    /// Of `collected`, how much was against invoices raised *before* this period.
    pub collected_against_earlier: f64,
    /// What the invoices raised in this period still owe, as things stand.
    pub outstanding_created: f64,
}

/// The whole daily sales register for a period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SalesRegister {
    pub from: Option<String>,
    pub to: Option<String>,
    pub invoices: Vec<RegisterInvoice>,
    pub credit_notes: Vec<RegisterCreditNote>,
    pub totals: RegisterTotals,
}

/// GST charged at one rate, on one side of the ledger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GstRateRow {
    /// The rate actually charged on those lines, e.g. 18.0.
    pub tax_rate: f64,
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub tax_total: f64,
}

/// One row of the GSTR-1-shaped breakdown: where it was supplied, at what rate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GstPlaceRow {
    pub place_of_supply: String,
    /// `None` for an unregistered buyer, which is most counter sales.
    pub gstin: Option<String>,
    pub tax_rate: f64,
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
}

/// What a period owes, and what came off it.
///
/// The number that matters for a return is `net_*`: invoice GST minus credit note GST.
/// Gross invoice tax alone would overstate the liability of any shop that ever took a
/// return.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GstSummary {
    pub from: Option<String>,
    pub to: Option<String>,
    /// Tax charged on sales, by rate.
    pub sales: Vec<GstRateRow>,
    /// Tax reversed by credit notes, by rate.
    pub credits: Vec<GstRateRow>,
    /// Sales less credits, by rate. The filing figure.
    pub net: Vec<GstRateRow>,
    pub sales_total: GstRateTotals,
    pub credits_total: GstRateTotals,
    pub net_total: GstRateTotals,
    /// Grouped for handing to an accountant.
    pub by_place: Vec<GstPlaceRow>,
}

/// The sum of a set of [`GstRateRow`]s.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GstRateTotals {
    pub taxable_value: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub tax_total: f64,
}

/// The card at the top of Reports.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GlanceToday {
    pub date: String,
    pub invoice_count: i64,
    pub net_sales: f64,
    pub collected: f64,
    pub outstanding_created: f64,
    pub low_stock_count: i64,
}

/// The seller, as printed at the head of every invoice.
///
/// On a till linked to a back office this comes down on the pull and is edited only
/// there; a till on its own keeps it itself. `state` is a two-letter code (`TN`), the
/// same form the till uses for every place of supply, and is what decides CGST and SGST
/// against IGST.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompanyProfile {
    pub legal_name: String,
    #[serde(default)]
    pub trade_name: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
    pub state: String,
    #[serde(default)]
    pub gstin: Option<String>,
    #[serde(default)]
    pub pan: Option<String>,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub bank_name: Option<String>,
    #[serde(default)]
    pub bank_account: Option<String>,
    #[serde(default)]
    pub ifsc: Option<String>,
    #[serde(default)]
    pub upi_id: Option<String>,
    #[serde(default)]
    pub invoice_terms: Option<String>,
    /// When it was last written here. Set by the database; ignored on the way in.
    #[serde(default)]
    pub updated_at: Option<String>,
}
