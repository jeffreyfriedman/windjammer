const v = [];
for (let k = 0; k < 100000; k++) v.push(1.5);
const get = (v, i) => v[i];
let s = 0.0;
for (let c = 0; c < 200; c++) s += get(v, c);
console.log(String(Math.trunc(s * 2.0)));
