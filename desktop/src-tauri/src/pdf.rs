//! Saving the invoice on screen as a PDF, as the web's "Download PDF" does.
//!
//! The PDF is the app's own WebView printing the page to a file, through the same print
//! rules the Print button uses: the invoice document alone, on A4, with its backgrounds.
//! So the file is the bill that prints, not a second layout that could drift from it,
//! and nothing new ships with the app to draw it. Each platform's WebView has the call:
//!
//!   Windows  WebView2's `ICoreWebView2_7::PrintToPdf`.
//!   Linux    WebKitGTK's print operation, sent to GTK's "Print to File" printer.
//!
//! The caller puts the document in the print sheet first; this only prints it.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use tauri::WebviewWindow;

/// How long a print to PDF may take before it is reported as failed. A bill of a few
/// pages writes in well under a second; this only stops a stuck print hanging the UI.
const PRINT_TIMEOUT: Duration = Duration::from_secs(60);

/// Prints the window's page to `path` as a PDF and waits for the file.
pub async fn print_to_pdf(window: &WebviewWindow, path: &Path) -> Result<(), String> {
    let (done, finished) = mpsc::channel::<Result<(), String>>();
    let target = path.to_path_buf();
    window
        .with_webview(move |webview| start(webview, target, done))
        .map_err(|e| format!("could not reach the window to print it: {e}"))?;

    let outcome =
        tauri::async_runtime::spawn_blocking(move || finished.recv_timeout(PRINT_TIMEOUT))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|_| "timed out writing the PDF".to_string())?;
    outcome?;

    // Both WebViews report success before the last byte is on disk on some machines;
    // a file that is not there yet is waited for briefly rather than reported missing.
    for _ in 0..50 {
        if std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("the PDF was not written to {}", path.display()))
}

#[cfg(target_os = "linux")]
fn start(
    webview: tauri::webview::PlatformWebview,
    path: PathBuf,
    done: mpsc::Sender<Result<(), String>>,
) {
    use webkit2gtk::{PrintOperation, PrintOperationExt};

    let uri = match gtk::glib::filename_to_uri(&path, None) {
        Ok(uri) => uri,
        Err(e) => {
            let _ = done.send(Err(format!("{}: {e}", path.display())));
            return;
        }
    };

    let settings = gtk::PrintSettings::new();
    settings.set_printer("Print to File");
    settings.set("output-file-format", Some("pdf"));
    settings.set("output-uri", Some(uri.as_str()));
    // A fresh settings object names no pages, which GTK refuses as an invalid range.
    settings.set_print_pages(gtk::PrintPages::All);

    let page = gtk::PageSetup::new();
    page.set_paper_size(&gtk::PaperSize::new(Some("iso_a4")));

    let operation = PrintOperation::new(&webview.inner());
    operation.set_print_settings(&settings);
    operation.set_page_setup(&page);
    let failed = done.clone();
    operation.connect_failed(move |_, error| {
        let _ = failed.send(Err(error.to_string()));
    });
    // "finished" also follows a failure; whichever is sent first is the answer.
    operation.connect_finished(move |_| {
        let _ = done.send(Ok(()));
    });
    operation.print();
}

#[cfg(windows)]
fn start(
    webview: tauri::webview::PlatformWebview,
    path: PathBuf,
    done: mpsc::Sender<Result<(), String>>,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Environment6, ICoreWebView2_7,
    };
    use webview2_com::PrintToPdfCompletedHandler;
    use windows::core::{Interface, HSTRING};

    let reply = done.clone();
    let started = (move || -> windows::core::Result<()> {
        let core = unsafe { webview.controller().CoreWebView2()? };
        let core: ICoreWebView2_7 = core.cast()?;
        let environment: ICoreWebView2Environment6 = webview.environment().cast()?;

        // A4, in inches, with the document's own colours, and without the browser's
        // date-and-URL header and footer: the bill, as it prints.
        let settings = unsafe { environment.CreatePrintSettings()? };
        unsafe {
            settings.SetPageWidth(8.27)?;
            settings.SetPageHeight(11.69)?;
            settings.SetShouldPrintBackgrounds(true)?;
            settings.SetShouldPrintHeaderAndFooter(false)?;
        }

        let handler = PrintToPdfCompletedHandler::create(Box::new(move |result, written| {
            let _ = reply.send(match (result, written) {
                (Ok(()), true) => Ok(()),
                (Err(e), _) => Err(e.message()),
                (Ok(()), false) => Err("WebView2 could not write the PDF".to_string()),
            });
            Ok(())
        }));
        let target = HSTRING::from(path.as_os_str());
        unsafe { core.PrintToPdf(&target, &settings, &handler)? };
        Ok(())
    })();
    if let Err(e) = started {
        let _ = done.send(Err(e.message()));
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn start(
    _webview: tauri::webview::PlatformWebview,
    _path: PathBuf,
    done: mpsc::Sender<Result<(), String>>,
) {
    let _ = done.send(Err("saving a PDF is not supported on this platform yet".to_string()));
}

/// An invoice number as a file name: `RI/26-27/0001` and `RI-K-2026-0001` alike become
/// something every file system accepts, ending in `.pdf`.
pub fn file_name_for(invoice_no: &str) -> String {
    let cleaned: String = invoice_no
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let cleaned = cleaned.trim_matches('-');
    format!("{}.pdf", if cleaned.is_empty() { "invoice" } else { cleaned })
}

#[cfg(test)]
mod tests {
    use super::file_name_for;

    #[test]
    fn an_invoice_number_becomes_a_safe_file_name() {
        assert_eq!(file_name_for("RI-K-2026-0001"), "RI-K-2026-0001.pdf");
        assert_eq!(file_name_for("RI/26-27/0001"), "RI-26-27-0001.pdf");
        assert_eq!(file_name_for("  ../..\\x "), "x.pdf");
        assert_eq!(file_name_for("///"), "invoice.pdf");
    }
}
