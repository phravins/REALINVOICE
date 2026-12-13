// A minimal W3C WebDriver client for tauri-driver, with no dependencies: Node 18's fetch
// is all it needs. tauri-driver forwards to WebKitWebDriver on Linux and to msedgedriver
// (WebView2) on Windows, so one script drives the real app on both.
import fs from "node:fs";

const BASE = process.env.WEBDRIVER_URL || "http://127.0.0.1:4444";
const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";

async function call(method, path, body) {
  const response = await fetch(BASE + path, {
    method,
    headers: { "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
  });
  const json = await response.json();
  if (json.value && json.value.error) {
    throw new Error(`${path}: ${json.value.error} ${(json.value.message || "").slice(0, 300)}`);
  }
  return json.value;
}

/**
 * Starts the app at `application` and returns a handle on its window.
 *
 * With `WEBDRIVER_DEBUGGER_ADDRESS` set (host:port), it instead attaches msedgedriver to
 * an app already running with WebView2's remote debugging on that port — Microsoft's
 * documented way to automate a WebView2 app, and the one CI uses on Windows.
 */
export async function open(application) {
  const debuggerAddress = process.env.WEBDRIVER_DEBUGGER_ADDRESS;
  const capabilities = debuggerAddress
    ? { alwaysMatch: { browserName: "webview2", "ms:edgeOptions": { debuggerAddress } } }
    : { alwaysMatch: { "tauri:options": { application } } };
  const value = await call("POST", "/session", { capabilities });
  const at = (p) => `/session/${value.sessionId}${p}`;
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));

  const app = {
    async find(css) {
      return (await call("POST", at("/element"), { using: "css selector", value: css }))[ELEMENT];
    },
    async click(css) {
      await call("POST", at(`/element/${await app.find(css)}/click`), {});
    },
    /** Replaces a field's value, as a person selecting it and typing would. */
    async type(css, text) {
      const el = await app.find(css);
      await call("POST", at(`/element/${el}/clear`), {}).catch(() => {});
      await call("POST", at(`/element/${el}/value`), { text });
    },
    /** Keystrokes to whatever has focus — function keys and Esc included. */
    async keys(text) {
      const actions = [...text].flatMap((c) => [{ type: "keyDown", value: c }, { type: "keyUp", value: c }]);
      await call("POST", at("/actions"), { actions: [{ type: "key", id: "keyboard", actions }] });
    },
    async js(fn, ...args) {
      return call("POST", at("/execute/sync"), { script: `return (${fn}).apply(null, arguments)`, args });
    },
    /** Polls `fn` in the page until it is truthy or `ms` runs out. */
    async wait(fn, ms = 8000, ...args) {
      const end = Date.now() + ms;
      while (Date.now() < end) {
        try {
          if (await app.js(fn, ...args)) return true;
        } catch {
          // The page may be mid-navigation; try again.
        }
        await pause(150);
      }
      return false;
    },
    async shot(path) {
      fs.writeFileSync(path, Buffer.from(await call("GET", at("/screenshot")), "base64"));
    },
    async close() {
      await call("DELETE", at("")).catch(() => {});
    },
  };
  return app;
}

/** WebDriver's codes for the keys the console binds. */
export const KEY = { Enter: "", Escape: "", F2: "", F5: "", Tab: "" };
