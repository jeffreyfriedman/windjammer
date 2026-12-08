// Node twin of agent_loop.wj: the same records, the same validation order, the same output.
function categoryOf(text) {
  switch (text) {
    case "hw": return ["ok", "hardware"];
    case "sw": return ["ok", "software"];
    case "svc": return ["ok", "service"];
    default: return ["err", `unknown category ${text}`];
  }
}
// `parse::<int>()`: an optional sign and decimal digits only
const parseInt10 = (s) => (/^[+-]?[0-9]+$/.test(s) ? Number(s) : null);
function parseItem(line) {
  const fields = line.split(",").map((f) => f.trim());
  if (fields.length !== 5) return { err: `expected 5 fields in '${line}', found ${fields.length}` };
  const price = parseInt10(fields[3]);
  if (price === null) return { err: `bad price '${fields[3]}'` };
  const quantity = parseInt10(fields[4]);
  if (quantity === null) return { err: `bad quantity '${fields[4]}'` };
  const cat = categoryOf(fields[2]);
  if (cat[0] === "err") return { err: cat[1] };
  return { ok: { sku: fields[0], name: fields[1], category: cat[1], price_cents: price, quantity } };
}
function parseOrder(id, line) {
  const parts = line.split(":").map((p) => p.trim());
  if (parts.length !== 2) return { err: `order ${id}: expected 'customer: sku*n, ...'` };
  const lines = [];
  for (const entry of parts[1].split(",")) {
    const e = entry.trim();
    if (e === "") continue;
    const pieces = e.split("*").map((p) => p.trim());
    const count = pieces.length === 2 ? (parseInt10(pieces[1]) ?? 0) : 1;
    if (count <= 0) return { err: `order ${id}: bad count in '${e}'` };
    lines.push([pieces[0], count]);
  }
  return { ok: { id, customer: parts[0], lines } };
}
function loadCatalog(text) {
  const catalog = new Map();
  const errors = [];
  for (const line of text.split("\n")) {
    if (line.trim() === "" || line.startsWith("#")) continue;
    const r = parseItem(line);
    if (r.ok) catalog.set(r.ok.sku, r.ok);
    else errors.push(r.err);
  }
  return [catalog, errors];
}
function fill(catalog, order, summary) {
  let total = 0;
  for (const [sku, count] of order.lines) {
    const item = catalog.get(sku);
    if (item === undefined) return { err: `order ${order.id}: unknown sku ${sku}` };
    if (item.quantity < count) return { err: `order ${order.id}: only ${item.quantity} of ${sku} left, ${count} wanted` };
    total += item.price_cents * count;
  }
  for (const [sku, count] of order.lines) {
    const item = catalog.get(sku);
    if (item !== undefined) item.quantity -= count;
    summary.units += count;
  }
  summary.orders += 1;
  summary.revenue_cents += total;
  return { ok: total };
}
function money(cents) {
  const sign = cents < 0 ? "-" : "";
  const c = cents < 0 ? -cents : cents;
  const rest = c % 100;
  const pad = rest < 10 ? "0" : "";
  return `${sign}$${Math.trunc(c / 100)}.${pad}${rest}`;
}
function byCategory(catalog) {
  const stock = new Map();
  for (const item of catalog.values()) stock.set(item.category, (stock.get(item.category) ?? 0) + item.quantity);
  return [...stock.entries()].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
}
const catalogText = `# sku, name, category, price in cents, quantity
k100, keyboard, hw, 4999, 12
m200, mouse, hw, 1999, 30
e300, editor license, sw, 12900, 100
s400, support hour, svc, 9000, 40
x500, broken line, hw
c600, cable, hw, 499, 200
d700, debugger license, sw, 25000, 5
q800, query tool, sw, abc, 3`;
const ordersText = `ann: k100*2, m200*2, c600*5
bob: e300, s400*3
cy: d700*6
dee: z999
eve: m200*10, c600*20, s400
fay: k100, k100, e300*2`;
const [catalog, errors] = loadCatalog(catalogText);
const summary = { orders: 0, revenue_cents: 0, units: 0, rejected: errors };
let id = 1;
const out = [];
for (const line of ordersText.split("\n")) {
  const o = parseOrder(id, line);
  if (o.ok) {
    const who = o.ok.customer;
    const f = fill(catalog, o.ok, summary);
    if (f.ok !== undefined) out.push(`order ${id} ${who}: ${money(f.ok)}`);
    else summary.rejected.push(f.err);
  } else summary.rejected.push(o.err);
  id += 1;
}
out.push(`orders filled: ${summary.orders}, units: ${summary.units}, revenue: ${money(summary.revenue_cents)}`);
for (const [category, units] of byCategory(catalog)) out.push(`  ${category}: ${units} in stock`);
const expensive = [...catalog.values()].filter((i) => i.price_cents > 10000).map((i) => i.name).sort();
out.push(`over $100: ${expensive.join(", ")}`);
out.push(`rejected (${summary.rejected.length}):`);
for (const r of summary.rejected) out.push(`  ${r}`);
console.log(out.join("\n"));
