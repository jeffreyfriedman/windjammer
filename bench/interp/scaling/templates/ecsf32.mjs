// f32 emulation: Math.fround after every operation.
const fr = Math.fround;
function make(n) {
  const v = [];
  for (let i = 0; i < n; i++) {
    const vx = fr(fr(fr(i % 7) * fr(0.25)) - fr(0.75));
    const vy = fr(fr(fr(i % 5) * fr(0.5)) - fr(1.0));
    v.push({ pos: { x: fr(i % 97), y: fr(i % 89) }, vel: { x: vx, y: vy }, hp: fr(100.0), id: i });
  }
  return v;
}
function integrate(v, dt) {
  for (const p of v) {
    p.pos.x = fr(p.pos.x + fr(p.vel.x * dt));
    p.pos.y = fr(p.pos.y + fr(p.vel.y * dt));
  }
}
function bounce(v) {
  const n = v.length;
  for (let i = 0; i < n; i++) {
    const e = v[i];
    if (e.pos.x > 96.0) { e.pos.x = fr(192.0 - e.pos.x); e.vel.x = -e.vel.x; }
    if (e.pos.x < 0.0) { e.pos.x = -e.pos.x; e.vel.x = -e.vel.x; }
    if (e.pos.y > 88.0) { e.pos.y = fr(176.0 - e.pos.y); e.vel.y = -e.vel.y; }
    if (e.pos.y < 0.0) { e.pos.y = -e.pos.y; e.vel.y = -e.vel.y; }
    e.hp = fr(e.hp * fr(0.9999));
  }
}
const t0 = process.hrtime.bigint();
const v = make(@n@);
const dt = fr(0.1);
for (let f = 0; f < @frames@; f++) {
  integrate(v, dt);
  bounce(v);
}
let sx = fr(0.0), sy = fr(0.0), sh = fr(0.0);
for (const p of v) {
  sx = fr(sx + p.pos.x);
  sy = fr(sy + p.pos.y);
  sh = fr(sh + p.hp);
}
console.error(`STEADY_NS ${process.hrtime.bigint() - t0}`);
console.log(`${Math.trunc(fr(sx * 10.0))} ${Math.trunc(fr(sy * 10.0))} ${Math.trunc(sh)}`);
