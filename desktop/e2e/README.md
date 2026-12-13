# Driving the real app

`e2e.mjs` drives the Office Console as a person would — in the built app, against its own
database — through [tauri-driver](https://v2.tauri.app/develop/tests/webdriver/): first-run
setup, the company profile (a bad GSTIN refused, the busy label on save), items (delete
through the confirm box, Esc cancels), customers (add and edit, with an address), a bill
saved and its tax invoice printed (seller, HSN, bank, Bill to, IGST), the bill's Cancel,
a price-list rename and the series confirmation. It exits non-zero on any failure and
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

Install `tauri-driver` and an `msedgedriver.exe` matching the installed WebView2
(`cargo install --git https://github.com/chippers/msedgedriver-tool` fetches one), move
`%APPDATA%\in.osworks.realinvoice` aside so the app starts fresh, then:

```powershell
cargo build -p realinvoice-desktop
Start-Process tauri-driver -ArgumentList "--port","4444","--native-driver","$PWD\msedgedriver.exe"
node desktop/e2e/e2e.mjs
```
