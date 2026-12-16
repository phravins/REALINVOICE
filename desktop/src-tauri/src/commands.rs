//! The `invoke()` surface.
//!
//! Every command here is a thin wrapper: lock the shared [`crate::state::AppState`], call
//! one core function, hand the result back. No billing logic lives in this crate — GST,
//! numbering and the `sync_queue` writes all belong to `realinvoice-core`, so the Phoenix
//! and Ratatui runtimes get identical behaviour for free.

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use realinvoice_core::{
    auth, gst, sync, CompanyProfile, ConvertQuotation, CreditCheck, CreditNote, CreditNoteDetail,
    CreditableLine, Customer, CustomerFilter, CustomerLedger, CustomerSummary, DailyTotal,
    DashboardFigures, DateRange, DemoDataCleared, DiscountType, DiscountedTotals, GlanceToday,
    GstSummary, Invoice, InvoiceDetail, InvoiceFilter, InvoiceLine, InvoiceNet, InvoiceSummary,
    InvoiceTerms, Item, ItemFilter, ItemPrice, ItemPriceRow, LinePriceChoice, Lockout,
    LoginOutcome, NewCreditNote, NewCreditNoteLine, NewCustomer, NewInvoice, NewInvoiceLine,
    NewItem, NewPayment, NewPurchase, NewPurchaseLine, NewQuotation, NewStockAdjustment, NewUser,
    PaymentMix, PriceChange, PriceList, PricedItem, Purchase, PurchaseDetail, Quotation,
    QuotationDetail, QuotationFilter, QuotationSummary, QuoteStatus, Receivables, RecordedPayment,
    ResolvedRate, Role, SalesRegister, SalesSummary, StockLedgerEntry, StockMovement, StockWarning,
    SyncStatus, TopItem, TopItemSort, User, LOGIN_WINDOW_MINUTES, MAX_FAILED_LOGINS,
};
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::state::{AppState, Session};

// ------------------------------------------------------------------- sign-in

/// What the sign-in screen needs before anyone has signed in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthStatus {
    pub node: String,
    pub session: Option<Session>,
    /// True when this installation has no accounts at all, so the shell asks for one to
    /// be created instead of asking to sign in to an account that does not exist.
    pub needs_setup: bool,
}

/// Whether anyone is signed in, and whether this copy has been set up at all. One of the
/// three commands — with `create_first_user` and `login` — that work without a session;
/// the shell asks it on startup to decide what to show.
#[tauri::command]
pub fn auth_status(state: State<'_, AppState>) -> Result<AuthStatus, String> {
    let count = state.db().count_users().map_err(|e| e.to_string())?;
    Ok(AuthStatus { node: state.node_id(), session: state.session(), needs_setup: count == 0 })
}

/// Why a sign-in did not work, in a shape the screen can act on.
///
/// A plain string would be enough to print but not enough to count down with, and the
/// locked-out case has to look different from a wrong password — telling somebody their
/// password is wrong when it is right, because the account is shut out, is the failure
/// this whole feature exists to avoid.
#[derive(Debug, Clone, Serialize)]
pub struct LoginError {
    /// `"invalid"`, `"locked_out"` or `"error"`.
    pub kind: String,
    /// What to show. Already in the words a cashier should read.
    pub message: String,
    /// Seconds until another attempt is allowed. Only on `locked_out`.
    pub retry_after_seconds: Option<i64>,
    /// Attempts left before a lockout. Only on `invalid`, and only once it is worth
    /// warning about — being told "4 left" on a first typo is noise.
    pub attempts_remaining: Option<i64>,
}

impl LoginError {
    /// Wrong username or wrong password: one message for both, so the screen cannot be
    /// used to find out which accounts exist.
    fn invalid(failures: i64) -> Self {
        let remaining = (MAX_FAILED_LOGINS - failures).max(0);
        // Warn only when it is nearly spent. A warning on every typo trains people to
        // ignore it, and the one that matters is the last.
        let attempts_remaining = (remaining <= 2 && remaining > 0).then_some(remaining);

        // The window is quoted from the constant rather than written out, so changing the
        // lockout length cannot leave the screen promising the old one.
        let window = describe_window();
        let message = match attempts_remaining {
            Some(1) => format!(
                "Incorrect username or password. 1 attempt left before this account is \
                 locked for {window}."
            ),
            Some(left) => format!(
                "Incorrect username or password. {left} attempts left before this \
                 account is locked for {window}."
            ),
            None => "Incorrect username or password.".to_string(),
        };

        Self { kind: "invalid".to_string(), message, retry_after_seconds: None, attempts_remaining }
    }

    fn locked_out(lockout: &Lockout) -> Self {
        Self {
            kind: "locked_out".to_string(),
            message: format!(
                "Too many failed attempts — try again in {}.",
                describe_wait(lockout.retry_after_seconds)
            ),
            retry_after_seconds: Some(lockout.retry_after_seconds),
            attempts_remaining: Some(0),
        }
    }
}

impl From<realinvoice_core::CoreError> for LoginError {
    fn from(err: realinvoice_core::CoreError) -> Self {
        Self {
            kind: "error".to_string(),
            message: err.to_string(),
            retry_after_seconds: None,
            attempts_remaining: None,
        }
    }
}

/// How long a lockout lasts, in words, straight from core's constant.
pub fn describe_window() -> String {
    match LOGIN_WINDOW_MINUTES {
        1 => "a minute".to_string(),
        n => format!("{n} minutes"),
    }
}

/// Seconds as something a person would say. Rounded up, because being told "1 minute" and
/// still being refused at 55 seconds reads as the app lying.
pub fn describe_wait(seconds: i64) -> String {
    if seconds <= 60 {
        return "less than a minute".to_string();
    }
    // Ceiling, so 61 seconds is quoted as 2 minutes. Over-stating the wait by a few
    // seconds costs nothing; under-stating it is the app telling somebody to come back
    // at a moment when it will still refuse them.
    let minutes = (seconds + 59) / 60;
    format!("{minutes} minutes")
}

/// Signs in, subject to core's rate limit. One message for a bad username and a bad
/// password alike, so the screen cannot be used to find out which accounts exist.
#[tauri::command]
pub fn login(
    username: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<Session, LoginError> {
    let outcome = state.db().attempt_login(&username, &password).map_err(LoginError::from)?;

    match outcome {
        LoginOutcome::Ok(user) => {
            let session = Session { token: auth::new_session_token(), user };
            state.begin_session(session.clone());
            Ok(session)
        }
        LoginOutcome::Invalid => {
            Err(LoginError::invalid(state.db().recent_failed_logins(&username).unwrap_or(0)))
        }
        LoginOutcome::LockedOut(lockout) => Err(LoginError::locked_out(&lockout)),
    }
}

/// Changes the signed-in person's own password, as the web's Account & security does.
///
/// The username is the session's, never the caller's: nobody changes another account's
/// password from here. A wrong current password counts as a failed sign-in.
#[tauri::command]
pub fn change_password(
    current: String,
    new_password: String,
    state: State<'_, AppState>,
) -> Result<(), LoginError> {
    let session = require_session(&state).map_err(|message| LoginError {
        kind: "error".to_string(),
        message,
        retry_after_seconds: None,
        attempts_remaining: None,
    })?;
    let username = session.user.username;
    let outcome =
        state.db().change_password(&username, &current, &new_password).map_err(LoginError::from)?;
    match outcome {
        LoginOutcome::Ok(_) => Ok(()),
        LoginOutcome::Invalid => {
            let mut err =
                LoginError::invalid(state.db().recent_failed_logins(&username).unwrap_or(0));
            err.message = err
                .message
                .replace("Incorrect username or password", "The current password is wrong");
            Err(err)
        }
        LoginOutcome::LockedOut(lockout) => Err(LoginError::locked_out(&lockout)),
    }
}

/// Signs out, clearing the in-memory session. Every other command starts failing again.
#[tauri::command]
pub fn logout(state: State<'_, AppState>) {
    state.end_session();
}

/// Creates the very first account and signs it in.
///
/// Unauthenticated by necessity — there is nobody to authenticate against yet — so it is
/// guarded by the only thing that makes it safe: it refuses outright once an account
/// exists. The check and the insert share the database lock, so a second caller racing
/// the first finds the table populated and is turned away. The role is not a parameter:
/// whoever sets the machine up owns it.
#[tauri::command]
pub fn create_first_user(
    display_name: String,
    username: String,
    password: String,
    state: State<'_, AppState>,
) -> Result<Session, String> {
    let user = {
        let mut db = state.db();
        if db.count_users().map_err(|e| e.to_string())? > 0 {
            return Err("This copy of RealInvoice has already been set up.".to_string());
        }
        let new = NewUser {
            username: username.trim().to_string(),
            display_name: display_name.trim().to_string(),
            role: Role::Owner,
        };
        db.create_user(&new, &password).map_err(|e| e.to_string())?
    };

    // Straight in. Making someone re-type what they just typed proves nothing.
    let session = Session { token: auth::new_session_token(), user };
    state.begin_session(session.clone());
    Ok(session)
}

/// Every account on this machine. Owner-only: who else can sign in is not a cashier's
/// business.
#[tauri::command]
pub fn list_users(state: State<'_, AppState>) -> Result<Vec<User>, String> {
    require_owner(&state)?;
    state.db().list_users().map_err(|e| e.to_string())
}

/// Adds an account. Owner-only, and the caller picks the role.
#[tauri::command]
pub fn create_user(
    display_name: String,
    username: String,
    password: String,
    role: String,
    state: State<'_, AppState>,
) -> Result<User, String> {
    require_owner(&state)?;
    let role = Role::parse(&role).ok_or_else(|| "Unknown role.".to_string())?;
    let new = NewUser {
        username: username.trim().to_string(),
        display_name: display_name.trim().to_string(),
        role,
    };

    let mut db = state.db();
    // Said in the words of somebody running a shop, rather than core's field-level
    // wording. The UNIQUE constraint inside `create_user` is still what guarantees it —
    // this only decides what the screen says in the case that actually happens.
    if db.find_user(&new.username).map_err(|e| e.to_string())?.is_some() {
        return Err("That username is already taken.".to_string());
    }
    db.create_user(&new, &password).map_err(|e| e.to_string())
}

/// The gate every other command goes through.
///
/// Hiding the shell in the frontend is presentation; this is what actually stops an
/// unauthenticated caller reading customers or writing an invoice.
fn require_session(state: &State<'_, AppState>) -> Result<Session, String> {
    session_of(state.session())
}

/// The gate on the commands that manage accounts.
///
/// Hiding the Users screen from cashiers is presentation; this is what stops one calling
/// `create_user` directly and promoting itself.
fn require_owner(state: &State<'_, AppState>) -> Result<Session, String> {
    owner_of(state.session())
}

/// [`require_session`] without the Tauri handle, so it can be tested.
pub(crate) fn session_of(session: Option<Session>) -> Result<Session, String> {
    session.ok_or_else(|| "Not signed in.".to_string())
}

/// [`require_owner`] without the Tauri handle, so it can be tested. Not being signed in
/// and being signed in as a cashier are both refusals — there is no third answer.
pub(crate) fn owner_of(session: Option<Session>) -> Result<Session, String> {
    let session = session_of(session)?;
    match session.user.role {
        Role::Owner => Ok(session),
        _ => Err("Only an owner can manage accounts.".to_string()),
    }
}

/// Test hooks for the two gates, which the commands themselves need a running app to
/// reach.
#[doc(hidden)]
pub fn require_session_for_test(session: Option<Session>) -> Result<Session, String> {
    session_of(session)
}

#[doc(hidden)]
pub fn require_owner_for_test(session: Option<Session>) -> Result<Session, String> {
    owner_of(session)
}

/// Test hook for [`check_credit_approval`].
#[doc(hidden)]
#[allow(clippy::too_many_arguments)]
pub fn check_credit_approval_for_test(
    db: &mut realinvoice_core::Db,
    session: &Session,
    payment_type: &str,
    customer_id: i64,
    amount: f64,
    approval: Option<&OwnerApproval>,
) -> Result<(), String> {
    check_credit_approval(db, session, payment_type, customer_id, amount, approval)
}

/// Test hook for [`check_discount_approval`], which the command itself reaches only from
/// inside a running app.
#[doc(hidden)]
pub fn check_discount_approval_for_test(
    db: &mut realinvoice_core::Db,
    session: &Session,
    totals: &DiscountedTotals,
    approval: Option<&OwnerApproval>,
) -> Result<(), String> {
    check_discount_approval(db, session, totals, approval)
}

/// What the About pane shows. Every field comes from the running binary, so bumping the
/// version in one place is reflected here without a second edit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub identifier: String,
    pub node: String,
    pub build_date: String,
    pub db_path: String,
}

/// App name, version and build date, for the About pane.
#[tauri::command]
pub fn app_info(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<AppInfo, String> {
    require_session(&state)?;
    let package = app.package_info();
    Ok(AppInfo {
        name: package.name.clone(),
        // Tauri's own idea of the app version — the one that ends up in the bundle.
        version: package.version.to_string(),
        identifier: app.config().identifier.clone(),
        node: state.node_id(),
        build_date: env!("REALINVOICE_BUILD_DATE").to_string(),
        db_path: state.db_path().display().to_string(),
    })
}

/// The themes the console ships with.
const THEMES: [&str; 2] = ["light", "dark"];

/// Key under which the chosen theme is stored.
const THEME_KEY: &str = "ui.theme";

/// The saved theme, or `None` to follow the operating system.
///
/// Reachable without a session: the login screen is themed too, and a display preference
/// exposes nothing.
#[tauri::command]
pub fn get_theme(state: State<'_, AppState>) -> Result<Option<String>, String> {
    state.db().get_setting(THEME_KEY).map_err(|e| e.to_string())
}

/// Saves the chosen theme so it survives a restart.
#[tauri::command]
pub fn set_theme(theme: String, state: State<'_, AppState>) -> Result<(), String> {
    if !THEMES.contains(&theme.as_str()) {
        return Err(format!("unknown theme: {theme}"));
    }
    state.db().set_setting(THEME_KEY, &theme).map_err(|e| e.to_string())
}

/// A customer as the New-customer form posts it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewCustomerPayload {
    pub name: String,
    #[serde(default)]
    pub gstin: Option<String>,
    pub place_of_supply: String,
    pub mobile: String,
    /// Absent or null means the default list, which is what the form sends when nobody
    /// picks one.
    #[serde(default)]
    pub price_list_id: Option<i64>,
    /// Absent means nobody set one, which is not a limit of zero.
    #[serde(default)]
    pub credit_limit: Option<f64>,
    /// The billing address. Absent or blank means none.
    #[serde(default)]
    pub address: Option<String>,
}

impl From<NewCustomerPayload> for NewCustomer {
    fn from(payload: NewCustomerPayload) -> Self {
        NewCustomer {
            name: payload.name,
            gstin: payload.gstin,
            place_of_supply: payload.place_of_supply,
            mobile: payload.mobile,
            price_list_id: payload.price_list_id,
            credit_limit: payload.credit_limit,
            address: payload.address,
        }
    }
}

/// One row of the billing table, as priced on screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteLinePayload {
    pub qty: f64,
    pub rate: f64,
    pub tax_rate: f64,
}

/// What the summary panel renders. Every number here comes out of core's GST module, so
/// the figures on screen are the ones that will be persisted — the frontend does no
/// arithmetic of its own.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvoiceQuote {
    /// Seller's state, for the intra/inter-state decision.
    pub home_state: String,
    /// True when the split is CGST + SGST rather than IGST.
    pub intra_state: bool,
    /// Per row, in the order supplied — the table's Total column, after that row's own
    /// discount.
    pub line_totals: Vec<f64>,
    /// Per row: the rupees that row's own discount took off.
    pub line_discounts: Vec<f64>,
    /// What the bill would have come to with nothing discounted.
    pub pre_discount_subtotal: f64,
    pub line_discount_total: f64,
    pub invoice_discount_amount: f64,
    /// Both discounts together — the figure the panel shows on its own line.
    pub discount_amount: f64,
    /// The taxable value: after every discount, before tax.
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
}

/// What the shell reports about itself: node name, connectivity, and where its data
/// lives. `connected` is a stub until the sync stage gives it something real to say.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeStatus {
    pub node: String,
    pub connected: bool,
    pub db_path: String,
    /// Who is signed in — shown in the title bar beside the node name.
    pub user: Option<realinvoice_core::User>,
}

/// An invoice as the frontend posts it. Mirrors core's `NewInvoice`, kept as its own type
/// so the wire shape can evolve without core's API moving.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewInvoicePayload {
    pub customer_id: i64,
    /// `YYYY-MM-DD`; today when omitted.
    #[serde(default)]
    pub date: Option<String>,
    pub payment_type: String,
    #[serde(default)]
    pub invoice_discount_type: DiscountType,
    #[serde(default)]
    pub invoice_discount_value: f64,
    pub lines: Vec<NewLinePayload>,
}

/// One line of a posted invoice. `rate` and `tax_rate` fall back to the item master.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewLinePayload {
    pub item_id: i64,
    pub qty: f64,
    #[serde(default)]
    pub rate: Option<f64>,
    #[serde(default)]
    pub tax_rate: Option<f64>,
    #[serde(default)]
    pub discount_type: DiscountType,
    #[serde(default)]
    pub discount_value: f64,
}

impl From<NewLinePayload> for NewInvoiceLine {
    fn from(line: NewLinePayload) -> Self {
        NewInvoiceLine {
            item_id: line.item_id,
            qty: line.qty,
            rate: line.rate,
            tax_rate: line.tax_rate,
            discount_type: line.discount_type,
            discount_value: line.discount_value,
        }
    }
}

impl From<NewInvoicePayload> for NewInvoice {
    fn from(payload: NewInvoicePayload) -> Self {
        NewInvoice {
            customer_id: payload.customer_id,
            date: payload.date,
            payment_type: payload.payment_type,
            // Never sent by the frontend — `create_invoice` fills it from the session.
            created_by_user_id: None,
            invoice_discount_type: payload.invoice_discount_type,
            invoice_discount_value: payload.invoice_discount_value,
            lines: payload.lines.into_iter().map(Into::into).collect(),
        }
    }
}

/// Title-bar state for the shell.
#[tauri::command]
pub fn node_status(state: State<'_, AppState>) -> Result<NodeStatus, String> {
    let session = require_session(&state)?;
    Ok(NodeStatus {
        node: state.node_id(),
        // Real, now: connected means the push worker is getting through. The badge reads
        // `sync_status` for the detail; this stays for the rest of the title bar.
        connected: state.sync().map(|s| healthy(&s.status())).unwrap_or(false),
        db_path: state.db_path().display().to_string(),
        user: Some(session.user),
    })
}

// -------------------------------------------------------------------- sync

/// Whether the badge should read connected.
///
/// True when the last batch the back office accepted landed within twice the poll
/// interval — one missed poll is a slow network, two is a problem worth showing. An
/// unconfigured node is not connected and not failing; it is waiting to be pointed at a
/// back office, which the screen says in those words rather than in red.
pub fn healthy(status: &SyncStatus) -> bool {
    if !status.configured || !status.token_set || status.token_rejected {
        return false;
    }
    if status.consecutive_failures > 0 {
        return false;
    }

    match status.last_success.as_deref().and_then(parse_stamp) {
        Some(at) => {
            let age = Local::now().signed_duration_since(at).num_seconds();
            age >= 0 && age <= (status.poll_seconds as i64) * 2
        }
        None => false,
    }
}

/// `YYYY-MM-DD HH:MM:SS` in local time, as core writes it.
fn parse_stamp(stamp: &str) -> Option<DateTime<Local>> {
    NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S")
        .ok()
        .and_then(|naive| Local.from_local_datetime(&naive).single())
}

/// What the badge and the Sync screen show.
#[derive(Debug, Clone, Serialize)]
pub struct SyncView {
    #[serde(flatten)]
    pub status: SyncStatus,
    /// The badge's verdict, decided here rather than in JavaScript so every runtime that
    /// shows this agrees on what "connected" means.
    pub healthy: bool,
}

/// The push worker's current state. Reachable by any signed-in user: a cashier who can
/// see the badge should be able to see why it is amber.
#[tauri::command]
pub fn sync_status(state: State<'_, AppState>) -> Result<SyncView, String> {
    require_session(&state)?;

    match state.sync() {
        Some(handle) => {
            let mut status = handle.status();
            // The worker refreshes this on each poll; reading it here keeps the count
            // honest between polls, which is what a cashier watching it expects.
            status.pending = state.db().pending_sync_count().map_err(|e| e.to_string())?;
            Ok(SyncView { healthy: healthy(&status), status })
        }
        None => Err("The sync worker is not running.".to_string()),
    }
}

/// Asks the worker to poll now instead of waiting out its timer.
///
/// Returns as soon as the nudge is delivered. It deliberately does not wait for the push
/// to finish: the button must not hang the screen on a network round trip, and the status
/// the UI polls will show the result a moment later.
#[tauri::command]
pub fn sync_now(state: State<'_, AppState>) -> Result<(), String> {
    require_session(&state)?;
    state.sync().ok_or_else(|| "The sync worker is not running.".to_string())?.sync_now();
    Ok(())
}

/// Stores the token the back office issued for this node. Owner-only.
///
/// The token is written to core's `settings` table — this node's own SQLite file — and
/// nowhere else. It is never returned to the frontend afterwards: `sync_status` carries
/// only whether one is set and its last four characters, because anything that reaches
/// JavaScript can be read out of the page.
///
/// Saving lifts a rejection. Somebody pasting a credential is saying "try this one", and
/// a worker that stayed disabled until the app restarted would be the wrong answer to
/// exactly the situation this command exists to fix.
#[tauri::command]
pub fn set_sync_token(token: String, state: State<'_, AppState>) -> Result<SyncView, String> {
    require_owner(&state)?;
    let token = token.trim().to_string();

    state.db().set_setting(sync::TOKEN_KEY, &token).map_err(|e| e.to_string())?;

    if let Some(handle) = state.sync() {
        handle.token_changed(&token);
        if !token.is_empty() {
            // Try it straight away, so somebody who has just pasted a token finds out now
            // whether it works rather than in ten seconds.
            handle.sync_now();
        }
    }
    sync_status(state)
}

/// Stores the signing secret the back office issued for this node, beside its token.
/// Owner-only.
///
/// Kept exactly like the token: in this node's own `settings` table and nowhere else, and
/// never returned to the frontend — `sync_status` says only whether one is set. With a
/// secret stored, every push and pull is signed; a back office that requires signing
/// refuses anything else. An empty value clears it.
#[tauri::command]
pub fn set_sync_signing_secret(
    secret: String,
    state: State<'_, AppState>,
) -> Result<SyncView, String> {
    require_owner(&state)?;
    let secret = secret.trim().to_string();

    state.db().set_setting(sync::SIGNING_SECRET_KEY, &secret).map_err(|e| e.to_string())?;
    if let Some(handle) = state.sync() {
        handle.signing_changed(!secret.is_empty());
        handle.sync_now();
    }
    sync_status(state)
}

/// Points this node at a back office. Owner-only: where a shop's invoices are sent is not
/// a cashier's decision.
///
/// An empty value clears it, which stops the worker attempting anything rather than
/// leaving it retrying against a URL nobody meant.
#[tauri::command]
pub fn set_sync_endpoint(endpoint: String, state: State<'_, AppState>) -> Result<String, String> {
    require_owner(&state)?;
    let endpoint = endpoint.trim().to_string();

    // Empty is legitimate — it clears the address and stops the worker attempting
    // anything. Anything else has to be a URL the HTTP client can actually post to.
    let usable =
        endpoint.is_empty() || endpoint.starts_with("http://") || endpoint.starts_with("https://");
    if !usable {
        return Err("The address must start with http:// or https://".to_string());
    }

    state.db().set_setting(sync::ENDPOINT_KEY, &endpoint).map_err(|e| e.to_string())?;
    if let Some(handle) = state.sync() {
        handle.set_endpoint(&endpoint);
        // Try it straight away, so somebody who has just pasted an address finds out now
        // whether it works rather than in ten seconds.
        handle.sync_now();
    }
    Ok(endpoint)
}

/// Turns automatic syncing on or off for this till.
///
/// Owner-only. A till that stops syncing on its own is a business decision — the person
/// at the counter should not be able to cut the back office off by leaning on a switch.
#[tauri::command]
pub fn set_sync_auto(enabled: bool, state: State<'_, AppState>) -> Result<SyncView, String> {
    require_owner(&state)?;
    state
        .db()
        .set_setting(sync::AUTO_KEY, if enabled { "1" } else { "0" })
        .map_err(|e| e.to_string())?;

    if let Some(handle) = state.sync() {
        // The worker parks with no timer while it is on manual, so switching back on has
        // to wake it — otherwise it would sit there until somebody pressed the button,
        // which is the thing turning it on was meant to stop. `wake` rather than
        // `sync_now`: carrying on is not the same as re-arming a refused credential.
        handle.wake();
    }
    sync_status(state)
}

/// Renames this till.
///
/// Owner-only, and it matters more than it looks: every row this till writes is stamped
/// with this name, and the ordering that decides whose edit wins when two tills touch one
/// record is only a total order because the names differ.
#[tauri::command]
pub fn set_node_id(id: String, state: State<'_, AppState>) -> Result<String, String> {
    require_owner(&state)?;
    let stored = state.db().set_node_id(&id).map_err(|e| e.to_string())?;
    if let Some(handle) = state.sync() {
        handle.node_renamed(&stored);
    }
    Ok(stored)
}

/// This node's series tag, and what it is currently numbering.
///
/// The sample is built from today's financial year rather than described in prose,
/// because "RI-A-2026-0001" answers the question and "the tag goes between the prefix
/// and the year" does not.
#[tauri::command]
pub fn series_tag(state: State<'_, AppState>) -> Result<SeriesTagView, String> {
    require_session(&state)?;
    let tag = state.db().series_tag().map_err(|e| e.to_string())?;
    Ok(SeriesTagView::of(&tag))
}

/// Gives this node a series of its own.
///
/// Owner-only, like the endpoint and the token beside it: which series a shop bills from
/// is a decision with a paper trail, not a preference.
#[tauri::command]
pub fn set_series_tag(tag: String, state: State<'_, AppState>) -> Result<SeriesTagView, String> {
    require_owner(&state)?;
    let stored = state.db().set_series_tag(&tag).map_err(|e| e.to_string())?;
    Ok(SeriesTagView::of(&stored))
}

/// The seller, and who keeps it.
#[derive(Debug, Clone, Serialize)]
pub struct CompanyView {
    /// `None` on a till nobody has told yet; its bills then name no supplier.
    pub profile: Option<CompanyProfile>,
    /// True on a till pointed at a back office. The profile is then the office's, comes
    /// down on the pull, and is read-only here.
    pub managed_by_office: bool,
    /// The state that decides CGST and SGST against IGST, profile or not.
    pub home_state: String,
}

fn company_view(state: &State<'_, AppState>) -> Result<CompanyView, String> {
    let db = state.db();
    Ok(CompanyView {
        profile: db.company_profile().map_err(|e| e.to_string())?,
        managed_by_office: linked_to_office(&db)?,
        home_state: db.home_state().to_string(),
    })
}

/// Whether this till has a back office to answer to: an address is set.
fn linked_to_office(db: &realinvoice_core::Db) -> Result<bool, String> {
    let endpoint = db.get_setting(sync::ENDPOINT_KEY).map_err(|e| e.to_string())?;
    Ok(endpoint.is_some_and(|e| !e.trim().is_empty()))
}

/// The seller printed at the head of every invoice. Any signed-in user may read it: a
/// cashier prints bills too.
#[tauri::command]
pub fn company_profile(state: State<'_, AppState>) -> Result<CompanyView, String> {
    require_session(&state)?;
    company_view(&state)
}

/// Records the seller on a till that stands alone. Owner-only.
///
/// Refused on a till linked to a back office: there the office keeps the profile and
/// sends it down, and a second copy edited here would print a different shop on this
/// till's bills until the next pull quietly put it back.
#[tauri::command]
pub fn save_company_profile(
    profile: CompanyProfile,
    state: State<'_, AppState>,
) -> Result<CompanyView, String> {
    require_owner(&state)?;
    {
        let mut db = state.db();
        if linked_to_office(&db)? {
            return Err("This till is linked to a back office. Change the company details \
                        there; they reach this till on the next sync."
                .to_string());
        }
        db.save_company_profile(&profile).map_err(|e| e.to_string())?;
    }
    company_view(&state)
}

/// What the Sync screen shows about this node's numbering.
#[derive(Debug, Clone, Serialize)]
pub struct SeriesTagView {
    pub tag: String,
    /// The next number this node would issue in an empty financial year, so somebody can
    /// see the shape before they commit to it.
    pub sample: String,
    pub max_length: usize,
    /// How many invoices this series can number in a financial year before the next one
    /// would pass the sixteen characters GST allows. A shorter tag holds more.
    pub capacity: u32,
}

impl SeriesTagView {
    fn of(tag: &str) -> Self {
        let fy = realinvoice_core::financial_year(chrono::Local::now().date_naive());
        Self {
            tag: tag.to_string(),
            sample: realinvoice_core::format_invoice_no(tag, fy, 1),
            max_length: realinvoice_core::MAX_SERIES_TAG,
            capacity: realinvoice_core::numbering::series_capacity(
                realinvoice_core::numbering::INVOICE_PREFIX,
                tag,
            ),
        }
    }
}

/// Finds a customer by exact mobile number. `None` when nobody matches.
#[tauri::command]
pub fn search_customer(
    mobile: String,
    state: State<'_, AppState>,
) -> Result<Option<Customer>, String> {
    require_session(&state)?;
    state.db().search_customer(&mobile).map_err(|e| e.to_string())
}

/// Substring search over item code and description.
#[tauri::command]
pub fn search_item(
    query: String,
    price_list_id: Option<i64>,
    state: State<'_, AppState>,
) -> Result<Vec<PricedItem>, String> {
    require_session(&state)?;
    let db = state.db();
    // No list named means nobody is attached yet, so the picker shows what a walk-in
    // would pay. Attaching a customer re-prices the bill rather than leaving those
    // numbers standing.
    let list_id = match price_list_id {
        Some(id) => id,
        None => db.default_price_list().map_err(|e| e.to_string())?.id,
    };
    db.search_item_priced(&query, list_id).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- barcodes

/// Looks up one exact barcode for the billing and purchase screens.
///
/// Separate from [`search_item`] on purpose. A search returns a list because the words a
/// cashier types are a guess; a scan returns one item or nothing because the scanner read
/// a specific code off a specific box. Returning `None` is the right answer for an
/// unknown code — the caller offers to create the item rather than guessing at a near
/// miss.
#[tauri::command]
pub fn scan_item(
    barcode: String,
    price_list_id: Option<i64>,
    state: State<'_, AppState>,
) -> Result<Option<PricedItem>, String> {
    require_session(&state)?;
    let db = state.db();
    let list_id = match price_list_id {
        Some(id) => id,
        None => db.default_price_list().map_err(|e| e.to_string())?.id,
    };
    db.find_item_by_barcode_priced(&barcode, list_id).map_err(|e| e.to_string())
}

/// The keystroke gap, in milliseconds, under which the frontend treats a burst as a scan.
///
/// Any signed-in user reads it: the billing screen needs it to tell a scan from typing.
/// Only an owner changes it.
#[tauri::command]
pub fn scan_threshold_ms(state: State<'_, AppState>) -> Result<i64, String> {
    require_session(&state)?;
    state.db().scan_threshold_ms().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_scan_threshold_ms(ms: i64, state: State<'_, AppState>) -> Result<i64, String> {
    require_owner(&state)?;
    let mut db = state.db();
    db.set_scan_threshold_ms(ms).map_err(|e| e.to_string())?;
    db.scan_threshold_ms().map_err(|e| e.to_string())
}

// ------------------------------------------------------------- price lists

/// Every price list, default first. Open to any signed-in user: a cashier cannot change
/// them, but the billing screen has to be able to say which one is being applied.
#[tauri::command]
pub fn price_lists(state: State<'_, AppState>) -> Result<Vec<PriceList>, String> {
    require_session(&state)?;
    state.db().price_lists().map_err(|e| e.to_string())
}

/// Which list a customer is billed from — theirs, or the default.
#[tauri::command]
pub fn price_list_for_customer(
    customer_id: i64,
    state: State<'_, AppState>,
) -> Result<PriceList, String> {
    require_session(&state)?;
    state.db().price_list_for_customer(customer_id).map_err(|e| e.to_string())
}

/// The list to price against before anyone is attached.
#[tauri::command]
pub fn default_price_list(state: State<'_, AppState>) -> Result<PriceList, String> {
    require_session(&state)?;
    state.db().default_price_list().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn create_price_list(name: String, state: State<'_, AppState>) -> Result<PriceList, String> {
    require_owner(&state)?;
    state.db().create_price_list(&name).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_price_list(
    id: i64,
    name: String,
    state: State<'_, AppState>,
) -> Result<PriceList, String> {
    require_owner(&state)?;
    state.db().rename_price_list(id, &name).map_err(|e| e.to_string())
}

/// Moves the default flag. Un-defaulting the previous list is core's job, in the same
/// transaction, so the two can never both be set or both be clear.
#[tauri::command]
pub fn set_default_price_list(id: i64, state: State<'_, AppState>) -> Result<PriceList, String> {
    require_owner(&state)?;
    state.db().set_default_price_list(id).map_err(|e| e.to_string())
}

/// Puts a customer on a list, or back on the default with `null`.
///
/// Owner-only. What a buyer pays is a commercial decision, not a counter one: a cashier
/// who could move a customer to Wholesale mid-sale could discount any bill at will.
#[tauri::command]
pub fn set_customer_price_list(
    customer_id: i64,
    price_list_id: Option<i64>,
    state: State<'_, AppState>,
) -> Result<Customer, String> {
    require_owner(&state)?;
    state.db().set_customer_price_list(customer_id, price_list_id).map_err(|e| e.to_string())
}

/// Every list with this item's rate on it, for the item edit form.
#[tauri::command]
pub fn item_prices(item_id: i64, state: State<'_, AppState>) -> Result<Vec<ItemPriceRow>, String> {
    require_session(&state)?;
    state.db().item_prices(item_id).map_err(|e| e.to_string())
}

/// Replaces an item's price table with exactly what the form holds.
///
/// A list left blank on the form is simply absent here, and core removes its row — which
/// is what makes an empty box mean "falls back to the base rate" rather than "unchanged".
#[tauri::command]
pub fn set_item_prices(
    item_id: i64,
    prices: Vec<ItemPrice>,
    state: State<'_, AppState>,
) -> Result<Vec<ItemPriceRow>, String> {
    require_owner(&state)?;
    let mut db = state.db();
    db.set_item_prices(item_id, &prices).map_err(|e| e.to_string())?;
    db.item_prices(item_id).map_err(|e| e.to_string())
}

/// What these items cost on this list, for repricing a bill in one call.
///
/// The billing screen calls this when a customer is attached after items are already on
/// the bill: the rates it assumed were the default list's, and this is what they should
/// have been.
#[tauri::command]
pub fn resolve_rates(
    item_ids: Vec<i64>,
    price_list_id: i64,
    state: State<'_, AppState>,
) -> Result<Vec<ResolvedRate>, String> {
    require_session(&state)?;
    state.db().resolve_rates(&item_ids, price_list_id).map_err(|e| e.to_string())
}

/// What a cashier may discount without an owner, as a percentage of the bill.
#[tauri::command]
pub fn discount_approval_threshold(state: State<'_, AppState>) -> Result<f64, String> {
    require_session(&state)?;
    state.db().discount_approval_threshold().map_err(|e| e.to_string())
}

/// Owner-only: a cashier who could raise their own ceiling would not have one.
#[tauri::command]
pub fn set_discount_approval_threshold(
    percent: f64,
    state: State<'_, AppState>,
) -> Result<f64, String> {
    require_owner(&state)?;
    let mut db = state.db();
    db.set_discount_approval_threshold(percent).map_err(|e| e.to_string())?;
    db.discount_approval_threshold().map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ ledger

/// The Customers list, with what each of them owes.
#[tauri::command]
pub fn list_customers(
    filter: Option<CustomerFilter>,
    state: State<'_, AppState>,
) -> Result<Vec<CustomerSummary>, String> {
    require_session(&state)?;
    state.db().list_customers(&filter.unwrap_or_default()).map_err(|e| e.to_string())
}

/// One customer's passbook: invoices, payments and credit notes with a running balance.
#[tauri::command]
pub fn customer_ledger(
    customer_id: i64,
    state: State<'_, AppState>,
) -> Result<CustomerLedger, String> {
    require_session(&state)?;
    state.db().customer_ledger(customer_id).map_err(|e| e.to_string())
}

/// What a customer owes right now. Cheap enough for the billing screen to ask on every
/// attach, which is the point — a cashier should see it before extending more credit.
#[tauri::command]
pub fn customer_balance(customer_id: i64, state: State<'_, AppState>) -> Result<f64, String> {
    require_session(&state)?;
    state.db().customer_balance(customer_id).map_err(|e| e.to_string())
}

/// Records money received.
///
/// Open to any signed-in user: taking payment is the counter's job. Attribution comes
/// from the session rather than the payload, like every other write — a cashier does not
/// get to record a payment under somebody else's name.
#[tauri::command]
pub fn record_payment(
    payment: NewPaymentPayload,
    state: State<'_, AppState>,
) -> Result<RecordedPayment, String> {
    let session = require_session(&state)?;
    let mut new = NewPayment::from(payment);
    new.created_by_user_id = Some(session.user.id);
    state.db().record_payment(&new).map_err(|e| e.to_string())
}

/// Sets a customer's credit limit, or clears it with `null`.
///
/// Owner-only. How much credit a buyer gets is the same kind of decision as what they
/// pay — a cashier who could raise a limit could extend any amount of credit.
#[tauri::command]
pub fn set_credit_limit(
    customer_id: i64,
    credit_limit: Option<f64>,
    state: State<'_, AppState>,
) -> Result<Customer, String> {
    require_owner(&state)?;
    state.db().set_credit_limit(customer_id, credit_limit).map_err(|e| e.to_string())
}

/// Whether a credit sale of `amount` would take this customer past their limit. The
/// billing screen asks before offering the prompt; the save checks again regardless.
#[tauri::command]
pub fn check_credit_limit(
    customer_id: i64,
    amount: f64,
    state: State<'_, AppState>,
) -> Result<CreditCheck, String> {
    require_session(&state)?;
    state.db().check_credit_limit(customer_id, amount).map_err(|e| e.to_string())
}

/// A payment as the Record Payment form sends it. `created_by_user_id` is deliberately
/// absent: it comes from the session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPaymentPayload {
    pub customer_id: i64,
    #[serde(default)]
    pub invoice_id: Option<i64>,
    pub amount: f64,
    pub payment_method: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl From<NewPaymentPayload> for NewPayment {
    fn from(payload: NewPaymentPayload) -> Self {
        NewPayment {
            customer_id: payload.customer_id,
            invoice_id: payload.invoice_id,
            amount: payload.amount,
            payment_method: payload.payment_method,
            date: payload.date,
            notes: payload.notes,
            created_by_user_id: None,
        }
    }
}

// ------------------------------------------------------------- credit notes

/// What is still creditable on an invoice, for drawing the form.
///
/// Owner-only, like issuing one: a cashier who cannot reverse an invoice has no reason to
/// be shown the screen for it.
#[tauri::command]
pub fn creditable_lines(
    invoice_id: i64,
    state: State<'_, AppState>,
) -> Result<Vec<CreditableLine>, String> {
    require_owner(&state)?;
    state.db().creditable_lines(invoice_id).map_err(|e| e.to_string())
}

/// What the form sends.
///
/// Deliberately carries no `created_by_user_id`. Attribution comes from the session, the
/// same rule invoices follow — a caller must not be able to record a reversal as somebody
/// else's decision.
#[derive(Debug, Clone, Deserialize)]
pub struct NewCreditNotePayload {
    pub original_invoice_id: i64,
    pub reason: String,
    pub lines: Vec<CreditLinePayload>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreditLinePayload {
    pub invoice_line_id: i64,
    pub qty: f64,
}

/// Issues a credit note. **Owner-only.**
///
/// Reversing an invoice is not a counter decision: a cashier who could issue one could
/// void their own sales, which is the shape of most till fraud. The Users screen gates on
/// the same role for the same reason, and this is enforced here rather than only by
/// hiding the button.
#[tauri::command]
pub fn create_credit_note(
    note: NewCreditNotePayload,
    state: State<'_, AppState>,
) -> Result<CreditNote, String> {
    let session = require_owner(&state)?;

    state
        .db()
        .create_credit_note(&NewCreditNote {
            original_invoice_id: note.original_invoice_id,
            reason: note.reason,
            date: None,
            // From the session, never from the payload.
            created_by_user_id: Some(session.user.id),
            lines: note
                .lines
                .into_iter()
                .map(|l| NewCreditNoteLine { invoice_line_id: l.invoice_line_id, qty: l.qty })
                .collect(),
        })
        .map_err(|e| e.to_string())
}

/// An invoice's credit notes and what they net it down to.
///
/// Readable by anyone signed in, unlike issuing one: a cashier looking at an invoice
/// should see that it was partly returned, or the figure on their screen is wrong.
#[derive(Debug, Clone, Serialize)]
pub struct CreditHistory {
    pub notes: Vec<CreditNoteDetail>,
    pub net: InvoiceNet,
}

#[tauri::command]
pub fn credit_history(
    invoice_id: i64,
    state: State<'_, AppState>,
) -> Result<CreditHistory, String> {
    require_session(&state)?;
    let db = state.db();
    Ok(CreditHistory {
        notes: db.credit_notes_for_invoice(invoice_id).map_err(|e| e.to_string())?,
        net: db.invoice_net(invoice_id).map_err(|e| e.to_string())?,
    })
}

/// The catalogue, for the Inventory pane. Wider than [`search_item`], which exists to
/// feed the billing picker and stops at 50.
#[tauri::command]
pub fn list_items(filter: ItemFilter, state: State<'_, AppState>) -> Result<Vec<Item>, String> {
    require_session(&state)?;
    state.db().list_items(&filter).map_err(|e| e.to_string())
}

/// How many items exist, whatever the list is filtered to.
#[tauri::command]
pub fn count_items(state: State<'_, AppState>) -> Result<i64, String> {
    require_session(&state)?;
    state.db().count_items().map_err(|e| e.to_string())
}

/// What the Inventory form sends. A separate type from `NewItem` so the numbers can
/// arrive as whatever the input produced and be validated here, rather than failing to
/// deserialize and reaching the screen as a parser error.
#[derive(Debug, Clone, Deserialize)]
pub struct NewItemPayload {
    pub item_code: String,
    pub description: String,
    pub rate: f64,
    pub tax_rate: f64,
    pub uom: String,
    #[serde(default)]
    pub is_stock_tracked: bool,
    /// Blank on the form arrives as `None`, which means no reorder point rather than a
    /// reorder point of zero.
    #[serde(default)]
    pub low_stock_threshold: Option<f64>,
    /// The manufacturer's code off the packet. Blank for anything that does not carry
    /// one, which is most of a services catalogue and all loose goods.
    #[serde(default)]
    pub barcode: Option<String>,
    /// The HSN code of a good or the SAC code of a service. Blank means none.
    #[serde(default)]
    pub hsn_sac: Option<String>,
}

/// Deletes a catalogue record here and tells every other node.
///
/// Owner-only. A deletion is one of the few things on this console that cannot be undone
/// from the screen that did it, and it travels: a cashier removing a customer on a whim
/// would remove them from the back office and from every other till.
///
/// Core refuses anything the ledger still points at, so a customer who has been billed
/// or an item that has been sold comes back as an error naming the reason rather than
/// leaving a bill pointing at nothing.
#[tauri::command]
pub fn delete_record(
    table: String,
    id: i64,
    reason: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    require_owner(&state)?;
    state.db().delete_catalogue_row(&table, id, reason.as_deref()).map_err(|e| e.to_string())?;
    // A deletion is the kind of thing somebody wants to see land, so it does not wait
    // for the next tick.
    if let Some(handle) = state.sync() {
        handle.sync_now();
    }
    Ok(())
}

/// Adds an item, or updates the one that already has that code.
///
/// Editing is the same call as adding because core keys items on `item_code`: a shop
/// changing a price is doing the same thing as a shop adding the line for the first time.
/// Unlike accounts, the catalogue is shared business data, so this is queued for sync.
#[tauri::command]
pub fn save_item(item: NewItemPayload, state: State<'_, AppState>) -> Result<Item, String> {
    require_session(&state)?;
    let new = check_item(&item)?;
    state.db().upsert_item(&new).map_err(|e| e.to_string())
}

/// Validates and normalises an item from the Inventory form.
///
/// Caught here rather than left to SQLite: a negative price or a tax rate of 900% is a
/// typo, and the person who made it is standing at the till. `rate` is rounded to paise
/// by the same function that rounds every other amount in this product, so a price cannot
/// enter the catalogue carrying a fraction of a paisa that later shows up in a total.
fn check_item(item: &NewItemPayload) -> Result<NewItem, String> {
    if !item.rate.is_finite() || item.rate < 0.0 {
        return Err("Rate must be a number, and cannot be negative.".to_string());
    }
    if !item.tax_rate.is_finite() || !(0.0..=100.0).contains(&item.tax_rate) {
        return Err("Tax % must be between 0 and 100.".to_string());
    }

    // A barcode that is blank, or all spaces, is no barcode. It has to become `None`
    // rather than an empty string: two items with no barcode would otherwise both hold
    // "" and collide on the unique index, so the second one saved would be refused for a
    // clash that does not exist.
    let barcode = item.barcode.as_ref().map(|b| b.trim()).filter(|b| !b.is_empty());
    if let Some(code) = barcode {
        if code.len() > 64 {
            return Err("That barcode is too long to have come from a scanner.".to_string());
        }
    }

    // A reorder point below zero is a typo. Zero itself is meaningful — "tell me when it
    // is gone" — so it is allowed, and only a blank box means "do not tell me".
    let threshold = match item.low_stock_threshold {
        Some(t) if !t.is_finite() || t < 0.0 => {
            return Err("Low stock alert must be a number, and cannot be negative.".to_string());
        }
        other => other,
    };

    // Note that `stock_quantity` is not on this payload at all, and that is the point: a
    // quantity is only ever moved by a sale, a purchase or an adjustment, each of which
    // writes a movement explaining itself. Letting the edit form set it would put a number
    // on the shelf that the history cannot account for.
    // Checked here as well as in core so the message is the form's, not the database's.
    let hsn_sac = gst::normalise_hsn_sac(item.hsn_sac.as_deref())
        .map_err(|_| "HSN/SAC must be 4, 6 or 8 digits.".to_string())?;

    let uom = item.uom.trim();
    Ok(NewItem {
        item_code: item.item_code.trim().to_string(),
        description: item.description.trim().to_string(),
        rate: gst::round_money(item.rate),
        tax_rate: item.tax_rate,
        // A unit is never blank on a bill; NOS is what a counter means by "each".
        uom: if uom.is_empty() { "NOS".to_string() } else { uom.to_string() },
        // Saved from the Inventory screen, so it is a catalogue item by definition.
        custom: false,
        is_stock_tracked: item.is_stock_tracked,
        low_stock_threshold: threshold,
        barcode: barcode.map(str::to_string),
        hsn_sac,
    })
}

/// Test hook for [`check_item`], which the command itself needs a running app to reach.
#[doc(hidden)]
pub fn check_item_for_test(item: &NewItemPayload) -> Result<NewItem, String> {
    check_item(item)
}

/// Adds a one-off item for the bill in hand, outside the catalogue.
///
/// Any signed-in user, unlike `save_item`: billing something not on the price list is an
/// ordinary counter action, and a cashier who had to fetch the owner to sell a delivery
/// charge would go on billing it under the wrong line instead. It does not touch the
/// catalogue, which is what makes it safe to leave open.
#[tauri::command]
pub fn create_custom_item(
    description: String,
    rate: f64,
    tax_rate: f64,
    uom: String,
    state: State<'_, AppState>,
) -> Result<Item, String> {
    require_session(&state)?;
    state.db().create_custom_item(&description, rate, tax_rate, &uom).map_err(|e| e.to_string())
}

/// Removes the demo catalogue a fresh install ships with. **Owner-only.**
///
/// Destructive and one-way, so it sits behind the same role as the Users screen. Only
/// untouched sample rows go: anything an invoice or credit note still refers to stays,
/// and the result says how many were kept so the screen can report that honestly rather
/// than claiming a clean sweep.
#[tauri::command]
pub fn clear_demo_data(state: State<'_, AppState>) -> Result<DemoDataCleared, String> {
    require_owner(&state)?;
    state.db().clear_demo_data().map_err(|e| e.to_string())
}

/// Everything the Analytics pane draws, in one round trip.
///
/// Bundled deliberately: four separate commands would be four locks of the same
/// connection and four chances for the screen to show figures from four different
/// instants. These all come from one read of one database.
#[derive(Debug, Clone, Serialize)]
pub struct AnalyticsReport {
    pub summary: SalesSummary,
    pub daily: Vec<DailyTotal>,
    pub top_items: Vec<TopItem>,
    pub payments: Vec<PaymentMix>,
    /// The owner questions, net GST per component, B2B/B2C and Top customers.
    pub figures: DashboardFigures,
    /// The period of the same length just before, for the trend tags; `None` when the
    /// caller asked for none.
    pub previous: Option<SalesSummary>,
}

/// The figures behind the Analytics pane. Every one of them is added up by core; nothing
/// here computes money, and neither does the JavaScript that displays it.
#[tauri::command]
///
/// `series` widens the chart only (the web draws at least a fortnight, so a single day is
/// seen against the days before it); `previous` is the period the trend tags compare with.
pub fn analytics(
    range: DateRange,
    series: Option<DateRange>,
    previous: Option<DateRange>,
    state: State<'_, AppState>,
) -> Result<AnalyticsReport, String> {
    require_session(&state)?;
    let db = state.db();
    let err = |e: realinvoice_core::CoreError| e.to_string();
    Ok(AnalyticsReport {
        summary: db.sales_summary(&range).map_err(err)?,
        daily: db.daily_totals(series.as_ref().unwrap_or(&range)).map_err(err)?,
        top_items: db.top_items(&range, 5).map_err(err)?,
        payments: db.payment_mix(&range).map_err(err)?,
        figures: db.dashboard_figures(&range, 5).map_err(err)?,
        previous: match previous {
            Some(p) => Some(db.sales_summary(&p).map_err(err)?),
            None => None,
        },
    })
}

/// The web's Receivables report as of today: who owes, aged by how late it is.
#[tauri::command]
pub fn receivables(state: State<'_, AppState>) -> Result<Receivables, String> {
    require_session(&state)?;
    let today = chrono::Local::now().date_naive().to_string();
    state.db().receivables(&today).map_err(|e| e.to_string())
}

/// Saves the transaction. Core does the work in one transaction: allocate the next
/// number in the financial year, insert the invoice, insert every line, and queue the
/// `sync_queue` rows. Nothing is written if any part of it fails, so a failed save leaves
/// the screen editable with nothing lost.
///
/// `expected` is what the summary panel was showing. When the rows carry explicit prices
/// — which the billing card always sends — the same figures are recomputed here first and
/// the save is refused on a mismatch, so an invoice can never be stored under numbers the
/// operator did not see.
#[tauri::command]
pub fn create_invoice(
    payload: NewInvoicePayload,
    expected: Option<ExpectedTotals>,
    approval: Option<OwnerApproval>,
    terms: Option<InvoiceTerms>,
    state: State<'_, AppState>,
) -> Result<SavedInvoice, String> {
    let session = require_session(&state)?;
    // The web's header fields; a bill saved without them is the same bill it always was.
    let terms = terms.unwrap_or_default();

    let mut new_invoice = NewInvoice::from(payload);
    // Attribution is derived, never supplied: the cashier does not pick their own name,
    // and a caller cannot bill as somebody else.
    new_invoice.created_by_user_id = Some(session.user.id);

    // One guard for the whole operation: the pre-check, the save and the read-back all
    // see the same database state.
    let mut db = state.db();

    let customer = db
        .get_customer(new_invoice.customer_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("customer {} no longer exists", new_invoice.customer_id))?;

    // Priced by core — price list, then line discounts, then the invoice discount, then
    // tax — before anything else looks at it. Both the approval gate and the screen check
    // read these figures rather than the ones the screen sent.
    let totals = db.price_invoice(&new_invoice).map_err(|e| e.to_string())?;

    // Two gates, one approval. An owner standing at the till to sign off a sale signs
    // off whatever about it needed signing — being asked for the same password twice
    // because the bill is both heavily discounted and on credit would be theatre.
    check_discount_approval(&mut db, &session, &totals, approval.as_ref())?;
    check_credit_approval(
        &mut db,
        &session,
        &new_invoice.payment_type,
        customer.id,
        totals.grand_total,
        approval.as_ref(),
    )?;

    if let Some(expected) = expected {
        check_expected_totals(&expected, &totals)?;
    }

    let invoice = db.create_invoice_with_terms(&new_invoice, &terms).map_err(|e| e.to_string())?;
    let lines = db.invoice_lines(invoice.id).map_err(|e| e.to_string())?;
    let queued_sync_rows = db.pending_sync_rows().map_err(|e| e.to_string())?.len();

    Ok(SavedInvoice { invoice, lines, customer, queued_sync_rows })
}

/// Compares what the panel displayed against what core priced.
///
/// Nothing is re-derived here — `actual` comes from
/// [`realinvoice_core::Db::price_invoice`], so there is exactly one copy of the pricing
/// rules and this function's only job is the comparison. A disagreement means the screen
/// is stale, and the save is refused rather than quietly billing one of the two numbers.
///
/// The discount figures are checked too. A screen showing a discount core does not agree
/// with is the one mistake on this screen a customer would notice at the counter.
pub(crate) fn check_expected_totals(
    expected: &ExpectedTotals,
    actual: &DiscountedTotals,
) -> Result<(), String> {
    let differs = [
        ("subtotal", expected.subtotal, actual.subtotal),
        ("CGST", expected.cgst, actual.cgst),
        ("SGST", expected.sgst, actual.sgst),
        ("IGST", expected.igst, actual.igst),
        ("grand total", expected.grand_total, actual.grand_total),
        (
            "pre-discount subtotal",
            expected.pre_discount_subtotal.unwrap_or(actual.pre_discount_subtotal),
            actual.pre_discount_subtotal,
        ),
        (
            "discount",
            expected.discount_amount.unwrap_or(actual.discount_amount),
            actual.discount_amount,
        ),
    ]
    .into_iter()
    .find(|(_, shown, computed)| (shown - computed).abs() > MONEY_EPSILON);

    match differs {
        Some((field, shown, computed)) => Err(format!(
            "refusing to save: {field} on screen is {shown:.2} but prices to {computed:.2}"
        )),
        None => Ok(()),
    }
}

/// An owner authorising something a cashier cannot do alone.
///
/// Credentials, not a flag: a boolean the frontend sets would be a gate the frontend can
/// open. These go through the same rate-limited sign-in path as the login screen, so
/// guessing at an owner's password here costs exactly what guessing at it there does.
#[derive(Debug, Clone, Deserialize)]
pub struct OwnerApproval {
    pub username: String,
    pub password: String,
}

/// Stops a cashier discounting past the shop's limit without an owner standing there.
///
/// The threshold is measured against the **total** discount — line discounts and the
/// invoice discount together — as a percentage of what the bill would otherwise have come
/// to. Gating only the invoice-level box would leave the obvious way round it open: a
/// cashier could take 90% off every line instead and never touch the control that asks
/// for a password. What an auditor cares about is how much came off the bill, so that is
/// what is measured.
fn check_discount_approval(
    db: &mut realinvoice_core::Db,
    session: &Session,
    totals: &DiscountedTotals,
    approval: Option<&OwnerApproval>,
) -> Result<(), String> {
    if session.user.role == Role::Owner || totals.discount_amount <= 0.0 {
        return Ok(());
    }

    let threshold = db.discount_approval_threshold().map_err(|e| e.to_string())?;
    let percent = discount_percent(totals);
    if percent <= threshold + 1e-9 {
        return Ok(());
    }

    let Some(approval) = approval else {
        return Err(format!(
            "A discount of {percent:.1}% needs an owner's approval — this till allows \
             {threshold:.0}% without it."
        ));
    };
    approve_as_owner(db, approval)
}

/// Stops a cashier extending credit past what the shop has agreed to carry.
///
/// Only credit sales are checked: a bill paid at the counter adds nothing to what anyone
/// owes, however large it is. A customer with no limit set has no ceiling — see
/// [`realinvoice_core::Db::check_credit_limit`] — because a shop that has never thought
/// about credit limits should not find every account sale blocked.
fn check_credit_approval(
    db: &mut realinvoice_core::Db,
    session: &Session,
    payment_type: &str,
    customer_id: i64,
    amount: f64,
    approval: Option<&OwnerApproval>,
) -> Result<(), String> {
    if session.user.role == Role::Owner || !realinvoice_core::is_credit_sale(payment_type) {
        return Ok(());
    }

    let check = db.check_credit_limit(customer_id, amount).map_err(|e| e.to_string())?;
    if !check.over_limit {
        return Ok(());
    }
    let limit = check.credit_limit.unwrap_or_default();

    let Some(approval) = approval else {
        return Err(format!(
            "This sale would take them to {:.2} against a {:.2} credit limit — an owner \
             has to approve it.",
            check.balance + check.amount,
            limit
        ));
    };
    approve_as_owner(db, approval)
}

/// The total discount as a percentage of the pre-discount subtotal.
pub fn discount_percent(totals: &DiscountedTotals) -> f64 {
    if totals.pre_discount_subtotal <= 0.0 {
        return 0.0;
    }
    totals.discount_amount / totals.pre_discount_subtotal * 100.0
}

/// Verifies that the credentials belong to an owner. Anything else is refused with one
/// message, so this cannot be used to find out which usernames exist.
fn approve_as_owner(db: &mut realinvoice_core::Db, approval: &OwnerApproval) -> Result<(), String> {
    let outcome =
        db.attempt_login(&approval.username, &approval.password).map_err(|e| e.to_string())?;

    match outcome {
        LoginOutcome::Ok(user) if user.role == Role::Owner => Ok(()),
        LoginOutcome::Ok(_) => Err("That account is not an owner.".to_string()),
        LoginOutcome::LockedOut(lockout) => Err(format!(
            "Too many failed attempts — try again in {}.",
            describe_wait(lockout.retry_after_seconds)
        )),
        LoginOutcome::Invalid => {
            Err("Owner approval failed: check the username and password.".to_string())
        }
    }
}

/// Appends a line to an existing invoice and re-totals it.
#[tauri::command]
pub fn add_line_item(
    invoice_id: i64,
    line: NewLinePayload,
    state: State<'_, AppState>,
) -> Result<InvoiceLine, String> {
    require_session(&state)?;
    state.db().add_line_item(invoice_id, &NewInvoiceLine::from(line)).map_err(|e| e.to_string())
}

/// The history query: date range plus a substring of customer name or invoice number.
/// An empty filter lists everything, newest first.
#[tauri::command]
pub fn list_invoices(
    filter: Option<InvoiceFilter>,
    state: State<'_, AppState>,
) -> Result<Vec<InvoiceSummary>, String> {
    require_session(&state)?;
    state.db().list_invoices(&filter.unwrap_or_default()).map_err(|e| e.to_string())
}

/// One saved invoice with its buyer and lines, for the read-only detail view and for
/// reprinting. There is deliberately no counterpart that changes a stored invoice:
/// invoices are append-only once saved.
#[tauri::command]
pub fn invoice_detail(
    invoice_id: i64,
    state: State<'_, AppState>,
) -> Result<Option<InvoiceDetail>, String> {
    require_session(&state)?;
    state.db().get_invoice_detail(invoice_id).map_err(|e| e.to_string())
}

/// Saves the invoice in the print sheet as a PDF in the Downloads folder, as the web's
/// "Download PDF" does, and returns where it went.
///
/// The screen puts the invoice in the print sheet first; the PDF is that sheet printed by
/// the app's own WebView (see `pdf.rs`), so it is the bill as it prints. A file of the
/// same name — the same invoice saved before — is replaced.
#[tauri::command]
pub async fn save_invoice_pdf(
    invoice_no: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    use tauri::Manager;
    require_session(&state)?;
    // The system's Downloads folder; where the desktop never named one (a Linux session
    // without XDG user folders), the conventional ~/Downloads, created if need be.
    let dir = app
        .path()
        .download_dir()
        .or_else(|_| app.path().home_dir().map(|home| home.join("Downloads")))
        .map_err(|e| format!("no Downloads folder to save into: {e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(crate::pdf::file_name_for(&invoice_no));
    crate::pdf::print_to_pdf(&window, &path).await?;
    Ok(path.display().to_string())
}

/// Today's invoices, newest first. An empty list on a quiet morning — not an error.
#[tauri::command]
pub fn list_todays_invoices(state: State<'_, AppState>) -> Result<Vec<Invoice>, String> {
    require_session(&state)?;
    state.db().list_todays_invoices().map_err(|e| e.to_string())
}

/// The totals the operator was shown when they hit Print & Lock. Sent so the save can
/// refuse if what core prices differs from what was on screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpectedTotals {
    pub subtotal: f64,
    pub cgst: f64,
    pub sgst: f64,
    pub igst: f64,
    pub grand_total: f64,
    /// Optional so a caller that predates discounts is still checked on the figures it
    /// does send, rather than refused for omitting two it never had.
    #[serde(default)]
    pub pre_discount_subtotal: Option<f64>,
    #[serde(default)]
    pub discount_amount: Option<f64>,
}

/// Everything the locked screen needs after a successful save: the invoice with its
/// freshly allocated number, the lines as they were stored, the buyer, and how many rows
/// are now waiting in `sync_queue` for a later stage to send.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedInvoice {
    pub invoice: Invoice,
    pub lines: Vec<InvoiceLine>,
    pub customer: Customer,
    pub queued_sync_rows: usize,
}

/// Half a paisa — closer than two roundings of the same figure can differ.
const MONEY_EPSILON: f64 = 0.005;

/// Registers a customer the counter could not resolve. Errors if the mobile number is
/// already on file.
#[tauri::command]
pub fn create_customer(
    payload: NewCustomerPayload,
    state: State<'_, AppState>,
) -> Result<Customer, String> {
    require_session(&state)?;
    state.db().create_customer(&NewCustomer::from(payload)).map_err(|e| e.to_string())
}

/// Corrects a customer's name, mobile, GSTIN and place of supply — the web's customer
/// form. Any signed-in user, as on the web, where whoever bills keeps the book of buyers
/// right; the price list and credit limit, which change what a buyer pays and may owe,
/// keep their own owner-only commands.
#[tauri::command]
pub fn update_customer(
    id: i64,
    payload: NewCustomerPayload,
    state: State<'_, AppState>,
) -> Result<Customer, String> {
    require_session(&state)?;
    state.db().update_customer(id, &NewCustomer::from(payload)).map_err(|e| e.to_string())
}

/// Prices the rows currently on screen against a place of supply, without touching the
/// database. Pure and cheap, so the summary panel can re-quote on every edit; it exists
/// so the live totals and the saved invoice come from one implementation.
#[tauri::command]
pub fn quote_invoice(
    customer_id: Option<i64>,
    place_of_supply: String,
    lines: Vec<NewLinePayload>,
    invoice_discount_type: Option<DiscountType>,
    invoice_discount_value: Option<f64>,
    state: State<'_, AppState>,
) -> Result<InvoiceQuote, String> {
    require_session(&state)?;

    let db = state.db();
    let priced: Vec<NewInvoiceLine> = lines.into_iter().map(Into::into).collect();
    let totals = db
        .quote_invoice(
            customer_id,
            &place_of_supply,
            &priced,
            invoice_discount_type.unwrap_or_default(),
            invoice_discount_value.unwrap_or(0.0),
        )
        .map_err(|e| e.to_string())?;

    // Whose state the split was actually decided by. With a customer attached that is
    // theirs, not whatever the screen sent, so the caption cannot contradict the maths.
    let state_used = match customer_id {
        Some(id) => db
            .get_customer(id)
            .map_err(|e| e.to_string())?
            .map(|c| c.place_of_supply)
            .unwrap_or(place_of_supply),
        None => place_of_supply,
    };
    let home_state = db.home_state().to_string();

    Ok(InvoiceQuote {
        intra_state: gst::is_intra_state(&home_state, &state_used),
        home_state,
        // The Total column per row: what that line comes to after its own discount,
        // before its share of the invoice discount. Showing the share in the row would
        // mean the same rupee appeared twice on screen.
        line_totals: totals
            .lines
            .iter()
            .map(|l| gst::round_money(l.line_gross - l.discount_amount))
            .collect(),
        line_discounts: totals.lines.iter().map(|l| l.discount_amount).collect(),
        pre_discount_subtotal: totals.pre_discount_subtotal,
        line_discount_total: totals.line_discount_total,
        invoice_discount_amount: totals.invoice_discount_amount,
        discount_amount: totals.discount_amount,
        subtotal: totals.subtotal,
        cgst: totals.cgst,
        sgst: totals.sgst,
        igst: totals.igst,
        grand_total: totals.grand_total,
    })
}

/// Test hook for [`check_expected_totals`], which is otherwise an implementation detail
/// of `create_invoice`. The command itself needs a running app to call.
#[doc(hidden)]
pub fn check_expected_totals_for_test(
    expected: &ExpectedTotals,
    actual: &DiscountedTotals,
) -> Result<(), String> {
    check_expected_totals(expected, actual)
}

// --------------------------------------------------------------------- stock

/// What the billing screen asks before it lets a quantity stand.
///
/// Advice, not permission. The answer never blocks a sale — see [`StockWarning`] — and
/// this command exists so the warning can be shown at the moment the quantity is typed
/// rather than discovered after the bill is printed.
#[tauri::command]
pub fn check_stock(
    lines: Vec<StockRequest>,
    state: State<'_, AppState>,
) -> Result<Vec<StockWarning>, String> {
    require_session(&state)?;
    let requests: Vec<(i64, f64)> = lines.iter().map(|l| (l.item_id, l.qty)).collect();
    state.db().check_stock(&requests).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Deserialize)]
pub struct StockRequest {
    pub item_id: i64,
    pub qty: f64,
}

/// How many items are at or below their reorder point, for the sidebar badge.
///
/// Cheap enough to call on every screen change: it counts in SQL rather than fetching the
/// catalogue to count it here.
#[tauri::command]
pub fn count_low_stock(state: State<'_, AppState>) -> Result<i64, String> {
    require_session(&state)?;
    state.db().count_low_stock().map_err(|e| e.to_string())
}

/// Every movement against one item, with the running total after each.
#[tauri::command]
pub fn stock_ledger(
    item_id: i64,
    state: State<'_, AppState>,
) -> Result<Vec<StockLedgerEntry>, String> {
    require_session(&state)?;
    state.db().stock_ledger(item_id).map_err(|e| e.to_string())
}

/// Records a delivery and puts its stock on the shelf.
///
/// Owner-only. A purchase is the one action that creates stock out of nothing as far as
/// this till is concerned, and it carries a cost the shop is committing to.
#[tauri::command]
pub fn record_purchase(
    purchase: NewPurchasePayload,
    state: State<'_, AppState>,
) -> Result<PurchaseDetail, String> {
    let session = require_owner(&state)?;
    let new = check_purchase(&purchase, Some(session.user.id))?;
    state.db().record_purchase(&new).map_err(|e| e.to_string())
}

/// What the purchase form sends.
#[derive(Debug, Clone, Deserialize)]
pub struct NewPurchasePayload {
    pub supplier_name: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub invoice_ref: Option<String>,
    pub lines: Vec<NewPurchaseLinePayload>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NewPurchaseLinePayload {
    pub item_id: i64,
    pub quantity: f64,
    pub cost_price: f64,
}

/// Validates a purchase from the form, so a typo reaches the screen as a sentence rather
/// than as a constraint violation.
fn check_purchase(
    purchase: &NewPurchasePayload,
    user_id: Option<i64>,
) -> Result<NewPurchase, String> {
    if purchase.supplier_name.trim().is_empty() {
        return Err("A supplier name is required.".to_string());
    }
    if purchase.lines.is_empty() {
        return Err("Add at least one item to the purchase.".to_string());
    }
    for line in &purchase.lines {
        if !line.quantity.is_finite() || line.quantity <= 0.0 {
            return Err("Each quantity must be more than zero.".to_string());
        }
        if !line.cost_price.is_finite() || line.cost_price < 0.0 {
            return Err("Each cost price must be a number, and cannot be negative.".to_string());
        }
    }

    Ok(NewPurchase {
        supplier_name: purchase.supplier_name.trim().to_string(),
        date: purchase.date.clone(),
        invoice_ref: purchase.invoice_ref.clone(),
        lines: purchase
            .lines
            .iter()
            .map(|l| NewPurchaseLine {
                item_id: l.item_id,
                quantity: l.quantity,
                // Rounded by the same function every other amount goes through, so a cost
                // cannot carry a fraction of a paisa into a purchase total.
                cost_price: gst::round_money(l.cost_price),
            })
            .collect(),
        created_by_user_id: user_id,
    })
}

/// Test hook for [`check_purchase`], which the command itself needs a running app to reach.
#[doc(hidden)]
pub fn check_purchase_for_test(
    purchase: &NewPurchasePayload,
    user_id: Option<i64>,
) -> Result<NewPurchase, String> {
    check_purchase(purchase, user_id)
}

/// Every purchase recorded, newest first.
#[tauri::command]
pub fn list_purchases(
    limit: Option<u32>,
    state: State<'_, AppState>,
) -> Result<Vec<Purchase>, String> {
    require_session(&state)?;
    state.db().list_purchases(limit).map_err(|e| e.to_string())
}

/// Corrects a counted quantity, with a reason that goes into the history.
///
/// Owner-only, and the reason is required by core as well as here. This is the only path
/// in the product that sets a stock figure by hand, which is exactly why it has to explain
/// itself: an unexplained correction is indistinguishable from a mistake, and a shop that
/// can silently overwrite its own count has no audit trail worth the name.
#[tauri::command]
pub fn adjust_stock(
    item_id: i64,
    counted_quantity: f64,
    reason: String,
    state: State<'_, AppState>,
) -> Result<StockMovement, String> {
    let session = require_owner(&state)?;
    if reason.trim().is_empty() {
        return Err("A reason is required for a stock adjustment.".to_string());
    }
    state
        .db()
        .adjust_stock(&NewStockAdjustment {
            item_id,
            counted_quantity,
            reason,
            created_by_user_id: Some(session.user.id),
        })
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- quotations

/// What the quotation screen sends. The same shape the billing screen posts, minus the
/// payment type — nothing has been paid, because nothing has been sold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewQuotationPayload {
    #[serde(default)]
    pub customer_id: Option<i64>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub valid_until: Option<String>,
    #[serde(default)]
    pub place_of_supply: Option<String>,
    #[serde(default)]
    pub invoice_discount_type: DiscountType,
    #[serde(default)]
    pub invoice_discount_value: f64,
    #[serde(default)]
    pub notes: Option<String>,
    pub lines: Vec<NewLinePayload>,
}

impl From<NewQuotationPayload> for NewQuotation {
    fn from(payload: NewQuotationPayload) -> Self {
        NewQuotation {
            customer_id: payload.customer_id,
            date: payload.date,
            valid_until: blank_to_none(payload.valid_until),
            place_of_supply: payload.place_of_supply,
            invoice_discount_type: payload.invoice_discount_type,
            invoice_discount_value: payload.invoice_discount_value,
            notes: blank_to_none(payload.notes),
            // Never sent by the frontend — filled from the session, like an invoice's.
            created_by_user_id: None,
            lines: payload.lines.into_iter().map(Into::into).collect(),
        }
    }
}

/// An empty box means "not set", not an empty string. A blank `valid_until` in particular
/// has to arrive as `None` or it becomes an unparseable date rather than "no expiry".
fn blank_to_none(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Saves a new quotation in draft.
///
/// Any signed-in user: quoting is ordinary counter work, and a cashier who had to fetch
/// the owner to price a job would write the figure on paper instead.
#[tauri::command]
pub fn create_quotation(
    quotation: NewQuotationPayload,
    state: State<'_, AppState>,
) -> Result<QuotationDetail, String> {
    let session = require_session(&state)?;
    let mut new = NewQuotation::from(quotation);
    new.created_by_user_id = Some(session.user.id);
    state.db().create_quotation(&new).map_err(|e| e.to_string())
}

/// Rewrites a draft (or a lapsed) quotation. Core refuses the rest.
#[tauri::command]
pub fn update_quotation(
    quotation_id: i64,
    quotation: NewQuotationPayload,
    state: State<'_, AppState>,
) -> Result<QuotationDetail, String> {
    let session = require_session(&state)?;
    let mut new = NewQuotation::from(quotation);
    new.created_by_user_id = Some(session.user.id);
    state.db().update_quotation(quotation_id, &new).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_quotation(
    quotation_id: i64,
    state: State<'_, AppState>,
) -> Result<Option<QuotationDetail>, String> {
    require_session(&state)?;
    state.db().get_quotation(quotation_id).map_err(|e| e.to_string())
}

/// The quotations list. Sweeps expiries first, so nothing is shown as live the day after
/// it lapsed.
#[tauri::command]
pub fn list_quotations(
    filter: QuotationFilter,
    state: State<'_, AppState>,
) -> Result<Vec<QuotationSummary>, String> {
    require_session(&state)?;
    state.db().list_quotations(&filter).map_err(|e| e.to_string())
}

/// Marks a quotation sent or rejected, or returns one to draft.
#[tauri::command]
pub fn set_quotation_status(
    quotation_id: i64,
    status: QuoteStatus,
    state: State<'_, AppState>,
) -> Result<Quotation, String> {
    require_session(&state)?;
    state.db().set_quotation_status(quotation_id, status).map_err(|e| e.to_string())
}

/// Runs the expiry sweep, for app start. Returns how many lapsed.
#[tauri::command]
pub fn expire_quotations(state: State<'_, AppState>) -> Result<usize, String> {
    require_session(&state)?;
    state.db().expire_quotations().map_err(|e| e.to_string())
}

/// Which lines on a quotation are priced differently today.
///
/// Asked before a conversion so the operator is shown the difference rather than having
/// it applied to them.
#[tauri::command]
pub fn quotation_price_changes(
    quotation_id: i64,
    state: State<'_, AppState>,
) -> Result<Vec<PriceChange>, String> {
    require_session(&state)?;
    state.db().quotation_price_changes(quotation_id).map_err(|e| e.to_string())
}

/// Turns a quotation into a real invoice.
///
/// Goes through the same gates a bill typed at the counter goes through, because that is
/// what this is: the discount ceiling and the credit limit are checked against the
/// figures core computes, not the ones the quote was saved with. A quote drafted last
/// month must not be a way around a limit set last week.
#[tauri::command]
pub fn convert_quotation(
    quotation_id: i64,
    payment_type: String,
    price_choices: Vec<LinePriceChoice>,
    approval: Option<OwnerApproval>,
    state: State<'_, AppState>,
) -> Result<SavedInvoice, String> {
    let session = require_session(&state)?;
    let mut db = state.db();

    let detail = db
        .get_quotation(quotation_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("quotation {quotation_id} no longer exists"))?;
    let customer = detail
        .customer
        .clone()
        .ok_or_else(|| "Attach a customer before converting this quotation.".to_string())?;

    // Priced as the invoice will be priced, including whichever rates the operator chose
    // to honour, so the gates below see the real figures.
    let choices: std::collections::HashMap<i64, bool> =
        price_choices.iter().map(|c| (c.quotation_line_id, c.keep_quoted_rate)).collect();
    let lines: Vec<NewInvoiceLine> = detail
        .lines
        .iter()
        .map(|line| NewInvoiceLine {
            item_id: line.item_id,
            qty: line.qty,
            rate: if choices.get(&line.id).copied().unwrap_or(true) {
                Some(line.rate)
            } else {
                None
            },
            tax_rate: None,
            discount_type: line.discount_type,
            discount_value: line.discount_value,
        })
        .collect();

    let totals = db
        .price_invoice(&NewInvoice {
            customer_id: customer.id,
            date: None,
            payment_type: payment_type.clone(),
            created_by_user_id: None,
            invoice_discount_type: detail.quotation.invoice_discount_type,
            invoice_discount_value: detail.quotation.invoice_discount_value,
            lines,
        })
        .map_err(|e| e.to_string())?;

    check_discount_approval(&mut db, &session, &totals, approval.as_ref())?;
    check_credit_approval(
        &mut db,
        &session,
        &payment_type,
        customer.id,
        totals.grand_total,
        approval.as_ref(),
    )?;

    let invoice = db
        .convert_quotation(&ConvertQuotation {
            quotation_id,
            payment_type,
            date: None,
            created_by_user_id: Some(session.user.id),
            price_choices,
        })
        .map_err(|e| e.to_string())?;

    let lines = db.invoice_lines(invoice.id).map_err(|e| e.to_string())?;
    let queued_sync_rows = db.pending_sync_rows().map_err(|e| e.to_string())?.len();
    Ok(SavedInvoice { invoice, lines, customer, queued_sync_rows })
}

// ------------------------------------------------------------------- reports

/// The daily sales register for a period.
#[tauri::command]
pub fn sales_register(
    range: DateRange,
    state: State<'_, AppState>,
) -> Result<SalesRegister, String> {
    require_session(&state)?;
    state.db().sales_register(&range).map_err(|e| e.to_string())
}

/// GST charged and reversed in a period, by rate.
#[tauri::command]
pub fn gst_summary(range: DateRange, state: State<'_, AppState>) -> Result<GstSummary, String> {
    require_session(&state)?;
    state.db().gst_summary(&range).map_err(|e| e.to_string())
}

/// The top sellers in a period, ranked as asked.
#[tauri::command]
pub fn top_items_report(
    range: DateRange,
    sort: TopItemSort,
    limit: Option<i64>,
    state: State<'_, AppState>,
) -> Result<Vec<TopItem>, String> {
    require_session(&state)?;
    state.db().top_items_sorted(&range, limit.unwrap_or(50), sort).map_err(|e| e.to_string())
}

/// Today in four numbers, for the card at the top of Reports.
#[tauri::command]
pub fn glance_today(state: State<'_, AppState>) -> Result<GlanceToday, String> {
    require_session(&state)?;
    state.db().glance_today().map_err(|e| e.to_string())
}

/// Which report to write out.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind {
    Register,
    Gst,
    TopItems,
}

/// Where an export landed, so the screen can say so.
#[derive(Debug, Clone, Serialize)]
pub struct ExportedReport {
    pub path: String,
    pub file_name: String,
    pub bytes: usize,
}

/// Writes a report to a CSV file beside the database.
///
/// No file picker: this console has no dialog plugin, and adding one to ask a question
/// with one sensible answer would be a dependency and a permission for nothing. Exports
/// go to an `exports` folder next to the database — a fixed, findable place — and the
/// screen says the full path so the operator can attach it to an email.
///
/// The CSV itself is rendered by core from the same structs the screen rendered, so the
/// file an accountant opens carries the numbers the owner was looking at.
#[tauri::command]
pub fn export_report(
    kind: ReportKind,
    range: DateRange,
    sort: Option<TopItemSort>,
    state: State<'_, AppState>,
) -> Result<ExportedReport, String> {
    require_session(&state)?;
    let db = state.db();

    let (body, stem) = match kind {
        ReportKind::Register => {
            let register = db.sales_register(&range).map_err(|e| e.to_string())?;
            (realinvoice_core::sales_register_csv(&register), "sales-register")
        }
        ReportKind::Gst => {
            let summary = db.gst_summary(&range).map_err(|e| e.to_string())?;
            (realinvoice_core::gst_summary_csv(&summary), "gst-summary")
        }
        ReportKind::TopItems => {
            let items = db
                .top_items_sorted(&range, 500, sort.unwrap_or_default())
                .map_err(|e| e.to_string())?;
            (realinvoice_core::top_items_csv(&items, &range.from, &range.to), "top-items")
        }
    };
    drop(db);

    let dir = state
        .db_path()
        .parent()
        .ok_or_else(|| "Cannot work out where to write the export.".to_string())?
        .join("exports");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create {dir:?}: {e}"))?;

    // Named for what it is and what it covers, so a folder of them is still readable in
    // six months. The timestamp keeps two exports of the same period from overwriting
    // each other, which matters when the first one was wrong.
    let span = match (&range.from, &range.to) {
        (Some(from), Some(to)) if from == to => from.clone(),
        (Some(from), Some(to)) => format!("{from}_to_{to}"),
        (Some(from), None) => format!("from-{from}"),
        (None, Some(to)) => format!("upto-{to}"),
        (None, None) => "all-time".to_string(),
    };
    let file_name = format!("{stem}_{span}_{}.csv", Local::now().format("%H%M%S"));
    let path = dir.join(&file_name);

    std::fs::write(&path, body.as_bytes()).map_err(|e| format!("Could not write {path:?}: {e}"))?;

    Ok(ExportedReport { path: path.display().to_string(), file_name, bytes: body.len() })
}
