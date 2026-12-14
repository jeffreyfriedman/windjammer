const n = 120;
const a = [], b = [];
for (let i = 0; i < n * n; i++) { a.push(i % 13 + 1); b.push(i % 7 + 2); }
const c = [];
for (let r = 0; r < n; r++) for (let col = 0; col < n; col++) {
  let s = 0;
  for (let k = 0; k < n; k++) s += a[r * n + k] * b[k * n + col];
  c.push(s);
}
let tr = 0;
for (let d = 0; d < n; d++) tr += c[d * n + d];
console.log(`${tr} ${c[n * n - 1]}`);
