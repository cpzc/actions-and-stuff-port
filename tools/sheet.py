"""Contact sheet: python tools/sheet.py OUT.png COLS file1.png[:label] ..."""
import sys
from PIL import Image, ImageDraw
out, cols, files = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
w, h = 480, 270
rows = (len(files) + cols - 1) // cols
sheet = Image.new('RGB', (w * cols, h * rows))
for i, f in enumerate(files):
    path, _, label = f.partition(':') if not f[1:3] == ':/' else (f, '', '')
    if f[1:3] == ':/' and f.count(':') > 1:
        j = f.rindex(':'); path, label = f[:j], f[j + 1:]
    try:
        im = Image.open(path).convert('RGB').resize((w, h))
    except Exception:
        im = Image.new('RGB', (w, h), (80, 0, 0))
    ImageDraw.Draw(im).text((6, 6), label or path.replace('\\', '/').rsplit('/', 1)[-1][:-4], fill=(255, 255, 0))
    sheet.paste(im, ((i % cols) * w, (i // cols) * h))
sheet.save(out)
