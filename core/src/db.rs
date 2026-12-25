//! `Db` — the only way into the SQLite file.
//!
//! Two rules hold across every function here:
//!
//! 1. Every write to `customers`, `items`, `invoices` or `invoice_lines` also inserts a
//!    row into `sync_queue`, in the *same* transaction. Either both land or neither does,
//!    so the queue can never drift from the data it describes.
//! 2. Nothing here touches the network. The queue is written and left alone; draining it
//!    is a later stage.

use chrono::{Local, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::Serialize;

use crate::auth;
use crate::error::{CoreError, Result};
use crate::sync::{merge, Applied, Decision, RemoteRow, Stamp};
/// Every column of `invoices`, in the order [`invoice_from_row`] reads them. Written
/// once so a new column cannot be added to some queries and forgotten in others.
const INVOICE_COLUMNS: &str = "id, invoice_no, date, customer_id, subtotal, cgst, sgst, igst,
     grand_total, payment_type, sync_status, created_at, created_by_user_id,
     pre_discount_subtotal, discount_amount, invoice_discount_type,
     invoice_discount_value, invoice_discount_amount,
     amount_paid, amount_due, payment_status, cancelled_at, cancel_reason,
     due_date, reference_no, notes, reverse_charge";

/// Every column of `items`, in the order [`item_from_row`] reads them. Same reason
/// [`INVOICE_COLUMNS`] exists: the stock columns were added to four queries at once, and
/// the fifth one somebody writes next year has to get them for free.
const ITEM_COLUMNS: &str = "id, item_code, description, rate, tax_rate, uom, custom,
     is_stock_tracked, stock_quantity, low_stock_threshold, barcode, hsn_sac";

/// Every column of `quotations`, aliased `q.` so one const serves both the single read
/// and the list query that joins the customer on.
const QUOTATION_COLUMNS: &str = "q.id, q.quote_no, q.date, q.valid_until, q.customer_id,
     q.status, q.pre_discount_subtotal, q.discount_amount, q.invoice_discount_type,
     q.invoice_discount_value, q.invoice_discount_amount, q.subtotal, q.cgst, q.sgst,
     q.igst, q.grand_total, q.converted_invoice_id, q.notes, q.sync_status,
     q.created_at, q.updated_at, q.created_by_user_id";

/// How many columns [`QUOTATION_COLUMNS`] names, so the list query knows where the joined
/// customer name lands.
const QUOTATION_COLUMN_COUNT: usize = 22;

/// The payment type that means "not paid yet".
///
/// Everything else on the selector — cash, UPI, card — means the money arrived at the
/// counter. This one means it did not, and the invoice goes onto the customer's account.
pub const CREDIT_PAYMENT_TYPE: &str = "credit";

/// Whether a payment type means the sale was put on the account rather than settled.
pub fn is_credit_sale(payment_type: &str) -> bool {
    payment_type.trim().eq_ignore_ascii_case(CREDIT_PAYMENT_TYPE)
}

/// The ceiling a cashier can discount to unaided, until a shop sets its own.
pub const DEFAULT_DISCOUNT_APPROVAL_PCT: f64 = 15.0;

use crate::gst::{
    self, DiscountedLine, DiscountedTotals, PricedLine, TaxableLine, DEFAULT_HOME_STATE,
    MONEY_EPSILON,
};
use crate::models::*;
use crate::numbering::{financial_year, next_credit_note_no, next_invoice_no, next_quote_no};
use crate::schema::run_migrations;

/// A connection to one RealInvoice SQLite file, with migrations already applied.
pub struct Db {
    conn: Connection,
    /// Seller's state, used for the CGST/SGST vs IGST decision.
    home_state: String,
}

impl Db {
    /// Opens (creating if needed) the database at `path` and runs migrations.
    pub fn open<P: AsRef<std::path::Path>>(path: P) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    CoreError::Invalid(format!("cannot create {}: {e}", parent.display()))
                })?;
            }
        }
        Self::from_connection(Connection::open(path)?)
    }

    /// An ephemeral database. Used by tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut conn: Connection) -> Result<Self> {
        run_migrations(&mut conn)?;
        let mut db = Self { conn, home_state: DEFAULT_HOME_STATE.to_string() };
        // The seller's state is the company's once one is on file. Until then the
        // default stands, as it always has.
        if let Some(profile) = db.company_profile()? {
            db.home_state = profile.state;
        }
        Ok(db)
    }

    /// Overrides the seller's home state (default `TN`).
    pub fn with_home_state(mut self, state: impl Into<String>) -> Self {
        self.home_state = state.into();
        self
    }

    pub fn home_state(&self) -> &str {
        &self.home_state
    }

    // ------------------------------------------------------------------ company

    /// The seller, or `None` on a till nobody has told yet.
    pub fn company_profile(&self) -> Result<Option<CompanyProfile>> {
        Ok(self
            .conn
            .query_row(
                "SELECT legal_name, trade_name, address, state, gstin, pan, phone, email,
                        bank_name, bank_account, ifsc, upi_id, invoice_terms, updated_at
                   FROM company_profile WHERE id = 1",
                [],
                |r| {
                    Ok(CompanyProfile {
                        legal_name: r.get(0)?,
                        trade_name: r.get(1)?,
                        address: r.get(2)?,
                        state: r.get(3)?,
                        gstin: r.get(4)?,
                        pan: r.get(5)?,
                        phone: r.get(6)?,
                        email: r.get(7)?,
                        bank_name: r.get(8)?,
                        bank_account: r.get(9)?,
                        ifsc: r.get(10)?,
                        upi_id: r.get(11)?,
                        invoice_terms: r.get(12)?,
                        updated_at: r.get(13)?,
                    })
                },
            )
            .optional()?)
    }

    /// Records the seller as entered on this till, and makes its state the home state.
    ///
    /// For a till that stands alone. One linked to a back office takes the profile from
    /// the pull instead, and the app refuses this there: two places editing one seller
    /// would print two different shops. Nothing here is queued for sync.
    ///
    /// The same rules the back office applies: a legal name and a state are required, a
    /// GSTIN must be well formed and issued in that state, and the PAN is taken from the
    /// GSTIN when one is given and the PAN box was left empty.
    pub fn save_company_profile(&mut self, new: &CompanyProfile) -> Result<CompanyProfile> {
        fn text(v: &Option<String>) -> Option<String> {
            v.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(String::from)
        }
        fn upper(v: &Option<String>) -> Option<String> {
            text(v).map(|t| t.to_ascii_uppercase())
        }

        let legal_name = new.legal_name.trim().to_string();
        if legal_name.is_empty() {
            return Err(CoreError::Invalid("the legal name is required".into()));
        }
        if legal_name.chars().count() > 160 {
            return Err(CoreError::Invalid("the legal name is longer than 160 characters".into()));
        }
        let state = new.state.trim().to_ascii_uppercase();
        if gst::state_gst_code(&state).is_none() {
            return Err(CoreError::Invalid(format!("{state} is not a state or union territory")));
        }
        let gstin = upper(&new.gstin);
        if let Some(g) = &gstin {
            gst::validate_gstin(g, &state)?;
        }
        // A GSTIN carries its holder's PAN inside it, so the two cannot disagree: a PAN
        // left blank is read from the GSTIN, and a different one is refused, as the back
        // office refuses it.
        let embedded = gstin.as_deref().and_then(gst::pan_from_gstin);
        let pan = upper(&new.pan).or_else(|| embedded.clone());
        if let Some(p) = &pan {
            let b = p.as_bytes();
            let ok = b.len() == 10
                && b[0..5].iter().all(u8::is_ascii_uppercase)
                && b[5..9].iter().all(u8::is_ascii_digit)
                && b[9].is_ascii_uppercase();
            if !ok {
                return Err(CoreError::Invalid(format!("{p} is not a valid PAN")));
            }
        }
        if let (Some(p), Some(e)) = (&pan, &embedded) {
            if p != e {
                return Err(CoreError::Invalid(format!(
                    "PAN {p} does not match the PAN inside the GSTIN ({e})"
                )));
            }
        }
        let ifsc = upper(&new.ifsc);
        if let Some(code) = &ifsc {
            let b = code.as_bytes();
            let ok = b.len() == 11
                && b[0..4].iter().all(u8::is_ascii_uppercase)
                && b[4] == b'0'
                && b[5..].iter().all(u8::is_ascii_alphanumeric);
            if !ok {
                return Err(CoreError::Invalid(format!("{code} is not a valid IFSC")));
            }
        }
        let email = text(&new.email);
        if let Some(e) = &email {
            let ok = e.split('@').count() == 2
                && !e.starts_with('@')
                && !e.ends_with('@')
                && !e.contains([',', ';', ' ']);
            if !ok {
                return Err(CoreError::Invalid(format!("{e} is not an email address")));
            }
        }

        let profile = CompanyProfile {
            legal_name,
            trade_name: text(&new.trade_name),
            address: text(&new.address),
            state,
            gstin,
            pan,
            phone: text(&new.phone),
            email,
            bank_name: text(&new.bank_name),
            bank_account: text(&new.bank_account),
            ifsc,
            upi_id: text(&new.upi_id),
            invoice_terms: text(&new.invoice_terms),
            updated_at: None,
        };
        self.write_company_profile(None, &profile)?;
        self.company_profile()?.ok_or_else(|| CoreError::NotFound("company profile".into()))
    }

    /// Writes the one profile row and takes its state as the home state.
    fn write_company_profile(&mut self, uid: Option<&str>, p: &CompanyProfile) -> Result<()> {
        self.conn.execute(
            "INSERT INTO company_profile
                 (id, uid, legal_name, trade_name, address, state, gstin, pan, phone, email,
                  bank_name, bank_account, ifsc, upi_id, invoice_terms, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     datetime('now'))
             ON CONFLICT (id) DO UPDATE SET
                 uid = COALESCE(excluded.uid, company_profile.uid),
                 legal_name = excluded.legal_name, trade_name = excluded.trade_name,
                 address = excluded.address, state = excluded.state, gstin = excluded.gstin,
                 pan = excluded.pan, phone = excluded.phone, email = excluded.email,
                 bank_name = excluded.bank_name, bank_account = excluded.bank_account,
                 ifsc = excluded.ifsc, upi_id = excluded.upi_id,
                 invoice_terms = excluded.invoice_terms, updated_at = excluded.updated_at",
            params![
                uid,
                p.legal_name,
                p.trade_name,
                p.address,
                p.state,
                p.gstin,
                p.pan,
                p.phone,
                p.email,
                p.bank_name,
                p.bank_account,
                p.ifsc,
                p.upi_id,
                p.invoice_terms
            ],
        )?;
        self.home_state = p.state.clone();
        Ok(())
    }

    /// Takes the company profile the back office sent.
    ///
    /// The office has already validated it, and it is the authority, so it is stored as
    /// sent rather than checked again — a till refusing its own office's GSTIN would only
    /// leave it printing an older one. The two things a bill cannot do without are still
    /// insisted on: a name, and a state the till recognises. A state the office could not
    /// put in two letters keeps the one this till already had.
    fn apply_company_profile(&mut self, row: &RemoteRow) -> Result<()> {
        let field = |key: &str| {
            row.payload
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
        };
        let legal_name = field("legal_name")
            .ok_or_else(|| CoreError::Invalid("a company profile must have a name".into()))?;
        let state = field("state")
            .map(|s| s.to_ascii_uppercase())
            .filter(|s| gst::state_gst_code(s).is_some())
            .unwrap_or_else(|| self.home_state.clone());
        let profile = CompanyProfile {
            legal_name,
            trade_name: field("trade_name"),
            address: field("address"),
            state,
            gstin: field("gstin"),
            pan: field("pan"),
            phone: field("phone"),
            email: field("email"),
            bank_name: field("bank_name"),
            bank_account: field("bank_account"),
            ifsc: field("ifsc"),
            upi_id: field("upi_id"),
            invoice_terms: field("invoice_terms"),
            updated_at: None,
        };
        self.write_company_profile(Some(&row.uid), &profile)
    }

    // ----------------------------------------------------------------- settings

    /// Reads a local preference. `None` when it has never been set.
    ///
    /// Machine-local UI state only — no business data lives here, and nothing in this
    /// table is queued for sync.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
            .optional()?)
    }

    /// What this node calls itself when it stamps a row.
    ///
    /// Empty until `ensure_node_id` has run, which is a state no running app should be
    /// in: an empty origin loses every tie-break, so two nodes writing in the same
    /// millisecond would both keep their own version and stay diverged.
    pub fn node_id(&self) -> Result<String> {
        Ok(self.get_setting(NODE_ID_KEY)?.unwrap_or_default())
    }

    /// Names this node, returning the name as it was stored.
    ///
    /// Changing it does not rewrite rows already stamped — those were written by the
    /// identity that wrote them, and that is the honest record. It only decides what the
    /// next write is stamped with.
    pub fn set_node_id(&mut self, id: &str) -> Result<String> {
        let id = check_node_id(id)?;
        self.set_setting(NODE_ID_KEY, &id)?;
        Ok(id)
    }

    /// Gives this node a name if it has none, and returns the name either way.
    ///
    /// Generated rather than asked for, because the alternative is what shipped: a
    /// constant compiled into the app, identical on every install. Two tills with one
    /// name break the ordering that decides whose edit wins — `Stamp` is only a *total*
    /// order because node ids are unique, and two writes in the same millisecond from
    /// two nodes called the same thing compare equal, so each keeps its own version and
    /// neither ever wins.
    ///
    /// The suffix is random rather than derived from the machine. Hardware identifiers
    /// move — a disk is replaced, a VM is cloned — and a node's identity must not.
    pub fn ensure_node_id(&mut self, prefix: &str) -> Result<String> {
        let existing = self.node_id()?;
        if !existing.is_empty() {
            return Ok(existing);
        }
        let prefix = check_node_id(prefix).unwrap_or_else(|_| "NODE".to_string());
        let suffix: String = {
            use rand::Rng;
            let mut rng = rand::rng();
            (0..6)
                .map(|_| {
                    // No vowels and no 0/1/I/O: this gets read down a phone line and
                    // typed back in by somebody in a shop.
                    const ALPHABET: &[u8] = b"23456789BCDFGHJKLMNPQRSTVWXYZ";
                    ALPHABET[rng.random_range(0..ALPHABET.len())] as char
                })
                .collect()
        };
        let id = format!("{prefix}-{suffix}");
        self.set_setting(NODE_ID_KEY, &id)?;
        Ok(id)
    }

    /// This node's series tag, or empty where it has not been given one.
    ///
    /// Empty is not a missing answer: it is the untagged series, which is the series
    /// every shop running today is already billing from.
    pub fn series_tag(&self) -> Result<String> {
        Ok(self.get_setting(SERIES_TAG_KEY)?.unwrap_or_default())
    }

    /// Gives this node its own series, returning the tag as it was stored.
    ///
    /// Changing it does NOT renumber anything, and must not: a number that has been
    /// printed, handed over and filed is a fact. What it does is start a fresh series
    /// from 0001 under the new tag, leaving the old series closed behind it. GST allows
    /// multiple series, so that is legal — but it is also the kind of thing somebody
    /// should mean to do, which is why the screen that offers it says so.
    pub fn set_series_tag(&mut self, tag: &str) -> Result<String> {
        let tag = crate::numbering::check_series_tag(tag)?;
        self.set_setting(SERIES_TAG_KEY, &tag)?;
        Ok(tag)
    }

    /// Writes a local preference, replacing any previous value.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<()> {
        if key.trim().is_empty() {
            return Err(CoreError::Invalid("setting key is required".into()));
        }
        self.conn.execute(
            "INSERT INTO settings (key, value, updated_at)
             VALUES (?1, ?2, datetime('now'))
             ON CONFLICT (key) DO UPDATE SET value = excluded.value,
                                             updated_at = excluded.updated_at",
            params![key.trim(), value],
        )?;
        Ok(())
    }

    // -------------------------------------------------------------------- users

    /// Registers a user. The password is hashed here and the plaintext is dropped with
    /// this call — nothing stores or returns it.
    ///
    /// No `sync_queue` row is written. Every other write queues, but replicating password
    /// hashes off this machine is a decision for whoever builds the sync worker; starting
    /// to do it by default would make that choice silently.
    pub fn create_user(&mut self, new: &NewUser, password: &str) -> Result<User> {
        let username = new.username.trim().to_lowercase();
        if username.is_empty() {
            return Err(CoreError::Invalid("username is required".into()));
        }
        if new.display_name.trim().is_empty() {
            return Err(CoreError::Invalid("display_name is required".into()));
        }
        if self.find_user(&username)?.is_some() {
            return Err(CoreError::Invalid(format!("user {username} already exists")));
        }

        let password_hash = auth::hash_password(password)?;
        self.conn.execute(
            "INSERT INTO users (username, password_hash, display_name, role)
             VALUES (?1, ?2, ?3, ?4)",
            params![username, password_hash, new.display_name.trim(), new.role.as_str()],
        )?;

        self.get_user(self.conn.last_insert_rowid())?
            .ok_or_else(|| CoreError::NotFound("user just created".into()))
    }

    /// Checks a sign-in. `None` for both an unknown username and a wrong password — the
    /// caller cannot tell which, so the screen cannot leak which usernames exist.
    ///
    /// The hash is always verified, even when no such user exists, so the call takes the
    /// same time either way and cannot be used to enumerate accounts.
    /// The raw credential check, with **no** rate limiting.
    ///
    /// Private on purpose. [`Db::attempt_login`] is the way in; a caller that could reach
    /// this directly would skip the limiter, which is the whole thing being defended
    /// against. Kept separate rather than inlined so the timing-equalising dummy verify
    /// below stays one idea in one place.
    fn verify_login(&self, username: &str, password: &str) -> Result<Option<User>> {
        let username = normalise_username(username);
        let found: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, password_hash FROM users WHERE username = ?1",
                [&username],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        match found {
            Some((id, password_hash)) => {
                if auth::verify_password(password, &password_hash) {
                    self.get_user(id)
                } else {
                    Ok(None)
                }
            }
            None => {
                // A dummy verify against a real hash, so a missing user costs the same
                // time as a wrong password.
                auth::verify_password(password, DUMMY_HASH);
                Ok(None)
            }
        }
    }

    // ------------------------------------------------------------ sign-in limits

    /// Signs in, subject to the rate limit. **The only way to sign in.**
    ///
    /// [`Db::verify_login`] is deliberately not public: a caller that reached the raw
    /// credential check directly would silently skip the limit, and that is exactly the
    /// bug this exists to prevent. Every runtime — desktop, web, TUI — goes through here
    /// and gets the same behaviour without reimplementing it.
    ///
    /// The order matters. The lockout is checked *before* the password, so a locked-out
    /// username costs no bcrypt verification at all. That also means a locked-out attempt
    /// returns noticeably faster than a normal one, which reveals that *this username* is
    /// locked out — but not whether it exists, because a username nobody has registered
    /// locks out on exactly the same terms.
    pub fn attempt_login(&mut self, username: &str, password: &str) -> Result<LoginOutcome> {
        let key = normalise_username(username);

        let lockout = self.lockout_for(&key)?;
        if let Some(lockout) = lockout {
            // Recorded as *refused*, which is logged but not counted. The row is the
            // audit trail of somebody hammering a locked account; counting it would let an
            // attacker keep a username locked out forever by attempting it while shut out,
            // turning the rate limit into a denial of service against the real owner.
            self.record_login_attempt(&key, false, true)?;
            return Ok(LoginOutcome::LockedOut(lockout));
        }

        let found = self.verify_login(&key, password)?;
        self.record_login_attempt(&key, found.is_some(), false)?;

        Ok(match found {
            Some(user) => LoginOutcome::Ok(user),
            None => LoginOutcome::Invalid,
        })
    }

    /// Whether this username is currently shut out, and for how much longer.
    ///
    /// Counts failures inside the window only. A success does **not** clear them: letting
    /// one correct sign-in wipe the slate would mean an attacker who knows any one
    /// password on the machine could reset the limiter for every other account at will.
    /// Failures age out on their own instead.
    pub fn lockout_for(&self, username: &str) -> Result<Option<Lockout>> {
        let key = normalise_username(username);
        let window = format!("-{LOGIN_WINDOW_MINUTES} minutes");

        let (failures, oldest): (i64, Option<String>) = self.conn.query_row(
            "SELECT COUNT(*), MIN(attempted_at)
               FROM login_attempts
              WHERE username = ?1
                AND success = 0
                AND refused = 0
                AND attempted_at >= datetime('now', ?2)",
            params![key, window],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        if failures < MAX_FAILED_LOGINS {
            return Ok(None);
        }

        // The lock lifts when the oldest failure in the window ages out, not a fixed
        // period from now — otherwise every fresh attempt would push the deadline back and
        // the lockout would never end.
        let retry_after_seconds = match oldest {
            Some(oldest) => self
                .conn
                .query_row(
                    "SELECT CAST(strftime('%s', ?1, ?2) AS INTEGER)
                            - CAST(strftime('%s', 'now') AS INTEGER)",
                    params![oldest, format!("+{LOGIN_WINDOW_MINUTES} minutes")],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0)
                .max(0),
            None => 0,
        };

        Ok(Some(Lockout { failures, remaining: 0, retry_after_seconds }))
    }

    /// Records an attempt. Every attempt is recorded, for usernames that exist and
    /// usernames that do not.
    ///
    /// `refused` marks an attempt the lockout turned away before the password was
    /// checked. Those are kept as a trail of somebody hammering a shut account, and
    /// deliberately do not count towards the limit.
    pub fn record_login_attempt(
        &mut self,
        username: &str,
        success: bool,
        refused: bool,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO login_attempts (username, success, refused) VALUES (?1, ?2, ?3)",
            params![
                normalise_username(username),
                if success { 1 } else { 0 },
                if refused { 1 } else { 0 }
            ],
        )?;
        Ok(())
    }

    /// Failed attempts for this username inside the window. Used by the screen to warn on
    /// the way to a lockout, and by the tests.
    pub fn recent_failed_logins(&self, username: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*)
               FROM login_attempts
              WHERE username = ?1
                AND success = 0
                AND refused = 0
                AND attempted_at >= datetime('now', ?2)",
            params![normalise_username(username), format!("-{LOGIN_WINDOW_MINUTES} minutes")],
            |row| row.get(0),
        )?)
    }

    /// Ages this username's recorded attempts by `minutes`, as the clock would.
    ///
    /// Test-only, and named so nobody reaches for it by accident. It exists because the
    /// alternative — proving the window expires by waiting fifteen minutes — is a test
    /// nobody will run, and a rate limit whose expiry is never tested is a rate limit that
    /// might never expire.
    #[doc(hidden)]
    pub fn backdate_login_attempts_for_test(&mut self, username: &str, minutes: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE login_attempts
                SET attempted_at = datetime(attempted_at, ?2)
              WHERE username = ?1",
            params![normalise_username(username), format!("-{minutes} minutes")],
        )?;
        Ok(())
    }

    /// Every recorded attempt, oldest first. For tests and any future audit screen.
    pub fn login_attempts(&self, username: &str) -> Result<Vec<LoginAttempt>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, username, attempted_at, success, refused
               FROM login_attempts
              WHERE username = ?1
              ORDER BY id",
        )?;
        let rows = stmt.query_map([normalise_username(username)], |row| {
            Ok(LoginAttempt {
                id: row.get(0)?,
                username: row.get(1)?,
                attempted_at: row.get(2)?,
                success: row.get::<_, i64>(3)? != 0,
                refused: row.get::<_, i64>(4)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_user(&self, id: i64) -> Result<Option<User>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, username, display_name, role, created_at FROM users WHERE id = ?1",
                [id],
                user_from_row,
            )
            .optional()?)
    }

    /// Looks a user up by username, case-insensitively. No password check.
    pub fn find_user(&self, username: &str) -> Result<Option<User>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, username, display_name, role, created_at
                   FROM users WHERE username = ?1",
                [username.trim().to_lowercase()],
                user_from_row,
            )
            .optional()?)
    }

    /// Every account, oldest first. Owner-only in the UI; core does not gate it.
    pub fn list_users(&self) -> Result<Vec<User>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, username, display_name, role, created_at FROM users ORDER BY id",
        )?;
        let rows = stmt.query_map([], user_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// How many accounts exist. Zero means the app has never been set up.
    pub fn count_users(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COUNT(*) FROM users", [], |row| row.get(0))?)
    }

    /// Replaces a user's password. No reset flow exists yet; this is the primitive one
    /// will be built on.
    pub fn set_password(&mut self, user_id: i64, password: &str) -> Result<()> {
        let password_hash = auth::hash_password(password)?;
        let changed = self.conn.execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            params![password_hash, user_id],
        )?;
        if changed == 0 {
            return Err(CoreError::NotFound(format!("user {user_id}")));
        }
        Ok(())
    }

    /// Changes a signed-in user's own password, once they have proved the current one.
    ///
    /// The current password is checked through [`Db::attempt_login`], so a wrong guess
    /// here counts against the same limit as one at the sign-in screen: an unattended,
    /// signed-in till cannot be used to try passwords faster than the door allows. The new
    /// one is checked for length before anything is attempted, so a short new password
    /// costs no attempt.
    pub fn change_password(
        &mut self,
        username: &str,
        current: &str,
        new_password: &str,
    ) -> Result<LoginOutcome> {
        if new_password.len() < auth::MIN_PASSWORD_LEN {
            return Err(CoreError::Invalid(format!(
                "the new password must be at least {} characters",
                auth::MIN_PASSWORD_LEN
            )));
        }
        if new_password == current {
            return Err(CoreError::Invalid(
                "the new password is the same as the current one".into(),
            ));
        }
        let outcome = self.attempt_login(username, current)?;
        if let LoginOutcome::Ok(user) = &outcome {
            self.set_password(user.id, new_password)?;
        }
        Ok(outcome)
    }

    // ---------------------------------------------------------------- customers

    /// Looks a customer up by exact mobile number. The counter's fastest path: the
    /// operator types a number and either gets a name back or creates one.
    pub fn search_customer(&self, mobile: &str) -> Result<Option<Customer>> {
        let mobile = mobile.trim();
        if mobile.is_empty() {
            return Ok(None);
        }
        let found = self
            .conn
            .query_row(
                "SELECT id, name, gstin, place_of_supply, mobile, price_list_id, credit_limit,
                        address
                   FROM customers
                  WHERE mobile = ?1",
                [mobile],
                customer_from_row,
            )
            .optional()?;
        Ok(found)
    }

    /// Registers a brand-new customer. Fails if that mobile number is already on file —
    /// the counter has resolved it and found nothing, so a collision here means someone
    /// else registered it in between and the operator should see the existing record
    /// rather than silently overwrite it.
    pub fn create_customer(&mut self, new: &NewCustomer) -> Result<Customer> {
        let mobile = new.mobile.trim().to_string();
        if mobile.is_empty() {
            return Err(CoreError::Invalid("customer mobile is required".into()));
        }
        if new.name.trim().is_empty() {
            return Err(CoreError::Invalid("customer name is required".into()));
        }
        if new.place_of_supply.trim().is_empty() {
            return Err(CoreError::Invalid("place_of_supply is required".into()));
        }
        if self.search_customer(&mobile)?.is_some() {
            return Err(CoreError::Invalid(format!("mobile {mobile} is already registered")));
        }

        let gstin =
            new.gstin.as_ref().map(|g| g.trim()).filter(|g| !g.is_empty()).map(String::from);
        let place_of_supply = new.place_of_supply.trim().to_uppercase();

        // A list that does not exist would silently become "use the default" on every
        // later lookup, which is a wrong price rather than an error.
        if let Some(id) = new.price_list_id {
            self.require_price_list(id)?;
        }

        if let Some(limit) = new.credit_limit {
            if !limit.is_finite() || limit < 0.0 {
                return Err(CoreError::Invalid("a credit limit cannot be negative".into()));
            }
        }

        let address = clean_address(new.address.as_deref())?;

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO customers
                 (name, gstin, place_of_supply, mobile, price_list_id, credit_limit, address)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                new.name.trim(),
                gstin,
                place_of_supply,
                mobile,
                new.price_list_id,
                new.credit_limit,
                address
            ],
        )?;
        let customer = Customer {
            id: tx.last_insert_rowid(),
            name: new.name.trim().to_string(),
            gstin,
            place_of_supply,
            mobile,
            price_list_id: new.price_list_id,
            credit_limit: new.credit_limit,
            address,
        };
        enqueue(&tx, "customers", customer.id, SyncOp::Insert, &customer)?;
        tx.commit()?;
        Ok(customer)
    }

    /// Corrects a customer's own details: name, mobile, address, GSTIN, place of supply.
    ///
    /// The web's customer form, on the till. The price list and the credit limit are left
    /// as they are: each has its own owner-only control, and a details form that could
    /// quietly move a wholesale buyer to retail prices would be a pricing change nobody
    /// meant. The mobile is the natural key two tills recognise one person by, so it may
    /// change, but not to a number another customer already has.
    ///
    /// Issued bills are not touched. An invoice froze its place of supply and tax split
    /// when it was saved; a corrected GSTIN applies from the next bill.
    pub fn update_customer(&mut self, id: i64, new: &NewCustomer) -> Result<Customer> {
        let current =
            self.get_customer(id)?.ok_or_else(|| CoreError::NotFound(format!("customer {id}")))?;
        let name = new.name.trim().to_string();
        let mobile = new.mobile.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::Invalid("customer name is required".into()));
        }
        if mobile.is_empty() {
            return Err(CoreError::Invalid("customer mobile is required".into()));
        }
        let place_of_supply = new.place_of_supply.trim().to_uppercase();
        if place_of_supply.is_empty() {
            return Err(CoreError::Invalid("place_of_supply is required".into()));
        }
        if let Some(other) = self.search_customer(&mobile)? {
            if other.id != id {
                return Err(CoreError::Invalid(format!(
                    "mobile {mobile} is already registered to {}",
                    other.name
                )));
            }
        }
        let gstin = new.gstin.as_ref().map(|g| g.trim().to_uppercase()).filter(|g| !g.is_empty());
        let address = clean_address(new.address.as_deref())?;

        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE customers SET name = ?1, gstin = ?2, place_of_supply = ?3, mobile = ?4,
                                  address = ?5
              WHERE id = ?6",
            params![name, gstin, place_of_supply, mobile, address, id],
        )?;
        let customer = Customer { name, gstin, place_of_supply, mobile, address, ..current };
        enqueue(&tx, "customers", id, SyncOp::Update, &customer)?;
        tx.commit()?;
        Ok(customer)
    }

    /// Inserts a customer, or updates the existing one with that mobile number.
    pub fn upsert_customer(&mut self, new: &NewCustomer) -> Result<Customer> {
        let mobile = new.mobile.trim().to_string();
        if mobile.is_empty() {
            return Err(CoreError::Invalid("customer mobile is required".into()));
        }

        let existing = self.search_customer(&mobile)?;
        let op = if existing.is_some() { SyncOp::Update } else { SyncOp::Insert };
        let tx = self.conn.transaction()?;

        let customer = match existing {
            Some(current) => {
                // An upsert that does not mention a price list keeps the one the customer
                // is on. Re-seeding or a sync of a stale record must not quietly move a
                // wholesale buyer back to retail prices.
                let price_list_id = new.price_list_id.or(current.price_list_id);
                let credit_limit = new.credit_limit.or(current.credit_limit);
                // Likewise an address: one that is not mentioned is kept, not erased.
                let address = clean_address(new.address.as_deref())?.or(current.address);
                tx.execute(
                    "UPDATE customers
                        SET name = ?1, gstin = ?2, place_of_supply = ?3, price_list_id = ?4,
                            credit_limit = ?5, address = ?6
                      WHERE id = ?7",
                    params![
                        new.name,
                        new.gstin,
                        new.place_of_supply,
                        price_list_id,
                        credit_limit,
                        address,
                        current.id
                    ],
                )?;
                Customer {
                    id: current.id,
                    name: new.name.clone(),
                    gstin: new.gstin.clone(),
                    place_of_supply: new.place_of_supply.clone(),
                    mobile,
                    price_list_id,
                    credit_limit,
                    address,
                }
            }
            None => {
                let address = clean_address(new.address.as_deref())?;
                tx.execute(
                    "INSERT INTO customers
                         (name, gstin, place_of_supply, mobile, price_list_id, credit_limit,
                          address)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        new.name,
                        new.gstin,
                        new.place_of_supply,
                        mobile,
                        new.price_list_id,
                        new.credit_limit,
                        address
                    ],
                )?;
                Customer {
                    id: tx.last_insert_rowid(),
                    name: new.name.clone(),
                    gstin: new.gstin.clone(),
                    place_of_supply: new.place_of_supply.clone(),
                    mobile,
                    price_list_id: new.price_list_id,
                    credit_limit: new.credit_limit,
                    address,
                }
            }
        };

        enqueue(&tx, "customers", customer.id, op, &customer)?;
        tx.commit()?;
        Ok(customer)
    }

    /// The customer behind an id, for callers that already resolved one.
    pub fn get_customer(&self, id: i64) -> Result<Option<Customer>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, gstin, place_of_supply, mobile, price_list_id, credit_limit,
                        address
                   FROM customers WHERE id = ?1",
                [id],
                customer_from_row,
            )
            .optional()?)
    }

    // -------------------------------------------------------------- price lists

    /// Every price list, default first and then alphabetical.
    pub fn price_lists(&self) -> Result<Vec<PriceList>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, is_default, created_at
               FROM price_lists
              ORDER BY is_default DESC, name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], price_list_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn get_price_list(&self, id: i64) -> Result<Option<PriceList>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, is_default, created_at FROM price_lists WHERE id = ?1",
                [id],
                price_list_from_row,
            )
            .optional()?)
    }

    /// The list a customer with no list of their own is billed from.
    ///
    /// There is always exactly one: the migration creates it, nothing can delete the last
    /// one, and the only way to move the flag is [`Db::set_default_price_list`], which
    /// moves it rather than clearing it. A missing default is therefore a corrupt
    /// database, not a state to paper over with a guess.
    pub fn default_price_list(&self) -> Result<PriceList> {
        self.conn
            .query_row(
                "SELECT id, name, is_default, created_at FROM price_lists WHERE is_default = 1",
                [],
                price_list_from_row,
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound("no default price list".into()))
    }

    /// The list a customer is billed from: their own, or the default.
    ///
    /// Falls back to the default for a customer whose assigned list has since been
    /// deleted, for the same reason `price_list_id` is nullable — a buyer must always
    /// have a price, and the default is the honest one to charge.
    pub fn price_list_for_customer(&self, customer_id: i64) -> Result<PriceList> {
        let assigned: Option<i64> = self
            .conn
            .query_row("SELECT price_list_id FROM customers WHERE id = ?1", [customer_id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten();

        match assigned {
            Some(id) => match self.get_price_list(id)? {
                Some(list) => Ok(list),
                None => self.default_price_list(),
            },
            None => self.default_price_list(),
        }
    }

    /// Creates a price list. The first one ever created is the default by necessity.
    pub fn create_price_list(&mut self, name: &str) -> Result<PriceList> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::Invalid("a price list needs a name".into()));
        }
        if self.price_list_named(&name)?.is_some() {
            return Err(CoreError::Invalid(format!("a price list called {name} already exists")));
        }

        let first = self.default_price_list().is_err();

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO price_lists (name, is_default) VALUES (?1, ?2)",
            params![name, first],
        )?;
        let id = tx.last_insert_rowid();
        enqueue_row(&tx, "price_lists", id, SyncOp::Insert)?;
        tx.commit()?;

        self.get_price_list(id)?
            .ok_or_else(|| CoreError::NotFound(format!("price list {id} after insert")))
    }

    /// Renames a list. The rates on it are untouched — a list is renamed because the shop
    /// calls it something else, not because its prices changed.
    pub fn rename_price_list(&mut self, id: i64, name: &str) -> Result<PriceList> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(CoreError::Invalid("a price list needs a name".into()));
        }
        self.require_price_list(id)?;

        if let Some(clash) = self.price_list_named(&name)? {
            if clash.id != id {
                return Err(CoreError::Invalid(format!(
                    "a price list called {name} already exists"
                )));
            }
        }

        let tx = self.conn.transaction()?;
        tx.execute("UPDATE price_lists SET name = ?1 WHERE id = ?2", params![name, id])?;
        enqueue_row(&tx, "price_lists", id, SyncOp::Update)?;
        tx.commit()?;

        self.get_price_list(id)?.ok_or_else(|| CoreError::NotFound(format!("price list {id}")))
    }

    /// Moves the default flag.
    ///
    /// The old default is cleared and the new one set inside one transaction, in that
    /// order: the partial unique index permits at most one row flagged, so setting before
    /// clearing would be rejected by the database. There is no way to clear the flag
    /// without naming a replacement, which is what keeps "exactly one" from decaying into
    /// "at most one".
    pub fn set_default_price_list(&mut self, id: i64) -> Result<PriceList> {
        self.require_price_list(id)?;

        // Which list is losing the flag, read before it is cleared. Both rows changed,
        // so both are queued: sending only the new default would leave the far end with
        // two flagged lists, and its own partial unique index would then reject the one
        // that was meant to be the news.
        let previous: Option<i64> = self
            .conn
            .query_row("SELECT id FROM price_lists WHERE is_default = 1", [], |r| r.get(0))
            .optional()?;

        let tx = self.conn.transaction()?;
        tx.execute("UPDATE price_lists SET is_default = 0 WHERE is_default = 1", [])?;
        tx.execute("UPDATE price_lists SET is_default = 1 WHERE id = ?1", [id])?;
        if let Some(old) = previous.filter(|old| *old != id) {
            enqueue_row(&tx, "price_lists", old, SyncOp::Update)?;
        }
        enqueue_row(&tx, "price_lists", id, SyncOp::Update)?;
        tx.commit()?;

        self.get_price_list(id)?.ok_or_else(|| CoreError::NotFound(format!("price list {id}")))
    }

    /// Points a customer at a price list, or back at the default with `None`.
    pub fn set_customer_price_list(
        &mut self,
        customer_id: i64,
        price_list_id: Option<i64>,
    ) -> Result<Customer> {
        if let Some(id) = price_list_id {
            self.require_price_list(id)?;
        }
        let customer = self
            .get_customer(customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {customer_id}")))?;

        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE customers SET price_list_id = ?1 WHERE id = ?2",
            params![price_list_id, customer_id],
        )?;
        let updated = Customer { price_list_id, ..customer };
        // Queued like every other customer change: the back office prices from the same
        // lists, so it needs to know which one this buyer is on.
        enqueue(&tx, "customers", updated.id, SyncOp::Update, &updated)?;
        tx.commit()?;
        Ok(updated)
    }

    // ------------------------------------------------------------- item prices

    /// What one customer pays for one item.
    ///
    /// **This is the only thing billing should ask.** `items.rate` is the base price and
    /// the fallback, not the answer: a list with no entry for an item prices it at the
    /// base rate, which is what lets a shop create a Wholesale list and set rates for the
    /// twenty items it actually discounts rather than all nine hundred.
    pub fn resolve_rate(&self, item_id: i64, price_list_id: i64) -> Result<ResolvedRate> {
        let item = self
            .get_item(item_id)?
            .ok_or_else(|| CoreError::NotFound(format!("item {item_id}")))?;

        let listed: Option<f64> = self
            .conn
            .query_row(
                "SELECT rate FROM item_prices WHERE item_id = ?1 AND price_list_id = ?2",
                params![item_id, price_list_id],
                |r| r.get(0),
            )
            .optional()?;

        Ok(ResolvedRate {
            item_id,
            price_list_id,
            rate: listed.unwrap_or(item.rate),
            from_price_list: listed.is_some(),
        })
    }

    /// [`Db::resolve_rate`] for several items at once, for repricing a bill in one call.
    pub fn resolve_rates(&self, item_ids: &[i64], price_list_id: i64) -> Result<Vec<ResolvedRate>> {
        item_ids.iter().map(|id| self.resolve_rate(*id, price_list_id)).collect()
    }

    /// Every list with this item's rate on it, for the item edit form. Lists with no entry
    /// come back with `None` rather than the base rate, so the form can show an empty box
    /// that means "falls back" instead of a number that looks set.
    pub fn item_prices(&self, item_id: i64) -> Result<Vec<ItemPriceRow>> {
        let lists = self.price_lists()?;
        let mut out = Vec::with_capacity(lists.len());
        for price_list in lists {
            let rate: Option<f64> = self
                .conn
                .query_row(
                    "SELECT rate FROM item_prices WHERE item_id = ?1 AND price_list_id = ?2",
                    params![item_id, price_list.id],
                    |r| r.get(0),
                )
                .optional()?;
            out.push(ItemPriceRow { price_list, rate });
        }
        Ok(out)
    }

    /// Replaces this item's prices with exactly what was passed.
    ///
    /// A list absent from `prices` has its entry removed rather than left behind, so
    /// clearing a box on the form means "fall back to the base rate" and not "keep
    /// whatever was there before". All of it in one transaction: a half-applied price
    /// table is a shop billing the wrong number for however long it takes to notice.
    ///
    /// Written as a difference against what is already stored, rather than as a wipe and
    /// a rewrite. A wipe is simpler locally and wrong once this syncs: every row would
    /// get a fresh identity each time anybody opened the price form and pressed save,
    /// so the far end would accumulate a tombstone and a new row per save for a rate
    /// that never changed. Correcting one number should cross as one changed row.
    pub fn set_item_prices(&mut self, item_id: i64, prices: &[ItemPrice]) -> Result<()> {
        self.get_item(item_id)?.ok_or_else(|| CoreError::NotFound(format!("item {item_id}")))?;

        for price in prices {
            if !price.rate.is_finite() || price.rate < 0.0 {
                return Err(CoreError::Invalid(format!(
                    "rate must be 0 or more, got {}",
                    price.rate
                )));
            }
            self.require_price_list(price.price_list_id)?;
        }

        // `(id, price_list_id, uid, rate)` for what is stored now.
        let existing: Vec<(i64, i64, Option<String>, f64)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, price_list_id, uid, rate FROM item_prices WHERE item_id = ?1",
            )?;
            let rows =
                stmt.query_map([item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };

        let tx = self.conn.transaction()?;
        let node = node_of(&tx)?;

        // Lists the form no longer prices. Each goes, with a tombstone: a node that
        // pulled only the rows that remain would keep the withdrawn rate and go on
        // billing it.
        for (row_id, list_id, uid, _) in &existing {
            if prices.iter().any(|p| p.price_list_id == *list_id) {
                continue;
            }
            if let Some(uid) = uid {
                tombstone(&tx, "item_prices", *row_id, uid, &node, Some("price withdrawn"))?;
            }
            tx.execute("DELETE FROM item_prices WHERE id = ?1", [*row_id])?;
        }

        for price in prices {
            let rate = gst::round_money(price.rate);
            match existing.iter().find(|(_, list_id, _, _)| *list_id == price.price_list_id) {
                // Already priced on this list: the row keeps its identity and its number
                // is corrected in place. Compared on the rounded values, because that is
                // what is billed — a stored rate from before rounding was applied should
                // not read as a change on every save.
                Some((row_id, _, _, was)) if gst::round_money(*was) == rate => {
                    let _ = row_id;
                }
                Some((row_id, _, _, _)) => {
                    tx.execute(
                        "UPDATE item_prices SET rate = ?1 WHERE id = ?2",
                        params![rate, row_id],
                    )?;
                    enqueue_row(&tx, "item_prices", *row_id, SyncOp::Update)?;
                }
                None => {
                    tx.execute(
                        "INSERT INTO item_prices (item_id, price_list_id, rate)
                         VALUES (?1, ?2, ?3)",
                        params![item_id, price.price_list_id, rate],
                    )?;
                    let row_id = tx.last_insert_rowid();
                    enqueue_row(&tx, "item_prices", row_id, SyncOp::Insert)?;
                }
            }
        }

        tx.commit()?;
        Ok(())
    }

    fn price_list_named(&self, name: &str) -> Result<Option<PriceList>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, name, is_default, created_at
                   FROM price_lists WHERE name = ?1 COLLATE NOCASE",
                [name],
                price_list_from_row,
            )
            .optional()?)
    }

    fn require_price_list(&self, id: i64) -> Result<PriceList> {
        self.get_price_list(id)?.ok_or_else(|| CoreError::NotFound(format!("price list {id}")))
    }

    // -------------------------------------------------------------------- items

    /// Substring search over item code and description, code first. An empty query
    /// lists the catalogue so the UI can show something before the operator types.
    pub fn search_item(&self, query: &str) -> Result<Vec<Item>> {
        let pattern = format!("%{}%", query.trim());
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS}
                   FROM items
                  WHERE custom = 0
                    AND (item_code LIKE ?1 COLLATE NOCASE
                      OR description LIKE ?1 COLLATE NOCASE)
                  ORDER BY item_code
                  LIMIT 50"
        ))?;
        let rows = stmt.query_map([pattern], item_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// [`Db::search_item`] with every rate already resolved for one price list.
    ///
    /// The picker shows these rather than bare items, so the number a cashier reads off
    /// the list is the number that will be billed. Showing the base rate and then billing
    /// a different one is how a counter loses an argument with a customer.
    pub fn search_item_priced(&self, query: &str, price_list_id: i64) -> Result<Vec<PricedItem>> {
        self.search_item(query)?
            .into_iter()
            .map(|item| {
                let resolved = self.resolve_rate(item.id, price_list_id)?;
                Ok(PricedItem {
                    item,
                    rate: resolved.rate,
                    from_price_list: resolved.from_price_list,
                })
            })
            .collect()
    }

    /// Inserts an item, or updates the existing one with that item code.
    pub fn upsert_item(&mut self, new: &NewItem) -> Result<Item> {
        let code = new.item_code.trim().to_string();
        if code.is_empty() {
            return Err(CoreError::Invalid("item_code is required".into()));
        }

        // A one-off item is never counted, whatever the caller passed: it exists for one
        // bill and will never be restocked, so tracking it would strand an item at −1
        // that no purchase is ever going to bring back up.
        let tracked = new.is_stock_tracked && !new.custom;

        let existing: Option<(i64, Option<f64>)> = self
            .conn
            .query_row("SELECT id, stock_quantity FROM items WHERE item_code = ?1", [&code], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;

        // Opting an item into tracking has to leave it holding a number, or it is tracked
        // and uncountable at once. Zero is the honest starting point — the shop has not
        // told us what is on the shelf yet, and a purchase or an adjustment is how they
        // do.
        //
        // Turning tracking *off* does not clear the count, and that is the important half.
        // A quantity only ever moves through `apply_stock_movement`, which writes a
        // movement explaining it; erasing one here would break that on a toggle, leave the
        // history saying 12 while the item said nothing, and lose a real count to a
        // mis-click. The flag decides whether anyone reads the number, not whether it
        // exists — `Item::tracks_stock` gates every path that does.
        let existing_qty = existing.as_ref().and_then(|(_, qty)| *qty);
        let stock_quantity = match (tracked, existing_qty) {
            (true, None) => Some(0.0),
            (_, qty) => qty,
        };

        // Stored as passed, except on a one-off item, which can never be tracked and so can
        // never fire a reorder point. Everywhere that reads a threshold — `is_low_stock`
        // and the low-stock query — already requires the item to be tracked, so one left
        // on an untracked item is inert rather than wrong, and keeping it means turning
        // tracking off and on again does not lose the setting.
        let low_stock_threshold = if new.custom { None } else { new.low_stock_threshold };

        // A blank box means "no barcode", not an empty one: the unique index treats every
        // NULL as distinct, and every item with `''` as the same.
        let barcode = new.barcode.as_ref().map(|b| b.trim()).filter(|b| !b.is_empty());

        // The back office's rule exactly, so an item saved here is never one it refuses.
        let hsn_sac = gst::normalise_hsn_sac(new.hsn_sac.as_deref())?;

        // Checked here so the message can name the item somebody has to go and look at.
        // The unique index would refuse this anyway, but it would refuse it as
        // "UNIQUE constraint failed: items.barcode", which tells a shopkeeper nothing
        // about which shelf the other one is on.
        if let Some(code_text) = barcode {
            let clash: Option<String> = self
                .conn
                .query_row(
                    "SELECT item_code FROM items
                      WHERE barcode = ?1 AND item_code <> ?2",
                    params![code_text, code],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(other) = clash {
                return Err(CoreError::Invalid(format!(
                    "barcode {code_text} is already on {other}"
                )));
            }
        }

        let tx = self.conn.transaction()?;

        let (id, op) = match existing {
            Some((id, _)) => {
                tx.execute(
                    "UPDATE items SET description = ?1, rate = ?2, tax_rate = ?3, uom = ?4,
                                     custom = ?5, is_stock_tracked = ?6, stock_quantity = ?7,
                                     low_stock_threshold = ?8, barcode = ?9, hsn_sac = ?10
                      WHERE id = ?11",
                    params![
                        new.description,
                        new.rate,
                        new.tax_rate,
                        new.uom,
                        new.custom,
                        tracked,
                        stock_quantity,
                        low_stock_threshold,
                        barcode,
                        hsn_sac,
                        id,
                    ],
                )?;
                (id, SyncOp::Update)
            }
            None => {
                tx.execute(
                    "INSERT INTO items (item_code, description, rate, tax_rate, uom, custom,
                                        is_stock_tracked, stock_quantity, low_stock_threshold,
                                        barcode, hsn_sac)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    params![
                        code,
                        new.description,
                        new.rate,
                        new.tax_rate,
                        new.uom,
                        new.custom,
                        tracked,
                        stock_quantity,
                        low_stock_threshold,
                        barcode,
                        hsn_sac,
                    ],
                )?;
                (tx.last_insert_rowid(), SyncOp::Insert)
            }
        };

        let item = Item {
            id,
            item_code: code,
            description: new.description.clone(),
            rate: new.rate,
            tax_rate: new.tax_rate,
            uom: new.uom.clone(),
            custom: new.custom,
            is_stock_tracked: tracked,
            stock_quantity,
            low_stock_threshold,
            barcode: barcode.map(|b| b.to_string()),
            hsn_sac,
        };
        enqueue(&tx, "items", item.id, op, &item)?;
        tx.commit()?;
        Ok(item)
    }

    /// The whole catalogue, or the part of it matching `text`.
    ///
    /// Separate from [`Db::search_item`], which feeds the billing screen's picker and is
    /// deliberately capped at 50: this one is the Inventory pane's list, where a shop with
    /// 900 items expects to see 900 items.
    pub fn list_items(&self, filter: &ItemFilter) -> Result<Vec<Item>> {
        let text = filter.text.as_deref().unwrap_or("").trim().to_string();
        let pattern = format!("%{text}%");
        let limit = filter.limit.unwrap_or(1000) as i64;

        // The low-stock view is the same list with one more condition rather than a
        // second query: a shop that filters to "what must I reorder" still expects the
        // search box beside it to work.
        let low_stock = if filter.low_stock_only {
            "AND is_stock_tracked = 1
             AND low_stock_threshold IS NOT NULL
             AND COALESCE(stock_quantity, 0) <= low_stock_threshold"
        } else {
            ""
        };

        // Worst first when reordering — the empty shelf is the one to act on — and by
        // code otherwise, where the list is something to look things up in.
        let order = if filter.low_stock_only {
            "ORDER BY COALESCE(stock_quantity, 0) - low_stock_threshold, item_code"
        } else {
            "ORDER BY item_code"
        };

        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ITEM_COLUMNS}
               FROM items
              WHERE custom = 0
                AND (?1 = ''
                  OR item_code LIKE ?2 COLLATE NOCASE
                  OR description LIKE ?2 COLLATE NOCASE)
                {low_stock}
              {order}
              LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![text, pattern, limit], item_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// How many tracked items are at or below their reorder point.
    ///
    /// Its own query rather than `list_items(low_stock).len()`: this one runs on every
    /// screen to feed the sidebar badge, and it should not be dragging nine hundred rows
    /// across to count them.
    pub fn count_low_stock(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*)
               FROM items
              WHERE custom = 0
                AND is_stock_tracked = 1
                AND low_stock_threshold IS NOT NULL
                AND COALESCE(stock_quantity, 0) <= low_stock_threshold",
            [],
            |row| row.get(0),
        )?)
    }

    /// How many items the catalogue holds, ignoring any filter.
    pub fn count_items(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM items WHERE custom = 0", [], |row| row.get(0))?)
    }

    /// Creates a one-off item for a single bill, outside the catalogue.
    ///
    /// The code is generated rather than asked for: a cashier mid-sale should type a
    /// description and a price, not invent a SKU, and a made-up code would collide with
    /// the real series sooner or later.
    pub fn create_custom_item(
        &mut self,
        description: &str,
        rate: f64,
        tax_rate: f64,
        uom: &str,
    ) -> Result<Item> {
        let description = description.trim();
        if description.is_empty() {
            return Err(CoreError::Invalid("a description is required".into()));
        }
        if !rate.is_finite() || rate < 0.0 {
            return Err(CoreError::Invalid("rate must be a number, and cannot be negative".into()));
        }
        if !tax_rate.is_finite() || !(0.0..=100.0).contains(&tax_rate) {
            return Err(CoreError::Invalid("tax rate must be between 0 and 100".into()));
        }

        let uom = uom.trim();
        let code = format!("ONE-OFF-{}", uuid::Uuid::new_v4().simple());

        self.upsert_item(&NewItem {
            item_code: code,
            description: description.to_string(),
            rate: crate::gst::round_money(rate),
            tax_rate,
            uom: if uom.is_empty() { "NOS".to_string() } else { uom.to_string() },
            custom: true,
            is_stock_tracked: false,
            low_stock_threshold: None,
            // A one-off is typed at the counter for one bill. There is nothing printed
            // on it to scan.
            barcode: None,
            hsn_sac: None,
        })
    }

    /// Removes the demo catalogue a fresh install ships with.
    ///
    /// Only rows that are **still untouched**: a seeded item that has been billed, or
    /// credited, or a seeded customer with an invoice against them, stays exactly where it
    /// is. Deleting those would orphan real records, and an invoice that cannot name what
    /// it sold is not a smaller problem than a cluttered price list.
    ///
    /// Identified by the seed's own list rather than by a flag, so an item a shop happens
    /// to have created with the same code as a demo row — having typed it in themselves —
    /// is left alone only if they have used it. That is the safe direction to be wrong in.
    pub fn clear_demo_data(&mut self) -> Result<DemoDataCleared> {
        let demo_items: Vec<String> =
            crate::seed::demo_items().into_iter().map(|i| i.item_code).collect();
        let demo_mobiles: Vec<String> =
            crate::seed::demo_customers().into_iter().map(|c| c.mobile).collect();

        // Every removal goes through `delete_catalogue_row`, which is what makes this
        // clear STICK across nodes.
        //
        // It used to be a handful of raw DELETEs, with a comment explaining that nothing
        // needed queueing because sample content was never real business data the back
        // office had been told about. That was true of the one-way protocol and is not
        // true now. `seed` writes these rows through `upsert_item` and `create_customer`
        // like any other, so they are queued and pushed like any other — and because
        // items and customers are matched on their natural keys, one node's demo
        // 'Sri Balaji Traders' and another's are the same record. Clearing one side
        // without a tombstone leaves the other side holding it, and the next pull brings
        // it straight back with nobody able to work out why.
        //
        // Going through the shared path also means the rule about what may go is the
        // same rule used everywhere else. The hand-written guards here checked invoice
        // and credit-note lines but not stock movements, so a demo item somebody had
        // counted could be deleted out from under its own adjustment. And an item's
        // prices now leave with it instead of being orphaned.
        //
        // The cost is that this is no longer one transaction: each row's own deletion is
        // atomic, but a crash halfway leaves some demo rows behind. That is a clear that
        // can simply be run again, which is a better trade than a clear that silently
        // undoes itself on the next sync.
        let mut cleared = DemoDataCleared {
            items_removed: 0,
            items_kept: 0,
            customers_removed: 0,
            customers_kept: 0,
        };

        for code in &demo_items {
            let found: Option<i64> = self
                .conn
                .query_row("SELECT id FROM items WHERE item_code = ?1", [code], |r| r.get(0))
                .optional()?;
            let Some(id) = found else { continue };
            match self.delete_catalogue_row("items", id, Some("demo data cleared")) {
                Ok(()) => cleared.items_removed += 1,
                // Refused because the ledger points at it. That is "kept", not an error:
                // anything already billed stays, which is the promise the screen makes.
                Err(CoreError::Invalid(_)) => cleared.items_kept += 1,
                Err(other) => return Err(other),
            }
        }

        for mobile in &demo_mobiles {
            let found: Option<i64> = self
                .conn
                .query_row("SELECT id FROM customers WHERE mobile = ?1", [mobile], |r| r.get(0))
                .optional()?;
            let Some(id) = found else { continue };
            match self.delete_catalogue_row("customers", id, Some("demo data cleared")) {
                Ok(()) => cleared.customers_removed += 1,
                Err(CoreError::Invalid(_)) => cleared.customers_kept += 1,
                Err(other) => return Err(other),
            }
        }

        Ok(cleared)
    }

    pub fn get_item(&self, id: i64) -> Result<Option<Item>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {ITEM_COLUMNS} FROM items WHERE id = ?1"),
                [id],
                item_from_row,
            )
            .optional()?)
    }

    // ----------------------------------------------------------------- invoices

    /// Creates an invoice and its lines in one transaction: allocates the next number in
    /// the financial year, prices each line off the item master unless overridden, splits
    /// GST against the customer's place of supply, and queues a `sync_queue` row for the
    /// invoice and for every line.
    pub fn create_invoice(&mut self, new: &NewInvoice) -> Result<Invoice> {
        self.create_invoice_with_terms(new, &InvoiceTerms::default())
    }

    /// [`Db::create_invoice`] with the web's header fields: payment terms as a due date,
    /// the buyer's reference, notes and reverse charge. Checked as the web checks them: a
    /// due date is a real date not before the invoice's, a reference is at most 80
    /// characters and notes at most 2,000. Blank text is stored as nothing.
    pub fn create_invoice_with_terms(
        &mut self,
        new: &NewInvoice,
        terms: &InvoiceTerms,
    ) -> Result<Invoice> {
        let customer = self
            .get_customer(new.customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {}", new.customer_id)))?;

        let date = match &new.date {
            Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {d}")))?,
            None => Local::now().date_naive(),
        };

        // Which prices apply, decided here from the stored customer rather than from
        // anything the caller sent: a screen that thinks this buyer is on Retail cannot
        // talk the database into billing them at Retail.
        let price_list = self.price_list_for_customer(customer.id)?;

        for line in &new.lines {
            if !line.qty.is_finite() || line.qty <= 0.0 {
                return Err(CoreError::Invalid(format!("qty must be positive, got {}", line.qty)));
            }
        }

        // Price the lines before opening the transaction. Discounts are applied here, in
        // the order GST requires — line discount, then the line's share of the invoice
        // discount, and only then tax — so nothing downstream has to know the order.
        let mut priced = Vec::with_capacity(new.lines.len());
        for line in &new.lines {
            priced.push(self.price_line(line, price_list.id)?);
        }

        let discounted: Vec<DiscountedLine> = priced.iter().map(|(_, l)| *l).collect();
        let totals = gst::compute_discounted_totals(
            &discounted,
            new.invoice_discount_type,
            new.invoice_discount_value,
            &self.home_state,
            &customer.place_of_supply,
        )?;

        // IMMEDIATE takes the write lock up front, so the number is read and used under
        // the same lock that inserts it. Allocating before the transaction would let two
        // consoles billing at the same moment read the same highest number and collide.
        let terms = clean_terms(terms, date)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let invoice = Self::insert_invoice(
            &tx,
            &customer,
            date,
            &priced,
            &totals,
            new.invoice_discount_type,
            new.invoice_discount_value,
            &new.payment_type,
            new.created_by_user_id,
            &terms,
        )?;
        tx.commit()?;
        Ok(invoice)
    }

    /// The write half of [`Db::create_invoice`]: number it, insert it, write its lines,
    /// move stock, record the payment, queue all of it.
    ///
    /// Split out so converting a quotation can call **this exact function** inside a
    /// transaction that also closes the quotation. A conversion that ran `create_invoice`
    /// and then updated the quote separately would have a window — however small — where
    /// the invoice exists and the quote is still open, which is a quote that can be
    /// converted twice.
    #[allow(clippy::too_many_arguments)]
    fn insert_invoice(
        tx: &Transaction<'_>,
        customer: &Customer,
        date: NaiveDate,
        priced: &[(i64, DiscountedLine)],
        totals: &DiscountedTotals,
        invoice_discount_type: DiscountType,
        invoice_discount_value: f64,
        payment_type: &str,
        created_by_user_id: Option<i64>,
        terms: &InvoiceTerms,
    ) -> Result<Invoice> {
        let fy = financial_year(date);
        let tag = series_tag_of(tx)?;
        let invoice_no = next_invoice_no(&tag, fy, highest_invoice_no(tx, &tag, fy)?.as_deref())?;

        // Stamped here rather than left to the column default, which is UTC: `date` is
        // the counter's local day, and a time from a different clock beside it misleads.
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        // What is owed the moment this invoice exists, decided here rather than by a
        // later refresh: a brand-new invoice has no credit notes and at most the one
        // payment below, so the answer is already known — and writing the row complete
        // keeps it to a single `sync_queue` entry instead of an insert chased by an
        // update that corrects it.
        let settled = !is_credit_sale(payment_type);
        let amount_paid = if settled { totals.grand_total } else { 0.0 };
        let amount_due = gst::round_money(totals.grand_total - amount_paid);
        let payment_status =
            if amount_due <= MONEY_EPSILON { PaymentStatus::Paid } else { PaymentStatus::Unpaid };

        tx.execute(
            "INSERT INTO invoices
                 (invoice_no, date, customer_id, pre_discount_subtotal, discount_amount,
                  invoice_discount_type, invoice_discount_value, invoice_discount_amount,
                  subtotal, cgst, sgst, igst,
                  grand_total, payment_type, amount_paid, amount_due, payment_status,
                  sync_status, created_at, created_by_user_id,
                  due_date, reference_no, notes, reverse_charge)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     ?15, ?16, ?17, 'pending', ?18, ?19, ?20, ?21, ?22, ?23)",
            params![
                invoice_no,
                date.to_string(),
                customer.id,
                totals.pre_discount_subtotal,
                totals.discount_amount,
                invoice_discount_type.as_str(),
                invoice_discount_value,
                totals.invoice_discount_amount,
                totals.subtotal,
                totals.cgst,
                totals.sgst,
                totals.igst,
                totals.grand_total,
                payment_type,
                amount_paid,
                amount_due,
                payment_status.as_str(),
                created_at,
                created_by_user_id,
                terms.due_date,
                terms.reference_no,
                terms.notes,
                terms.reverse_charge as i64,
            ],
        )?;
        let invoice_id = tx.last_insert_rowid();

        let invoice = Invoice {
            id: invoice_id,
            invoice_no,
            date: date.to_string(),
            customer_id: customer.id,
            pre_discount_subtotal: totals.pre_discount_subtotal,
            discount_amount: totals.discount_amount,
            invoice_discount_type,
            invoice_discount_value,
            invoice_discount_amount: totals.invoice_discount_amount,
            subtotal: totals.subtotal,
            cgst: totals.cgst,
            sgst: totals.sgst,
            igst: totals.igst,
            grand_total: totals.grand_total,
            payment_type: payment_type.to_string(),
            amount_paid,
            amount_due,
            payment_status,
            sync_status: "pending".to_string(),
            created_at: created_at.clone(),
            created_by_user_id,
            cancelled_at: None,
            cancel_reason: None,
            due_date: terms.due_date.clone(),
            reference_no: terms.reference_no.clone(),
            notes: terms.notes.clone(),
            reverse_charge: terms.reverse_charge,
        };

        // Queued before its lines, not after. The sync worker sends in queue order, so a
        // line that travels ahead of the invoice it belongs to would arrive at the back
        // office referencing an invoice that is not there yet. Both still land in this one
        // transaction, so nothing about the local write changes.
        enqueue(tx, "invoices", invoice.id, SyncOp::Insert, &invoice)?;

        // The per-line working is written exactly as computed above and never derived
        // again: this is the moment the numbers freeze.
        for ((item_id, line), computed) in priced.iter().zip(&totals.lines) {
            insert_line(tx, invoice_id, *item_id, line, computed)?;

            // Stock comes off the shelf inside the same transaction that bills it. Not
            // afterwards, and not best-effort: if the sale is recorded, the stock moved,
            // and if anything here fails the sale is not recorded either. A counter that
            // can bill something the stock figure never noticed has a stock figure worth
            // nothing.
            //
            // The quantity is allowed to go negative. That is not a bug being tolerated,
            // it is the honest reading — it says the shop sold more than it ever logged
            // receiving, which is a real thing that happens and a number somebody can act
            // on. Clamping at zero would throw that information away and quietly make the
            // books agree with themselves.
            if Self::item_tracks_stock(tx, *item_id)? {
                Self::apply_stock_movement(
                    tx,
                    *item_id,
                    MovementType::Sale,
                    -line.qty,
                    Some(invoice_id),
                    None,
                    &created_at,
                    created_by_user_id,
                )?;
            }
        }

        // A payment type that is not "credit" means the money changed hands at the
        // counter, so a receipt for it exists — and now says so. `payment_type` used to
        // be a label with nothing behind it; this is what turns it into a fact.
        //
        // A zero-total invoice, everything discounted away, gets no payments row: there
        // was nothing to receive, and nothing is owed either.
        if settled && totals.grand_total > MONEY_EPSILON {
            insert_payment(
                tx,
                customer.id,
                Some(invoice_id),
                totals.grand_total,
                payment_type,
                &date.to_string(),
                None,
                &created_at,
                created_by_user_id,
            )?;
        }

        Ok(invoice)
    }

    /// Appends a line to an existing invoice and re-totals it. Both the new line and the
    /// changed invoice are queued.
    pub fn add_line_item(&mut self, invoice_id: i64, line: &NewInvoiceLine) -> Result<InvoiceLine> {
        let invoice = self
            .get_invoice(invoice_id)?
            .ok_or_else(|| CoreError::NotFound(format!("invoice {invoice_id}")))?;
        let customer = self
            .get_customer(invoice.customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {}", invoice.customer_id)))?;

        if !line.qty.is_finite() || line.qty <= 0.0 {
            return Err(CoreError::Invalid(format!("qty must be positive, got {}", line.qty)));
        }

        // The buyer's list, the same one the invoice itself was priced from.
        let price_list = self.price_list_for_customer(customer.id)?;
        let (item_id, billed) = self.price_line(line, price_list.id)?;

        // Every line, not just the new one. An invoice-level discount is apportioned
        // across the lines in proportion to what each contributes, so adding a line moves
        // every other line's share of it — recomputing only the newcomer would leave the
        // rest of the invoice holding shares of a subtotal that no longer exists. Each
        // existing line is rebuilt from what it was billed at, so its own discount and its
        // own rate survive untouched.
        let existing = self.invoice_lines(invoice_id)?;
        let mut all: Vec<DiscountedLine> = existing
            .iter()
            .map(|l| DiscountedLine {
                qty: l.qty,
                rate: l.rate,
                tax_rate: l.tax_rate,
                discount_type: l.discount_type,
                discount_value: l.discount_value,
            })
            .collect();
        all.push(billed);

        let totals = gst::compute_discounted_totals(
            &all,
            invoice.invoice_discount_type,
            invoice.invoice_discount_value,
            &self.home_state,
            &customer.place_of_supply,
        )?;
        let computed = *totals.lines.last().expect("the line just pushed");

        let tx = self.conn.transaction()?;

        // Re-freeze the existing lines at their new shares before the new one lands.
        for (stored, recomputed) in existing.iter().zip(&totals.lines) {
            tx.execute(
                "UPDATE invoice_lines
                    SET invoice_discount_share = ?1, taxable_value = ?2
                  WHERE id = ?3",
                params![recomputed.invoice_discount_share, recomputed.taxable_value, stored.id],
            )?;
            let moved = InvoiceLine {
                invoice_discount_share: recomputed.invoice_discount_share,
                taxable_value: recomputed.taxable_value,
                ..stored.clone()
            };
            enqueue(&tx, "invoice_lines", stored.id, SyncOp::Update, &moved)?;
        }

        let (line_id, hsn_sac) = insert_line(&tx, invoice_id, item_id, &billed, &computed)?;
        tx.execute(
            "UPDATE invoices
                SET pre_discount_subtotal = ?1, discount_amount = ?2,
                    invoice_discount_amount = ?3, subtotal = ?4, cgst = ?5, sgst = ?6,
                    igst = ?7, grand_total = ?8, sync_status = 'pending'
              WHERE id = ?9",
            params![
                totals.pre_discount_subtotal,
                totals.discount_amount,
                totals.invoice_discount_amount,
                totals.subtotal,
                totals.cgst,
                totals.sgst,
                totals.igst,
                totals.grand_total,
                invoice_id
            ],
        )?;

        // A line added to an existing bill sells stock exactly as a line on a new bill
        // does. This path is easy to forget precisely because it is the rare one, and a
        // stock figure that is right on the common path and wrong on the rare one is
        // worse than one that is always wrong: nobody goes looking for the cause.
        if Self::item_tracks_stock(&tx, item_id)? {
            let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
            Self::apply_stock_movement(
                &tx,
                item_id,
                MovementType::Sale,
                -billed.qty,
                Some(invoice_id),
                None,
                &created_at,
                invoice.created_by_user_id,
            )?;
        }

        // The bill grew, so what is owed on it did too — and the refresh is what queues
        // the changed invoice, so the back office gets one update carrying both the new
        // totals and the new balance rather than two that disagree in between.
        Self::refresh_invoice_balance(&tx, invoice_id)?;
        tx.commit()?;

        Ok(InvoiceLine {
            id: line_id,
            invoice_id,
            item_id,
            qty: billed.qty,
            rate: billed.rate,
            tax_rate: billed.tax_rate,
            line_total: computed.line_gross,
            discount_type: billed.discount_type,
            discount_value: billed.discount_value,
            discount_amount: computed.discount_amount,
            invoice_discount_share: computed.invoice_discount_share,
            taxable_value: computed.taxable_value,
            hsn_sac,
        })
    }

    /// Every invoice raised today, newest first. The billing counter's day view.
    pub fn list_todays_invoices(&self) -> Result<Vec<Invoice>> {
        self.list_invoices_for_date(Local::now().date_naive())
    }

    /// Every invoice on a given date, newest first.
    pub fn list_invoices_for_date(&self, date: NaiveDate) -> Result<Vec<Invoice>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {INVOICE_COLUMNS}
               FROM invoices
              WHERE date = ?1
              ORDER BY id DESC"
        ))?;
        let rows = stmt.query_map([date.to_string()], invoice_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The history query. Filters on date range and a substring of the customer name or
    /// invoice number; newest first. An empty filter lists everything.
    pub fn list_invoices(&self, filter: &InvoiceFilter) -> Result<Vec<InvoiceSummary>> {
        // `text` is matched with LIKE, so the wildcards have to be built here. A NULL
        // pattern short-circuits the whole clause rather than matching nothing.
        let pattern = filter
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!("%{t}%"));
        let limit = filter.limit.unwrap_or(500);

        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.invoice_no, i.date, i.customer_id, i.subtotal, i.cgst, i.sgst,
                    i.igst, i.grand_total, i.payment_type, i.sync_status, i.created_at,
                    i.created_by_user_id, i.pre_discount_subtotal, i.discount_amount,
                    i.invoice_discount_type, i.invoice_discount_value,
                    i.invoice_discount_amount, i.amount_paid, i.amount_due,
                    i.payment_status, i.cancelled_at, i.cancel_reason,
                    i.due_date, i.reference_no, i.notes, i.reverse_charge, c.name, c.mobile,
                    (SELECT COUNT(*) FROM invoice_lines l WHERE l.invoice_id = i.id),
                    u.display_name,
                    COALESCE((SELECT SUM(n.grand_total) FROM credit_notes n
                               WHERE n.original_invoice_id = i.id), 0),
                    (SELECT COUNT(*) FROM credit_notes n WHERE n.original_invoice_id = i.id)
               FROM invoices i
               JOIN customers c ON c.id = i.customer_id
               LEFT JOIN users u ON u.id = i.created_by_user_id
              WHERE (:from IS NULL OR i.date >= :from)
                AND (:to   IS NULL OR i.date <= :to)
                AND (:pattern IS NULL
                     OR c.name LIKE :pattern COLLATE NOCASE
                     OR i.invoice_no LIKE :pattern COLLATE NOCASE)
                AND (:credited IS NULL
                     OR (:credited = 'credited' AND EXISTS
                          (SELECT 1 FROM credit_notes n WHERE n.original_invoice_id = i.id))
                     OR (:credited = 'uncredited' AND NOT EXISTS
                          (SELECT 1 FROM credit_notes n WHERE n.original_invoice_id = i.id)))
              ORDER BY i.date DESC, i.id DESC
              LIMIT :limit",
        )?;
        let credited =
            filter.credited.as_deref().filter(|c| matches!(*c, "credited" | "uncredited"));

        let rows = stmt.query_map(
            rusqlite::named_params! {
                ":from": filter.from.as_deref(),
                ":to": filter.to.as_deref(),
                ":pattern": pattern.as_deref(),
                ":credited": credited,
                ":limit": limit,
            },
            |row| {
                Ok(InvoiceSummary {
                    invoice: invoice_from_row(row)?,
                    customer_name: row.get(27)?,
                    customer_mobile: row.get(28)?,
                    line_count: row.get(29)?,
                    created_by: row.get(30)?,
                    credited_total: gst::round_money(row.get(31)?),
                    credit_note_count: row.get(32)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// One saved invoice with its buyer and its lines, ready to display or reprint with
    /// no further lookups. Read-only — nothing here can change a stored invoice.
    pub fn get_invoice_detail(&self, id: i64) -> Result<Option<InvoiceDetail>> {
        let Some(invoice) = self.get_invoice(id)? else {
            return Ok(None);
        };
        let customer = self
            .get_customer(invoice.customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {}", invoice.customer_id)))?;

        let mut stmt = self.conn.prepare(
            "SELECT l.id, l.invoice_id, l.item_id, l.qty, l.rate, l.tax_rate, l.line_total,
                    l.discount_type, l.discount_value, l.discount_amount,
                    l.invoice_discount_share, l.taxable_value, l.hsn_sac,
                    it.item_code, it.description, it.uom, it.custom
               FROM invoice_lines l
               JOIN items it ON it.id = l.item_id
              WHERE l.invoice_id = ?1
              ORDER BY l.id",
        )?;
        let rows = stmt.query_map([id], |row| {
            Ok(InvoiceDetailLine {
                line: line_from_row(row)?,
                item_code: row.get(13)?,
                description: row.get(14)?,
                uom: row.get(15)?,
                custom: row.get::<_, i64>(16)? != 0,
            })
        })?;

        let created_by = match invoice.created_by_user_id {
            Some(user_id) => self.get_user(user_id)?,
            None => None,
        };

        Ok(Some(InvoiceDetail {
            invoice,
            customer,
            lines: rows.collect::<rusqlite::Result<Vec<_>>>()?,
            created_by,
        }))
    }

    pub fn get_invoice(&self, id: i64) -> Result<Option<Invoice>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {INVOICE_COLUMNS} FROM invoices WHERE id = ?1"),
                [id],
                invoice_from_row,
            )
            .optional()?)
    }

    /// The lines of an invoice, in entry order.
    pub fn invoice_lines(&self, invoice_id: i64) -> Result<Vec<InvoiceLine>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, invoice_id, item_id, qty, rate, tax_rate, line_total,
                    discount_type, discount_value, discount_amount, invoice_discount_share,
                    taxable_value, hsn_sac
               FROM invoice_lines
              WHERE invoice_id = ?1
              ORDER BY id",
        )?;
        let rows = stmt.query_map([invoice_id], line_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ------------------------------------------------------------- credit notes

    /// What can still be credited on an invoice, line by line.
    ///
    /// Built from the invoice's own lines less whatever earlier notes already took, so a
    /// line credited twice at half quantity shows nothing left the third time. This is
    /// what the form is drawn from and what [`Db::create_credit_note`] validates against.
    pub fn creditable_lines(&self, invoice_id: i64) -> Result<Vec<CreditableLine>> {
        let mut stmt = self.conn.prepare(
            "SELECT l.id, l.item_id, i.item_code, i.description, l.rate, l.tax_rate, i.uom,
                    l.qty, l.taxable_value,
                    COALESCE((SELECT SUM(c.qty) FROM credit_note_lines c
                               WHERE c.invoice_line_id = l.id), 0)
               FROM invoice_lines l
               JOIN items i ON i.id = l.item_id
              WHERE l.invoice_id = ?1
              ORDER BY l.id",
        )?;
        let rows = stmt.query_map([invoice_id], |row| {
            let billed_qty: f64 = row.get(7)?;
            let taxable_value: f64 = row.get(8)?;
            let credited_qty: f64 = row.get(9)?;
            let rate: f64 = row.get(4)?;
            Ok(CreditableLine {
                invoice_line_id: row.get(0)?,
                item_id: row.get(1)?,
                item_code: row.get(2)?,
                description: row.get(3)?,
                rate,
                // What each unit really cost, discounts included. On an undiscounted line
                // this is the billed rate; on a discounted one it is less, and that is
                // what a return is worth.
                effective_rate: if billed_qty > 0.0 { taxable_value / billed_qty } else { rate },
                tax_rate: row.get(5)?,
                uom: row.get(6)?,
                billed_qty,
                credited_qty,
                creditable_qty: (billed_qty - credited_qty).max(0.0),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Issues a credit note against an invoice.
    ///
    /// The invoice is read, never written. Nothing in this function touches `invoices` or
    /// `invoice_lines`: the original stays exactly as it was billed, because that is what
    /// the customer holds and what a return was filed on. The correction is a separate
    /// linked document that nets against it.
    ///
    /// Totals are recomputed from the credited lines by the same GST code that priced the
    /// invoice — never a proportion of the original. Crediting 3 of 7 units is three units
    /// priced and taxed, not three sevenths of a number, which is how rounding errors get
    /// into a tax return.
    pub fn create_credit_note(&mut self, new: &NewCreditNote) -> Result<CreditNote> {
        let reason = new.reason.trim().to_string();
        if reason.is_empty() {
            return Err(CoreError::Invalid("a reason is required".into()));
        }

        let invoice = self
            .get_invoice(new.original_invoice_id)?
            .ok_or_else(|| CoreError::NotFound(format!("invoice {}", new.original_invoice_id)))?;
        if invoice.cancelled_at.is_some() {
            return Err(CoreError::Invalid(format!(
                "invoice {} was cancelled in the back office, so there is nothing to credit",
                invoice.invoice_no
            )));
        }

        let date = match &new.date {
            Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {d}")))?,
            None => Local::now().date_naive(),
        };

        // What is left to credit, before anything is written.
        let creditable = self.creditable_lines(invoice.id)?;

        let mut priced: Vec<(CreditableLine, f64, TaxableLine)> = Vec::new();
        for line in &new.lines {
            if !line.qty.is_finite() || line.qty <= 0.0 {
                // A zero line is simply not credited; a negative one is a caller trying to
                // *add* to an invoice through the correction path, which is not what this
                // is for.
                if line.qty == 0.0 {
                    continue;
                }
                return Err(CoreError::Invalid(
                    "a credited quantity must be greater than zero".into(),
                ));
            }

            let source = creditable
                .iter()
                .find(|c| c.invoice_line_id == line.invoice_line_id)
                .ok_or_else(|| {
                    CoreError::Invalid(format!(
                        "line {} is not on invoice {}",
                        line.invoice_line_id, invoice.invoice_no
                    ))
                })?;

            // The ceiling is what is left, not what was billed. Two notes of half each
            // must not add up to more than the whole, however they are ordered.
            if line.qty > source.creditable_qty + QTY_EPSILON {
                return Err(CoreError::Invalid(format!(
                    "cannot credit {} of {} — only {} remain uncredited",
                    line.qty, source.item_code, source.creditable_qty
                )));
            }

            // Priced at what it sold for, from the invoice line, not from today's
            // catalogue: a price change after the sale must not change the refund. And at
            // the *effective* rate, so a line sold at a discount is credited at the
            // discounted price — refunding the sticker price would hand back money the
            // customer never paid, and would reverse more tax than was ever charged.
            priced.push((
                source.clone(),
                line.qty,
                TaxableLine {
                    qty: line.qty,
                    rate: source.effective_rate,
                    tax_rate: source.tax_rate,
                },
            ));
        }

        if priced.is_empty() {
            return Err(CoreError::Invalid("nothing to credit".into()));
        }

        // The same split the invoice carried. Deriving it from the invoice rather than
        // recomputing from the customer's state is deliberate: if a customer's place of
        // supply is edited after the sale, the credit must still reverse the tax that was
        // actually charged, not the tax that would be charged today.
        let taxables: Vec<TaxableLine> = priced.iter().map(|(_, _, t)| *t).collect();
        let totals = if invoice.igst > 0.0 {
            gst::compute_totals(&taxables, &self.home_state, INTER_STATE_PLACEHOLDER)
        } else {
            gst::compute_totals(&taxables, &self.home_state, &self.home_state)
        };

        // IMMEDIATE for the same reason invoices use it: the number is read and inserted
        // under one write lock, so two consoles cannot allocate the same one.
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let fy = financial_year(date);
        let tag = series_tag_of(&tx)?;
        let credit_note_no =
            next_credit_note_no(&tag, fy, highest_credit_note_no(&tx, &tag, fy)?.as_deref())?;
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        tx.execute(
            "INSERT INTO credit_notes
                 (credit_note_no, original_invoice_id, date, reason, subtotal, cgst, sgst,
                  igst, grand_total, sync_status, created_at, created_by_user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'pending', ?10, ?11)",
            params![
                credit_note_no,
                invoice.id,
                date.to_string(),
                reason,
                totals.subtotal,
                totals.cgst,
                totals.sgst,
                totals.igst,
                totals.grand_total,
                created_at,
                new.created_by_user_id,
            ],
        )?;
        let credit_note_id = tx.last_insert_rowid();

        let credit_note = CreditNote {
            id: credit_note_id,
            credit_note_no,
            original_invoice_id: invoice.id,
            date: date.to_string(),
            reason,
            subtotal: totals.subtotal,
            cgst: totals.cgst,
            sgst: totals.sgst,
            igst: totals.igst,
            grand_total: totals.grand_total,
            sync_status: "pending".to_string(),
            created_at,
            created_by_user_id: new.created_by_user_id,
        };

        // Queued before its lines, for the same reason invoices are: the worker sends in
        // queue order, and a line must not reach the back office before its parent.
        enqueue(&tx, "credit_notes", credit_note.id, SyncOp::Insert, &credit_note)?;

        for (source, qty, taxable) in &priced {
            let line_total = gst::round_money(qty * taxable.rate);
            tx.execute(
                "INSERT INTO credit_note_lines
                     (credit_note_id, invoice_line_id, item_id, qty, rate, tax_rate, line_total)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    credit_note_id,
                    source.invoice_line_id,
                    source.item_id,
                    qty,
                    taxable.rate,
                    taxable.tax_rate,
                    line_total,
                ],
            )?;
            let line = CreditNoteLine {
                id: tx.last_insert_rowid(),
                credit_note_id,
                invoice_line_id: source.invoice_line_id,
                item_id: source.item_id,
                qty: *qty,
                rate: taxable.rate,
                tax_rate: taxable.tax_rate,
                line_total,
            };
            enqueue(&tx, "credit_note_lines", line.id, SyncOp::Insert, &line)?;
        }

        // Returned goods go back on the shelf, as part of issuing the note rather than as
        // a step somebody has to remember afterwards. A credit note is the shop saying
        // these came back; needing a second manual action to say so again is how stock
        // drifts upward-wrong on every return nobody got round to.
        //
        // Not every credit note is a return — some correct a price — but the quantity
        // credited is the quantity the customer is no longer being charged for, and this
        // is the one signal there is. An owner who credited a price error and does not
        // want the stock back corrects it with an adjustment, which says so in the
        // history; the alternative is stock that silently never comes back.
        for (source, qty, _) in &priced {
            if Self::item_tracks_stock(&tx, source.item_id)? {
                Self::apply_stock_movement(
                    &tx,
                    source.item_id,
                    MovementType::CreditReturn,
                    *qty,
                    Some(credit_note_id),
                    None,
                    &credit_note.created_at,
                    new.created_by_user_id,
                )?;
            }
        }

        // A credit note reduces what is owed exactly as a payment does — it is not money
        // received, it is a bill that should have been smaller — so the invoice's balance
        // is rewritten through the same one function.
        Self::refresh_invoice_balance(&tx, invoice.id)?;

        tx.commit()?;
        Ok(credit_note)
    }

    /// Every credit note against an invoice, oldest first, with its lines.
    pub fn credit_notes_for_invoice(&self, invoice_id: i64) -> Result<Vec<CreditNoteDetail>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, credit_note_no, original_invoice_id, date, reason, subtotal, cgst,
                    sgst, igst, grand_total, sync_status, created_at, created_by_user_id
               FROM credit_notes
              WHERE original_invoice_id = ?1
              ORDER BY id",
        )?;
        let notes = stmt
            .query_map([invoice_id], credit_note_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut out = Vec::with_capacity(notes.len());
        for note in notes {
            let created_by = match note.created_by_user_id {
                Some(id) => self.get_user(id)?,
                None => None,
            };
            out.push(CreditNoteDetail {
                lines: self.credit_note_lines(note.id)?,
                created_by,
                credit_note: note,
            });
        }
        Ok(out)
    }

    /// One credit note's lines.
    pub fn credit_note_lines(&self, credit_note_id: i64) -> Result<Vec<CreditNoteLine>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, credit_note_id, invoice_line_id, item_id, qty, rate, tax_rate,
                    line_total
               FROM credit_note_lines
              WHERE credit_note_id = ?1
              ORDER BY id",
        )?;
        let rows = stmt.query_map([credit_note_id], |row| {
            Ok(CreditNoteLine {
                id: row.get(0)?,
                credit_note_id: row.get(1)?,
                invoice_line_id: row.get(2)?,
                item_id: row.get(3)?,
                qty: row.get(4)?,
                rate: row.get(5)?,
                tax_rate: row.get(6)?,
                line_total: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// What an invoice comes to once its credit notes are taken off.
    pub fn invoice_net(&self, invoice_id: i64) -> Result<InvoiceNet> {
        let invoice = self
            .get_invoice(invoice_id)?
            .ok_or_else(|| CoreError::NotFound(format!("invoice {invoice_id}")))?;

        let (note_count, credited_total, credited_subtotal, credited_tax) = self.conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(grand_total), 0),
                    COALESCE(SUM(subtotal), 0),
                    COALESCE(SUM(cgst + sgst + igst), 0)
               FROM credit_notes
              WHERE original_invoice_id = ?1",
            [invoice_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;

        Ok(InvoiceNet {
            credited_total: gst::round_money(credited_total),
            credited_subtotal: gst::round_money(credited_subtotal),
            credited_tax: gst::round_money(credited_tax),
            net_total: gst::round_money(invoice.grand_total - credited_total),
            note_count,
        })
    }

    // -------------------------------------------------------------- the ledger

    /// Rewrites one invoice's `amount_paid`, `amount_due` and `payment_status` from the
    /// rows that decide them.
    ///
    /// **Every write that can move a balance ends here**, inside the same transaction:
    /// recording a payment, deleting one, issuing a credit note. Three columns that could
    /// disagree with each other are three columns that eventually will, so nothing sets
    /// any of them directly.
    ///
    /// A credit note reduces what is owed exactly as a payment does, but is counted
    /// separately: it is not money received, it is a bill that should have been smaller.
    fn refresh_invoice_balance(tx: &Transaction<'_>, invoice_id: i64) -> Result<()> {
        let (grand_total, paid, credited): (f64, f64, f64) = tx.query_row(
            "SELECT i.grand_total,
                    COALESCE((SELECT SUM(p.amount) FROM payments p
                               WHERE p.invoice_id = i.id), 0),
                    COALESCE((SELECT SUM(c.grand_total) FROM credit_notes c
                               WHERE c.original_invoice_id = i.id), 0)
               FROM invoices i
              WHERE i.id = ?1",
            [invoice_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        let amount_paid = gst::round_money(paid);
        // Never negative: an over-credited invoice owes nothing, it does not owe a
        // negative amount. Money genuinely over-collected lives on the account as a
        // credit, not as a negative balance hidden on one bill.
        let amount_due = gst::round_money((grand_total - amount_paid - credited).max(0.0));
        // A bill the back office cancelled is owed by nobody.
        let cancelled: bool = tx.query_row(
            "SELECT cancelled_at IS NOT NULL FROM invoices WHERE id = ?1",
            [invoice_id],
            |row| row.get(0),
        )?;
        let amount_due = if cancelled { 0.0 } else { amount_due };

        let status = if amount_due <= MONEY_EPSILON {
            PaymentStatus::Paid
        } else if amount_paid > MONEY_EPSILON || credited > MONEY_EPSILON {
            PaymentStatus::PartiallyPaid
        } else {
            PaymentStatus::Unpaid
        };

        tx.execute(
            "UPDATE invoices SET amount_paid = ?1, amount_due = ?2, payment_status = ?3
              WHERE id = ?4",
            params![amount_paid, amount_due, status.as_str(), invoice_id],
        )?;

        // The back office prices from the same figures, so it needs the new balance.
        if let Some(invoice) = invoice_by_id(tx, invoice_id)? {
            enqueue(tx, "invoices", invoice_id, SyncOp::Update, &invoice)?;
        }
        Ok(())
    }

    /// What a customer owes: everything still due on their invoices, less anything they
    /// have paid against the account rather than against one bill.
    ///
    /// Negative means the shop is holding their money — which is a real state after an
    /// overpayment, and better shown than clamped away.
    pub fn customer_balance(&self, customer_id: i64) -> Result<f64> {
        let (due, on_account): (f64, f64) = self.conn.query_row(
            "SELECT COALESCE((SELECT SUM(amount_due) FROM invoices
                               WHERE customer_id = ?1), 0),
                    COALESCE((SELECT SUM(amount) FROM payments
                               WHERE customer_id = ?1 AND invoice_id IS NULL), 0)",
            [customer_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(gst::round_money(due - on_account))
    }

    /// Records money received.
    ///
    /// A payment aimed at an invoice that is larger than that invoice still owes becomes
    /// **two rows**: one settling the bill and one left on the account. The alternative —
    /// refusing it, or quietly keeping the difference — would either send a customer away
    /// holding cash the shop would not take, or lose money somebody handed over. Two rows
    /// because each one then means exactly one thing, and the ledger shows both.
    pub fn record_payment(&mut self, new: &NewPayment) -> Result<RecordedPayment> {
        let customer = self
            .get_customer(new.customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {}", new.customer_id)))?;

        if !new.amount.is_finite() || new.amount <= 0.0 {
            return Err(CoreError::Invalid("a payment must be more than zero".into()));
        }
        let method = new.payment_method.trim().to_string();
        if method.is_empty() {
            return Err(CoreError::Invalid("a payment needs a method".into()));
        }

        let date = match &new.date {
            Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {d}")))?,
            None => Local::now().date_naive(),
        };
        let notes = new.notes.as_ref().map(|n| n.trim()).filter(|n| !n.is_empty());

        // How much of it the named invoice can absorb, decided before anything is written.
        let (invoice_id, to_invoice) = match new.invoice_id {
            None => (None, 0.0),
            Some(id) => {
                let invoice = self
                    .get_invoice(id)?
                    .ok_or_else(|| CoreError::NotFound(format!("invoice {id}")))?;
                if invoice.cancelled_at.is_some() {
                    return Err(CoreError::Invalid(format!(
                        "invoice {} was cancelled in the back office and is not owed",
                        invoice.invoice_no
                    )));
                }
                if invoice.customer_id != customer.id {
                    return Err(CoreError::Invalid(format!(
                        "invoice {} was billed to someone else",
                        invoice.invoice_no
                    )));
                }
                (Some(id), new.amount.min(invoice.amount_due).max(0.0))
            }
        };
        let to_invoice = gst::round_money(to_invoice);
        let to_account = gst::round_money(new.amount - to_invoice);

        let amount = gst::round_money(new.amount);
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let tx = self.conn.transaction()?;

        let mut applied = None;
        if to_invoice > 0.0 {
            applied = Some(insert_payment(
                &tx,
                customer.id,
                invoice_id,
                to_invoice,
                &method,
                &date.to_string(),
                notes,
                &created_at,
                new.created_by_user_id,
            )?);
        }

        // The remainder, or the whole thing when no invoice was named.
        let mut on_account = None;
        if to_account > 0.0 {
            on_account = Some(insert_payment(
                &tx,
                customer.id,
                None,
                to_account,
                &method,
                &date.to_string(),
                notes,
                &created_at,
                new.created_by_user_id,
            )?);
        }

        if let Some(id) = invoice_id {
            Self::refresh_invoice_balance(&tx, id)?;
        }
        tx.commit()?;

        let _ = amount;
        Ok(RecordedPayment { applied, on_account, balance: self.customer_balance(customer.id)? })
    }

    /// Every payment a customer has made, oldest first.
    pub fn payments_for_customer(&self, customer_id: i64) -> Result<Vec<Payment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, customer_id, invoice_id, amount, payment_method, date, notes,
                    sync_status, created_at, created_by_user_id
               FROM payments
              WHERE customer_id = ?1
              ORDER BY date, id",
        )?;
        let rows = stmt.query_map([customer_id], payment_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The payments allocated to one invoice, oldest first.
    pub fn payments_for_invoice(&self, invoice_id: i64) -> Result<Vec<Payment>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, customer_id, invoice_id, amount, payment_method, date, notes,
                    sync_status, created_at, created_by_user_id
               FROM payments
              WHERE invoice_id = ?1
              ORDER BY date, id",
        )?;
        let rows = stmt.query_map([invoice_id], payment_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Invoices with something still owing, oldest first — what a payment can be put
    /// against.
    pub fn open_invoices(&self, customer_id: i64) -> Result<Vec<Invoice>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {INVOICE_COLUMNS}
               FROM invoices
              WHERE customer_id = ?1 AND amount_due > 0
              ORDER BY date, id"
        ))?;
        let rows = stmt.query_map([customer_id], invoice_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// A customer's passbook: invoices, payments and credit notes in date order with the
    /// balance after each.
    ///
    /// The running balance is built here rather than in SQL because the three kinds live
    /// in three tables and the order matters more than the query does. Entries on the
    /// same date are ordered invoice, then credit note, then payment — what was billed
    /// before what came off it — so a bill settled the day it was raised reads the way it
    /// happened rather than showing a payment against a balance that does not exist yet.
    pub fn customer_ledger(&self, customer_id: i64) -> Result<CustomerLedger> {
        let customer = self
            .get_customer(customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {customer_id}")))?;

        let mut rows: Vec<(String, u8, LedgerEntry)> = Vec::new();
        let mut billed_total = 0.0;
        let mut paid_total = 0.0;
        let mut credited_total = 0.0;

        for invoice in self.invoices_for_customer(customer_id)? {
            billed_total += invoice.grand_total;
            rows.push((
                invoice.date.clone(),
                0,
                LedgerEntry {
                    kind: LedgerEntryKind::Invoice,
                    id: invoice.id,
                    date: invoice.date.clone(),
                    reference: invoice.invoice_no.clone(),
                    description: format!("Invoice · {}", invoice.payment_type),
                    change: invoice.grand_total,
                    balance: 0.0,
                },
            ));
        }

        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.credit_note_no, c.date, c.grand_total, c.reason, i.invoice_no
               FROM credit_notes c
               JOIN invoices i ON i.id = c.original_invoice_id
              WHERE i.customer_id = ?1
              ORDER BY c.date, c.id",
        )?;
        let notes = stmt.query_map([customer_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, f64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })?;
        for note in notes {
            let (id, no, date, total, reason, invoice_no) = note?;
            credited_total += total;
            rows.push((
                date.clone(),
                1,
                LedgerEntry {
                    kind: LedgerEntryKind::CreditNote,
                    id,
                    date,
                    reference: no,
                    description: format!("Credit note against {invoice_no} · {reason}"),
                    change: -total,
                    balance: 0.0,
                },
            ));
        }

        for payment in self.payments_for_customer(customer_id)? {
            paid_total += payment.amount;
            let against = match payment.invoice_id {
                Some(id) => self
                    .get_invoice(id)?
                    .map(|i| format!("against {}", i.invoice_no))
                    .unwrap_or_else(|| "against an invoice".to_string()),
                None => "on account".to_string(),
            };
            rows.push((
                payment.date.clone(),
                2,
                LedgerEntry {
                    kind: LedgerEntryKind::Payment,
                    id: payment.id,
                    date: payment.date.clone(),
                    reference: payment.payment_method.clone(),
                    description: match &payment.notes {
                        Some(note) => format!("Payment {against} · {note}"),
                        None => format!("Payment {against}"),
                    },
                    change: -payment.amount,
                    balance: 0.0,
                },
            ));
        }

        rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.id.cmp(&b.2.id)));

        let mut balance = 0.0;
        let entries: Vec<LedgerEntry> = rows
            .into_iter()
            .map(|(_, _, mut entry)| {
                balance = gst::round_money(balance + entry.change);
                entry.balance = balance;
                entry
            })
            .collect();

        Ok(CustomerLedger {
            balance: self.customer_balance(customer_id)?,
            billed_total: gst::round_money(billed_total),
            paid_total: gst::round_money(paid_total),
            credited_total: gst::round_money(credited_total),
            entries,
            open_invoices: self.open_invoices(customer_id)?,
            customer,
        })
    }

    /// Every invoice billed to one customer, oldest first.
    pub fn invoices_for_customer(&self, customer_id: i64) -> Result<Vec<Invoice>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {INVOICE_COLUMNS}
               FROM invoices
              WHERE customer_id = ?1
              ORDER BY date, id"
        ))?;
        let rows = stmt.query_map([customer_id], invoice_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The Customers list: everyone, with what they owe.
    ///
    /// The outstanding figure is the same one [`Db::customer_balance`] computes, worked
    /// out in SQL here so a shop with two thousand customers does not do two thousand
    /// round trips to sort by it.
    pub fn list_customers(&self, filter: &CustomerFilter) -> Result<Vec<CustomerSummary>> {
        let text = filter.text.as_deref().unwrap_or("").trim().to_string();
        let pattern = format!("%{text}%");
        let limit = filter.limit.unwrap_or(1000) as i64;

        let order = match filter.sort {
            CustomerSort::Name => "c.name COLLATE NOCASE",
            CustomerSort::OutstandingDesc => "outstanding DESC, c.name COLLATE NOCASE",
            CustomerSort::OutstandingAsc => "outstanding ASC, c.name COLLATE NOCASE",
        };

        let sql = format!(
            "SELECT c.id, c.name, c.gstin, c.place_of_supply, c.mobile, c.price_list_id,
                    c.credit_limit,
                    ROUND(COALESCE((SELECT SUM(i.amount_due) FROM invoices i
                                     WHERE i.customer_id = c.id), 0)
                        - COALESCE((SELECT SUM(p.amount) FROM payments p
                                     WHERE p.customer_id = c.id
                                       AND p.invoice_id IS NULL), 0), 2) AS outstanding,
                    (SELECT COUNT(*) FROM invoices i WHERE i.customer_id = c.id),
                    (SELECT MAX(i.date) FROM invoices i WHERE i.customer_id = c.id),
                    c.address AS address
               FROM customers c
              WHERE (?1 = ''
                     OR c.name LIKE ?2 COLLATE NOCASE
                     OR c.gstin LIKE ?2 COLLATE NOCASE
                     OR c.mobile LIKE ?2)
                AND (?3 = 0 OR outstanding > 0)
              ORDER BY {order}
              LIMIT ?4"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows =
            stmt.query_map(params![text, pattern, filter.owing_only as i64, limit], |row| {
                Ok(CustomerSummary {
                    customer: customer_from_row(row)?,
                    outstanding: row.get(7)?,
                    invoice_count: row.get(8)?,
                    last_billed: row.get(9)?,
                })
            })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Sets a customer's credit limit, or clears it with `None`.
    pub fn set_credit_limit(&mut self, customer_id: i64, limit: Option<f64>) -> Result<Customer> {
        if let Some(limit) = limit {
            if !limit.is_finite() || limit < 0.0 {
                return Err(CoreError::Invalid("a credit limit cannot be negative".into()));
            }
        }
        let customer = self
            .get_customer(customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {customer_id}")))?;

        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE customers SET credit_limit = ?1 WHERE id = ?2",
            params![limit, customer_id],
        )?;
        let updated = Customer { credit_limit: limit, ..customer };
        enqueue(&tx, "customers", updated.id, SyncOp::Update, &updated)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Whether a credit sale of `amount` fits inside this customer's limit.
    ///
    /// No limit set means no limit — see [`Customer::credit_limit`]. A shop that has
    /// never configured one should not find every credit sale blocked.
    pub fn check_credit_limit(&self, customer_id: i64, amount: f64) -> Result<CreditCheck> {
        let customer = self
            .get_customer(customer_id)?
            .ok_or_else(|| CoreError::NotFound(format!("customer {customer_id}")))?;
        let balance = self.customer_balance(customer_id)?;

        Ok(CreditCheck {
            balance,
            amount: gst::round_money(amount),
            credit_limit: customer.credit_limit,
            over_limit: match customer.credit_limit {
                Some(limit) => balance + amount > limit + MONEY_EPSILON,
                None => false,
            },
        })
    }

    // ---------------------------------------------------------------- quotations

    /// Prices a document the way an invoice is priced, with or without a customer.
    ///
    /// The one place that resolves "which price list, which state" and runs the discount
    /// and GST pipeline. [`Db::create_invoice`] and the quotation writers both go through
    /// it, so a quote's arithmetic is not merely *intended* to match a bill's — it is the
    /// same code, and cannot drift.
    fn price_document(
        &self,
        customer: Option<&Customer>,
        fallback_place_of_supply: &str,
        lines: &[NewInvoiceLine],
        invoice_discount_type: DiscountType,
        invoice_discount_value: f64,
    ) -> Result<(Vec<(i64, DiscountedLine)>, DiscountedTotals)> {
        // Decided from the stored customer, never from anything the caller sent: a screen
        // that thinks this buyer is on Retail cannot talk the database into Retail.
        let price_list_id = match customer {
            Some(c) => self.price_list_for_customer(c.id)?.id,
            None => self.default_price_list()?.id,
        };
        let place_of_supply = match customer {
            Some(c) => c.place_of_supply.as_str(),
            None => fallback_place_of_supply,
        };

        let mut priced = Vec::with_capacity(lines.len());
        for line in lines {
            priced.push(self.price_line(line, price_list_id)?);
        }

        let discounted: Vec<DiscountedLine> = priced.iter().map(|(_, l)| *l).collect();
        let totals = gst::compute_discounted_totals(
            &discounted,
            invoice_discount_type,
            invoice_discount_value,
            &self.home_state,
            place_of_supply,
        )?;
        Ok((priced, totals))
    }

    /// Saves a new quotation in `draft`.
    ///
    /// Nothing here moves stock and nothing here touches the customer's balance. A quote
    /// is an offer: it does not reserve goods and does not put anybody in debt. Both of
    /// those begin at [`Db::convert_quotation`], and only there.
    pub fn create_quotation(&mut self, new: &NewQuotation) -> Result<QuotationDetail> {
        let (customer, date, valid_until, priced, totals) = self.prepare_quotation(new)?;

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let fy = financial_year(date);
        let tag = series_tag_of(&tx)?;
        let quote_no = next_quote_no(&tag, fy, highest_quote_no(&tx, &tag, fy)?.as_deref())?;
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        tx.execute(
            "INSERT INTO quotations
                 (quote_no, date, valid_until, customer_id, status,
                  pre_discount_subtotal, discount_amount, invoice_discount_type,
                  invoice_discount_value, invoice_discount_amount, subtotal,
                  cgst, sgst, igst, grand_total, notes, sync_status, created_at,
                  updated_at, created_by_user_id)
             VALUES (?1, ?2, ?3, ?4, 'draft', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                     ?14, ?15, 'pending', ?16, ?16, ?17)",
            params![
                quote_no,
                date.to_string(),
                valid_until.map(|d| d.to_string()),
                customer.as_ref().map(|c| c.id),
                totals.pre_discount_subtotal,
                totals.discount_amount,
                new.invoice_discount_type.as_str(),
                new.invoice_discount_value,
                totals.invoice_discount_amount,
                totals.subtotal,
                totals.cgst,
                totals.sgst,
                totals.igst,
                totals.grand_total,
                new.notes.as_ref().map(|n| n.trim()).filter(|n| !n.is_empty()),
                now,
                new.created_by_user_id,
            ],
        )?;
        let quotation_id = tx.last_insert_rowid();

        Self::write_quotation_lines(&tx, quotation_id, &priced, &totals)?;
        let detail = Self::read_quotation(&tx, quotation_id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {quotation_id}")))?;
        enqueue(&tx, "quotations", quotation_id, SyncOp::Insert, &detail.quotation)?;

        tx.commit()?;
        self.attach_customer(detail)
    }

    /// Rewrites a draft quotation in place.
    ///
    /// Only a draft. Once a quote has been sent the customer is holding a piece of paper,
    /// and editing the row behind it would leave the two disagreeing with nothing to say
    /// which is real. A converted, rejected or expired quote is finished.
    ///
    /// The lines are replaced wholesale rather than diffed: a quote is a small document
    /// that is rewritten, not a ledger that is appended to, and matching up rows to work
    /// out which changed would be effort spent inventing a history nobody asked for.
    pub fn update_quotation(&mut self, id: i64, new: &NewQuotation) -> Result<QuotationDetail> {
        let existing = self
            .get_quotation(id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {id}")))?;

        if !existing.quotation.status.is_editable() {
            return Err(CoreError::Invalid(format!(
                "{} is {} and can no longer be edited",
                existing.quotation.quote_no,
                existing.quotation.status.as_str()
            )));
        }

        let (customer, date, valid_until, priced, totals) = self.prepare_quotation(new)?;

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        tx.execute(
            "UPDATE quotations
                SET date = ?1, valid_until = ?2, customer_id = ?3,
                    pre_discount_subtotal = ?4, discount_amount = ?5,
                    invoice_discount_type = ?6, invoice_discount_value = ?7,
                    invoice_discount_amount = ?8, subtotal = ?9, cgst = ?10, sgst = ?11,
                    igst = ?12, grand_total = ?13, notes = ?14, updated_at = ?15,
                    sync_status = 'pending'
              WHERE id = ?16",
            params![
                date.to_string(),
                valid_until.map(|d| d.to_string()),
                customer.as_ref().map(|c| c.id),
                totals.pre_discount_subtotal,
                totals.discount_amount,
                new.invoice_discount_type.as_str(),
                new.invoice_discount_value,
                totals.invoice_discount_amount,
                totals.subtotal,
                totals.cgst,
                totals.sgst,
                totals.igst,
                totals.grand_total,
                new.notes.as_ref().map(|n| n.trim()).filter(|n| !n.is_empty()),
                now,
                id,
            ],
        )?;

        // The status is settled from the dates on every write, both ways: a lapsed quote
        // given a live date is open again, and an open one re-dated into the past is
        // expired immediately rather than waiting for a sweep to notice. Deriving it here
        // means there is no way to extend an offer and forget to reopen it, no way to
        // reopen one without extending it, and no window in which a stored status
        // disagrees with the dates beside it. The sweep then has one job: the passage of
        // time.
        let lapsed = valid_until.is_some_and(|until| until < Local::now().date_naive());
        let settled = if lapsed { QuoteStatus::Expired } else { QuoteStatus::Draft };
        if existing.quotation.status != settled {
            Self::write_quotation_status(&tx, id, settled, None)?;
        }

        // An edited quote is a new set of lines, not an amended one — the rows have no
        // identity that survives the edit, since a line is only ever read by its
        // position in the quote. So the old set is tombstoned and the new set inserted.
        // Without the tombstones a node that pulled the edit would hold both sets and
        // quote a total nobody offered.
        let node = node_of(&tx)?;
        let doomed: Vec<(i64, Option<String>)> = {
            let mut stmt =
                tx.prepare("SELECT id, uid FROM quotation_lines WHERE quotation_id = ?1")?;
            let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for (row_id, uid) in &doomed {
            if let Some(uid) = uid {
                tombstone(&tx, "quotation_lines", *row_id, uid, &node, Some("quotation edited"))?;
            }
        }

        tx.execute("DELETE FROM quotation_lines WHERE quotation_id = ?1", [id])?;
        Self::write_quotation_lines(&tx, id, &priced, &totals)?;

        let detail = Self::read_quotation(&tx, id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {id}")))?;
        enqueue(&tx, "quotations", id, SyncOp::Update, &detail.quotation)?;

        tx.commit()?;
        self.attach_customer(detail)
    }

    /// The checks and pricing both writers share, done before any transaction opens.
    #[allow(clippy::type_complexity)]
    fn prepare_quotation(
        &self,
        new: &NewQuotation,
    ) -> Result<(
        Option<Customer>,
        NaiveDate,
        Option<NaiveDate>,
        Vec<(i64, DiscountedLine)>,
        DiscountedTotals,
    )> {
        let customer = match new.customer_id {
            Some(id) => Some(
                self.get_customer(id)?
                    .ok_or_else(|| CoreError::NotFound(format!("customer {id}")))?,
            ),
            None => None,
        };

        let date = parse_date(new.date.as_deref())?.unwrap_or_else(|| Local::now().date_naive());
        let valid_until = parse_date(new.valid_until.as_deref())?;

        // An offer that expired before it was written is a typo, and the person who made
        // it is at the counter.
        if let Some(until) = valid_until {
            if until < date {
                return Err(CoreError::Invalid(
                    "the valid-until date cannot be before the quotation date".into(),
                ));
            }
        }

        if new.lines.is_empty() {
            return Err(CoreError::Invalid("a quotation needs at least one line".into()));
        }
        for line in &new.lines {
            if !line.qty.is_finite() || line.qty <= 0.0 {
                return Err(CoreError::Invalid(format!("qty must be positive, got {}", line.qty)));
            }
        }

        let (priced, totals) = self.price_document(
            customer.as_ref(),
            new.place_of_supply.as_deref().unwrap_or(&self.home_state),
            &new.lines,
            new.invoice_discount_type,
            new.invoice_discount_value,
        )?;

        Ok((customer, date, valid_until, priced, totals))
    }

    /// Writes the quoted lines, freezing exactly what `insert_line` freezes on an invoice.
    fn write_quotation_lines(
        tx: &Transaction<'_>,
        quotation_id: i64,
        priced: &[(i64, DiscountedLine)],
        totals: &DiscountedTotals,
    ) -> Result<()> {
        for ((item_id, line), computed) in priced.iter().zip(&totals.lines) {
            tx.execute(
                "INSERT INTO quotation_lines
                     (quotation_id, item_id, qty, rate, tax_rate, line_total,
                      discount_type, discount_value, discount_amount,
                      invoice_discount_share, taxable_value)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    quotation_id,
                    item_id,
                    line.qty,
                    line.rate,
                    line.tax_rate,
                    computed.line_gross,
                    line.discount_type.as_str(),
                    line.discount_value,
                    computed.discount_amount,
                    computed.invoice_discount_share,
                    computed.taxable_value,
                ],
            )?;

            // Queued here rather than at the two call sites, so the create path and the
            // edit path cannot end up disagreeing about whether lines cross.
            //
            // These may reach the far end before the quotation header does, if the two
            // land in different pages of a pull. That is handled there: a row whose
            // parent is missing is deferred and offered again, and the cursor does not
            // move past it.
            let row_id = tx.last_insert_rowid();
            enqueue_row(tx, "quotation_lines", row_id, SyncOp::Insert)?;
        }
        Ok(())
    }

    pub fn get_quotation(&self, id: i64) -> Result<Option<QuotationDetail>> {
        let Some(detail) = Self::read_quotation(&self.conn, id)? else {
            return Ok(None);
        };
        Ok(Some(self.attach_customer(detail)?))
    }

    /// Fills in the customer and the quoted items, which the rows carry only as ids.
    fn attach_customer(&self, mut detail: QuotationDetail) -> Result<QuotationDetail> {
        detail.customer = match detail.quotation.customer_id {
            Some(id) => self.get_customer(id)?,
            None => None,
        };

        // Fetched here rather than left to the caller: a screen asking per line would be
        // one round trip per row, and an item deleted since the quote was drafted would
        // leave the row unlabelled with nobody to notice.
        let mut items = Vec::new();
        for line in &detail.lines {
            if items.iter().any(|i: &Item| i.id == line.item_id) {
                continue;
            }
            if let Some(item) = self.get_item(line.item_id)? {
                items.push(item);
            }
        }
        detail.items = items;
        Ok(detail)
    }

    fn read_quotation(conn: &Connection, id: i64) -> Result<Option<QuotationDetail>> {
        let quotation = conn
            .query_row(
                &format!("SELECT {QUOTATION_COLUMNS} FROM quotations q WHERE q.id = ?1"),
                [id],
                quotation_from_row,
            )
            .optional()?;
        let Some(quotation) = quotation else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT id, quotation_id, item_id, qty, rate, tax_rate, line_total,
                    discount_type, discount_value, discount_amount, invoice_discount_share,
                    taxable_value
               FROM quotation_lines
              WHERE quotation_id = ?1
              ORDER BY id",
        )?;
        let lines =
            stmt.query_map([id], quotation_line_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;

        Ok(Some(QuotationDetail { quotation, lines, customer: None, items: Vec::new() }))
    }

    /// Marks every open quotation whose `valid_until` has passed as expired.
    ///
    /// Written down rather than computed on the fly. A status that existed only as a
    /// derivation would have to be re-derived identically in every place that reads one,
    /// and the place that forgot would cheerfully offer to convert a dead quote. Run on
    /// startup and whenever the list loads — there is no timer, because a till that was
    /// switched off for a week should catch up the moment it is switched on, not a day
    /// later.
    ///
    /// Returns how many lapsed, so the screen can say so rather than silently restyling
    /// rows somebody was looking at.
    pub fn expire_quotations(&mut self) -> Result<usize> {
        let today = Local::now().date_naive().to_string();
        let tx = self.conn.transaction()?;

        let expiring: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM quotations
                  WHERE status IN ('draft', 'sent')
                    AND valid_until IS NOT NULL
                    AND valid_until < ?1",
            )?;
            let ids = stmt
                .query_map([&today], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            ids
        };

        for id in &expiring {
            Self::write_quotation_status(&tx, *id, QuoteStatus::Expired, None)?;
        }

        tx.commit()?;
        Ok(expiring.len())
    }

    /// Moves a quotation to `sent`, `rejected`, or back to `draft`.
    ///
    /// `converted` is deliberately not reachable here: becoming an invoice is something
    /// that happens, not a label somebody applies, and it happens in one place.
    pub fn set_quotation_status(&mut self, id: i64, status: QuoteStatus) -> Result<Quotation> {
        let existing = self
            .get_quotation(id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {id}")))?;
        let current = existing.quotation.status;

        if status == QuoteStatus::Converted {
            return Err(CoreError::Invalid(
                "a quotation becomes converted by being converted, not by being labelled".into(),
            ));
        }
        if current == QuoteStatus::Converted {
            return Err(CoreError::Invalid(format!(
                "{} has already become an invoice",
                existing.quotation.quote_no
            )));
        }

        // Extending the offer is the way back from expired, and it goes through
        // `update_quotation` with a new valid_until, which reopens it as a draft. A
        // revived quote is therefore one somebody actually looked at and re-dated, not
        // one whose label was quietly flipped while the lapsed date stayed on it.
        if current == QuoteStatus::Expired && status != QuoteStatus::Rejected {
            return Err(CoreError::Invalid(format!(
                "{} has expired — extend its valid-until date to reopen it",
                existing.quotation.quote_no
            )));
        }

        let tx = self.conn.transaction()?;
        Self::write_quotation_status(&tx, id, status, None)?;
        let detail = Self::read_quotation(&tx, id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {id}")))?;
        enqueue(&tx, "quotations", id, SyncOp::Update, &detail.quotation)?;
        tx.commit()?;
        Ok(detail.quotation)
    }

    /// The one write that moves a quotation's status, inside the caller's transaction.
    fn write_quotation_status(
        tx: &Transaction<'_>,
        id: i64,
        status: QuoteStatus,
        converted_invoice_id: Option<i64>,
    ) -> Result<()> {
        let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        tx.execute(
            "UPDATE quotations
                SET status = ?1,
                    converted_invoice_id = COALESCE(?2, converted_invoice_id),
                    updated_at = ?3,
                    sync_status = 'pending'
              WHERE id = ?4",
            params![status.as_str(), converted_invoice_id, now, id],
        )?;
        Ok(())
    }

    /// Which quoted lines are priced differently today.
    ///
    /// Compared against the price list that would apply *now*, to the customer named on
    /// the quote. Nothing is decided here — this is the question the operator is asked
    /// before a conversion, not an answer applied on their behalf.
    pub fn quotation_price_changes(&self, id: i64) -> Result<Vec<PriceChange>> {
        let detail = self
            .get_quotation(id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {id}")))?;

        let price_list_id = match detail.quotation.customer_id {
            Some(customer_id) => self.price_list_for_customer(customer_id)?.id,
            None => self.default_price_list()?.id,
        };

        let mut changes = Vec::new();
        for line in &detail.lines {
            let current = self.resolve_rate(line.item_id, price_list_id)?.rate;
            // Paise, not bit patterns: two rates that round to the same paisa are the
            // same price, and warning about a difference nobody can pay is noise.
            if (current - line.rate).abs() <= MONEY_EPSILON {
                continue;
            }
            let Some(item) = self.get_item(line.item_id)? else {
                continue;
            };
            changes.push(PriceChange {
                quotation_line_id: line.id,
                item_id: line.item_id,
                item_code: item.item_code,
                description: item.description,
                quoted_rate: line.rate,
                current_rate: current,
            });
        }
        Ok(changes)
    }

    /// Turns a quotation into a real invoice.
    ///
    /// This is where a quote stops being an offer. The invoice is written by
    /// [`Db::insert_invoice`] — the same function every other sale goes through — so
    /// stock moves, a payment is recorded and the customer's balance changes here and
    /// nowhere earlier. The quotation is closed in the **same transaction**: an invoice
    /// that existed while its quote was still open would be a quote that could be
    /// converted twice.
    ///
    /// A price that has moved since the quote was drafted must be resolved by whoever is
    /// converting, per line. This refuses to guess — honouring a stale price and applying
    /// a new one are both defensible, and both are the shop's call, not the software's.
    pub fn convert_quotation(&mut self, convert: &ConvertQuotation) -> Result<Invoice> {
        let detail = self
            .get_quotation(convert.quotation_id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {}", convert.quotation_id)))?;
        let quote = &detail.quotation;

        if quote.status == QuoteStatus::Converted {
            return Err(CoreError::Invalid(format!(
                "{} has already become an invoice",
                quote.quote_no
            )));
        }
        if !quote.status.is_open() {
            return Err(CoreError::Invalid(format!(
                "{} is {} and cannot be converted",
                quote.quote_no,
                quote.status.as_str()
            )));
        }

        // Checked here as well as by the sweep. A screen that has been open since
        // yesterday is showing a quote that was live when it was drawn, and the offer
        // lapsing is not something the operator should have to have noticed.
        if let Some(until) = parse_date(quote.valid_until.as_deref())? {
            if until < Local::now().date_naive() {
                return Err(CoreError::Invalid(format!(
                    "{} expired on {until} — extend its valid-until date to convert it",
                    quote.quote_no
                )));
            }
        }

        let customer = detail.customer.clone().ok_or_else(|| {
            CoreError::Invalid(format!(
                "{} has no customer — attach one before converting it",
                quote.quote_no
            ))
        })?;

        let changes = self.quotation_price_changes(quote.id)?;
        let mut choices = std::collections::HashMap::new();
        for choice in &convert.price_choices {
            choices.insert(choice.quotation_line_id, choice.keep_quoted_rate);
        }

        // Every drifted line needs an answer, and the answer has to be for *this* line.
        // Accepting a partial set and defaulting the rest is how a shop ends up honouring
        // a price it never agreed to honour.
        if let Some(unanswered) =
            changes.iter().find(|c| !choices.contains_key(&c.quotation_line_id))
        {
            return Err(CoreError::Invalid(format!(
                "{} is now {:.2} (was {:.2}) — say whether to keep the quoted price before \
                 converting",
                unanswered.item_code, unanswered.current_rate, unanswered.quoted_rate
            )));
        }

        // `rate: Some(..)` bills what was quoted; `rate: None` lets `price_line` resolve
        // today's rate from the customer's list — the same two behaviours the billing
        // screen already has, rather than a third path invented for conversion.
        //
        // A line whose price has not moved is passed as quoted, which is the same number
        // either way and keeps a converted invoice reading exactly like its quote.
        //
        // `tax_rate` is deliberately not frozen. A GST rate is the law's, not the shop's:
        // if it changed between quote and sale, the invoice must charge the rate in force
        // when the sale happens, whatever was quoted.
        let lines: Vec<NewInvoiceLine> = detail
            .lines
            .iter()
            .map(|line| {
                let keep = choices.get(&line.id).copied().unwrap_or(true);
                NewInvoiceLine {
                    item_id: line.item_id,
                    qty: line.qty,
                    rate: if keep { Some(line.rate) } else { None },
                    tax_rate: None,
                    discount_type: line.discount_type,
                    discount_value: line.discount_value,
                }
            })
            .collect();

        let date =
            parse_date(convert.date.as_deref())?.unwrap_or_else(|| Local::now().date_naive());
        let (priced, totals) = self.price_document(
            Some(&customer),
            &customer.place_of_supply,
            &lines,
            quote.invoice_discount_type,
            quote.invoice_discount_value,
        )?;

        let quotation_id = quote.id;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let invoice = Self::insert_invoice(
            &tx,
            &customer,
            date,
            &priced,
            &totals,
            quote.invoice_discount_type,
            quote.invoice_discount_value,
            &convert.payment_type,
            convert.created_by_user_id,
            &InvoiceTerms::default(),
        )?;

        Self::write_quotation_status(&tx, quotation_id, QuoteStatus::Converted, Some(invoice.id))?;
        let closed = Self::read_quotation(&tx, quotation_id)?
            .ok_or_else(|| CoreError::NotFound(format!("quotation {quotation_id}")))?;
        enqueue(&tx, "quotations", quotation_id, SyncOp::Update, &closed.quotation)?;

        tx.commit()?;
        Ok(invoice)
    }

    /// The quotations list, newest first, with the customer's name joined on.
    ///
    /// Sweeps expiries first, so a list never shows an offer as live on the day after it
    /// lapsed.
    pub fn list_quotations(&mut self, filter: &QuotationFilter) -> Result<Vec<QuotationSummary>> {
        self.expire_quotations()?;

        let text = filter.text.as_deref().unwrap_or("").trim().to_string();
        let pattern = format!("%{text}%");
        let limit = filter.limit.unwrap_or(500) as i64;
        let status = filter.status.map(|s| s.as_str().to_string());

        let mut stmt = self.conn.prepare(&format!(
            "SELECT {QUOTATION_COLUMNS}, c.name
               FROM quotations q
               LEFT JOIN customers c ON c.id = q.customer_id
              WHERE (?1 IS NULL OR q.status = ?1)
                AND (?2 = '' OR q.date >= ?2)
                AND (?3 = '' OR q.date <= ?3)
                AND (?4 = ''
                  OR q.quote_no LIKE ?5 COLLATE NOCASE
                  OR c.name LIKE ?5 COLLATE NOCASE)
              ORDER BY q.date DESC, q.id DESC
              LIMIT ?6",
        ))?;

        let rows = stmt.query_map(
            params![
                status,
                filter.from.clone().unwrap_or_default(),
                filter.to.clone().unwrap_or_default(),
                text,
                pattern,
                limit
            ],
            |row| {
                Ok(QuotationSummary {
                    quotation: quotation_from_row(row)?,
                    customer_name: row.get(QUOTATION_COLUMN_COUNT)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// How many quotations sit in each status, for the list screen's filter chips.
    pub fn quotation_counts(&mut self) -> Result<Vec<(String, i64)>> {
        self.expire_quotations()?;
        let mut stmt = self
            .conn
            .prepare("SELECT status, COUNT(*) FROM quotations GROUP BY status ORDER BY status")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // --------------------------------------------------------------------- stock

    /// The single place a `stock_movements` row is written and `items.stock_quantity`
    /// moves. Nothing else touches either, ever.
    ///
    /// The same discipline as [`Db::refresh_invoice_balance`], for the same reason: a
    /// running total and the history it is supposed to summarise are two things that can
    /// disagree, and they will, unless exactly one function is allowed to move them — and
    /// only together, inside the caller's transaction.
    ///
    /// The caller decides *whether* an item moves stock; this decides what happens when
    /// it does.
    ///
    /// The argument list is long because a movement is long: every one of these is part of
    /// what makes the row explainable later, and bundling them into a struct would only
    /// move the same list one line up.
    #[allow(clippy::too_many_arguments)]
    fn apply_stock_movement(
        tx: &Transaction<'_>,
        item_id: i64,
        movement_type: MovementType,
        quantity_change: f64,
        reference_id: Option<i64>,
        notes: Option<&str>,
        created_at: &str,
        created_by_user_id: Option<i64>,
    ) -> Result<StockMovement> {
        if !quantity_change.is_finite() {
            return Err(CoreError::Invalid("a stock movement must be a number".into()));
        }

        tx.execute(
            "INSERT INTO stock_movements
                 (item_id, movement_type, quantity_change, reference_id, notes,
                  sync_status, created_at, created_by_user_id)
             VALUES (?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7)",
            params![
                item_id,
                movement_type.as_str(),
                quantity_change,
                reference_id,
                notes,
                created_at,
                created_by_user_id,
            ],
        )?;
        let id = tx.last_insert_rowid();

        // Rounded on the way in. Quantities are not money, but they are floats, and three
        // sales of 0.1 that leave a shelf holding 0.30000000000000004 will one day sit
        // just above a reorder point of 0.3 and never warn anybody.
        tx.execute(
            "UPDATE items
                SET stock_quantity = ROUND(COALESCE(stock_quantity, 0) + ?1, 3)
              WHERE id = ?2",
            params![quantity_change, item_id],
        )?;

        let movement = StockMovement {
            id,
            item_id,
            movement_type,
            quantity_change,
            reference_id,
            notes: notes.map(|n| n.to_string()),
            sync_status: "pending".to_string(),
            created_at: created_at.to_string(),
            created_by_user_id,
        };

        // The movement is queued; the item row is not re-queued for its new quantity.
        //
        // Deliberate. The movements are the whole history, so the back office can add
        // them up and get the same number without being told it separately — and being
        // told it separately is how the two come to disagree, because a queue applied out
        // of order would leave a stale total sitting on top of a correct sum. A sale of
        // four lines also has no business queueing four item updates behind it.
        enqueue(tx, "stock_movements", id, SyncOp::Insert, &movement)?;
        Ok(movement)
    }

    /// Whether billing this item should move stock, read inside the caller's transaction.
    fn item_tracks_stock(tx: &Transaction<'_>, item_id: i64) -> Result<bool> {
        let tracked: Option<bool> = tx
            .query_row(
                "SELECT is_stock_tracked = 1 AND custom = 0 FROM items WHERE id = ?1",
                [item_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(tracked.unwrap_or(false))
    }

    /// What the books say is on the shelf, for items that are counted at all.
    ///
    /// `None` for an item nobody counts, which is not the same as `Some(0.0)` and must not
    /// collapse into it: an untracked item can always be sold, a tracked one at zero
    /// cannot be sold without a warning.
    pub fn available_stock(&self, item_id: i64) -> Result<Option<f64>> {
        let row: Option<(bool, Option<f64>)> = self
            .conn
            .query_row(
                "SELECT is_stock_tracked = 1 AND custom = 0, stock_quantity
                   FROM items WHERE id = ?1",
                [item_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        Ok(match row {
            Some((true, qty)) => Some(qty.unwrap_or(0.0)),
            _ => None,
        })
    }

    /// Which of these quantities the shelf cannot cover — advice for the billing screen,
    /// never permission.
    ///
    /// Returns a warning per line that asks for more than is counted. It does not, and
    /// must not, refuse anything: see [`StockWarning`].
    pub fn check_stock(&self, requests: &[(i64, f64)]) -> Result<Vec<StockWarning>> {
        let mut warnings = Vec::new();
        for (item_id, requested) in requests {
            let Some(available) = self.available_stock(*item_id)? else {
                continue;
            };
            if *requested > available + QTY_EPSILON {
                let Some(item) = self.get_item(*item_id)? else {
                    continue;
                };
                warnings.push(StockWarning {
                    item_id: *item_id,
                    item_code: item.item_code,
                    description: item.description,
                    available,
                    requested: *requested,
                });
            }
        }
        Ok(warnings)
    }

    /// Records a delivery: the purchase, its lines, and the stock it put on the shelf.
    pub fn record_purchase(&mut self, new: &NewPurchase) -> Result<PurchaseDetail> {
        let supplier = new.supplier_name.trim().to_string();
        if supplier.is_empty() {
            return Err(CoreError::Invalid("a supplier name is required".into()));
        }
        if new.lines.is_empty() {
            return Err(CoreError::Invalid("a purchase needs at least one line".into()));
        }

        let date = match &new.date {
            Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
                .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {d}")))?,
            None => Local::now().date_naive(),
        };

        // Everything checked before a single row is written, so a bad fourth line does not
        // leave the first three on the shelf.
        for line in &new.lines {
            if !line.quantity.is_finite() || line.quantity <= 0.0 {
                return Err(CoreError::Invalid(format!(
                    "quantity must be positive, got {}",
                    line.quantity
                )));
            }
            if !line.cost_price.is_finite() || line.cost_price < 0.0 {
                return Err(CoreError::Invalid(format!(
                    "cost price must be a number, and cannot be negative, got {}",
                    line.cost_price
                )));
            }
            if self.get_item(line.item_id)?.is_none() {
                return Err(CoreError::NotFound(format!("item {}", line.item_id)));
            }
        }

        let invoice_ref = new.invoice_ref.as_ref().map(|r| r.trim()).filter(|r| !r.is_empty());
        let total_amount = gst::round_money(
            new.lines.iter().map(|l| gst::round_money(l.quantity * l.cost_price)).sum(),
        );

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

        tx.execute(
            "INSERT INTO purchases
                 (supplier_name, date, invoice_ref, total_amount, sync_status, created_at,
                  created_by_user_id)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6)",
            params![
                supplier,
                date.to_string(),
                invoice_ref,
                total_amount,
                created_at,
                new.created_by_user_id,
            ],
        )?;
        let purchase_id = tx.last_insert_rowid();

        let purchase = Purchase {
            id: purchase_id,
            supplier_name: supplier,
            date: date.to_string(),
            invoice_ref: invoice_ref.map(|r| r.to_string()),
            total_amount,
            sync_status: "pending".to_string(),
            created_at: created_at.clone(),
            created_by_user_id: new.created_by_user_id,
        };

        // Parent before children in the queue, as invoices and credit notes do: the worker
        // sends in order, and a line must not reach the back office first.
        enqueue(&tx, "purchases", purchase.id, SyncOp::Insert, &purchase)?;

        let mut lines = Vec::with_capacity(new.lines.len());
        for line in &new.lines {
            let line_total = gst::round_money(line.quantity * line.cost_price);
            tx.execute(
                "INSERT INTO purchase_lines (purchase_id, item_id, quantity, cost_price,
                                             line_total)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![purchase_id, line.item_id, line.quantity, line.cost_price, line_total],
            )?;
            let stored = PurchaseLine {
                id: tx.last_insert_rowid(),
                purchase_id,
                item_id: line.item_id,
                quantity: line.quantity,
                cost_price: line.cost_price,
                line_total,
            };
            enqueue(&tx, "purchase_lines", stored.id, SyncOp::Insert, &stored)?;

            // Only what is counted. Receiving an untracked item is a real event with a
            // real cost, and it is recorded above — it just has no shelf to land on.
            if Self::item_tracks_stock(&tx, line.item_id)? {
                Self::apply_stock_movement(
                    &tx,
                    line.item_id,
                    MovementType::Purchase,
                    line.quantity,
                    Some(purchase_id),
                    None,
                    &created_at,
                    new.created_by_user_id,
                )?;
            }

            lines.push(stored);
        }

        tx.commit()?;
        Ok(PurchaseDetail { purchase, lines })
    }

    /// Corrects a counted quantity — damage, loss, a miscount.
    ///
    /// Takes the figure somebody counted, not a delta, and works out the difference
    /// itself. A storeroom counts 37; making them subtract to find they meant −3 is asking
    /// for arithmetic that has no reason to be right.
    ///
    /// The reason is required and the movement is written like any other, so the one path
    /// that exists for setting a quantity by hand still leaves the history able to explain
    /// it. There is deliberately no path that writes `stock_quantity` without this.
    pub fn adjust_stock(&mut self, new: &NewStockAdjustment) -> Result<StockMovement> {
        let reason = new.reason.trim().to_string();
        if reason.is_empty() {
            return Err(CoreError::Invalid("a reason is required for a stock adjustment".into()));
        }
        if !new.counted_quantity.is_finite() || new.counted_quantity < 0.0 {
            return Err(CoreError::Invalid(
                "a counted quantity must be a number, and cannot be negative".into(),
            ));
        }

        let item = self
            .get_item(new.item_id)?
            .ok_or_else(|| CoreError::NotFound(format!("item {}", new.item_id)))?;

        if !item.tracks_stock() {
            return Err(CoreError::Invalid(format!(
                "{} is not stock-tracked, so there is no count to correct",
                item.item_code
            )));
        }

        let current = item.stock_quantity.unwrap_or(0.0);
        let change = round_qty(new.counted_quantity - current);
        if change.abs() < QTY_EPSILON {
            return Err(CoreError::Invalid(format!(
                "{} is already counted at {}",
                item.item_code, current
            )));
        }

        let tx = self.conn.transaction()?;
        let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let movement = Self::apply_stock_movement(
            &tx,
            item.id,
            MovementType::Adjustment,
            change,
            None,
            Some(&reason),
            &created_at,
            new.created_by_user_id,
        )?;
        tx.commit()?;
        Ok(movement)
    }

    /// Every movement against one item, oldest first, with the running total after each.
    ///
    /// The answer to "why does this say 40 when there are 37", which is the only question
    /// anybody ever asks of a stock figure.
    pub fn stock_ledger(&self, item_id: i64) -> Result<Vec<StockLedgerEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.item_id, m.movement_type, m.quantity_change, m.reference_id,
                    m.notes, m.sync_status, m.created_at, m.created_by_user_id,
                    CASE m.movement_type
                        WHEN 'sale'          THEN (SELECT invoice_no FROM invoices
                                                    WHERE id = m.reference_id)
                        WHEN 'credit_return' THEN (SELECT credit_note_no FROM credit_notes
                                                    WHERE id = m.reference_id)
                        WHEN 'purchase'      THEN (SELECT COALESCE(invoice_ref, supplier_name)
                                                     FROM purchases WHERE id = m.reference_id)
                    END
               FROM stock_movements m
              WHERE m.item_id = ?1
              ORDER BY m.id",
        )?;

        let rows = stmt.query_map([item_id], |row| {
            let raw: String = row.get(2)?;
            Ok((
                StockMovement {
                    id: row.get(0)?,
                    item_id: row.get(1)?,
                    // A row whose type the schema's CHECK constraint allows but this
                    // build does not know is read as an adjustment rather than dropped:
                    // losing a movement would silently change the running total.
                    movement_type: MovementType::parse(&raw).unwrap_or(MovementType::Adjustment),
                    quantity_change: row.get(3)?,
                    reference_id: row.get(4)?,
                    notes: row.get(5)?,
                    sync_status: row.get(6)?,
                    created_at: row.get(7)?,
                    created_by_user_id: row.get(8)?,
                },
                row.get::<_, Option<String>>(9)?,
            ))
        })?;

        let mut balance = 0.0;
        let mut entries = Vec::new();
        for row in rows {
            let (movement, reference_label) = row?;
            balance = round_qty(balance + movement.quantity_change);
            entries.push(StockLedgerEntry { movement, balance, reference_label });
        }
        Ok(entries)
    }

    /// Every purchase, newest first.
    pub fn list_purchases(&self, limit: Option<u32>) -> Result<Vec<Purchase>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, supplier_name, date, invoice_ref, total_amount, sync_status,
                    created_at, created_by_user_id
               FROM purchases
              ORDER BY date DESC, id DESC
              LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit.unwrap_or(200) as i64], |row| {
            Ok(Purchase {
                id: row.get(0)?,
                supplier_name: row.get(1)?,
                date: row.get(2)?,
                invoice_ref: row.get(3)?,
                total_amount: row.get(4)?,
                sync_status: row.get(5)?,
                created_at: row.get(6)?,
                created_by_user_id: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // -------------------------------------------------------------------- reports

    /// The daily sales register: what was billed, what came back, and what was collected.
    ///
    /// Read-only, and every figure here is one the invoice or the credit note already
    /// stored. Nothing is recomputed from rates and quantities: those stored figures are
    /// the authoritative record of what was actually charged, discounts and all, and a
    /// report that re-derived them would eventually disagree with the paper the customer
    /// is holding.
    pub fn sales_register(&self, range: &DateRange) -> Result<SalesRegister> {
        let (from, to) = (range.from.clone(), range.to.clone());

        let mut stmt = self.conn.prepare(
            "SELECT v.id, v.invoice_no, v.date, c.name,
                    v.pre_discount_subtotal, v.discount_amount, v.subtotal,
                    v.cgst, v.sgst, v.igst, v.grand_total,
                    COALESCE((SELECT SUM(cn.grand_total) FROM credit_notes cn
                               WHERE cn.original_invoice_id = v.id), 0),
                    v.payment_type, v.payment_status, v.amount_paid, v.amount_due
               FROM invoices v
               JOIN customers c ON c.id = v.customer_id
              WHERE (?1 IS NULL OR v.date >= ?1)
                AND (?2 IS NULL OR v.date <= ?2)
                AND v.cancelled_at IS NULL
              ORDER BY v.date, v.id",
        )?;
        let invoices = stmt
            .query_map(params![from, to], |row| {
                let cgst: f64 = row.get(7)?;
                let sgst: f64 = row.get(8)?;
                let igst: f64 = row.get(9)?;
                let grand_total: f64 = row.get(10)?;
                let credited_total: f64 = row.get(11)?;
                let status: String = row.get(13)?;
                Ok(RegisterInvoice {
                    id: row.get(0)?,
                    invoice_no: row.get(1)?,
                    date: row.get(2)?,
                    customer_name: row.get(3)?,
                    gross_subtotal: row.get(4)?,
                    discount_amount: row.get(5)?,
                    taxable_value: row.get(6)?,
                    cgst,
                    sgst,
                    igst,
                    tax_total: gst::round_money(cgst + sgst + igst),
                    grand_total,
                    credited_total: gst::round_money(credited_total),
                    net_total: gst::round_money(grand_total - credited_total),
                    payment_type: row.get(12)?,
                    payment_status: PaymentStatus::parse(&status).unwrap_or_default(),
                    amount_paid: row.get(14)?,
                    amount_due: row.get(15)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Credit notes are listed by the date they were *issued*, not the date of the
        // invoice they correct. A return in October reduces October — that is the month
        // somebody has to file, and the register has to agree with the return.
        let mut stmt = self.conn.prepare(
            "SELECT cn.id, cn.credit_note_no, cn.date, c.name, v.invoice_no, cn.reason,
                    cn.subtotal, cn.cgst, cn.sgst, cn.igst, cn.grand_total
               FROM credit_notes cn
               JOIN invoices v ON v.id = cn.original_invoice_id
               JOIN customers c ON c.id = v.customer_id
              WHERE (?1 IS NULL OR cn.date >= ?1)
                AND (?2 IS NULL OR cn.date <= ?2)
              ORDER BY cn.date, cn.id",
        )?;
        let credit_notes = stmt
            .query_map(params![from, to], |row| {
                let cgst: f64 = row.get(7)?;
                let sgst: f64 = row.get(8)?;
                let igst: f64 = row.get(9)?;
                Ok(RegisterCreditNote {
                    id: row.get(0)?,
                    credit_note_no: row.get(1)?,
                    date: row.get(2)?,
                    customer_name: row.get(3)?,
                    original_invoice_no: row.get(4)?,
                    reason: row.get(5)?,
                    taxable_value: row.get(6)?,
                    cgst,
                    sgst,
                    igst,
                    tax_total: gst::round_money(cgst + sgst + igst),
                    grand_total: row.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // Money that actually arrived in the period, from `payments` — which is a
        // different question from what was billed in it, and deliberately answered
        // separately. A payment today against last week's bill is cash in hand today and
        // is not today's sales.
        let (collected, collected_against_earlier): (f64, f64) = self.conn.query_row(
            "SELECT COALESCE(SUM(p.amount), 0),
                    COALESCE(SUM(CASE
                        WHEN p.invoice_id IS NOT NULL
                         AND (?1 IS NOT NULL AND (SELECT v.date FROM invoices v
                                                   WHERE v.id = p.invoice_id) < ?1)
                        THEN p.amount ELSE 0 END), 0)
               FROM payments p
              WHERE (?1 IS NULL OR p.date >= ?1)
                AND (?2 IS NULL OR p.date <= ?2)",
            params![from, to],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;

        let mut totals = RegisterTotals {
            invoice_count: invoices.len() as i64,
            credit_note_count: credit_notes.len() as i64,
            collected: gst::round_money(collected),
            collected_against_earlier: gst::round_money(collected_against_earlier),
            ..RegisterTotals::default()
        };

        for invoice in &invoices {
            totals.gross_sales += invoice.gross_subtotal;
            totals.total_discounts += invoice.discount_amount;
            totals.taxable_value += invoice.taxable_value;
            totals.cgst += invoice.cgst;
            totals.sgst += invoice.sgst;
            totals.igst += invoice.igst;
            totals.gross_total += invoice.grand_total;
            totals.outstanding_created += invoice.amount_due;
        }
        for note in &credit_notes {
            totals.credited_total += note.grand_total;
            totals.credited_tax += note.tax_total;
        }

        totals.gross_sales = gst::round_money(totals.gross_sales);
        totals.total_discounts = gst::round_money(totals.total_discounts);
        totals.taxable_value = gst::round_money(totals.taxable_value);
        totals.cgst = gst::round_money(totals.cgst);
        totals.sgst = gst::round_money(totals.sgst);
        totals.igst = gst::round_money(totals.igst);
        totals.total_tax = gst::round_money(totals.cgst + totals.sgst + totals.igst);
        totals.gross_total = gst::round_money(totals.gross_total);
        totals.credited_total = gst::round_money(totals.credited_total);
        totals.credited_tax = gst::round_money(totals.credited_tax);
        totals.outstanding_created = gst::round_money(totals.outstanding_created);
        // The one figure that means "business done": billed in the period, less credited
        // in it.
        totals.net_sales = gst::round_money(totals.gross_total - totals.credited_total);

        Ok(SalesRegister {
            from: range.from.clone(),
            to: range.to.clone(),
            invoices,
            credit_notes,
            totals,
        })
    }

    /// GST charged and GST reversed in a period, grouped by the rate on each line.
    ///
    /// Grouped by `tax_rate` as recorded on the line rather than by any business-wide
    /// setting: a shop sells 5% cement beside 28% paint, and a report that assumed one
    /// rate would be wrong for every shop that has two.
    ///
    /// The per-rate CGST/SGST/IGST are apportioned from each line's stored taxable value
    /// at its own rate, which is how the invoice computed them in the first place. The
    /// split between CGST/SGST and IGST is read from the *document*, not recomputed from
    /// the customer's current state: if a customer's place of supply is edited after a
    /// sale, the return still has to show the tax that was actually charged.
    pub fn gst_summary(&self, range: &DateRange) -> Result<GstSummary> {
        let sales = self.gst_rate_rows(range, GstSide::Sales)?;
        let credits = self.gst_rate_rows(range, GstSide::Credits)?;

        // Net, by rate. A rate that appears on only one side still appears here, because
        // a period with nothing but returns at 12% still has a 12% figure to file.
        let mut rates: Vec<f64> = sales.iter().chain(credits.iter()).map(|r| r.tax_rate).collect();
        rates.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        rates.dedup_by(|a, b| (*a - *b).abs() < 1e-9);

        let find = |rows: &[GstRateRow], rate: f64| -> GstRateRow {
            rows.iter().find(|r| (r.tax_rate - rate).abs() < 1e-9).cloned().unwrap_or(GstRateRow {
                tax_rate: rate,
                taxable_value: 0.0,
                cgst: 0.0,
                sgst: 0.0,
                igst: 0.0,
                tax_total: 0.0,
            })
        };

        let net: Vec<GstRateRow> = rates
            .iter()
            .map(|&rate| {
                let sold = find(&sales, rate);
                let back = find(&credits, rate);
                GstRateRow {
                    tax_rate: rate,
                    taxable_value: gst::round_money(sold.taxable_value - back.taxable_value),
                    cgst: gst::round_money(sold.cgst - back.cgst),
                    sgst: gst::round_money(sold.sgst - back.sgst),
                    igst: gst::round_money(sold.igst - back.igst),
                    tax_total: gst::round_money(sold.tax_total - back.tax_total),
                }
            })
            .collect();

        Ok(GstSummary {
            from: range.from.clone(),
            to: range.to.clone(),
            sales_total: total_rate_rows(&sales),
            credits_total: total_rate_rows(&credits),
            net_total: total_rate_rows(&net),
            by_place: self.gst_by_place(range)?,
            sales,
            credits,
            net,
        })
    }

    /// One side of [`Db::gst_summary`], by rate.
    fn gst_rate_rows(&self, range: &DateRange, side: GstSide) -> Result<Vec<GstRateRow>> {
        let (from, to) = (range.from.clone(), range.to.clone());

        // Two shapes, one query text, because the columns line up: an invoice line's
        // taxable value is `taxable_value`, a credit note line's is its `line_total`,
        // which is already net of the discount the original line carried.
        let sql = match side {
            GstSide::Sales => {
                "SELECT l.tax_rate,
                        SUM(l.taxable_value),
                        SUM(CASE WHEN v.igst > 0 THEN 0 ELSE l.taxable_value * l.tax_rate / 200.0 END),
                        SUM(CASE WHEN v.igst > 0 THEN l.taxable_value * l.tax_rate / 100.0 ELSE 0 END)
                   FROM invoice_lines l
                   JOIN invoices v ON v.id = l.invoice_id
                  WHERE (?1 IS NULL OR v.date >= ?1)
                    AND (?2 IS NULL OR v.date <= ?2)
                    AND v.cancelled_at IS NULL
                  GROUP BY l.tax_rate
                  ORDER BY l.tax_rate"
            }
            GstSide::Credits => {
                "SELECT cl.tax_rate,
                        SUM(cl.line_total),
                        SUM(CASE WHEN cn.igst > 0 THEN 0 ELSE cl.line_total * cl.tax_rate / 200.0 END),
                        SUM(CASE WHEN cn.igst > 0 THEN cl.line_total * cl.tax_rate / 100.0 ELSE 0 END)
                   FROM credit_note_lines cl
                   JOIN credit_notes cn ON cn.id = cl.credit_note_id
                  WHERE (?1 IS NULL OR cn.date >= ?1)
                    AND (?2 IS NULL OR cn.date <= ?2)
                  GROUP BY cl.tax_rate
                  ORDER BY cl.tax_rate"
            }
        };

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![from, to], |row| {
            let taxable_value: f64 = row.get(1)?;
            // Half each for an intra-state sale, which is what the CASE above produced.
            let half: f64 = row.get(2)?;
            let igst: f64 = row.get(3)?;
            let cgst = gst::round_money(half);
            let sgst = cgst;
            let igst = gst::round_money(igst);
            Ok(GstRateRow {
                tax_rate: row.get(0)?,
                taxable_value: gst::round_money(taxable_value),
                cgst,
                sgst,
                igst,
                tax_total: gst::round_money(cgst + sgst + igst),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Sales grouped by where they were supplied and at what rate — the shape an
    /// accountant needs for GSTR-1.
    ///
    /// The GSTIN is the one recorded on the customer, and `None` for an unregistered
    /// buyer, which is most counter sales. Credit notes are not folded in here: GSTR-1
    /// reports them separately, and merging them would produce a table that matches no
    /// section of the return.
    fn gst_by_place(&self, range: &DateRange) -> Result<Vec<GstPlaceRow>> {
        let (from, to) = (range.from.clone(), range.to.clone());
        let mut stmt = self.conn.prepare(
            "SELECT c.place_of_supply,
                    c.gstin,
                    l.tax_rate,
                    SUM(l.taxable_value),
                    SUM(CASE WHEN v.igst > 0 THEN 0 ELSE l.taxable_value * l.tax_rate / 200.0 END),
                    SUM(CASE WHEN v.igst > 0 THEN l.taxable_value * l.tax_rate / 100.0 ELSE 0 END)
               FROM invoice_lines l
               JOIN invoices v ON v.id = l.invoice_id
               JOIN customers c ON c.id = v.customer_id
              WHERE (?1 IS NULL OR v.date >= ?1)
                AND (?2 IS NULL OR v.date <= ?2)
                AND v.cancelled_at IS NULL
              GROUP BY c.place_of_supply, c.gstin, l.tax_rate
              ORDER BY c.place_of_supply, c.gstin, l.tax_rate",
        )?;
        let rows = stmt.query_map(params![from, to], |row| {
            let half: f64 = row.get(4)?;
            let cgst = gst::round_money(half);
            Ok(GstPlaceRow {
                place_of_supply: row.get(0)?,
                gstin: row.get(1)?,
                tax_rate: row.get(2)?,
                taxable_value: gst::round_money(row.get(3)?),
                cgst,
                sgst: cgst,
                igst: gst::round_money(row.get(5)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The card at the top of Reports: today, in four numbers.
    pub fn glance_today(&self) -> Result<GlanceToday> {
        let today = Local::now().date_naive().to_string();
        let range = DateRange { from: Some(today.clone()), to: Some(today.clone()) };
        // The same function the register uses, so the card and the report beneath it can
        // never disagree about what today came to.
        let register = self.sales_register(&range)?;

        Ok(GlanceToday {
            date: today,
            invoice_count: register.totals.invoice_count,
            net_sales: register.totals.net_sales,
            collected: register.totals.collected,
            outstanding_created: register.totals.outstanding_created,
            low_stock_count: self.count_low_stock()?,
        })
    }

    // --------------------------------------------------------------- sync queue

    /// Queued rows nothing has sent yet, oldest first. Unbounded: used by tests and by
    /// anything that wants the whole backlog. The worker takes [`Db::next_sync_batch`].
    pub fn pending_sync_rows(&self) -> Result<Vec<SyncQueueRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, table_name, row_id, uid, op, payload_json, created_at,
                      updated_at_ms, origin_node, synced_at
               FROM sync_queue
              WHERE synced_at IS NULL
              ORDER BY id",
        )?;
        let rows = stmt.query_map([], sync_row_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The next batch to push, oldest first, capped at `limit`.
    ///
    /// Oldest first is load-bearing rather than tidy: an invoice's lines are queued after
    /// the invoice, and a customer before the invoice that references it, so sending in
    /// insertion order means the far end never sees a row whose parent has not arrived.
    /// A batch that fails is retried as the same batch, so that order survives retries.
    pub fn next_sync_batch(&self, limit: usize) -> Result<Vec<SyncQueueRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, table_name, row_id, uid, op, payload_json, created_at,
                      updated_at_ms, origin_node, synced_at
               FROM sync_queue
              WHERE synced_at IS NULL
              ORDER BY id
              LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], sync_row_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// How many rows are still waiting to be sent.
    pub fn pending_sync_count(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sync_queue WHERE synced_at IS NULL",
            [],
            |row| row.get(0),
        )?)
    }

    /// Marks rows as sent, in one transaction.
    ///
    /// Called only after the far end has answered 2xx. All or nothing: a partial mark
    /// would leave rows that were accepted looking unsent, and the next batch would send
    /// them again. Already-marked rows keep their original timestamp, so a duplicate call
    /// cannot rewrite history.
    pub fn mark_synced(&mut self, ids: &[i64]) -> Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }

        let stamp = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        let tx = self.conn.transaction()?;
        let mut marked = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE sync_queue SET synced_at = ?1 WHERE id = ?2 AND synced_at IS NULL",
            )?;
            for id in ids {
                marked += stmt.execute(params![stamp, id])?;
            }
        }
        tx.commit()?;
        Ok(marked)
    }

    /// Queued rows for one table, oldest first.
    pub fn pending_sync_rows_for(&self, table_name: &str) -> Result<Vec<SyncQueueRow>> {
        Ok(self.pending_sync_rows()?.into_iter().filter(|r| r.table_name == table_name).collect())
    }

    // ---------------------------------------------------------------- internals

    /// Resolves a caller's line against the item master and a price list.
    ///
    /// An explicit `rate` still wins — that is the override path, and it is what a future
    /// per-line discount will use. With no override the rate comes from the price list,
    /// **never** from `items.rate` directly: the base rate is the fallback inside
    /// [`Db::resolve_rate`], not a second source of truth here.
    fn price_line(
        &self,
        line: &NewInvoiceLine,
        price_list_id: i64,
    ) -> Result<(i64, DiscountedLine)> {
        let item = self
            .get_item(line.item_id)?
            .ok_or_else(|| CoreError::NotFound(format!("item {}", line.item_id)))?;
        // No quantity check here. A bill being *typed* has half-entered rows in it — a
        // cleared quantity box has to price as zero rather than throw the summary panel
        // away — so the "must be positive" rule belongs where a bill is saved, not where
        // one is priced. `create_invoice` and `add_line_item` enforce it.
        let rate = match line.rate {
            Some(rate) => rate,
            None => self.resolve_rate(item.id, price_list_id)?.rate,
        };
        Ok((
            item.id,
            DiscountedLine {
                qty: line.qty,
                rate,
                tax_rate: line.tax_rate.unwrap_or(item.tax_rate),
                discount_type: line.discount_type,
                discount_value: line.discount_value,
            },
        ))
    }

    /// Prices a whole invoice the way [`Db::create_invoice`] would, without saving it.
    ///
    /// The desktop calls this before saving, so the totals it compares against the screen
    /// are core's own — resolved through the customer's price list and discounted in the
    /// order GST requires — rather than a restatement of whatever the screen sent back.
    pub fn price_invoice(&self, new: &NewInvoice) -> Result<DiscountedTotals> {
        self.quote_invoice(
            Some(new.customer_id),
            "",
            &new.lines,
            new.invoice_discount_type,
            new.invoice_discount_value,
        )
    }

    /// Prices a bill that has not been saved, and may not even have a buyer yet.
    ///
    /// This is what the billing screen's summary panel shows, and it is the same code
    /// path the save runs: rates from the price list, then line discounts, then the
    /// invoice discount, then tax. Nothing about a total is worked out anywhere else.
    ///
    /// With a customer, **their** place of supply decides the GST split — not the one
    /// passed in. A screen that has the wrong state for a buyer cannot make the quote
    /// wrong, only its own caption. `place_of_supply` is used only when there is no
    /// customer yet, where it stands for "assume a local sale".
    pub fn quote_invoice(
        &self,
        customer_id: Option<i64>,
        place_of_supply: &str,
        lines: &[NewInvoiceLine],
        invoice_discount_type: DiscountType,
        invoice_discount_value: f64,
    ) -> Result<DiscountedTotals> {
        let customer = match customer_id {
            Some(id) => Some(
                self.get_customer(id)?
                    .ok_or_else(|| CoreError::NotFound(format!("customer {id}")))?,
            ),
            None => None,
        };

        let price_list_id = match &customer {
            Some(c) => self.price_list_for_customer(c.id)?.id,
            None => self.default_price_list()?.id,
        };
        let state = match &customer {
            Some(c) => c.place_of_supply.clone(),
            None => place_of_supply.to_string(),
        };

        let priced = lines
            .iter()
            .map(|l| {
                let (_, mut priced) = self.price_line(l, price_list_id)?;
                // A quantity mid-edit prices as nothing rather than as a credit: the
                // panel shows zero for that row and the totals stay readable.
                if !priced.qty.is_finite() || priced.qty < 0.0 {
                    priced.qty = 0.0;
                }
                Ok(priced)
            })
            .collect::<Result<Vec<_>>>()?;

        gst::compute_discounted_totals(
            &priced,
            invoice_discount_type,
            invoice_discount_value,
            &self.home_state,
            &state,
        )
    }

    // -------------------------------------------------- discount approval limit

    /// Settings key for the ceiling a cashier can discount to without an owner.
    pub const DISCOUNT_APPROVAL_KEY: &'static str = "discount_approval_threshold_pct";

    /// Total discount, as a percentage of the pre-discount subtotal, that a cashier may
    /// apply on their own. Different shops want different numbers, so it is a setting.
    pub fn discount_approval_threshold(&self) -> Result<f64> {
        Ok(self
            .get_setting(Self::DISCOUNT_APPROVAL_KEY)?
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
            .unwrap_or(DEFAULT_DISCOUNT_APPROVAL_PCT))
    }

    pub fn set_discount_approval_threshold(&mut self, percent: f64) -> Result<()> {
        if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
            return Err(CoreError::Invalid(
                "the approval threshold must be between 0 and 100 percent".into(),
            ));
        }
        self.set_setting(Self::DISCOUNT_APPROVAL_KEY, &percent.to_string())
    }

    // ----------------------------------------------------------------- barcodes

    /// Settings key for the scanner detection threshold, in milliseconds.
    pub const SCAN_THRESHOLD_KEY: &'static str = "barcode_scan_gap_ms";

    /// The largest average gap between keystrokes that still counts as a scan.
    ///
    /// A keyboard-wedge scanner types a whole barcode in a few milliseconds a character;
    /// a person types at a hundred and up. Fifty sits in the empty space between the two
    /// populations. It is a setting because scanner models differ, and a shop that buys a
    /// slow one should be able to use it without a new build.
    pub fn scan_threshold_ms(&self) -> Result<i64> {
        Ok(self
            .get_setting(Self::SCAN_THRESHOLD_KEY)?
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| (5..=500).contains(v))
            .unwrap_or(DEFAULT_SCAN_THRESHOLD_MS))
    }

    pub fn set_scan_threshold_ms(&mut self, ms: i64) -> Result<()> {
        if !(5..=500).contains(&ms) {
            return Err(CoreError::Invalid(
                "the scanner threshold must be between 5 and 500 milliseconds".into(),
            ));
        }
        self.set_setting(Self::SCAN_THRESHOLD_KEY, &ms.to_string())
    }

    /// The item carrying this exact barcode, if any.
    ///
    /// Exact match, deliberately — no `LIKE`, no trimming of leading zeros, no fuzzy
    /// fallback. A scan is not a search: the scanner read a specific code off a specific
    /// product, and the only honest answers are "this item" or "nothing". Guessing at a
    /// near miss would put the wrong thing on a bill, which is worse than saying no.
    ///
    /// Custom one-off items are excluded. They are created per bill and never carry a
    /// barcode, so one matching here would mean something has gone wrong upstream.
    pub fn find_item_by_barcode(&self, barcode: &str) -> Result<Option<Item>> {
        let code = barcode.trim();
        if code.is_empty() {
            return Ok(None);
        }
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {ITEM_COLUMNS} FROM items WHERE barcode = ?1 AND custom = 0"),
                [code],
                item_from_row,
            )
            .optional()?)
    }

    /// [`Db::find_item_by_barcode`] with the rate already resolved for one price list.
    ///
    /// A scan puts a line on the bill without the cashier ever seeing the picker, so the
    /// rate has to come from the same place the picker's would have. Reading the base
    /// rate here instead would quietly bill a customer off their own price list.
    pub fn find_item_by_barcode_priced(
        &self,
        barcode: &str,
        price_list_id: i64,
    ) -> Result<Option<PricedItem>> {
        let Some(item) = self.find_item_by_barcode(barcode)? else {
            return Ok(None);
        };
        let resolved = self.resolve_rate(item.id, price_list_id)?;
        Ok(Some(PricedItem {
            item,
            rate: resolved.rate,
            from_price_list: resolved.from_price_list,
        }))
    }

    // ------------------------------------------------------------------ analytics

    /// Everything billed in `range`, added up by SQLite.
    ///
    /// The Analytics pane displays these; it does not compute them. That is the same rule
    /// the billing screen follows — a figure somebody might file a return against is
    /// produced once, in one place, for every runtime.
    pub fn sales_summary(&self, range: &DateRange) -> Result<SalesSummary> {
        let (from, to) = (range.from.clone(), range.to.clone());

        let (invoice_count, subtotal, cgst, sgst, igst, grand_total): (
            i64,
            f64,
            f64,
            f64,
            f64,
            f64,
        ) = self.conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(subtotal), 0),
                    COALESCE(SUM(cgst), 0),
                    COALESCE(SUM(sgst), 0),
                    COALESCE(SUM(igst), 0),
                    COALESCE(SUM(grand_total), 0)
               FROM invoices
              WHERE (?1 IS NULL OR date >= ?1)
                AND (?2 IS NULL OR date <= ?2)
                AND cancelled_at IS NULL",
            params![from, to],
            |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?))
            },
        )?;

        // Credit notes are dated when they were issued, and counted in the range they fall
        // in — not pushed back to the invoice's date. A return in October reduces October,
        // which is the month somebody has to file.
        let (credit_note_count, credited_subtotal, credited_tax, credited_total): (
            i64,
            f64,
            f64,
            f64,
        ) = self.conn.query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(subtotal), 0),
                    COALESCE(SUM(cgst + sgst + igst), 0),
                    COALESCE(SUM(grand_total), 0)
               FROM credit_notes
              WHERE (?1 IS NULL OR date >= ?1)
                AND (?2 IS NULL OR date <= ?2)",
            params![from, to],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;

        let tax_total = gst::round_money(cgst + sgst + igst);

        Ok(SalesSummary {
            invoice_count,
            subtotal,
            cgst,
            sgst,
            igst,
            tax_total,
            grand_total,
            credit_note_count,
            credited_subtotal: gst::round_money(credited_subtotal),
            credited_tax: gst::round_money(credited_tax),
            credited_total: gst::round_money(credited_total),
            net_subtotal: gst::round_money(subtotal - credited_subtotal),
            net_tax: gst::round_money(tax_total - credited_tax),
            net_total: gst::round_money(grand_total - credited_total),
        })
    }

    /// One row per day that had billing, oldest first. A day with no sales is absent
    /// rather than zero: whether a gap is a gap or a zero is the caller's question.
    pub fn daily_totals(&self, range: &DateRange) -> Result<Vec<DailyTotal>> {
        let (from, to) = (range.from.clone(), range.to.clone());
        // A day appears if it had billing *or* credits: a day whose only activity was a
        // return is a real day with a real negative net, and dropping it would hide it.
        let mut stmt = self.conn.prepare(
            "SELECT d.date,
                    COALESCE(i.n, 0),
                    COALESCE(i.cgst_sgst, 0),
                    COALESCE(i.igst, 0),
                    COALESCE(i.billed, 0),
                    COALESCE(c.credited, 0)
               FROM (SELECT date FROM invoices
                      UNION SELECT date FROM credit_notes) d
               LEFT JOIN (SELECT date,
                                 COUNT(*) AS n,
                                 SUM(cgst + sgst) AS cgst_sgst,
                                 SUM(igst) AS igst,
                                 SUM(grand_total) AS billed
                            FROM invoices WHERE cancelled_at IS NULL
                           GROUP BY date) i ON i.date = d.date
               LEFT JOIN (SELECT date, SUM(grand_total) AS credited
                            FROM credit_notes GROUP BY date) c ON c.date = d.date
              WHERE (?1 IS NULL OR d.date >= ?1)
                AND (?2 IS NULL OR d.date <= ?2)
              ORDER BY d.date",
        )?;
        let rows = stmt.query_map(params![from, to], |row| {
            let grand_total: f64 = row.get(4)?;
            let credited_total: f64 = row.get(5)?;
            Ok(DailyTotal {
                date: row.get(0)?,
                invoice_count: row.get(1)?,
                cgst_sgst: row.get(2)?,
                igst: row.get(3)?,
                grand_total,
                credited_total,
                net_total: grand_total - credited_total,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// What sold, by revenue, best first.
    pub fn top_items(&self, range: &DateRange, limit: i64) -> Result<Vec<TopItem>> {
        self.top_items_sorted(range, limit, TopItemSort::Revenue)
    }

    /// [`Db::top_items`], ranked the way the caller asked.
    ///
    /// Two things about the arithmetic here are easy to get wrong and both were:
    ///
    /// **Revenue is `taxable_value`, not `line_total`.** `line_total` is `qty * rate`
    /// before any discount, so ranking on it credits an item with money the shop chose
    /// not to charge. `taxable_value` is what was actually earned on the line after its
    /// own discount and its share of the bill's.
    ///
    /// **Both sides of the subtraction must be on the same basis.** A credit note line's
    /// `line_total` is already `qty * effective_rate`, where the effective rate is the
    /// discounted one — so subtracting it from an undiscounted invoice figure compared
    /// two different things and quietly overstated every discounted item.
    pub fn top_items_sorted(
        &self,
        range: &DateRange,
        limit: i64,
        sort: TopItemSort,
    ) -> Result<Vec<TopItem>> {
        let (from, to) = (range.from.clone(), range.to.clone());
        // Ranked *after* credits. An item sold ten times and returned nine is not this
        // shop's best seller, and a list that said so would be worse than no list.
        let order = match sort {
            TopItemSort::Revenue => "net_revenue DESC, net_qty DESC",
            TopItemSort::Quantity => "net_qty DESC, net_revenue DESC",
        };

        let mut stmt = self.conn.prepare(&format!(
            "SELECT i.id,
                    i.item_code,
                    i.description,
                    COALESCE(s.qty, 0) - COALESCE(r.qty, 0) AS net_qty,
                    COALESCE(s.revenue, 0) - COALESCE(r.revenue, 0) AS net_revenue,
                    COALESCE(r.qty, 0),
                    COALESCE(r.revenue, 0),
                    CASE WHEN i.is_stock_tracked = 1 AND i.custom = 0
                         THEN COALESCE(i.stock_quantity, 0) END,
                    CASE WHEN i.is_stock_tracked = 1 AND i.custom = 0
                          AND i.low_stock_threshold IS NOT NULL
                          AND COALESCE(i.stock_quantity, 0) <= i.low_stock_threshold
                         THEN 1 ELSE 0 END,
                    NULLIF(TRIM(i.hsn_sac), '')
               FROM items i
               LEFT JOIN (SELECT l.item_id,
                                 SUM(l.qty) AS qty,
                                 SUM(l.taxable_value) AS revenue
                            FROM invoice_lines l
                            JOIN invoices v ON v.id = l.invoice_id
                           WHERE (?1 IS NULL OR v.date >= ?1)
                             AND (?2 IS NULL OR v.date <= ?2)
                             AND v.cancelled_at IS NULL
                           GROUP BY l.item_id) s ON s.item_id = i.id
               LEFT JOIN (SELECT cl.item_id,
                                 SUM(cl.qty) AS qty,
                                 SUM(cl.line_total) AS revenue
                            FROM credit_note_lines cl
                            JOIN credit_notes cn ON cn.id = cl.credit_note_id
                           WHERE (?1 IS NULL OR cn.date >= ?1)
                             AND (?2 IS NULL OR cn.date <= ?2)
                           GROUP BY cl.item_id) r ON r.item_id = i.id
              WHERE s.item_id IS NOT NULL OR r.item_id IS NOT NULL
              ORDER BY {order}
              LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![from, to, limit], |row| {
            Ok(TopItem {
                item_id: row.get(0)?,
                item_code: row.get(1)?,
                description: row.get(2)?,
                qty: round_qty(row.get(3)?),
                revenue: gst::round_money(row.get(4)?),
                credited_qty: round_qty(row.get(5)?),
                credited_revenue: gst::round_money(row.get(6)?),
                stock_quantity: row.get(7)?,
                low_stock: row.get::<_, i64>(8)? != 0,
                hsn_sac: row.get(9)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The dashboard's figures beyond [`Db::sales_summary`]; see [`DashboardFigures`].
    ///
    /// `limit` caps Top customers. Every slice is net of the credit notes issued in the
    /// range against invoices in that slice, as the web's dashboard counts them: a return
    /// in October comes off October, whichever month the invoice was raised in.
    pub fn dashboard_figures(&self, range: &DateRange, limit: i64) -> Result<DashboardFigures> {
        let (from, to) = (range.from.clone(), range.to.clone());

        let received: f64 = self.conn.query_row(
            "SELECT COALESCE(SUM(amount), 0) FROM payments
              WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)",
            params![from, to],
            |row| row.get(0),
        )?;

        // Today's position, not the period's: each customer's balance as the Customers
        // list works it out, and only the ones that owe. A customer holding credit with
        // the shop does not cancel out one who owes it.
        let pending: f64 = self.conn.query_row(
            "SELECT COALESCE(SUM(owed), 0) FROM (
                SELECT COALESCE((SELECT SUM(i.amount_due) FROM invoices i
                                  WHERE i.customer_id = c.id), 0)
                     - COALESCE((SELECT SUM(p.amount) FROM payments p
                                  WHERE p.customer_id = c.id
                                    AND p.invoice_id IS NULL), 0) AS owed
                  FROM customers c)
              WHERE owed > 0.005",
            [],
            |row| row.get(0),
        )?;

        let (cgst, sgst, igst): (f64, f64, f64) = self.conn.query_row(
            "SELECT COALESCE((SELECT SUM(cgst) FROM invoices
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)
                                 AND cancelled_at IS NULL), 0)
                  - COALESCE((SELECT SUM(cgst) FROM credit_notes
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)), 0),
                    COALESCE((SELECT SUM(sgst) FROM invoices
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)
                                 AND cancelled_at IS NULL), 0)
                  - COALESCE((SELECT SUM(sgst) FROM credit_notes
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)), 0),
                    COALESCE((SELECT SUM(igst) FROM invoices
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)
                                 AND cancelled_at IS NULL), 0)
                  - COALESCE((SELECT SUM(igst) FROM credit_notes
                               WHERE (?1 IS NULL OR date >= ?1) AND (?2 IS NULL OR date <= ?2)), 0)",
            params![from, to],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;

        // One query, grouped two ways: by customer for Top customers, and by whether the
        // customer has a GSTIN for B2B/B2C. Billed and credited are gathered separately and
        // joined on the key, so a slice with only credits in the range still appears.
        // Grouped two ways: by customer for Top customers, and by whether the customer has
        // a GSTIN for B2B/B2C. Billed and credited are gathered separately and joined on the
        // key, so a slice with only credits in the range still appears, netting negative.
        let net_shares = |key: &str, label: &str, by_customer: bool, cap: i64| {
            let sql = format!(
                "WITH billed AS (
                     SELECT {key} AS k, COUNT(*) AS n, SUM(v.grand_total) AS gross
                       FROM invoices v JOIN customers c ON c.id = v.customer_id
                      WHERE (?1 IS NULL OR v.date >= ?1) AND (?2 IS NULL OR v.date <= ?2)
                        AND v.cancelled_at IS NULL
                      GROUP BY k),
                   credited AS (
                     SELECT {key} AS k, SUM(cn.grand_total) AS amount
                       FROM credit_notes cn
                       JOIN invoices v ON v.id = cn.original_invoice_id
                       JOIN customers c ON c.id = v.customer_id
                      WHERE (?1 IS NULL OR cn.date >= ?1) AND (?2 IS NULL OR cn.date <= ?2)
                      GROUP BY k),
                   keys AS (SELECT k FROM billed UNION SELECT k FROM credited)
                 SELECT keys.k, {label}, COALESCE(b.gross, 0), COALESCE(r.amount, 0),
                        COALESCE(b.n, 0)
                   FROM keys
                   LEFT JOIN billed b ON b.k = keys.k
                   LEFT JOIN credited r ON r.k = keys.k
                  ORDER BY COALESCE(b.gross, 0) - COALESCE(r.amount, 0) DESC, keys.k
                  LIMIT ?3"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![from, to, cap], |row| {
                let gross: f64 = row.get(2)?;
                let credited: f64 = row.get(3)?;
                Ok(NetShare {
                    customer_id: if by_customer { Some(row.get(0)?) } else { None },
                    label: row.get(1)?,
                    gross: gst::round_money(gross),
                    credited: gst::round_money(credited),
                    net: gst::round_money(gross - credited),
                    invoice_count: row.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>().map_err(CoreError::from)
        };

        let registration = net_shares(
            "CASE WHEN TRIM(COALESCE(c.gstin, '')) <> '' THEN 1 ELSE 0 END",
            "CASE keys.k WHEN 1 THEN 'B2B · registered' ELSE 'B2C · unregistered' END",
            false,
            -1,
        )?;
        let top_customers = net_shares(
            "v.customer_id",
            "COALESCE((SELECT c2.name FROM customers c2 WHERE c2.id = keys.k), 'Counter sale')",
            true,
            limit,
        )?;

        Ok(DashboardFigures {
            received: gst::round_money(received),
            pending: gst::round_money(pending),
            cgst: gst::round_money(cgst),
            sgst: gst::round_money(sgst),
            igst: gst::round_money(igst),
            registration,
            top_customers,
        })
    }

    /// Who has to pay, as of `as_of` (`YYYY-MM-DD`): every invoice still owing, aged by
    /// how far past due it is, oldest due first — the web's Receivables report.
    ///
    /// `amount_due` already has payments and credit notes off it, and is zero on a
    /// cancelled invoice, so an invoice is open exactly when it is above zero.
    pub fn receivables(&self, as_of: &str) -> Result<Receivables> {
        let as_of_date = NaiveDate::parse_from_str(as_of, "%Y-%m-%d")
            .map_err(|_| CoreError::Invalid(format!("not a date: {as_of}")))?;
        let mut stmt = self.conn.prepare(
            "SELECT v.id, v.invoice_no, v.customer_id, c.name, v.date, v.amount_due,
                    COALESCE(v.due_date, v.date)
               FROM invoices v
               JOIN customers c ON c.id = v.customer_id
              WHERE v.amount_due > 0.005
                AND v.cancelled_at IS NULL
                AND v.date <= ?1
              ORDER BY COALESCE(v.due_date, v.date), v.id",
        )?;
        let rows = stmt.query_map([as_of], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, f64>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        let mut open = Vec::new();
        for row in rows {
            let (invoice_id, invoice_no, customer_id, customer_name, date, owed, due) = row?;
            let due = due.get(..10).unwrap_or(&due).to_string();
            let days = NaiveDate::parse_from_str(&due, "%Y-%m-%d")
                .map(|d| (as_of_date - d).num_days().max(0))
                .unwrap_or(0);
            open.push(OpenReceivable {
                invoice_id,
                invoice_no,
                customer_id,
                customer_name,
                date,
                due,
                outstanding: gst::round_money(owed),
                days_overdue: days,
                bucket: AgeingBucket::for_days(days),
            });
        }
        Ok(Receivables::from_open(as_of.to_string(), open))
    }

    /// How customers paid, biggest share first.
    pub fn payment_mix(&self, range: &DateRange) -> Result<Vec<PaymentMix>> {
        let (from, to) = (range.from.clone(), range.to.clone());
        // Credits are attributed to the payment type of the invoice they reverse: money
        // refunded on a card sale did not arrive as cash, whatever the refund itself was.
        let mut stmt = self.conn.prepare(
            "SELECT v.payment_type,
                    COUNT(*),
                    COALESCE(SUM(v.grand_total), 0)
                      - COALESCE((SELECT SUM(cn.grand_total)
                                    FROM credit_notes cn
                                    JOIN invoices vi ON vi.id = cn.original_invoice_id
                                   WHERE vi.payment_type = v.payment_type
                                     AND (?1 IS NULL OR cn.date >= ?1)
                                     AND (?2 IS NULL OR cn.date <= ?2)), 0) AS billed
               FROM invoices v
              WHERE (?1 IS NULL OR v.date >= ?1)
                AND (?2 IS NULL OR v.date <= ?2)
                AND v.cancelled_at IS NULL
              GROUP BY v.payment_type
              ORDER BY billed DESC",
        )?;
        let rows = stmt.query_map(params![from, to], |row| {
            Ok(PaymentMix {
                payment_type: row.get(0)?,
                invoice_count: row.get(1)?,
                grand_total: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ====================================================== applying a pulled row

    /// The cursor: the highest server sequence this node has taken.
    pub const SYNC_CURSOR_KEY: &'static str = "sync_cursor";

    pub fn sync_cursor(&self) -> Result<i64> {
        Ok(self
            .get_setting(Self::SYNC_CURSOR_KEY)?
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(0))
    }

    /// Moved only once every row of a page has been applied, so an interrupted pull is
    /// repeated rather than skipped.
    pub fn set_sync_cursor(&mut self, cursor: i64) -> Result<()> {
        self.set_setting(Self::SYNC_CURSOR_KEY, &cursor.to_string())
    }

    /// What this node holds for a uid: the latest stamp it knows for it, a tombstone's
    /// included.
    ///
    /// Counting the tombstone is what stops a deleted customer coming back. A till that
    /// was offline during the deletion still holds the old row and will push it; that
    /// push is older than the tombstone, so [`merge`] refuses it. Without this the
    /// customer would reappear and nobody would know why.
    ///
    /// It is one stamp among the others rather than the answer, because a tombstone can
    /// be outlived: a customer with bills keeps its row when the far end deletes it, and
    /// an edit made here afterwards is later than the deletion and has to count as such.
    fn held_stamp(&self, table: &str, uid: &str) -> Result<Option<Stamp>> {
        // A live row's stamp can come from either of two places, and the newer one is the
        // one that counts:
        //
        //   `sync_queue`   — this node wrote it. Every local write records itself there.
        //   `sync_applied` — it arrived from the far end, which logs nothing (that is the
        //                    echo guard), so the arrival is recorded here instead.
        //
        // A row that was pulled and then edited here has both, and the local edit is the
        // later of the two. Taking the max is what makes a replayed page a no-op while
        // still letting a local edit win against the copy it came from.
        let mut best: Option<Stamp> = self.tombstone_stamp(table, uid)?;
        let mut consider = |ms: i64, node: String| {
            let s = Stamp::new(ms, node);
            if best.as_ref().map_or(true, |b| s > *b) {
                best = Some(s);
            }
        };

        if let Some((ms, node)) = self
            .conn
            .query_row(
                "SELECT updated_at_ms, origin_node FROM sync_queue
                  WHERE table_name = ?1 AND uid = ?2
                  ORDER BY updated_at_ms DESC, id DESC LIMIT 1",
                params![table, uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        {
            consider(ms, node);
        }

        if let Some((ms, node)) = self
            .conn
            .query_row(
                "SELECT updated_at_ms, origin_node FROM sync_applied
                  WHERE table_name = ?1 AND uid = ?2",
                params![table, uid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        {
            consider(ms, node);
        }

        Ok(best)
    }

    /// The stamp of the tombstone this node holds for a uid, if it holds one.
    fn tombstone_stamp(&self, table: &str, uid: &str) -> Result<Option<Stamp>> {
        Ok(self
            .conn
            .query_row(
                "SELECT deleted_at_ms, origin_node FROM deletes WHERE table_name = ?1 AND uid = ?2",
                params![table, uid],
                |r| Ok(Stamp::new(r.get(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?)
    }

    /// Applies one row from the far end.
    ///
    /// Writes directly rather than through `create_customer` and friends: those log every
    /// write, and a logged pull would be pushed straight back, handed to the next node,
    /// logged again — the row would circulate forever. Nothing here touches `sync_queue`.
    ///
    /// Only the catalogue tables this node can merge are implemented; a row for anything
    /// else is reported as refused rather than guessed at, so an unknown table is visible
    /// instead of silently dropped.
    pub fn apply_remote(&mut self, row: &RemoteRow) -> Result<Applied> {
        let _guard = ApplyGuard::enter();
        let op = row.sync_op().map_err(CoreError::Invalid)?;

        // Not a table but an event about one: the office cancelled one of this till's
        // bills. It changes columns on that invoice and nothing else.
        //
        // Nor is the company profile: one row, the seller, which the office owns.
        let event = row.table_name.as_str();
        if event == crate::sync::INVOICE_CANCELLATIONS || event == crate::sync::COMPANY_PROFILE {
            let held = self.held_stamp(&row.table_name, &row.uid)?;
            let decision = merge(&row.table_name, held.as_ref(), &row.stamp(), op);
            if decision == Decision::Accept && op != SyncOp::Delete {
                if event == crate::sync::COMPANY_PROFILE {
                    self.apply_company_profile(row)?;
                } else {
                    self.apply_cancellation(row)?;
                }
                self.remember_applied(row)?;
            }
            return Ok(Applied {
                uid: row.uid.clone(),
                table_name: row.table_name.clone(),
                decision,
            });
        }

        let Some(spec) = crate::sync::spec_for(&row.table_name) else {
            return Ok(Applied {
                uid: row.uid.clone(),
                table_name: row.table_name.clone(),
                decision: Decision::Refuse("this node does not sync that table"),
            });
        };

        // WHICH local row this is about, before asking whether to take it. Not always the
        // one the sender's uid names: a record created independently on both nodes has
        // two uids, and the stamp that decides the merge belongs to the row we actually
        // hold, not to the uid we have never seen.
        let target = match self.identify(spec, row, op)? {
            Identified::Uid(uid) => uid,
            Identified::WaitingFor(parent) => {
                return Ok(Applied {
                    uid: row.uid.clone(),
                    table_name: row.table_name.clone(),
                    decision: Decision::Deferred(parent),
                });
            }
            Identified::Clashes(what) => {
                return Ok(Applied {
                    uid: row.uid.clone(),
                    table_name: row.table_name.clone(),
                    decision: Decision::Collision(what),
                });
            }
        };

        // Arriving under an alias, the row is also measured against that uid's own
        // tombstone: a stale copy of an identity the far end deleted must not come back
        // through the record it was joined to here.
        let mut held = self.held_stamp(&row.table_name, &target)?;
        if row.uid != target {
            if let Some(tomb) = self.tombstone_stamp(&row.table_name, &row.uid)? {
                if held.as_ref().map_or(true, |h| tomb > *h) {
                    held = Some(tomb);
                }
            }
        }
        let decision = merge(&row.table_name, held.as_ref(), &row.stamp(), op);

        if decision == Decision::Accept {
            if op == SyncOp::Delete {
                self.apply_delete(&row.table_name, &target, row)?;
            } else if let Some(missing) = self.apply_row(spec, &target, row)? {
                // A child whose parent has not arrived is held back, not dropped. The
                // server orders a page parents-first, but a page boundary can still fall
                // between the two — so the row waits for the next pull rather than
                // vanishing with nobody the wiser.
                return Ok(Applied {
                    uid: row.uid.clone(),
                    table_name: row.table_name.clone(),
                    decision: Decision::Deferred(missing),
                });
            } else {
                // A later edit undoes a deletion, so its tombstone is cleared rather than
                // left beside a live row: the tombstone of the uid the edit came under,
                // and the record's own.
                self.conn.execute(
                    "DELETE FROM deletes WHERE table_name = ?1 AND uid IN (?2, ?3)",
                    params![row.table_name, row.uid, target],
                )?;
            }
            // Remembered so a replayed page is cheap, and so the cursor can move.
            self.conn.execute(
                "INSERT INTO sync_applied (uid, table_name, server_seq, updated_at_ms, origin_node)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (table_name, uid) DO UPDATE
                   SET server_seq = excluded.server_seq,
                       updated_at_ms = excluded.updated_at_ms,
                       origin_node = excluded.origin_node,
                       applied_at = datetime('now')",
                params![
                    // Filed under the uid this node uses, which is what `held_stamp`
                    // reads back. Recording the sender's instead would make a replayed
                    // page look new whenever the two differ.
                    target,
                    row.table_name,
                    row.server_seq,
                    row.updated_at_ms,
                    row.origin_node
                ],
            )?;
        }

        Ok(Applied { uid: row.uid.clone(), table_name: row.table_name.clone(), decision })
    }

    /// Which local row an arriving row is about, or why it cannot be placed.
    ///
    /// Three answers, and the order they are tried in matters:
    ///
    ///  1. An alias we have already recorded. Once two identities are known to mean one
    ///     record, every later row under either uid goes to the same place.
    ///  2. A live row under the sender's own uid. The ordinary case, and the only one
    ///     that happens at all once a shop has been running a while.
    ///  3. A live row under the same natural key but a different uid. This is the same
    ///     real thing, recorded twice: the shipped 'Retail' price list that every node
    ///     seeds for itself, or an item both tills added while the office was off. The
    ///     two uids are aliased and ours stays canonical — for a catalogue row. For a
    ///     ledger row the same natural key means two documents issued one number, and
    ///     that is refused rather than merged.
    ///
    /// Nothing is aliased for a delete: a tombstone carries a uid and a reason, not a
    /// natural key, so there is nothing to recognise it by beyond an alias already held.
    fn identify(
        &mut self,
        spec: &crate::sync::TableSpec,
        row: &RemoteRow,
        op: SyncOp,
    ) -> Result<Identified> {
        let table = spec.table;
        let canonical = self.canonical_uid(table, &row.uid)?;

        // Already known under this uid, by alias or directly.
        if canonical != row.uid || self.row_id_by_uid(table, &canonical)?.is_some() {
            return Ok(Identified::Uid(canonical));
        }
        if spec.natural_key.is_empty() || op == SyncOp::Delete {
            return Ok(Identified::Uid(canonical));
        }

        let Some(payload) = row.payload.as_object() else {
            return Ok(Identified::Uid(canonical));
        };

        // The key, as values this node can compare. A key column that is a foreign key —
        // `item_prices` is keyed on its two parents — is matched on the LOCAL id, which
        // is why the parents have to be resolved before the key can be built at all.
        let mut wheres: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        for column in spec.natural_key {
            let value = match spec.parents.iter().find(|(c, _)| c == column) {
                Some((_, parent)) => {
                    let Some(parent_uid) =
                        payload.get(&format!("{column}_uid")).and_then(|v| v.as_str())
                    else {
                        // No parent uid sent: nothing to match on, so fall through to the
                        // ordinary insert and let the constraint speak if it must.
                        return Ok(Identified::Uid(canonical));
                    };
                    let parent_canonical = self.canonical_uid(parent, parent_uid)?;
                    match self.row_id_by_uid(parent, &parent_canonical)? {
                        Some(id) => rusqlite::types::Value::Integer(id),
                        None => return Ok(Identified::WaitingFor((*parent).to_string())),
                    }
                }
                None => match payload.get(*column) {
                    Some(v) if !v.is_null() => json_to_sql(v),
                    _ => return Ok(Identified::Uid(canonical)),
                },
            };
            wheres.push(format!("{column} = ?{}", wheres.len() + 1));
            values.push(value);
        }

        // Columns come from SYNC_TABLES, never from the payload's keys, so none of this
        // is anything a sender chose.
        let sql =
            format!("SELECT uid FROM {table} WHERE {} AND uid IS NOT NULL", wheres.join(" AND "));
        let params: Vec<&dyn rusqlite::ToSql> =
            values.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let theirs: Option<String> =
            self.conn.query_row(&sql, params.as_slice(), |r| r.get(0)).optional()?;

        let Some(ours) = theirs else {
            return Ok(Identified::Uid(canonical));
        };

        if crate::sync::class_of(table) == crate::sync::RecordClass::Ledger {
            let shown = spec
                .natural_key
                .iter()
                .filter_map(|c| payload.get(*c).map(|v| format!("{c} {v}")))
                .collect::<Vec<_>>()
                .join(", ");
            return Ok(Identified::Clashes(format!(
                "another {table} record here already has {shown} — two documents cannot \
                 share one number, so this one was not taken"
            )));
        }

        self.conn.execute(
            "INSERT INTO uid_aliases (table_name, alias_uid, canonical_uid)
             VALUES (?1, ?2, ?3)
             ON CONFLICT (table_name, alias_uid) DO UPDATE
               SET canonical_uid = excluded.canonical_uid",
            params![table, row.uid, ours],
        )?;
        Ok(Identified::Uid(ours))
    }

    /// The uid this node files a record under, which is the one it was sent under unless
    /// an alias says otherwise.
    fn canonical_uid(&self, table: &str, uid: &str) -> Result<String> {
        Ok(self
            .conn
            .query_row(
                "SELECT canonical_uid FROM uid_aliases
                  WHERE table_name = ?1 AND alias_uid = ?2",
                params![table, uid],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| uid.to_string()))
    }

    fn row_id_by_uid(&self, table: &str, uid: &str) -> Result<Option<i64>> {
        Ok(self
            .conn
            .query_row(&format!("SELECT id FROM {table} WHERE uid = ?1"), params![uid], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Remembered so a replayed page is cheap, and so the cursor can move.
    fn remember_applied(&mut self, row: &RemoteRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sync_applied (uid, table_name, server_seq, updated_at_ms, origin_node)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (table_name, uid) DO UPDATE
               SET server_seq = excluded.server_seq,
                   updated_at_ms = excluded.updated_at_ms,
                   origin_node = excluded.origin_node,
                   applied_at = datetime('now')",
            params![row.uid, row.table_name, row.server_seq, row.updated_at_ms, row.origin_node],
        )?;
        Ok(())
    }

    /// Marks a bill cancelled because the back office cancelled it.
    ///
    /// The invoice is found by its uid, which is the only name for it both ends share. A
    /// bill this till does not hold is not an error — the cancellation is remembered all
    /// the same, so a replay is a no-op — and a bill already marked keeps the first
    /// cancellation's time and reason rather than taking a later copy's.
    fn apply_cancellation(&mut self, row: &RemoteRow) -> Result<()> {
        let invoice_uid = row
            .payload
            .get("invoice_uid")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CoreError::Invalid("a cancellation must name its invoice".into()))?;
        let cancelled_at = row.payload.get("cancelled_at").and_then(|v| v.as_str());
        let reason = row.payload.get("reason").and_then(|v| v.as_str());

        // Nothing is owed on a cancelled bill, so its balance goes to zero with it; that
        // is what keeps it out of the customer's balance, the open invoices a payment can
        // go against, and the outstanding column of the customer list.
        self.conn.execute(
            "UPDATE invoices
                SET cancelled_at = COALESCE(?2, datetime('now')), cancel_reason = ?3,
                    amount_due = 0
              WHERE uid = ?1 AND cancelled_at IS NULL",
            params![invoice_uid, cancelled_at, reason],
        )?;
        Ok(())
    }

    /// When and why the back office cancelled a bill, if it did.
    pub fn invoice_cancellation(
        &self,
        invoice_id: i64,
    ) -> Result<Option<(String, Option<String>)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT cancelled_at, cancel_reason FROM invoices
                  WHERE id = ?1 AND cancelled_at IS NOT NULL",
                [invoice_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Writes one pulled row, whatever table it is for.
    ///
    /// Columns are read from the database rather than listed in code: a migration that
    /// adds a field gets it synced without anybody remembering to come back here, and a
    /// field the far end sends that we do not have is ignored rather than crashing a
    /// till on a version skew.
    ///
    /// Returns `Some(table)` when a parent has not arrived yet, so the caller can hold
    /// the row back instead of writing a child that points at nothing.
    fn apply_row(
        &mut self,
        spec: &crate::sync::TableSpec,
        target: &str,
        row: &RemoteRow,
    ) -> Result<Option<String>> {
        let Some(payload) = row.payload.as_object() else {
            return Err(CoreError::Invalid("a payload must be a JSON object".into()));
        };

        // Resolve every parent first. If one is missing there is no point writing
        // anything, and a half-written child is worse than a deferred one.
        let mut resolved: Vec<(&str, i64)> = Vec::new();
        for (column, parent) in spec.parents {
            let key = format!("{column}_uid");
            // Absent or null means a nullable foreign key, or a sender that predates
            // the uid fields. Either way there is nothing to resolve and nothing to set.
            if let Some(parent_uid) = payload.get(&key).and_then(|v| v.as_str()) {
                // Through the alias map: a child that points at the far end's 'Retail'
                // has to land against the 'Retail' row this node actually holds.
                let parent_canonical = self.canonical_uid(parent, parent_uid)?;
                let id = self.row_id_by_uid(parent, &parent_canonical)?;
                match id {
                    Some(id) => resolved.push((column, id)),
                    None => return Ok(Some((*parent).to_string())),
                }
            }
        }

        let columns = self.columns_of(spec.table)?;
        let mut names: Vec<String> = Vec::new();
        let mut values: Vec<rusqlite::types::Value> = Vec::new();

        for (name, value) in payload {
            // Skip what is not a column here, what this node owns, the key the far end
            // numbered in its own sequence, and the parent columns — those come from the
            // resolution above, not from the sender's integers.
            if !columns.contains(name)
                || name == "id"
                || name == "uid"
                || spec.local_only.contains(&name.as_str())
                || spec.parents.iter().any(|(c, _)| c == name)
            {
                continue;
            }
            names.push(name.clone());
            values.push(json_to_sql(value));
        }
        for (column, id) in &resolved {
            names.push((*column).to_string());
            values.push(rusqlite::types::Value::Integer(*id));
        }

        if names.is_empty() {
            return Err(CoreError::Invalid(format!(
                "nothing to write for {}: the payload has no column this node knows",
                spec.table
            )));
        }

        let table = spec.table;
        let existing = self.row_id_by_uid(table, target)?;

        // A flag only one row may hold has to be taken from whoever holds it, in this
        // same transaction. Two nodes each have exactly one default price list, and if
        // they are not the same list then writing the arriving one straight in is
        // rejected by the partial unique index — and the row is lost rather than merged.
        // Cleared before the write and set by it, in that order, which is the same order
        // `set_default_price_list` uses for the same reason.
        for column in spec.exclusive {
            let claimed = names
                .iter()
                .position(|n| n == column)
                .and_then(|i| values.get(i))
                .is_some_and(|v| matches!(v, rusqlite::types::Value::Integer(1)));
            if claimed {
                self.conn
                    .execute(&format!("UPDATE {table} SET {column} = 0 WHERE {column} = 1"), [])?;
            }
        }

        // Insert or update is decided by what is here, not by what the far end called
        // it: a node that missed the insert and received only a later update must still
        // end up with the row.
        match existing {
            Some(id) => {
                let sets: Vec<String> =
                    names.iter().enumerate().map(|(i, n)| format!("{n} = ?{}", i + 1)).collect();
                let mut params: Vec<&dyn rusqlite::ToSql> =
                    values.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
                params.push(&id);
                self.conn.execute(
                    &format!(
                        "UPDATE {table} SET {} WHERE id = ?{}",
                        sets.join(", "),
                        names.len() + 1
                    ),
                    params.as_slice(),
                )?;
            }
            None => {
                // The uid is supplied, so the trigger leaves it alone and the row keeps
                // the identity it has on every other node.
                let mut cols = names.clone();
                cols.push("uid".to_string());
                let mut vals = values.clone();
                vals.push(rusqlite::types::Value::Text(target.to_string()));
                let holes: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
                let params: Vec<&dyn rusqlite::ToSql> =
                    vals.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
                self.conn.execute(
                    &format!(
                        "INSERT INTO {table} ({}) VALUES ({})",
                        cols.join(", "),
                        holes.join(", ")
                    ),
                    params.as_slice(),
                )?;
            }
        }

        self.after_apply(spec.table, target)?;
        Ok(None)
    }

    /// The columns a table actually has, read from the schema.
    fn columns_of(&self, table: &str) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = stmt.query_map([], |r| r.get::<_, String>(1))?;
        Ok(names.collect::<rusqlite::Result<_>>()?)
    }

    /// Figures that are derived from the row just written, and so have to move with it.
    ///
    /// The owners of those figures are called rather than the arithmetic being repeated
    /// here — one function per derived number, which is the rule everywhere else in this
    /// file. They log their writes, which is right when a cashier causes them; the apply
    /// guard is what keeps that from echoing back out.
    fn after_apply(&mut self, table: &str, uid: &str) -> Result<()> {
        match table {
            // Money against a bill changes what the bill still owes.
            "payments" => {
                let invoice_id: Option<i64> = self
                    .conn
                    .query_row(
                        "SELECT invoice_id FROM payments WHERE uid = ?1",
                        params![uid],
                        |r| r.get(0),
                    )
                    .optional()?
                    .flatten();
                if let Some(invoice_id) = invoice_id {
                    let tx = self.conn.transaction()?;
                    Self::refresh_invoice_balance(&tx, invoice_id)?;
                    tx.commit()?;
                }
            }
            // So does a credit note against it.
            "credit_notes" => {
                let invoice_id: Option<i64> = self
                    .conn
                    .query_row(
                        "SELECT original_invoice_id FROM credit_notes WHERE uid = ?1",
                        params![uid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(invoice_id) = invoice_id {
                    let tx = self.conn.transaction()?;
                    Self::refresh_invoice_balance(&tx, invoice_id)?;
                    tx.commit()?;
                }
            }
            // Stock moved somewhere, and it is the same shop's shelves. The quantity
            // column is never taken from a pulled ITEM — that is this node's own running
            // total — but it is moved by a pulled MOVEMENT, which is the thing that
            // actually happened.
            "stock_movements" => {
                let moved: Option<(i64, f64)> = self
                    .conn
                    .query_row(
                        "SELECT item_id, quantity_change FROM stock_movements WHERE uid = ?1",
                        params![uid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((item_id, change)) = moved {
                    self.conn.execute(
                        "UPDATE items
                            SET stock_quantity = COALESCE(stock_quantity, 0) + ?1
                          WHERE id = ?2 AND is_stock_tracked = 1",
                        params![change, item_id],
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Deletes a catalogue row here and tells every other node.
    ///
    /// A deletion that is only local is worse than no deletion at all: the next pull
    /// brings the row straight back, and nobody can work out why. So the tombstone is
    /// written and queued in the same transaction as the removal — the same rule every
    /// other write in this file follows.
    ///
    /// Refused outright when the ledger still points at the row. A customer with bills
    /// or an item that has been sold is named by a record of something that happened,
    /// and removing it would orphan that record. The remedy is to stop using it, not to
    /// erase it.
    pub fn delete_catalogue_row(
        &mut self,
        table: &str,
        id: i64,
        reason: Option<&str>,
    ) -> Result<()> {
        if crate::sync::spec_for(table).is_none() {
            return Err(CoreError::Invalid(format!("{table} is not a table this node syncs")));
        }
        if crate::sync::class_of(table) == crate::sync::RecordClass::Ledger {
            return Err(CoreError::Invalid(format!(
                "{table} records what happened and cannot be deleted — issue a credit note \
                 or an adjustment instead"
            )));
        }

        let uid: String = self
            .conn
            .query_row(&format!("SELECT uid FROM {table} WHERE id = ?1"), params![id], |r| r.get(0))
            .optional()?
            .flatten()
            .ok_or_else(|| CoreError::NotFound(format!("{table} {id}")))?;

        if let Some(blocker) = self.ledger_reference(table, id)? {
            return Err(CoreError::Invalid(blocker));
        }

        let tx = self.conn.transaction()?;
        let node = node_of(&tx)?;

        // The rows that only exist because this one does, removed here rather than left
        // to the schema's ON DELETE CASCADE.
        //
        // The cascade would not fire: `PRAGMA foreign_keys` is off, which is SQLite's
        // default and has never been turned on here. Even with it on, a cascade is the
        // wrong mechanism for this — it deletes rows without queueing anything, so the
        // far end would keep its copies and go on pricing from a list that is gone here.
        // Each dependent gets its own tombstone, which is what makes the deletion
        // reproduce rather than merely happen.
        for (child, column) in
            DEPENDENTS.iter().filter(|(p, _, _)| *p == table).map(|(_, c, k)| (c, k))
        {
            let doomed: Vec<(i64, Option<String>)> = {
                let mut stmt =
                    tx.prepare(&format!("SELECT id, uid FROM {child} WHERE {column} = ?1"))?;
                let rows = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (child_id, child_uid) in &doomed {
                if let Some(child_uid) = child_uid {
                    tombstone(&tx, child, *child_id, child_uid, &node, reason)?;
                }
                tx.execute(&format!("DELETE FROM {child} WHERE id = ?1"), params![child_id])?;
            }
        }

        tombstone(&tx, table, id, &uid, &node, reason)?;
        tx.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Why this row cannot go, or `None` when it can.
    ///
    /// Shared by the local delete and the pulled one so that the two cannot disagree
    /// about what is safe to remove.
    fn ledger_reference(&self, table: &str, id: i64) -> Result<Option<String>> {
        let (sql, what) = match table {
            "customers" => (
                "SELECT count(*) FROM invoices WHERE customer_id = ?1",
                "this customer has been billed",
            ),
            "items" => (
                "SELECT (SELECT count(*) FROM invoice_lines WHERE item_id = ?1)
                      + (SELECT count(*) FROM credit_note_lines WHERE item_id = ?1)
                      + (SELECT count(*) FROM stock_movements WHERE item_id = ?1)",
                "this item has been sold or its stock has moved",
            ),
            "price_lists" => (
                "SELECT count(*) FROM customers WHERE price_list_id = ?1",
                "customers are billed from this list",
            ),
            _ => return Ok(None),
        };
        let used: i64 = self.conn.query_row(sql, params![id], |r| r.get(0))?;
        Ok((used > 0).then(|| format!("{what}, so it cannot be deleted")))
    }

    /// Records a tombstone and removes the row, if it is safe to remove.
    ///
    /// The tombstone is written whether or not the row is here: a node that never had it
    /// still has to remember that it is gone, or a later stale copy would bring it back.
    ///
    /// A record here can have more than one uid (one customer saved at two tills under
    /// one mobile is one row, the other till's uid an alias), and a deletion of any of
    /// them deletes the record: two nodes' copies of the same sample are one record, and
    /// clearing it on one node has to clear it on the other.
    ///
    /// The exception is a merge. The back office merges two records of one customer by
    /// deleting one uid and keeping the other, and says so (`merged_into`). When the
    /// kept uid is this same record here, the record lives on under it: only the
    /// merged-away uid is retired, and the row is neither deleted nor re-made.
    fn apply_delete(&mut self, table: &str, target: &str, row: &RemoteRow) -> Result<()> {
        let lives_on = match row.payload.get("merged_into").and_then(|v| v.as_str()) {
            Some(kept) if kept != row.uid => self.canonical_uid(table, kept)? == target,
            _ => false,
        };

        self.conn.execute(
            "INSERT INTO deletes (table_name, uid, deleted_at_ms, origin_node, reason)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (table_name, uid) DO UPDATE
               SET deleted_at_ms = excluded.deleted_at_ms,
                   origin_node = excluded.origin_node",
            params![
                table,
                if lives_on { row.uid.as_str() } else { target },
                row.updated_at_ms,
                row.origin_node,
                row.payload.get("reason").and_then(|v| v.as_str())
            ],
        )?;
        if lives_on {
            return Ok(());
        }

        // A customer with bills, or an item that has been sold, is referenced by the
        // ledger. Removing it would orphan a record of something that happened, so the
        // tombstone stands and the row stays — the far end's own delete should have been
        // refused for the same reason.
        // Checked by the same function the local delete uses, so the two cannot
        // disagree about what is safe to remove.
        let local_id = self.row_id_by_uid(table, target)?;
        if let Some(id) = local_id {
            if self.ledger_reference(table, id)?.is_none() {
                self.conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), params![id])?;
            }
        }
        Ok(())
    }
}

/// Which local row an arriving row turned out to be about.
enum Identified {
    /// File it under this uid.
    Uid(String),
    /// A parent has not arrived, so the row cannot even be identified yet, let alone
    /// written. Named so the caller can say what it is waiting for.
    WaitingFor(String),
    /// Its natural key belongs to a different record here.
    Clashes(String),
}

/// `(parent table, child table, the child's foreign key)` for rows that have no meaning
/// once their parent is gone.
///
/// Only catalogue parents appear here, because only a catalogue row can be deleted at
/// all. A ledger row's children are never orphaned by a delete that cannot happen.
const DEPENDENTS: &[(&str, &str, &str)] = &[
    ("price_lists", "item_prices", "price_list_id"),
    ("items", "item_prices", "item_id"),
    ("quotations", "quotation_lines", "quotation_id"),
];

/// Floating-point slack when comparing a credited quantity against what remains.
///
/// Quantities are `REAL`, so 7.0 minus three lots of 2.333… does not land exactly on
/// zero. Without this, crediting the last sliver of a line would be refused for a
/// rounding artefact the person on the screen cannot see.
const QTY_EPSILON: f64 = 1e-9;

/// The scanner threshold a shop gets before anybody changes it, in milliseconds.
const DEFAULT_SCAN_THRESHOLD_MS: i64 = 50;

/// Quantities to three decimals.
///
/// Not [`gst::round_money`]: this is not money, and a shop that sells cable by the metre
/// needs more than two places. Three is enough for grams and centimetres and few enough
/// that a running total does not drift into 0.30000000000000004.
fn round_qty(qty: f64) -> f64 {
    (qty * 1000.0).round() / 1000.0
}

/// A place of supply that is deliberately not the home state, used to reproduce an
/// inter-state split on a credit note without re-reading the customer's current address.
const INTER_STATE_PLACEHOLDER: &str = "__INTER_STATE__";

/// Highest credit note number issued in a financial year, or `None` for a fresh year.
/// Numeric order, for the reason [`HIGHEST_IN_SERIES`] gives.
fn highest_credit_note_no(conn: &Connection, tag: &str, fy: i32) -> Result<Option<String>> {
    let pattern = crate::numbering::series_like(crate::numbering::CREDIT_NOTE_PREFIX, tag, fy);
    highest_in_series(conn, "credit_notes", "credit_note_no", &pattern)
}

/// The highest number in one series, in NUMERIC order: longest first, then by text.
///
/// Not `MAX(no)`. Text order puts `RI-2026-9999` after `RI-2026-10000`, so from the
/// ten-thousandth document of a year the text maximum hands back a number already issued,
/// and the UNIQUE column refuses every document after it. Within one series everything
/// before the sequence is fixed by the pattern and the sequence is zero-padded to at least
/// four digits, so a longer number is a larger one and equal lengths compare as text.
const HIGHEST_IN_SERIES: &str = "SELECT {column} FROM {table} WHERE {column} LIKE ?1
      ORDER BY length({column}) DESC, {column} DESC LIMIT 1";

fn highest_in_series(
    conn: &Connection,
    table: &str,
    column: &str,
    pattern: &str,
) -> Result<Option<String>> {
    // Table and column are this file's constants, never input.
    let sql = HIGHEST_IN_SERIES.replace("{table}", table).replace("{column}", column);
    Ok(conn.query_row(&sql, [pattern], |row| row.get::<_, String>(0)).optional()?)
}

fn credit_note_from_row(row: &Row<'_>) -> rusqlite::Result<CreditNote> {
    Ok(CreditNote {
        id: row.get(0)?,
        credit_note_no: row.get(1)?,
        original_invoice_id: row.get(2)?,
        date: row.get(3)?,
        reason: row.get(4)?,
        subtotal: row.get(5)?,
        cgst: row.get(6)?,
        sgst: row.get(7)?,
        igst: row.get(8)?,
        grand_total: row.get(9)?,
        sync_status: row.get(10)?,
        created_at: row.get(11)?,
        created_by_user_id: row.get(12)?,
    })
}

/// Highest invoice number issued in a financial year, or `None` for a fresh year.
/// Numeric order, for the reason [`HIGHEST_IN_SERIES`] gives. Takes a connection rather
/// than `&self` so it can be called from inside the transaction that will insert the
/// number it hands back.
fn highest_invoice_no(conn: &Connection, tag: &str, fy: i32) -> Result<Option<String>> {
    let pattern = crate::numbering::series_like(crate::numbering::INVOICE_PREFIX, tag, fy);
    highest_in_series(conn, "invoices", "invoice_no", &pattern)
}

/// Inserts one invoice line and queues it. Shared by `create_invoice` and `add_line_item`.
fn insert_line(
    tx: &Transaction<'_>,
    invoice_id: i64,
    item_id: i64,
    billed: &DiscountedLine,
    computed: &PricedLine,
) -> Result<(i64, Option<String>)> {
    // The item's code as it stands now, frozen onto the line. Read inside the same
    // transaction as the insert, so the bill carries the code the item had when it sold.
    let hsn_sac: Option<String> = tx
        .query_row("SELECT hsn_sac FROM items WHERE id = ?1", [item_id], |r| r.get(0))
        .optional()?
        .flatten();
    tx.execute(
        "INSERT INTO invoice_lines
             (invoice_id, item_id, qty, rate, tax_rate, line_total,
              discount_type, discount_value, discount_amount, invoice_discount_share,
              taxable_value, hsn_sac)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            invoice_id,
            item_id,
            billed.qty,
            billed.rate,
            billed.tax_rate,
            computed.line_gross,
            billed.discount_type.as_str(),
            billed.discount_value,
            computed.discount_amount,
            computed.invoice_discount_share,
            computed.taxable_value,
            hsn_sac,
        ],
    )?;
    let id = tx.last_insert_rowid();

    let line = InvoiceLine {
        id,
        invoice_id,
        item_id,
        qty: billed.qty,
        rate: billed.rate,
        tax_rate: billed.tax_rate,
        line_total: computed.line_gross,
        discount_type: billed.discount_type,
        discount_value: billed.discount_value,
        discount_amount: computed.discount_amount,
        invoice_discount_share: computed.invoice_discount_share,
        taxable_value: computed.taxable_value,
        hsn_sac: hsn_sac.clone(),
    };
    enqueue(tx, "invoice_lines", id, SyncOp::Insert, &line)?;
    Ok((id, hsn_sac))
}

/* ----------------------------------------------------- suppressing the log
 *
 * While a pulled row is being applied, nothing this node does may be logged.
 *
 * The reason is the echo: a logged pull would be pushed back to the server, handed to
 * the next node, logged again — the row would circulate forever, growing an entry per
 * hop. The apply path writes its own rows directly and so avoids this by construction,
 * but it also has to call the owners of the derived figures — `refresh_invoice_balance`
 * when a payment arrives, `apply_stock_movement` when stock moves — and those log, as
 * they should when a cashier is the one causing the write.
 *
 * A flag threaded through twenty call sites would be forgotten by the twenty-first. A
 * thread-local set for the duration of the apply is not: it covers every helper those
 * owners call, however deep, and it cannot be left on because the guard restores it on
 * drop even if the apply returns early with an error.
 *
 * `Db` is used behind a Mutex and one call at a time, so "this thread" and "this apply"
 * are the same thing.
 */
thread_local! {
    static APPLYING_REMOTE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Suppresses change-log writes until it is dropped.
struct ApplyGuard(bool);

impl ApplyGuard {
    fn enter() -> Self {
        Self(APPLYING_REMOTE.with(|f| f.replace(true)))
    }
}

impl Drop for ApplyGuard {
    fn drop(&mut self) {
        APPLYING_REMOTE.with(|f| f.set(self.0));
    }
}

/// A JSON value as something SQLite can store.
///
/// Anything structured is stored as its JSON text rather than being rejected: a column
/// this node reads as a string is none the worse for it, and refusing would strand the
/// whole row over a field nobody here uses.
fn json_to_sql(value: &serde_json::Value) -> rusqlite::types::Value {
    use rusqlite::types::Value;
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Integer(i64::from(*b)),
        serde_json::Value::Number(n) => n
            .as_i64()
            .map(Value::Integer)
            .or_else(|| n.as_f64().map(Value::Real))
            .unwrap_or(Value::Null),
        serde_json::Value::String(s) => Value::Text(s.clone()),
        other => Value::Text(other.to_string()),
    }
}

/// The settings key holding this node's series tag.
const SERIES_TAG_KEY: &str = "series_tag";

/// The settings key holding this node's name. Read by the `sync_queue_stamp` trigger as
/// well as by Rust, so the spelling is load-bearing in two places.
const NODE_ID_KEY: &str = "node_id";

/// The longest a node id may be. Long enough for a shop's own naming, short enough to
/// read off a screen and repeat.
const MAX_NODE_ID: usize = 32;

/// Checks a node id, returning it in the form it will be stored in.
///
/// Upper case and hyphen-separated, because this is read aloud and typed back in. The
/// charset excludes anything that would make a stamp ambiguous when it is compared as a
/// string — the tie-break is a plain ordering over these, so whitespace at an end would
/// make two names that look identical order differently.
fn check_node_id(id: &str) -> Result<String> {
    let id = id.trim().to_ascii_uppercase();
    if id.is_empty() {
        return Err(CoreError::Invalid(
            "this node needs a name \u{2014} an unnamed node loses every tie when two tills edit \
             the same record at once"
                .into(),
        ));
    }
    if id.chars().count() > MAX_NODE_ID {
        return Err(CoreError::Invalid(format!(
            "a node name can be at most {MAX_NODE_ID} characters"
        )));
    }
    if !id.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-') {
        return Err(CoreError::Invalid(
            "a node name can only use letters, digits and hyphens".into(),
        ));
    }
    Ok(id)
}

/// This node's series tag, read off the transaction that is about to issue a number.
///
/// Read here rather than passed in for the same reason as `node_of`: the callers hold a
/// transaction borrowed from `self.conn`, which rules out calling the accessor. Reading
/// it inside the transaction that allocates the number also means the tag cannot change
/// between the two.
fn series_tag_of(conn: &Connection) -> Result<String> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [SERIES_TAG_KEY], |r| r.get(0))
        .optional()?
        .unwrap_or_default())
}

/// The node id, read off the transaction.
///
/// Read here rather than taken as an argument because the callers that need it hold a
/// transaction borrowed from `self.conn`, which rules out calling `get_setting` at the
/// point of use. Passing it in instead would mean every caller remembering to fetch it
/// first, and one that forgot would write a tombstone attributed to nobody.
fn node_of(tx: &Transaction<'_>) -> Result<String> {
    Ok(tx
        .query_row("SELECT value FROM settings WHERE key = 'node_id'", [], |r| r.get(0))
        .optional()?
        .unwrap_or_default())
}

/// One row as a JSON object, keyed by its own column names.
///
/// The alternative is hand-writing a payload per table, which is how the two halves of
/// sync drift apart: a migration adds a column, the apply path picks it up from
/// `PRAGMA table_info` without being told, and the send path keeps omitting it until
/// somebody notices a field that never crosses. Reading the row back out of the table it
/// was just written to means the payload is the row, by construction.
fn row_as_json(tx: &Transaction<'_>, table_name: &str, row_id: i64) -> Result<serde_json::Value> {
    // `table_name` is a literal at every call site, never anything a user typed. It
    // cannot be bound: SQLite takes parameters for values, not for identifiers.
    let mut stmt = tx.prepare(&format!("SELECT * FROM {table_name} WHERE id = ?1"))?;
    let names: Vec<String> = stmt.column_names().into_iter().map(str::to_string).collect();
    let mut rows = stmt.query(params![row_id])?;
    let Some(row) = rows.next()? else {
        return Err(CoreError::NotFound(format!("{table_name} {row_id}")));
    };

    let mut map = serde_json::Map::with_capacity(names.len());
    for (i, name) in names.iter().enumerate() {
        map.insert(name.clone(), sql_to_json(row.get_ref(i)?));
    }
    Ok(serde_json::Value::Object(map))
}

fn sql_to_json(value: rusqlite::types::ValueRef<'_>) -> serde_json::Value {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(i) => serde_json::Value::from(i),
        // A rate that cannot be represented goes as null rather than as a wrong number.
        ValueRef::Real(f) => serde_json::Number::from_f64(f)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        ValueRef::Text(t) => serde_json::Value::String(String::from_utf8_lossy(t).into_owned()),
        // Nothing synced stores a blob. If something ever does, it needs a considered
        // encoding rather than whatever `to_string` would produce.
        ValueRef::Blob(_) => serde_json::Value::Null,
    }
}

/// Queues a row by reading its own columns back out of the table.
fn enqueue_row(tx: &Transaction<'_>, table_name: &str, row_id: i64, op: SyncOp) -> Result<()> {
    // Checked before the read so an apply does not pay for a payload it will discard.
    if APPLYING_REMOTE.with(|f| f.get()) {
        return Ok(());
    }
    let payload = row_as_json(tx, table_name, row_id)?;
    enqueue(tx, table_name, row_id, op, &payload)
}

/// Records a deletion: the outbound entry and the local tombstone.
///
/// The caller does the `DELETE` itself, and must do it *after* calling this — `enqueue`
/// reads the row's uid off the table, so once the row is gone there is nothing left to
/// read it from.
///
/// Shared by every delete path so they cannot disagree about what a deletion looks like.
/// A path that wrote one and not the other would be a row that comes back on the next
/// pull, or a row that vanishes everywhere with no record of why.
fn tombstone(
    tx: &Transaction<'_>,
    table_name: &str,
    row_id: i64,
    uid: &str,
    node: &str,
    reason: Option<&str>,
) -> Result<()> {
    enqueue(
        tx,
        table_name,
        row_id,
        SyncOp::Delete,
        &serde_json::json!({ "uid": uid, "reason": reason }),
    )?;

    tx.execute(
        "INSERT INTO deletes (table_name, uid, deleted_at_ms, origin_node, reason)
         VALUES (?1, ?2, CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER), ?3, ?4)
         ON CONFLICT (table_name, uid) DO UPDATE
           SET deleted_at_ms = excluded.deleted_at_ms,
               origin_node = excluded.origin_node,
               reason = excluded.reason",
        params![table_name, uid, node, reason],
    )?;
    Ok(())
}

/// Queues a change for a later stage to send. Always called inside the transaction that
/// makes the change it describes.
fn enqueue<T: Serialize>(
    tx: &Transaction<'_>,
    table_name: &str,
    row_id: i64,
    op: SyncOp,
    payload: &T,
) -> Result<()> {
    // A row this node is only copying from the far end is not news to anybody. Checked
    // first so an apply costs nothing beyond the write it actually wanted.
    if APPLYING_REMOTE.with(|f| f.get()) {
        return Ok(());
    }

    let payload_json = serde_json::to_string(payload)?;

    // The row's global identity, copied into the log so the far end has something to key
    // on. Read here rather than passed in because the uid is filled by a trigger on the
    // business table, which has already fired by this point — the insert that caused
    // this call is earlier in the same transaction.
    //
    // `table_name` is a literal at all twenty call sites, never anything a user typed,
    // so formatting it into the statement is safe. It cannot be bound: SQLite takes
    // parameters for values, not for identifiers.
    let uid: Option<String> = tx
        .query_row(&format!("SELECT uid FROM {table_name} WHERE id = ?1"), params![row_id], |r| {
            r.get(0)
        })
        .optional()?
        .flatten();

    // Each foreign key's UID goes out beside its integer id. The far end cannot do
    // anything with our integer — it numbers its own rows — so without this a pulled
    // invoice line would have nowhere to attach. Table-driven from SYNC_TABLES, which
    // the apply path reads too, so the two directions cannot disagree about who the
    // parents are.
    let payload_json = match crate::sync::spec_for(table_name) {
        Some(spec) if !spec.parents.is_empty() => {
            let mut value: serde_json::Value = serde_json::from_str(&payload_json)?;
            if let Some(map) = value.as_object_mut() {
                for (column, parent) in spec.parents {
                    let parent_id = map.get(*column).and_then(|v| v.as_i64());
                    let parent_uid: Option<String> = match parent_id {
                        Some(id) => tx
                            .query_row(
                                &format!("SELECT uid FROM {parent} WHERE id = ?1"),
                                params![id],
                                |r| r.get(0),
                            )
                            .optional()?
                            .flatten(),
                        None => None,
                    };
                    map.insert(
                        format!("{column}_uid"),
                        match parent_uid {
                            Some(u) => serde_json::Value::String(u),
                            None => serde_json::Value::Null,
                        },
                    );
                }
            }
            serde_json::to_string(&value)?
        }
        _ => payload_json,
    };

    tx.execute(
        "INSERT INTO sync_queue (table_name, row_id, uid, op, payload_json)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![table_name, row_id, uid, op.as_str(), payload_json],
    )?;
    Ok(())
}

/// Failed attempts inside the window before a username is shut out.
pub const MAX_FAILED_LOGINS: i64 = 5;

/// How long failures are remembered for, in minutes. Attempts age out of this window on
/// their own; nothing resets it early.
///
/// One minute is short for a lockout. It is enough to make guessing at bcrypt speed
/// pointless — five tries a minute is not a brute force — while keeping a mistyped
/// password from costing a counter its next customer. Raise it if this ever faces
/// anything but a shop floor.
pub const LOGIN_WINDOW_MINUTES: i64 = 1;

/// One spelling of a username, used by the credential check and the limiter alike.
///
/// Shared deliberately. If the two disagreed, "PRIYA" and "priya" would be one account to
/// sign in as and two buckets to count against, and five attempts each would be ten.
pub fn normalise_username(username: &str) -> String {
    username.trim().to_lowercase()
}

/// A real bcrypt hash of a value nobody knows, verified against when no such user
/// exists so that a missing username costs the same time as a wrong password.
const DUMMY_HASH: &str = "$2b$12$C6UzMDM.H6dfI/f/IKcEeODuLPFbCMovVlIVoiUCnLPRTOBzHfyOq";

fn user_from_row(row: &Row<'_>) -> rusqlite::Result<User> {
    let role: String = row.get(3)?;
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        role: Role::parse(&role).unwrap_or(Role::Cashier),
        created_at: row.get(4)?,
    })
}

fn price_list_from_row(row: &Row<'_>) -> rusqlite::Result<PriceList> {
    Ok(PriceList {
        id: row.get(0)?,
        name: row.get(1)?,
        is_default: row.get::<_, i64>(2)? != 0,
        created_at: row.get(3)?,
    })
}

fn customer_from_row(row: &Row<'_>) -> rusqlite::Result<Customer> {
    Ok(Customer {
        id: row.get(0)?,
        name: row.get(1)?,
        gstin: row.get(2)?,
        place_of_supply: row.get(3)?,
        mobile: row.get(4)?,
        price_list_id: row.get(5)?,
        credit_limit: row.get(6)?,
        // By name, so the queries that add their own columns after the customer's keep
        // their positions.
        address: row.get("address")?,
    })
}

/// A billing address as typed, ready to store: trimmed, blank meaning none, and no
/// longer than the back office keeps (500 characters).
fn clean_address(address: Option<&str>) -> Result<Option<String>> {
    let address = address.map(str::trim).filter(|a| !a.is_empty());
    if let Some(a) = address {
        if a.chars().count() > 500 {
            return Err(CoreError::Invalid("the address is longer than 500 characters".into()));
        }
    }
    Ok(address.map(String::from))
}

fn payment_from_row(row: &Row<'_>) -> rusqlite::Result<Payment> {
    Ok(Payment {
        id: row.get(0)?,
        customer_id: row.get(1)?,
        invoice_id: row.get(2)?,
        amount: row.get(3)?,
        payment_method: row.get(4)?,
        date: row.get(5)?,
        notes: row.get(6)?,
        sync_status: row.get(7)?,
        created_at: row.get(8)?,
        created_by_user_id: row.get(9)?,
    })
}

fn item_from_row(row: &Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        item_code: row.get(1)?,
        description: row.get(2)?,
        rate: row.get(3)?,
        tax_rate: row.get(4)?,
        uom: row.get(5)?,
        custom: row.get::<_, i64>(6)? != 0,
        is_stock_tracked: row.get::<_, i64>(7)? != 0,
        stock_quantity: row.get(8)?,
        low_stock_threshold: row.get(9)?,
        barcode: row.get(10)?,
        hsn_sac: row.get(11)?,
    })
}

/// [`InvoiceTerms`] as stored: trimmed, blanks as nothing, and checked against the web's
/// rules so a bill the till accepts is one the back office accepts too.
fn clean_terms(terms: &InvoiceTerms, date: NaiveDate) -> Result<InvoiceTerms> {
    let text = |value: &Option<String>| {
        value.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
    };
    let due_date = match text(&terms.due_date) {
        None => None,
        Some(d) => {
            let due = NaiveDate::parse_from_str(&d, "%Y-%m-%d")
                .map_err(|_| CoreError::Invalid(format!("due date must be YYYY-MM-DD, got {d}")))?;
            if due < date {
                return Err(CoreError::Invalid(
                    "the due date cannot be before the invoice date".into(),
                ));
            }
            Some(due.to_string())
        }
    };
    let reference_no = text(&terms.reference_no);
    if reference_no.as_ref().is_some_and(|r| r.chars().count() > 80) {
        return Err(CoreError::Invalid("the reference is longer than 80 characters".into()));
    }
    let notes = text(&terms.notes);
    if notes.as_ref().is_some_and(|n| n.chars().count() > 2000) {
        return Err(CoreError::Invalid("the notes are longer than 2,000 characters".into()));
    }
    Ok(InvoiceTerms { due_date, reference_no, notes, reverse_charge: terms.reverse_charge })
}

fn invoice_from_row(row: &Row<'_>) -> rusqlite::Result<Invoice> {
    Ok(Invoice {
        id: row.get(0)?,
        invoice_no: row.get(1)?,
        date: row.get(2)?,
        customer_id: row.get(3)?,
        subtotal: row.get(4)?,
        cgst: row.get(5)?,
        sgst: row.get(6)?,
        igst: row.get(7)?,
        grand_total: row.get(8)?,
        payment_type: row.get(9)?,
        sync_status: row.get(10)?,
        created_at: row.get(11)?,
        created_by_user_id: row.get(12)?,
        pre_discount_subtotal: row.get(13)?,
        discount_amount: row.get(14)?,
        invoice_discount_type: discount_type_from(row.get::<_, String>(15)?),
        invoice_discount_value: row.get(16)?,
        invoice_discount_amount: row.get(17)?,
        amount_paid: row.get(18)?,
        amount_due: row.get(19)?,
        payment_status: PaymentStatus::parse(&row.get::<_, String>(20)?)
            .unwrap_or(PaymentStatus::Unpaid),
        cancelled_at: row.get(21)?,
        cancel_reason: row.get(22)?,
        due_date: row.get(23)?,
        reference_no: row.get(24)?,
        notes: row.get(25)?,
        reverse_charge: row.get::<_, i64>(26)? != 0,
    })
}

/// One invoice, read inside a transaction. Used by the balance refresh so the row it
/// queues for sync is the row it just wrote.
fn invoice_by_id(tx: &Transaction<'_>, id: i64) -> Result<Option<Invoice>> {
    Ok(tx
        .query_row(
            &format!("SELECT {INVOICE_COLUMNS} FROM invoices WHERE id = ?1"),
            [id],
            invoice_from_row,
        )
        .optional()?)
}

/// Writes one payment row and queues it. Both halves of a split payment come through
/// here, so neither can be recorded differently from the other.
#[allow(clippy::too_many_arguments)]
fn insert_payment(
    tx: &Transaction<'_>,
    customer_id: i64,
    invoice_id: Option<i64>,
    amount: f64,
    method: &str,
    date: &str,
    notes: Option<&str>,
    created_at: &str,
    created_by_user_id: Option<i64>,
) -> Result<Payment> {
    tx.execute(
        "INSERT INTO payments
             (customer_id, invoice_id, amount, payment_method, date, notes, sync_status,
              created_at, created_by_user_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
        params![
            customer_id,
            invoice_id,
            amount,
            method,
            date,
            notes,
            created_at,
            created_by_user_id
        ],
    )?;
    let payment = Payment {
        id: tx.last_insert_rowid(),
        customer_id,
        invoice_id,
        amount,
        payment_method: method.to_string(),
        date: date.to_string(),
        notes: notes.map(String::from),
        sync_status: "pending".to_string(),
        created_at: created_at.to_string(),
        created_by_user_id,
    };
    enqueue(tx, "payments", payment.id, SyncOp::Insert, &payment)?;
    Ok(payment)
}

fn line_from_row(row: &Row<'_>) -> rusqlite::Result<InvoiceLine> {
    Ok(InvoiceLine {
        id: row.get(0)?,
        invoice_id: row.get(1)?,
        item_id: row.get(2)?,
        qty: row.get(3)?,
        rate: row.get(4)?,
        tax_rate: row.get(5)?,
        line_total: row.get(6)?,
        discount_type: discount_type_from(row.get::<_, String>(7)?),
        discount_value: row.get(8)?,
        discount_amount: row.get(9)?,
        invoice_discount_share: row.get(10)?,
        taxable_value: row.get(11)?,
        hsn_sac: row.get(12)?,
    })
}

/// A stored discount type, or `None` for anything unrecognised.
///
/// A row whose type could not be parsed must read as "not discounted" rather than be
/// guessed at — and because `discount_amount` and `taxable_value` are stored separately,
/// the money on such a row is still right even if the label is lost.
fn discount_type_from(stored: String) -> DiscountType {
    DiscountType::parse(&stored).unwrap_or(DiscountType::None)
}

fn sync_row_from_row(row: &Row<'_>) -> rusqlite::Result<SyncQueueRow> {
    Ok(SyncQueueRow {
        id: row.get(0)?,
        table_name: row.get(1)?,
        row_id: row.get(2)?,
        uid: row.get(3)?,
        op: row.get(4)?,
        payload_json: row.get(5)?,
        created_at: row.get(6)?,
        updated_at_ms: row.get(7)?,
        origin_node: row.get(8)?,
        synced_at: row.get(9)?,
    })
}

/// `YYYY-MM-DD`, or `None` for an absent or blank date.
///
/// Shared by the quotation writers so "no expiry" and "a date somebody mistyped" cannot
/// end up meaning the same thing.
fn parse_date(raw: Option<&str>) -> Result<Option<NaiveDate>> {
    match raw.map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => NaiveDate::parse_from_str(d, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| CoreError::Invalid(format!("date must be YYYY-MM-DD, got {d}"))),
        None => Ok(None),
    }
}

/// Numeric order, for the reason [`HIGHEST_IN_SERIES`] gives.
fn highest_quote_no(conn: &Connection, tag: &str, fy: i32) -> Result<Option<String>> {
    let pattern = crate::numbering::series_like(crate::numbering::QUOTE_PREFIX, tag, fy);
    highest_in_series(conn, "quotations", "quote_no", &pattern)
}

fn quotation_from_row(row: &Row<'_>) -> rusqlite::Result<Quotation> {
    let status: String = row.get(5)?;
    let discount_type: String = row.get(8)?;
    Ok(Quotation {
        id: row.get(0)?,
        quote_no: row.get(1)?,
        date: row.get(2)?,
        valid_until: row.get(3)?,
        customer_id: row.get(4)?,
        // A status this build does not know reads as a draft rather than failing the
        // whole list: one unreadable row must not hide the other four hundred.
        status: QuoteStatus::parse(&status).unwrap_or(QuoteStatus::Draft),
        pre_discount_subtotal: row.get(6)?,
        discount_amount: row.get(7)?,
        invoice_discount_type: DiscountType::parse(&discount_type).unwrap_or_default(),
        invoice_discount_value: row.get(9)?,
        invoice_discount_amount: row.get(10)?,
        subtotal: row.get(11)?,
        cgst: row.get(12)?,
        sgst: row.get(13)?,
        igst: row.get(14)?,
        grand_total: row.get(15)?,
        converted_invoice_id: row.get(16)?,
        notes: row.get(17)?,
        sync_status: row.get(18)?,
        created_at: row.get(19)?,
        updated_at: row.get(20)?,
        created_by_user_id: row.get(21)?,
    })
}

fn quotation_line_from_row(row: &Row<'_>) -> rusqlite::Result<QuotationLine> {
    let discount_type: String = row.get(7)?;
    Ok(QuotationLine {
        id: row.get(0)?,
        quotation_id: row.get(1)?,
        item_id: row.get(2)?,
        qty: row.get(3)?,
        rate: row.get(4)?,
        tax_rate: row.get(5)?,
        line_total: row.get(6)?,
        discount_type: DiscountType::parse(&discount_type).unwrap_or_default(),
        discount_value: row.get(8)?,
        discount_amount: row.get(9)?,
        invoice_discount_share: row.get(10)?,
        taxable_value: row.get(11)?,
    })
}

/// Which side of the GST summary a query is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GstSide {
    Sales,
    Credits,
}

/// Adds up a set of per-rate rows.
fn total_rate_rows(rows: &[GstRateRow]) -> GstRateTotals {
    let mut totals = GstRateTotals::default();
    for row in rows {
        totals.taxable_value += row.taxable_value;
        totals.cgst += row.cgst;
        totals.sgst += row.sgst;
        totals.igst += row.igst;
    }
    totals.taxable_value = gst::round_money(totals.taxable_value);
    totals.cgst = gst::round_money(totals.cgst);
    totals.sgst = gst::round_money(totals.sgst);
    totals.igst = gst::round_money(totals.igst);
    totals.tax_total = gst::round_money(totals.cgst + totals.sgst + totals.igst);
    totals
}
