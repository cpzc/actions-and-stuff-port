// Checks a dropped pack right away, before the build tools load. It reads only the zip's
// table of contents and the manifest, so it is quick even for a 90 MB pack. The rules come
// from pack_rules.json, the same file tools/build_from_mcpack.py uses; the build checks
// again, so this only gives early feedback.
"use strict";

async function readZipIndex(blob) {
  const tailSize = Math.min(blob.size, 65557);
  const tail = new DataView(await blob.slice(blob.size - tailSize).arrayBuffer());
  let eocd = -1;
  for (let i = tailSize - 22; i >= 0; i--) if (tail.getUint32(i, true) === 0x06054b50) { eocd = i; break; }
  if (eocd < 0) throw new Error("not a zip");
  let count = tail.getUint16(eocd + 10, true), size = tail.getUint32(eocd + 12, true), offset = tail.getUint32(eocd + 16, true);
  if (count === 0xffff || offset === 0xffffffff) {
    // Zip64: the real numbers are in the zip64 end record, which its locator points to.
    const loc = eocd - 20;
    if (loc < 0 || tail.getUint32(loc, true) !== 0x07064b50) throw new Error("unsupported zip");
    const recAt = Number(tail.getBigUint64(loc + 8, true));
    const rec = new DataView(await blob.slice(recAt, recAt + 56).arrayBuffer());
    count = Number(rec.getBigUint64(32, true)); size = Number(rec.getBigUint64(40, true)); offset = Number(rec.getBigUint64(48, true));
  }
  const dir = new DataView(await blob.slice(offset, offset + size).arrayBuffer());
  const utf8 = new TextDecoder();
  const entries = [];
  for (let p = 0, n = 0; n < count && p + 46 <= dir.byteLength; n++) {
    if (dir.getUint32(p, true) !== 0x02014b50) break;
    const method = dir.getUint16(p + 10, true);
    let csize = dir.getUint32(p + 20, true), local = dir.getUint32(p + 42, true);
    const nlen = dir.getUint16(p + 28, true), xlen = dir.getUint16(p + 30, true), clen = dir.getUint16(p + 32, true);
    const name = utf8.decode(new Uint8Array(dir.buffer, p + 46, nlen)).replace(/\\/g, "/");
    if (csize === 0xffffffff || local === 0xffffffff) {
      // Zip64 extra field: uncompressed, compressed, local offset (only the ones that overflowed).
      let x = p + 46 + nlen; const end = x + xlen;
      while (x + 4 <= end) {
        const id = dir.getUint16(x, true), len = dir.getUint16(x + 2, true);
        if (id === 1) {
          let q = x + 4;
          if (dir.getUint32(p + 24, true) === 0xffffffff) q += 8;
          if (csize === 0xffffffff) { csize = Number(dir.getBigUint64(q, true)); q += 8; }
          if (local === 0xffffffff) local = Number(dir.getBigUint64(q, true));
        }
        x += 4 + len;
      }
    }
    entries.push({ name, method, csize, local });
    p += 46 + nlen + xlen + clen;
  }
  return entries;
}

async function readEntry(blob, e) {
  const head = new DataView(await blob.slice(e.local, e.local + 30).arrayBuffer());
  const start = e.local + 30 + head.getUint16(26, true) + head.getUint16(28, true);
  const raw = blob.slice(start, start + e.csize);
  if (e.method === 0) return new Uint8Array(await raw.arrayBuffer());
  if (e.method !== 8) throw new Error("unsupported compression");
  const stream = raw.stream().pipeThrough(new DecompressionStream("deflate-raw"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

function parseManifest(bytes) {
  const text = new TextDecoder().decode(bytes).replace(/^\uFEFF/, "");
  return JSON.parse(text.split(/\r?\n/).filter((l) => !l.trim().startsWith("//")).join("\n"));
}

// Finds the shallowest manifest with a resources module, as find_resource_pack does.
async function findPack(blob, entries) {
  const manifests = entries
    .filter((e) => /(^|\/)manifest\.json$/i.test(e.name) && !/(^|\/)subpacks\//i.test(e.name))
    .sort((a, b) => a.name.split("/").length - b.name.split("/").length);
  for (const e of manifests) {
    try {
      const m = parseManifest(await readEntry(blob, e));
      if ((m.modules || []).some((x) => x.type === "resources")) return { manifest: m, prefix: e.name.slice(0, -"manifest.json".length) };
    } catch (_) { /* a broken manifest: try the next one */ }
  }
  return null;
}

async function checkPack(file, rules) {
  let blob = file, entries;
  try { entries = await readZipIndex(blob); } catch (_) {
    return { ok: false, error: "This file isn't a .mcpack (or it is damaged). Choose your Actions & Stuff .mcpack." };
  }
  let found = await findPack(blob, entries);
  if (!found) {
    // A .mcaddon, or a zip of the download, can hold the .mcpack inside it.
    for (const inner of entries.filter((e) => /\.(mcpack|zip)$/i.test(e.name))) {
      try {
        const innerBlob = new Blob([await readEntry(blob, inner)]);
        const innerEntries = await readZipIndex(innerBlob);
        found = await findPack(innerBlob, innerEntries);
        if (found) { blob = innerBlob; entries = innerEntries; break; }
      } catch (_) { /* not a pack */ }
    }
  }
  if (!found) return { ok: false, error: "There's no resource pack in this file. Choose your Actions & Stuff .mcpack." };

  const { manifest, prefix } = found;
  const header = manifest.header || {};
  const version = Array.isArray(header.version) ? header.version.join(".") : String(header.version);
  const meta = (manifest.metadata || {}).authors;
  const authors = (Array.isArray(meta) ? meta.join(" ") : String(meta || "")).toLowerCase();
  const names = entries.filter((e) => e.name.startsWith(prefix)).map((e) => e.name.slice(prefix.length));
  const modules = (manifest.modules || []).map((m) => String(m.uuid || "").toLowerCase());
  const byUuid = modules.some((u) => rules.module_uuids.map((x) => x.toLowerCase()).includes(u));
  const bySignature = authors.includes(rules.author_word) && names.some((n) => n.toLowerCase().startsWith(rules.signature_folder + "/"));
  if (!byUuid && !bySignature) {
    return { ok: false, error: "This isn't Actions & Stuff. Choose the Actions & Stuff .mcpack from Oreville Studios.", version };
  }
  for (const [folder, least] of Object.entries(rules.min_files)) {
    const re = new RegExp("^(subpacks/[^/]+/)?" + folder + "/.*\\.json$", "i");
    if (names.filter((n) => re.test(n)).length < least) {
      return { ok: false, error: "This copy of Actions & Stuff is incomplete. Download the full pack again.", version };
    }
  }
  const subpacks = (manifest.subpacks || [])
    .filter((s) => s.folder_name)
    .map((s) => {
      const full = String(s.name || s.folder_name).replace(/§./g, "");
      const m = /^(.*?Experience)\s*(.*)$/.exec(full);
      return { folder: s.folder_name, name: m ? m[1] : full, about: m ? m[2] : "" };
    });
  const release = rules.tested_versions[version];
  // The pack's own icon, shown only on this page (never uploaded or saved).
  let icon = null;
  const iconEntry = entries.find((e) => e.name.toLowerCase() === (prefix + "pack_icon.png").toLowerCase());
  if (iconEntry) { try { icon = new Blob([await readEntry(blob, iconEntry)], { type: "image/png" }); } catch (_) { /* no icon */ } }
  return { ok: true, tested: !!release, version, release, subpacks, icon };
}

self.checkPack = checkPack;
