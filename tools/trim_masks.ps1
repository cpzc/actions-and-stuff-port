# Splits A&S's grayscale armour-trim patterns (textures/trims/<pattern>[_leggings], 384x256) into
# one white mask per shade of Bedrock's trim key (trim_palette: E0 C0 A0 80 60 40 20 00), so the
# mod can draw each shade tinted with the trim material's palette colour, as Bedrock's armorTrim
# material swaps the key for the palette. Writes `textures/trims/<name>__k<i>` as 256 px tiles
# (`__t<x>_<y>`, as bundle_pack.py tiles) under <asset dir>/textures/entity/trims and adds them to
# <asset dir>/ans/textures.json. Prints the palettes as a Rust table.
#   powershell -File tools/trim_masks.ps1 -Pack "path/to/Actions-And-Stuff" -Assets horizon-mod/assets/actions_and_stuff
param(
    [Parameter(Mandatory)][string]$Pack,
    [Parameter(Mandatory)][string]$Assets
)
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
public static class TrimMasks {
    static readonly byte[] Key = { 0xE0, 0xC0, 0xA0, 0x80, 0x60, 0x40, 0x20, 0x00 };
    // Writes the masks of one pattern; returns the key indices written.
    public static List<int> Split(string src, string outDir, string name, out int w, out int h) {
        var b = new Bitmap(src);
        w = b.Width; h = b.Height;
        var d = b.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
        var px = new byte[d.Stride * h];
        Marshal.Copy(d.Scan0, px, 0, px.Length);
        int stride = d.Stride;
        b.UnlockBits(d);
        b.Dispose();
        var idx = new int[w * h];
        var found = new bool[8];
        for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) {
            int o = y * stride + x * 4;
            idx[y * w + x] = -1;
            if (px[o + 3] != 255 || px[o] != px[o + 1] || px[o] != px[o + 2]) continue;
            int k = Array.IndexOf(Key, px[o]);
            if (k >= 0) { idx[y * w + x] = k; found[k] = true; }
        }
        var written = new List<int>();
        for (int k = 0; k < 8; k++) {
            if (!found[k]) continue;
            written.Add(k);
            for (int ty = 0; ty * 256 < h; ty++) for (int tx = 0; tx * 256 < w; tx++) {
                int tw = Math.Min(256, w - tx * 256), th = Math.Min(256, h - ty * 256);
                var t = new Bitmap(tw, th, PixelFormat.Format32bppArgb);
                var td = t.LockBits(new Rectangle(0, 0, tw, th), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
                var row = new byte[td.Stride * th];
                for (int y = 0; y < th; y++) for (int x = 0; x < tw; x++) {
                    if (idx[(ty * 256 + y) * w + tx * 256 + x] != k) continue;
                    int o = y * td.Stride + x * 4;
                    row[o] = row[o + 1] = row[o + 2] = row[o + 3] = 255;
                }
                Marshal.Copy(row, 0, td.Scan0, row.Length);
                t.UnlockBits(td);
                t.Save(System.IO.Path.Combine(outDir, name + "__k" + k + "__t" + tx + "_" + ty + ".png"), ImageFormat.Png);
                t.Dispose();
            }
        }
        return written;
    }
    public static string Palette(string src) {
        var b = new Bitmap(src);
        var parts = new List<string>();
        for (int x = 0; x < Math.Min(8, b.Width); x++) {
            var c = b.GetPixel(x, 0);
            parts.Add(string.Format("0x{0:X2}{1:X2}{2:X2}", c.R, c.G, c.B));
        }
        b.Dispose();
        return string.Join(", ", parts);
    }
}
'@
$src = Join-Path $Pack 'subpacks/SP2/textures/trims'
$out = Join-Path $Assets 'textures/entity/trims'
$added = [ordered]@{}
foreach ($f in Get-ChildItem "$src/*.png") {
    $w = 0; $h = 0
    $ks = [TrimMasks]::Split($f.FullName, $out, $f.BaseName, [ref]$w, [ref]$h)
    foreach ($k in $ks) { $added["textures/trims/$($f.BaseName)__k$k"] = "[$w,$h,0]" }
}
# textures.json is one line of JSON: new entries go in before its closing brace.
$tj = Join-Path $Assets 'ans/textures.json'
$text = [IO.File]::ReadAllText($tj).TrimEnd()
$sb = New-Object Text.StringBuilder
foreach ($k in $added.Keys) {
    if ($text.Contains('"' + $k + '":')) { continue }
    [void]$sb.Append(',"' + $k + '":' + $added[$k])
}
$text = $text.Substring(0, $text.Length - 1) + $sb.ToString() + '}'
[IO.File]::WriteAllText($tj, $text, (New-Object Text.UTF8Encoding $false))
"masks: $($added.Count)"
foreach ($p in Get-ChildItem "$src/color_palettes/*.png") {
    "    (`"$($p.BaseName)`", [$([TrimMasks]::Palette($p.FullName))]),"
}
