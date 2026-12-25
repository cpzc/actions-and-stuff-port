# `__e` copies for textures drawn with `entity_emissive_alpha` that also have a cut-out or
# blend use, so bundle_pack kept their faint alpha (A&S's torch flame `dow` has alpha 1, the
# potions' liquids 2):
# every texel with alpha above 0 made solid, the rest clear. Tiled as the source (256 a side).
param([string[]]$Names = @("dow", "caz", "cba", "cbb", "dhf", "cbc", "cbd", "cbe", "dhe", "cbf", "cbg", "cbh", "cbi", "cbj", "cbk", "cbl", "cay", "cbp", "cbm", "cbn", "dhc", "dhd", "cbo" | ForEach-Object { "oreville/ans/$_" }), [Parameter(Mandatory)][string]$Pack)
Add-Type -AssemblyName System.Drawing
$root = Split-Path $PSScriptRoot
$out = "$root/horizon-mod/assets/actions_and_stuff/textures/entity"
$json = "$root/horizon-mod/assets/actions_and_stuff/ans/textures.json"
$reg = [IO.File]::ReadAllText($json)
foreach ($n in $Names) {
    if (-not (Test-Path "$Pack/textures/$n.png")) { throw "no texture $Pack/textures/$n.png" }
    $src = New-Object System.Drawing.Bitmap "$Pack/textures/$n.png"
    $w = $src.Width; $h = $src.Height
    $e = New-Object System.Drawing.Bitmap $w, $h, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    for ($y = 0; $y -lt $h; $y++) { for ($x = 0; $x -lt $w; $x++) {
        $c = $src.GetPixel($x, $y)
        $e.SetPixel($x, $y, [System.Drawing.Color]::FromArgb($(if ($c.A -gt 0) { 255 } else { 0 }), $c.R, $c.G, $c.B))
    } }
    $src.Dispose()
    if ([Math]::Max($w, $h) -gt 256) {
        for ($ty = 0; $ty -lt $h; $ty += 256) { for ($tx = 0; $tx -lt $w; $tx += 256) {
            $r = New-Object System.Drawing.Rectangle $tx, $ty, ([Math]::Min(256, $w - $tx)), ([Math]::Min(256, $h - $ty))
            $t = $e.Clone($r, $e.PixelFormat); $t.Save("$out/${n}__e__t$($tx / 256)_$($ty / 256).png"); $t.Dispose()
        } }
    } else { $e.Save("$out/${n}__e.png") }
    $e.Dispose()
    $key = "`"textures/${n}__e`""
    if (-not $reg.Contains($key)) { $reg = $reg.TrimEnd().TrimEnd('}') + ",$key`:[$w,$h,0]}" }
    "made ${n}__e ($w x $h)"
}
[IO.File]::WriteAllText($json, $reg, (New-Object Text.UTF8Encoding $false))
