import sys, time, math
from struct import pack, unpack
def fr(x):
    # round a double to the nearest f32 (what every f32 operation produces)
    return unpack('f', pack('f', x))[0]
def advance(b, dt):
    n = len(b)
    for i in range(n):
        for j in range(i + 1, n):
            dx = fr(b[i][0] - b[j][0]); dy = fr(b[i][1] - b[j][1]); dz = fr(b[i][2] - b[j][2])
            d2 = fr(fr(fr(dx * dx) + fr(dy * dy)) + fr(dz * dz))
            mag = fr(dt / fr(d2 * fr(math.sqrt(d2))))
            mj = b[j][6]; mi = b[i][6]
            b[i][3] = fr(b[i][3] - fr(fr(dx * mj) * mag))
            b[i][4] = fr(b[i][4] - fr(fr(dy * mj) * mag))
            b[i][5] = fr(b[i][5] - fr(fr(dz * mj) * mag))
            b[j][3] = fr(b[j][3] + fr(fr(dx * mi) * mag))
            b[j][4] = fr(b[j][4] + fr(fr(dy * mi) * mag))
            b[j][5] = fr(b[j][5] + fr(fr(dz * mi) * mag))
    for k in range(n):
        b[k][0] = fr(b[k][0] + fr(dt * b[k][3])); b[k][1] = fr(b[k][1] + fr(dt * b[k][4])); b[k][2] = fr(b[k][2] + fr(dt * b[k][5]))
def energy(b):
    e = 0.0
    n = len(b)
    for i in range(n):
        x, y, z, vx, vy, vz, m = b[i]
        v2 = fr(fr(fr(vx * vx) + fr(vy * vy)) + fr(vz * vz))
        e = fr(e + fr(fr(0.5 * m) * v2))
        for j in range(i + 1, n):
            dx = fr(x - b[j][0]); dy = fr(y - b[j][1]); dz = fr(z - b[j][2])
            s = fr(fr(fr(dx * dx) + fr(dy * dy)) + fr(dz * dz))
            e = fr(e - fr(fr(m * b[j][6]) / fr(math.sqrt(s))))
    return e
b = [[fr(v) for v in row] for row in
     [[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 39.47],
      [4.84, -1.16, -0.10, 0.60, 2.81, -0.02, 0.037],
      [8.34, 4.12, -0.40, -1.01, 1.82, 0.008, 0.011],
      [12.89, -15.11, -0.22, 1.08, 0.86, -0.01, 0.0017],
      [15.37, -25.91, 0.17, 0.97, 0.59, -0.03, 0.002]]]
t0 = time.perf_counter_ns()
before = energy(b)
dt = fr(0.01)
for s in range(@steps@):
    advance(b, dt)
after = energy(b)
print("STEADY_NS", time.perf_counter_ns() - t0, file=sys.stderr)
print(int(fr(before * 1000000.0)), int(fr(after * 1000000.0)))
