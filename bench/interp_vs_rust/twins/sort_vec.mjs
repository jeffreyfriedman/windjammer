let v = new Array(300000);
let x = 12345;
for (let i = 0; i < 300000; i++) {
  x = Number((BigInt(x) * 1103515245n + 12345n) % 2147483648n);
  v[i] = x % 1000003;
}
v.sort((a, b) => a - b);
let sum = 0;
for (let k = 0; k < v.length; k++) sum = (sum + v[k] * (k % 7 + 1)) % 1000000007;
console.log(`${v[0]} ${v[v.length - 1]} ${sum}`);
