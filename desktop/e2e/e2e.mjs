// The Office Console, driven as a person drives it, in the real app against its own
// database: first-run setup, the company profile, items, customers, a bill saved and its
// tax invoice printed, and the confirm box, busy labels and dialogs along the way.
//
// Needs a fresh database (the first screen must be first-run setup), the app built, and
// tauri-driver listening on :4444. See desktop/e2e/README.md. Exits non-zero on any failure.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { open, KEY } from "./wd.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const APP = process.env.APP ||
  path.join(root, "target", "debug", process.platform === "win32" ? "realinvoice-desktop.exe" : "realinvoice-desktop");
const SHOTS = process.env.SHOTS || path.join(root, "target", "e2e-shots");
fs.mkdirSync(SHOTS, { recursive: true });

const d = await open(APP);
const out = []; const check = (n, ok, x = '') => { out.push((ok ? 'PASS ' : 'FAIL ') + n + (x ? ' — ' + x : '')); };
const pause = (ms) => new Promise((r) => setTimeout(r, ms));
const text = (sel) => d.js((s) => { const e = document.querySelector(s); return e ? e.textContent.trim() : null; }, sel);
const visible = (sel) => d.js((s) => { const e = document.querySelector(s); return !!e && !!(e.offsetWidth || e.offsetHeight || e.getClientRects().length); }, sel);
const dialogOpen = () => d.js(() => document.getElementById('app-confirm').open);
// Records every label a button shows, so a fast local save's "Saving…" is still seen.
const watch = (sel) => d.js((s) => { const b = document.querySelector(s); window.__seen = window.__seen || {}; window.__seen[s] = [];
  new MutationObserver(() => window.__seen[s].push(b.textContent.trim() + (b.disabled ? '#disabled' : ''))).observe(b, { childList: true, characterData: true, subtree: true, attributes: true }); }, sel);
const seen = (sel) => d.js((s) => (window.__seen || {})[s] || [], sel);
async function nav(pane) {
  if (await d.js(() => !document.getElementById('settings-tabs').hidden)) {
    if (pane === 'settings') return;
    await d.click('#settings-back'); await pause(400);
  }
  await d.click(`#tabs [data-pane="${pane}"]`); await pause(500);
}
async function step(name, fn) { try { await fn(); } catch (e) { check(name + ' (threw)', false, e.message.slice(0, 200)); } await d.shot(path.join(SHOTS, name + '.png')).catch(() => {}); }

await d.wait(() => document.readyState === 'complete'); await pause(800);

await step('01-setup', async () => {
  await d.type('#setup-name', 'Phravin Kumar'); await d.type('#setup-user', 'owner');
  await d.type('#setup-pass', 'counter-2026!'); await d.type('#setup-pass2', 'counter-2026!');
  await d.click('#setup-submit');
  check('owner created, shell opens', await d.wait(() => !document.getElementById('shell').hidden));
  await pause(800);
  check('lands on New invoice', (await text('#page-title')) === 'New invoice', await text('#page-title'));
  await d.js(() => { window.__errs = []; addEventListener('error', (e) => window.__errs.push(e.message)); addEventListener('unhandledrejection', (e) => window.__errs.push(String(e.reason))); });
});

await step('02-bill-empty', async () => {
  check('empty bill: save disabled', await d.js(() => document.getElementById('print-lock').disabled));
  check('empty bill: hint', await visible('#bill-hint'));
});

await step('03-company', async () => {
  await nav('settings'); await d.click('#settings-tabs [data-settings="company"]'); await pause(600);
  check('company page empty note', await visible('#co-empty-note'));
  await d.type('#co-legal_name', 'Chola Building Supplies Pvt Ltd'); await d.type('#co-trade_name', 'Chola Hardware');
  await d.type('#co-address', '14 Anna Salai, Chennai 600002');
  await d.js(() => { const s = document.getElementById('co-state'); s.value = 'TN'; s.dispatchEvent(new Event('change')); });
  await d.type('#co-gstin', '33AABCC1234D1Z5'); await d.type('#co-bank_name', 'Indian Bank'); await d.type('#co-bank_account', '6012345678');
  await d.type('#co-ifsc', 'IDIB000C012'); await d.type('#co-upi_id', 'chola@upi'); await d.type('#co-invoice_terms', 'Goods once sold will not be taken back.');
  await d.click('#company-save'); await pause(700);
  check('bad check digit refused', /check digit/.test(await text('#company-msg')), await text('#company-msg'));
  await d.type('#co-gstin', '33AABCC1234D1ZI');
  await watch('#company-save'); await d.click('#company-save'); await pause(700);
  check('company saved', /^Saved/.test(await text('#company-msg')), await text('#company-msg'));
  const labels = await seen('#company-save');
  check('save showed Saving… and was disabled', labels.some((l) => l.startsWith('Saving…') && l.endsWith('#disabled')), JSON.stringify(labels.slice(0, 4)));
  check('PAN read off the GSTIN', (await d.js(() => document.getElementById('co-pan').value)) === 'AABCC1234D');
});

await step('04-items', async () => {
  await nav('inventory'); await pause(400);
  const hsn = await d.js(() => [...document.querySelectorAll('#catalogue-body tr td:nth-child(4)')].map((t) => t.textContent.trim()));
  check('items carry HSN codes', hsn.includes('2523') && hsn.includes('7214'), JSON.stringify(hsn));
  const row = await d.js(() => [...document.querySelectorAll('#catalogue-body tr')].findIndex((r) => r.textContent.includes('SAND-M-UNIT')));
  await d.click(`#catalogue-body tr:nth-child(${row + 1}) [data-delete-item]`); await pause(400);
  check('delete asks in the confirm box', await dialogOpen());
  check('destructive: starts on Cancel', (await d.js(() => document.activeElement.id)) === 'app-confirm-cancel');
  await d.shot(path.join(SHOTS, '04a-confirm.png'));
  await d.keys(KEY.Escape); await pause(400);
  check('Esc cancels', !(await dialogOpen()) && (await d.js(() => document.getElementById('catalogue-body').textContent.includes('SAND-M-UNIT'))));
  check('Esc left the items list open', (await text('#page-title')).includes('Items'));
  await d.click(`#catalogue-body tr:nth-child(${row + 1}) [data-delete-item]`); await pause(400);
  await d.click('#app-confirm-ok-danger');
  check('confirm deletes in the real database', await d.wait(() => !document.getElementById('catalogue-body').textContent.includes('SAND-M-UNIT')));
  await d.click('#catalogue-body button[data-edit="0"]'); await pause(500);
  check('edit item reads Save changes', (await text('#it-save')) === 'Save changes');
  await d.click('#it-back'); await pause(400);
});

await step('05-customers', async () => {
  await nav('customers');
  check('New customer in the header', await visible('#cu-new'));
  await d.click('#cu-new'); await pause(500);
  await d.type('#cf-name', 'Vaanavil Systems'); await d.type('#cf-mobile', '98400 11223'); await d.type('#cf-gstin', '29AACCN5678K1ZS');
  await d.type('#cf-address', '8 Residency Road, Bengaluru 560025');
  check('GSTIN picks Karnataka', (await d.js(() => document.getElementById('cf-pos').value)) === 'KA');
  await d.click('#cf-save');
  check('saved to its page', await d.wait(() => document.getElementById('page-title').textContent.trim() === 'Vaanavil Systems'));
  await d.click('#lg-edit'); await pause(500);
  await d.type('#cf-name', 'Vaanavil Systems Pvt Ltd'); await d.click('#cf-save');
  check('edit saved in the real database', await d.wait(() => document.getElementById('page-title').textContent.trim() === 'Vaanavil Systems Pvt Ltd'));
  check('address on the customer page', (await text('#lg-fields')).includes('8 Residency Road, Bengaluru 560025'));
  await d.click('#lg-back'); await pause(500);
  check('listed', await d.js(() => document.getElementById('customers-body').textContent.includes('Vaanavil Systems Pvt Ltd')));
});

await step('06-bill', async () => {
  await nav('history'); await d.click('#page-new-invoice'); await pause(600);
  await d.type('#mobile-input', '9840011223'); await d.click('#search-btn'); await pause(700);
  await d.js(() => document.body.focus());
  await d.keys(KEY.F2); await pause(400); await d.keys('TMT'); await pause(700);
  await d.click('#picker-results [data-pick="0"]'); await pause(700);
  check('a line enables save', !(await d.js(() => document.getElementById('print-lock').disabled)));
  // The web's header fields: Net 30 moves the due date; reference, RCM and notes print.
  await d.js(() => { const t = document.getElementById('inv-terms'); t.value = '30'; t.dispatchEvent(new Event('change')); });
  const due = await d.js(() => document.getElementById('inv-due').value);
  const want = await d.js(() => { const x = new Date(); x.setDate(x.getDate() + 30); return [x.getFullYear(), String(x.getMonth() + 1).padStart(2, '0'), String(x.getDate()).padStart(2, '0')].join('-'); });
  check('Net 30 sets the due date', due === want, due + ' vs ' + want);
  await d.type('#inv-ref', 'PO-4471'); await d.click('#inv-rcm');
  await d.type('#inv-notes', 'Deliver to the side gate.');
  await d.shot(path.join(SHOTS, '06a-filled.png'));
  await d.click('#print-lock');
  check('invoice saved', await d.wait(() => !document.getElementById('saved-actions').hidden, 8000));
  await d.click('#print-preview'); await pause(700);
  const doc = await text('#print-sheet');
  check('document names the seller', doc && doc.includes('Chola Hardware') && doc.includes('GSTIN: 33AABCC1234D1ZI'), (doc || '').slice(0, 120));
  check('document prints the HSN', doc && doc.includes('7214'));
  check('document prints bank and terms', doc && doc.includes('IFSC IDIB000C012') && doc.includes('Goods once sold'));
  check('Bill to prints the address and the GSTIN state', doc && doc.includes('8 Residency Road, Bengaluru 560025') && doc.includes('GSTIN: 29AACCN5678K1ZS') && doc.includes('State: Karnataka (29)'));
  check('inter-state bill prints IGST', doc && doc.includes('IGST'));
  check('the bill prints its due date, reference and notes', doc && doc.includes('Due date') && doc.includes('PO-4471') && doc.includes('Deliver to the side gate.'));
  check('reverse charge prints Yes', doc && /Reverse charge\s*Yes/.test(doc), (doc || '').match(/Reverse charge.{0,8}/)?.[0]);
  await d.shot(path.join(SHOTS, '06b-document.png'));
  // Download PDF: the same bill, saved by the WebView into the Downloads folder.
  await d.click('#print-pdf');
  const saved = await d.wait(() => /^Saved .+ as .+\.pdf\.$/.test(document.getElementById('status-line').textContent), 30000);
  const said = await text('#status-line');
  const pdfPath = saved ? said.replace(/^Saved \S+ as /, '').replace(/\.$/, '') : '';
  const pdf = pdfPath && fs.existsSync(pdfPath) ? fs.readFileSync(pdfPath) : null;
  check('Download PDF writes a PDF', !!pdf && pdf.subarray(0, 5).toString() === '%PDF-' && pdf.length > 2000, said);
  check('the PDF is named after the invoice', /RI-2026-0001\.pdf$/.test(pdfPath), pdfPath);
  check('the preview stays open after saving from it', await visible('#print-overlay'));
  await d.click('#print-close'); await pause(300);
});

await step('07-cancel-bill', async () => {
  await d.click('#new-txn'); await pause(500);
  await d.js(() => document.body.focus()); await d.keys(KEY.F2); await pause(400); await d.keys('PVC'); await pause(700);
  await d.click('#picker-results [data-pick="0"]'); await pause(500);
  await d.click('#bill-cancel'); await pause(400);
  check('cancel asks', await dialogOpen());
  await d.click('#app-confirm-ok-danger'); await pause(600);
  check('discarded, on Invoices', (await text('#page-title')).includes('Invoices'));
  const rows = await d.js(() => document.querySelectorAll('#history-body tr').length);
  check('the saved invoice is listed', rows >= 1, String(rows));
});

await step('07b-dashboard', async () => {
  await nav('analytics');
  check('dashboard drawn from the real database', await d.wait(() => !!document.getElementById('q-billed'), 6000));
  const billed = await text('#q-billed .stat-value');
  check('money billed is the saved bill', /^₹[1-9]/.test(billed || ''), billed);
  check('net revenue agrees with money billed', (await text('#kpi-revenue .stat-value')) === billed);
  check('money pending answers', /^₹/.test((await text('#q-pending .stat-value')) || ''));
  check('the registered buyer is all B2B', (await text('#registration-chart')).includes('100%'), await text('#registration-chart'));
  check('top customers names the buyer', (await text('#top-customers')).includes('Vaanavil Systems Pvt Ltd'));
  check('top items shows the HSN', (await text('#top-items')).includes('HSN 7214'), await text('#top-items'));
  check('the live line says when', /^Live · updated \d\d:\d\d:\d\d$/.test(await text('#an-updated')), await text('#an-updated'));
  await d.click('#q-pending');
  check('money pending opens Receivables', await d.wait(() => document.querySelector('[data-report="receivables"]').dataset.active === 'true' && !!document.getElementById('ageing-total')));
  check('a cash sale leaves nothing outstanding', (await text('#ageing-total')) === '₹0.00' && (await text('#rp-body')).includes('Nothing outstanding.'), await text('#ageing-total'));
  await nav('analytics');
  await d.wait(() => !!document.querySelector('#top-customers [data-dash-customer]'), 6000);
  await d.click('#top-customers [data-dash-customer]');
  check('a top customer opens their page', await d.wait(() => document.getElementById('page-title').textContent.trim() === 'Vaanavil Systems Pvt Ltd'));
});

await step('08-rename', async () => {
  await nav('settings'); await d.click('#settings-tabs [data-settings="pricelists"]'); await pause(500);
  await d.click('#pl-rows button[data-rename]'); await pause(400);
  check('rename asks for a name', await dialogOpen() && await visible('#app-confirm-input'));
  await d.js(() => { const i = document.getElementById('app-confirm-input'); i.select(); });
  await d.keys('Retail Counter'); await d.keys(KEY.Enter);
  check('renamed in the real database', await d.wait(() => document.getElementById('pl-rows').textContent.includes('Retail Counter')));
});

await step('09-series', async () => {
  await d.click('#settings-tabs [data-settings="numbering"]'); await pause(500);
  check('the series says how many it can number', /^up to [\d,]+$/.test(await text('#series-capacity') || ''));
  await d.type('#series-tag', 'K'); await d.click('#series-save'); await pause(400);
  check('series change asks', await dialogOpen());
  await d.click('#app-confirm-cancel'); await pause(300);
  check('cancel keeps the series', !(await dialogOpen()) && (await text('#series-msg')) === '');
});

await step('10-password', async () => {
  await d.click('#settings-tabs [data-settings="account"]'); await pause(400);
  check('account page names the person', (await text('#account-rows')).includes('owner'));
  await d.type('#pw-current', 'not-my-password'); await d.type('#pw-new', 'counter-2027!'); await d.type('#pw-new2', 'counter-2027!');
  await d.click('#pw-save');
  check('a wrong current password is refused', await d.wait(() => /current password is wrong/.test(document.getElementById('pw-msg').textContent)), await text('#pw-msg'));
  await d.type('#pw-current', 'counter-2026!'); await d.click('#pw-save');
  check('the password is changed', await d.wait(() => /^Password changed/.test(document.getElementById('pw-msg').textContent)), await text('#pw-msg'));
  await d.click('#pw-signout');
  check('log out returns to sign-in', await d.wait(() => !document.getElementById('login-screen').hidden));
  await d.type('#login-user', 'owner'); await d.type('#login-pass', 'counter-2027!'); await d.click('#login-submit');
  check('the new password signs in', await d.wait(() => !document.getElementById('shell').hidden));
});

const errs = await d.js(() => window.__errs || []);
check('no script errors', errs.length === 0, JSON.stringify(errs));
console.log(out.join('\n'));
await d.close();
const failed = out.filter((line) => line.startsWith('FAIL')).length;
console.log(`${out.length - failed} passed, ${failed} failed`);
process.exit(failed ? 1 : 0);
