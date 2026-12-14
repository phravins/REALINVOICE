# Driving the real app

`e2e.mjs` drives the Office Console as a person would — in the built app, against its own
database — through [tauri-driver](https://v2.tauri.app/develop/tests/webdriver/): first-run
setup, the company profile (a bad GSTIN refused, the busy label on save), items (delete
through the confirm box, Esc cancels), customers (add and edit, with an address), a bill
saved, its tax invoice printed (seller, HSN, bank, Bill to, IGST) and downloaded as a PDF,
the bill's Cancel, a price-list rename and the series confirmation. It exits non-zero on any failure and
leaves a screenshot of every step in `target/e2e-shots/`.

CI runs it on Linux (WebKitGTK) and Windows (WebView2); see `.github/workflows/ci.yml`.

## Locally, on Linux

It needs a fresh database, because the first screen must be first-run setup. The app keeps
its database under `$XDG_CONFIG_HOME/in.osworks.realinvoice`, so point that at an empty
folder:

```sh
sudo apt-get install webkit2gtk-driver xvfb
cargo install tauri-driver --locked
cargo build -p realinvoice-desktop

export XDG_CONFIG_HOME="$(mktemp -d)"
xvfb-run bash -c 'tauri-driver --port 4444 --native-driver /usr/bin/WebKitWebDriver &
                  sleep 2; node desktop/e2e/e2e.mjs'
```

`APP` overrides the binary it starts and `SHOTS` where screenshots go.

## Locally, on Windows

Windows is driven the way CI drives it: the app is built with WebView2's remote debugging
port open, started, and `msedgedriver` attaches to it. Handing the app to `msedgedriver`
through `tauri-driver` does not work there — Tauri passes WebView2 its own browser
arguments, so the debugging port `msedgedriver` waits for never opens.

You need an `msedgedriver.exe` matching the installed WebView2
(`cargo install --git https://github.com/chippers/msedgedriver-tool`, then run
`msedgedriver-tool` to fetch one), and a fresh database: move
`%APPDATA%\in.osworks.realinvoice` aside first. Then, in PowerShell:

```powershell
# The window as in tauri.conf.json, plus the debugging port (this build only).
$env:TAURI_CONFIG = '{"app":{"windows":[{"label":"main","title":"RealInvoice","width":1180,"height":760,"minWidth":760,"minHeight":520,"resizable":true,"additionalBrowserArgs":"--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=9222 --remote-allow-origins=*"}]}}'
cargo build -p realinvoice-desktop
Remove-Item Env:TAURI_CONFIG

Start-Process .\target\debug\realinvoice-desktop.exe
Start-Process .\msedgedriver.exe -ArgumentList "--port=4444"
$env:WEBDRIVER_DEBUGGER_ADDRESS = "127.0.0.1:9222"
node desktop/e2e/e2e.mjs
```

Rebuild without `TAURI_CONFIG` before using the app normally: that build leaves the
debugging port open.
