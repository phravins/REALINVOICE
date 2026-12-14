//! RealInvoice Office Console — the Tauri shell.
//!
//! Stage 1 wires the native shell to `realinvoice-core` and proves the `invoke()` path
//! end to end: a native window, a tab row, and a Billing pane that can resolve a customer
//! and list the day's invoices out of this node's own SQLite file. The full transaction
//! screen is stage 2.

pub mod commands;
pub mod pdf;
pub mod state;

use tauri::Manager;

pub use state::{AppState, DB_FILE_NAME, NODE_PREFIX};

/// Boots the Office Console.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            let state = AppState::new(dir.join(DB_FILE_NAME))?;

            // The push worker runs on Tauri's own runtime, which is where the commands
            // run too. It never blocks startup: with no endpoint configured — or with one
            // that is unreachable — it simply idles or retries, and billing is unaffected
            // either way.
            let config = state.sync_config().map_err(std::io::Error::other)?;
            let (handle, worker) = realinvoice_core::sync::start(state.db_arc(), config);
            state.set_sync(handle);
            tauri::async_runtime::spawn(worker);

            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Reachable without a session; everything below it requires one.
            commands::auth_status,
            commands::create_first_user,
            commands::login,
            commands::logout,
            commands::change_password,
            commands::get_theme,
            commands::set_theme,
            commands::node_status,
            commands::app_info,
            commands::list_users,
            commands::create_user,
            commands::search_customer,
            commands::create_customer,
            commands::update_customer,
            commands::search_item,
            commands::scan_item,
            commands::scan_threshold_ms,
            commands::set_scan_threshold_ms,
            commands::list_items,
            commands::check_stock,
            commands::sales_register,
            commands::gst_summary,
            commands::top_items_report,
            commands::glance_today,
            commands::export_report,
            commands::create_quotation,
            commands::update_quotation,
            commands::get_quotation,
            commands::list_quotations,
            commands::set_quotation_status,
            commands::expire_quotations,
            commands::quotation_price_changes,
            commands::convert_quotation,
            commands::count_low_stock,
            commands::stock_ledger,
            commands::record_purchase,
            commands::list_purchases,
            commands::adjust_stock,
            commands::count_items,
            commands::save_item,
            commands::delete_record,
            commands::create_custom_item,
            commands::clear_demo_data,
            commands::price_lists,
            commands::price_list_for_customer,
            commands::default_price_list,
            commands::create_price_list,
            commands::rename_price_list,
            commands::set_default_price_list,
            commands::set_customer_price_list,
            commands::item_prices,
            commands::set_item_prices,
            commands::resolve_rates,
            commands::discount_approval_threshold,
            commands::set_discount_approval_threshold,
            commands::list_customers,
            commands::customer_ledger,
            commands::customer_balance,
            commands::record_payment,
            commands::set_credit_limit,
            commands::check_credit_limit,
            commands::analytics,
            commands::receivables,
            commands::sync_status,
            commands::sync_now,
            commands::set_sync_endpoint,
            commands::set_sync_token,
            commands::set_sync_signing_secret,
            commands::set_sync_auto,
            commands::set_node_id,
            commands::series_tag,
            commands::set_series_tag,
            commands::company_profile,
            commands::save_company_profile,
            commands::create_invoice,
            commands::add_line_item,
            commands::list_todays_invoices,
            commands::list_invoices,
            commands::invoice_detail,
            commands::save_invoice_pdf,
            commands::creditable_lines,
            commands::create_credit_note,
            commands::credit_history,
            commands::quote_invoice,
        ])
        .run(tauri::generate_context!())
        .expect("error while running the RealInvoice Office Console");
}
