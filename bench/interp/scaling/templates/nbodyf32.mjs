// f32 emulation: Math.fround after every operation (the double result of one f32 op rounds to the correctly rounded f32 result).
const fr = Math.fround;
function advance(b, dt) {
  const n = b.length;
  for (let i = 0; i < n; i++) {
    for (let j = i + 1; j < n; j++) {
      const dx = fr(b[i].x - b[j].x), dy = fr(b[i].y - b[j].y), dz = fr(b[i].z - b[j].z);
      const d2 = fr(fr(fr(dx * dx) + fr(dy * dy)) + fr(dz * dz));
      const mag = fr(dt / fr(d2 * fr(Math.sqrt(d2))));
      const mj = b[j].m, mi = b[i].m;
      b[i].vx = fr(b[i].vx - fr(fr(dx * mj) * mag));
      b[i].vy = fr(b[i].vy - fr(fr(dy * mj) * mag));
      b[i].vz = fr(b[i].vz - fr(fr(dz * mj) * mag));
      b[j].vx = fr(b[j].vx + fr(fr(dx * mi) * mag));
      b[j].vy = fr(b[j].vy + fr(fr(dy * mi) * mag));
      b[j].vz = fr(b[j].vz + fr(fr(dz * mi) * mag));
    }
  }
  for (const p of b) {
    p.x = fr(p.x + fr(dt * p.vx)); p.y = fr(p.y + fr(dt * p.vy)); p.z = fr(p.z + fr(dt * p.vz));
  }
}
function energy(b) {
  let e = fr(0.0);
  for (let i = 0; i < b.length; i++) {
    const p = b[i];
    const v2 = fr(fr(fr(p.vx * p.vx) + fr(p.vy * p.vy)) + fr(p.vz * p.vz));
    e = fr(e + fr(fr(0.5 * p.m) * v2));
    for (let j = i + 1; j < b.length; j++) {
      const dx = fr(p.x - b[j].x), dy = fr(p.y - b[j].y), dz = fr(p.z - b[j].z);
      const s = fr(fr(fr(dx * dx) + fr(dy * dy)) + fr(dz * dz));
      e = fr(e - fr(fr(p.m * b[j].m) / fr(Math.sqrt(s))));
    }
  }
  return e;
}
const B = (x, y, z, vx, vy, vz, m) => ({ x: fr(x), y: fr(y), z: fr(z), vx: fr(vx), vy: fr(vy), vz: fr(vz), m: fr(m) });
const b = [B(0, 0, 0, 0, 0, 0, 39.47), B(4.84, -1.16, -0.10, 0.60, 2.81, -0.02, 0.037),
  B(8.34, 4.12, -0.40, -1.01, 1.82, 0.008, 0.011), B(12.89, -15.11, -0.22, 1.08, 0.86, -0.01, 0.0017),
  B(15.37, -25.91, 0.17, 0.97, 0.59, -0.03, 0.002)];
const t0 = process.hrtime.bigint();
const before = energy(b);
const dt = fr(0.01);
for (let s = 0; s < @steps@; s++) advance(b, dt);
const after = energy(b);
console.error(`STEADY_NS ${process.hrtime.bigint() - t0}`);
console.log(`${Math.trunc(fr(before * 1000000.0))} ${Math.trunc(fr(after * 1000000.0))}`);
