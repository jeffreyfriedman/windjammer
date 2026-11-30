import sys, time
from struct import pack, unpack
def fr(x):
    # round a double to the nearest f32 (what every f32 operation produces)
    return unpack('f', pack('f', x))[0]
def make(n):
    v = []
    for i in range(n):
        vx = fr(fr(fr(i % 7) * fr(0.25)) - fr(0.75))
        vy = fr(fr(fr(i % 5) * fr(0.5)) - fr(1.0))
        v.append([[fr(i % 97), fr(i % 89)], [vx, vy], fr(100.0)])
    return v
def integrate(v, dt):
    for p in v:
        p[0][0] = fr(p[0][0] + fr(p[1][0] * dt))
        p[0][1] = fr(p[0][1] + fr(p[1][1] * dt))
K = fr(0.9999)
def bounce(v):
    for e in v:
        pos, vel = e[0], e[1]
        if pos[0] > 96.0:
            pos[0] = fr(192.0 - pos[0]); vel[0] = -vel[0]
        if pos[0] < 0.0:
            pos[0] = -pos[0]; vel[0] = -vel[0]
        if pos[1] > 88.0:
            pos[1] = fr(176.0 - pos[1]); vel[1] = -vel[1]
        if pos[1] < 0.0:
            pos[1] = -pos[1]; vel[1] = -vel[1]
        e[2] = fr(e[2] * K)
t0 = time.perf_counter_ns()
v = make(@n@)
dt = fr(0.1)
for f in range(@frames@):
    integrate(v, dt)
    bounce(v)
sx = sy = sh = 0.0
for p in v:
    sx = fr(sx + p[0][0])
    sy = fr(sy + p[0][1])
    sh = fr(sh + p[2])
print("STEADY_NS", time.perf_counter_ns() - t0, file=sys.stderr)
print(int(fr(sx * 10.0)), int(fr(sy * 10.0)), int(sh))
