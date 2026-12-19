import math, struct, zlib, sys
out = sys.argv[1]

def render(n):
    px = bytearray(n * n * 4)
    ss = 4  # supersampling
    r_corner = 0.2
    for y in range(n):
        for x in range(n):
            acc = [0.0, 0.0, 0.0, 0.0]
            for sy in range(ss):
                for sx in range(ss):
                    u = (x + (sx + 0.5) / ss) / n
                    v = (y + (sy + 0.5) / ss) / n
                    # rounded square mask
                    dx = max(abs(u - 0.5) - (0.5 - r_corner), 0)
                    dy = max(abs(v - 0.5) - (0.5 - r_corner), 0)
                    if math.hypot(dx, dy) > r_corner:
                        continue
                    # background gradient
                    t = v
                    col = [0.04 + 0.05 * t, 0.06 + 0.06 * t, 0.13 + 0.12 * t]
                    # blade: segment from (0.30,0.70) to (0.80,0.20)
                    ax, ay, bx, by = 0.30, 0.70, 0.80, 0.20
                    px_, py_ = u - ax, v - ay
                    vx, vy = bx - ax, by - ay
                    h = max(0, min(1, (px_ * vx + py_ * vy) / (vx * vx + vy * vy)))
                    d = math.hypot(px_ - vx * h, py_ - vy * h)
                    glow = math.exp(-(d / 0.055) ** 2)
                    core = 1.0 if d < 0.018 else max(0, 1 - (d - 0.018) / 0.01)
                    for i, c in enumerate((0.25, 0.65, 1.0)):
                        col[i] = col[i] * (1 - glow) + c * glow
                    for i in range(3):
                        col[i] = col[i] * (1 - core) + 1.0 * core
                    # hilt: segment from (0.18,0.82) to (0.30,0.70)
                    hx, hy = u - 0.18, v - 0.82
                    wx, wy = 0.12, -0.12
                    k = max(0, min(1, (hx * wx + hy * wy) / (wx * wx + wy * wy)))
                    hd = math.hypot(hx - wx * k, hy - wy * k)
                    if hd < 0.03:
                        shade = 0.55 + 0.25 * (1 - hd / 0.03)
                        col = [shade, shade, shade * 1.05]
                    acc[0] += col[0]; acc[1] += col[1]; acc[2] += col[2]; acc[3] += 1
            a = acc[3] / (ss * ss)
            if acc[3]:
                r, g, b = (min(1, c / acc[3]) for c in acc[:3])
            else:
                r = g = b = 0
            i = (y * n + x) * 4
            px[i:i + 4] = bytes((int(r * 255), int(g * 255), int(b * 255), int(a * 255)))
    return bytes(px)

def png(n, rgba):
    raw = b''.join(b'\0' + rgba[y * n * 4:(y + 1) * n * 4] for y in range(n))
    def chunk(t, d):
        return struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d) & 0xffffffff)
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', n, n, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(raw, 9)) + chunk(b'IEND', b''))

sizes = [16, 24, 32, 48, 64, 256]
images = {n: render(n) for n in sizes}
entries = [png(n, images[n]) for n in sizes]
header = struct.pack('<HHH', 0, 1, len(sizes))
offset = 6 + 16 * len(sizes)
dirs = b''
for n, data in zip(sizes, entries):
    dirs += struct.pack('<BBBBHHII', n % 256, n % 256, 0, 0, 1, 32, len(data), offset)
    offset += len(data)
open(out + '/icon.ico', 'wb').write(header + dirs + b''.join(entries))
open(out + '/icon_64.rgba', 'wb').write(images[64])
open(out + '/icon_256.png', 'wb').write(entries[-1])
