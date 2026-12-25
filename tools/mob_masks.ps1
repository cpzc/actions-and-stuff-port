# Writes <asset dir>/ans/mob_masks.json: for every shipped texture a client entity names
# (textures.json keys) that has any see-through texel, which texels the mod's cutout draw keeps
# (alpha >= 128, read from the shipped PNG, so the bundler's glow and opaque fixes are included).
# Format: { "<texture key>": [w, h, "<hex>"] }, one bit a texel, row by row, 4 texels a hex digit
# (first texel in the digit's high bit), each row padded to whole digits. Textures with no clear
# texel are left out: the mod treats a texture with no mask as solid.
# mobs.rs uses it for the colour-overlay flash quads (`overlay_quads`), so a flash over a
# skeleton's ribs or a zombie's jacket does not tint the gaps.
#   powershell -File tools/mob_masks.ps1 -Assets horizon-mod/assets/actions_and_stuff -Pack "path/to/Actions-And-Stuff"
# Only textures named in the pack's client entity files (root and subpacks) are written.
param([Parameter(Mandatory)][string]$Assets, [Parameter(Mandatory)][string]$Pack)
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Text;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
public static class MobMasks {
    // Alpha of one PNG into dst (w x h) at (ox, oy).
    public static void Read(string path, byte[] dst, int w, int h, int ox, int oy) {
        using (var b = new Bitmap(path)) {
            var d = b.LockBits(new Rectangle(0, 0, b.Width, b.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            var px = new byte[d.Stride * b.Height];
            Marshal.Copy(d.Scan0, px, 0, px.Length);
            for (int y = 0; y < b.Height; y++) for (int x = 0; x < b.Width; x++) {
                int tx = ox + x, ty = oy + y;
                if (tx < w && ty < h) dst[ty * w + tx] = px[y * d.Stride + x * 4 + 3];
            }
            b.UnlockBits(d);
        }
    }
    // Hex mask, or null when every texel is solid.
    public static string Encode(byte[] a, int w, int h) {
        bool any = false;
        var sb = new StringBuilder();
        for (int y = 0; y < h; y++) {
            for (int x = 0; x < w; x += 4) {
                int v = 0;
                for (int k = 0; k < 4; k++) {
                    v <<= 1;
                    if (x + k < w) {
                        if (a[y * w + x + k] >= 128) v |= 1; else any = true;
                    }
                }
                sb.Append("0123456789abcdef"[v]);
            }
        }
        return any ? sb.ToString() : null;
    }
}
'@
$ans = Join-Path $Assets "ans"
$texDir = Join-Path $Assets "textures/entity"
$used = New-Object "System.Collections.Generic.HashSet[string]"
foreach ($ef in Get-ChildItem -Recurse -Path $Pack -Filter *.json | Where-Object { $_.Directory.Name -eq "entity" }) {
    foreach ($m in [regex]::Matches([System.IO.File]::ReadAllText($ef.FullName), '"(textures/[^"]+)"')) { [void]$used.Add($m.Groups[1].Value.ToLowerInvariant()) }
}
$table = Get-Content -Raw -Encoding UTF8 (Join-Path $ans "textures.json") | ConvertFrom-Json
$out = New-Object System.Text.StringBuilder
[void]$out.Append("{")
$n = 0; $skipped = 0; $solid = 0
foreach ($p in $table.PSObject.Properties) {
    $key = $p.Name
    if (-not $used.Contains($key)) { continue }
    $w = [int]$p.Value[0]; $h = [int]$p.Value[1]
    if ($w -le 0 -or $h -le 0 -or $w * $h -gt 1048576) { $skipped++; continue }
    $rel = $key.Substring("textures/".Length)
    $base = Join-Path $texDir $rel
    $a = New-Object byte[] ($w * $h)
    if (Test-Path "$base.png") {
        [MobMasks]::Read("$base.png", $a, $w, $h, 0, 0)
    } else {
        $tiles = Get-ChildItem -Path (Split-Path $base) -Filter ((Split-Path $base -Leaf) + "__t*_*.png") -ErrorAction SilentlyContinue
        if (-not $tiles) { $skipped++; continue }
        foreach ($t in $tiles) {
            if ($t.BaseName -match '__t(\d+)_(\d+)$') {
                [MobMasks]::Read($t.FullName, $a, $w, $h, [int]$Matches[1] * 256, [int]$Matches[2] * 256)
            }
        }
    }
    $hex = [MobMasks]::Encode($a, $w, $h)
    if ($null -eq $hex) { $solid++; continue }
    if ($n -gt 0) { [void]$out.Append(",") }
    [void]$out.Append('"' + $key + '":[' + $w + ',' + $h + ',"' + $hex + '"]')
    $n++
}
[void]$out.Append("}")
[System.IO.File]::WriteAllText((Join-Path $ans "mob_masks.json"), $out.ToString(), (New-Object System.Text.UTF8Encoding($false)))
"mob masks: $n written, $solid solid, $skipped skipped"
