# Render the app icon: accent disc with a white fast-forward glyph.
# Writes assets/icon.png (256), assets/icon-32.png (tray) and assets/icon.ico.
import sys
from PIL import Image, ImageDraw

out = sys.argv[1]
ACCENT = (255, 56, 92, 255)
ACCENT_DARK = (214, 28, 70, 255)


def render(size):
    ss = 8
    S = size * ss
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = S * 0.04
    # Disc with a subtle vertical gradient (lighter top) for depth.
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).ellipse([pad, pad, S - pad, S - pad], fill=255)
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        t = y / (S - 1)
        c = tuple(int(ACCENT[i] * (1 - t) + ACCENT_DARK[i] * t) for i in range(4))
        gd.line([(0, y), (S, y)], fill=c)
    img.paste(grad, (0, 0), mask)

    # Fast-forward: two right-pointing triangles, touching, optically centred.
    cx, cy = S * 0.5, S * 0.5
    h = S * 0.36           # triangle height (vertical extent)
    w = h * 0.78           # triangle width
    total = w * 2
    x0 = cx - total / 2 + S * 0.025  # nudge right: triangles look left-heavy
    r = S * 0.03           # corner rounding via stroke
    for k in range(2):
        left = x0 + k * w
        tri = [(left, cy - h / 2), (left + w, cy), (left, cy + h / 2)]
        # Rounded triangle: shrink toward the incenter by r, then fatten by r.
        (ax, ay), (bx, by), (qx, qy) = tri
        la = ((bx - qx) ** 2 + (by - qy) ** 2) ** 0.5
        lb = ((ax - qx) ** 2 + (ay - qy) ** 2) ** 0.5
        lc = ((ax - bx) ** 2 + (ay - by) ** 2) ** 0.5
        per = la + lb + lc
        ix, iy = (la * ax + lb * bx + lc * qx) / per, (la * ay + lb * by + lc * qy) / per
        area = abs((bx - ax) * (qy - ay) - (qx - ax) * (by - ay)) / 2
        rho = 2 * area / per
        f = (rho - r) / rho
        inner = [(ix + (x - ix) * f, iy + (y - iy) * f) for x, y in tri]
        white = (255, 255, 255, 255)
        d.polygon(inner, fill=white)
        for i in range(3):
            d.line([inner[i], inner[(i + 1) % 3]], fill=white, width=int(r * 2))
        for x, y in inner:
            d.ellipse([x - r, y - r, x + r, y + r], fill=white)
    return img.resize((size, size), Image.LANCZOS)


big = render(256)
big.save(out + "/icon.png")
render(32).save(out + "/icon-32.png")
sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256]
frames = [render(s) for s in sizes]
frames[-1].save(out + "/icon.ico", sizes=[(s, s) for s in sizes], append_images=frames[:-1])
render(512).save(out + "/icon-preview.png")
print("icons written")
