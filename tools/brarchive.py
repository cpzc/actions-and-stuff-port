"""Unpack Bedrock .brarchive files (Mojang's plain resource-pack container).

Layout (little-endian):
  8 bytes  magic 0x267052A0B125277D
  u32      entry count
  u32      version (1)
  entries  256 bytes each: u8 name length, 247 bytes name (zero padded),
           u32 offset (from the start of the data block), u32 size
  data     the files, back to back

Usage: python -I tools/brarchive.py <pack folder> <out folder>
Every *.brarchive under <pack folder> is unpacked to <out folder>, keeping its
path relative to the pack's __brarchive folder (models/entity.brarchive ->
<out>/models/entity/<file>).
"""
import struct
import sys
from pathlib import Path

MAGIC = 0x267052A0B125277D
ENTRY = 256


def read_archive(path: Path):
    data = path.read_bytes()
    magic, count, version = struct.unpack_from("<QII", data, 0)
    if magic != MAGIC:
        raise ValueError(f"{path}: not a brarchive (magic {magic:#x})")
    if version != 1:
        raise ValueError(f"{path}: unsupported version {version}")
    base = 16 + count * ENTRY
    for i in range(count):
        at = 16 + i * ENTRY
        n = data[at]
        name = data[at + 1 : at + 1 + n].decode("utf-8")
        offset, size = struct.unpack_from("<II", data, at + 248)
        start = base + offset
        if start + size > len(data):
            raise ValueError(f"{path}: entry {name} runs past the end")
        yield name, data[start : start + size]


def safe_join(root: Path, name: str) -> Path:
    out = (root / name).resolve()
    if root.resolve() not in out.parents and out != root.resolve():
        raise ValueError(f"refusing path outside output: {name}")
    return out


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    pack, out = Path(sys.argv[1]), Path(sys.argv[2])
    total = 0
    for arc in sorted(pack.rglob("*.brarchive")):
        rel = arc.relative_to(pack)
        parts = [p for p in rel.with_suffix("").parts if p != "__brarchive"]
        dest = out.joinpath(*parts)
        entries = list(read_archive(arc))
        for name, blob in entries:
            target = safe_join(dest, name)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(blob)
        total += len(entries)
        print(f"{rel}: {len(entries)} files")
    print(f"{total} files written to {out}")


if __name__ == "__main__":
    main()
