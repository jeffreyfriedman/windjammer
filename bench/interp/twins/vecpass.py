v = []
for k in range(100000):
    v.append(1.5)
def get(v, i):
    return v[i]
s = 0.0
for c in range(200):
    s += get(v, c)
print(int(s * 2.0))
