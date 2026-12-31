#!/usr/bin/env python3
"""Refresh site/versions.json: the Horizon builds the build page offers.

For each Nightly in Horizon's release index (https://dl.playhorizon.dev/dist/releases.json):
  * read its sdk.json for the full commit, the Minecraft version, the mixins commit and the
    Rust toolchain the SDK is built with;
  * compile-check horizon-mod against that SDK's API source (cargo check with the SDK's own
    Cargo.lock and Rust version, the way the launcher's native-build resolves the mod API);
  * list it as status "compiles" if that passes, leave it out if it fails.
Entries marked "tested" in versions.json are set by hand (checked in game) and always kept, even
when Horizon's index no longer lists them. If the mod stops compiling against one, it stays in the
file with "compiles": false: the build page hides it and it cannot be the default. The flag goes
away once it compiles again.

"default" (preselected on the build page) is the newest tested build, so a newer build that only
compiles is listed but never preselected. To move it, test that build in game and set its status
to "tested" by hand. Without a usable tested build, default falls back to the newest build that
is not a pre-release, then to the newest build that compiles.

Pre-release: when --launcher is given (or --fetch-launcher downloads Horizon's Linux launcher),
the launcher's own `versions --json` says which builds are pre-releases. Without it, the same
rule is applied here: the newest Nightly whose title has no qualifier (such as
"legacy (built off GitHub)") is the release, every other one is a pre-release.

Run locally (Windows, with the launcher's own Rust):
  python tools/refresh_versions.py \
    --launcher "%LOCALAPPDATA%/Programs/Horizon Launcher/horizon-launcher.exe" \
    --cargo "%APPDATA%/horizon-launcher/rust/1.99.1-x86_64-pc-windows-gnu/bin/cargo.exe"
Other options: --dry-run (print, do not write), --no-check (skip compiling; trusts the
existing statuses), --work DIR (where SDKs and builds go; kept between runs;
keep it short on Windows, the SDK has long paths).
Exit code 0 always when the index could be read; the report says what changed.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MOD_DIR = ROOT / "horizon-mod"
VERSIONS = ROOT / "site" / "versions.json"
INDEX_URL = "https://dl.playhorizon.dev/dist/releases.json"
UA = "actions-and-stuff-port versions refresh"

ABOUT = (
    "Horizon builds the page can target. status: tested (checked in game), compiles (the mod "
    "compiles against it, not tried in game). compiles: false on a tested entry means the mod no "
    "longer compiles against it; the page hides it. default: the newest tested entry, or, if there "
    "is none, the newest Horizon release that is not a pre-release. The build writes horizon and mixins into the mod's horizon-mod.toml. "
    "Refreshed daily by .github/workflows/horizon-versions.yml (tools/refresh_versions.py); "
    "entries marked tested are set by hand."
)


def log(*a):
    print(*a, file=sys.stderr, flush=True)


def fetch(url: str) -> bytes:
    req = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(req, timeout=120) as r:
        return r.read()


def fetch_to(url: str, dest: Path, sha256: str | None) -> Path:
    """Download url to dest (reused if it already has the right hash)."""
    if dest.exists() and sha256 and hashlib.sha256(dest.read_bytes()).hexdigest() == sha256:
        return dest
    dest.parent.mkdir(parents=True, exist_ok=True)
    data = fetch(url)
    if sha256 and hashlib.sha256(data).hexdigest() != sha256:
        raise RuntimeError(f"sha256 mismatch for {url}")
    dest.write_bytes(data)
    return dest


class Index:
    def __init__(self, raw: bytes):
        doc = json.loads(raw)
        self.payload = json.loads(base64.b64decode(doc["payload"]))
        self.base = self.payload["bases"][0]
        self.tags = {t["tag"]: t for t in self.payload["tags"]}
        self.order = [t["tag"] for t in self.payload["tags"]]

    def url(self, tag: str, file: str) -> str:
        return self.base.replace("{tag}", urllib.parse.quote(tag, safe="")).replace(
            "{file}", urllib.parse.quote(file)
        )

    def file_sha(self, tag: str, file: str) -> str | None:
        for f in self.tags.get(tag, {}).get("files", []):
            if f["name"] == file:
                return f["sha256"]
        return None

    def nightlies(self) -> list[dict]:
        return [self.tags[t] for t in self.order if t.startswith("nightly-")]


NIGHTLY_RE = re.compile(r"^nightly-(\d{4}-\d{2}-\d{2})-([0-9a-f]{7,40})$")


def title_qualified(title: str) -> bool:
    """'Nightly 2026-12-06 · 11cd443 · legacy (built off GitHub)' has a qualifier after the commit."""
    return len([p for p in title.split("\u00b7") if p.strip()]) > 2


def prerelease_by_rule(nightlies: list[dict]) -> dict[str, bool]:
    """Mirror of the launcher's flag: only the newest unqualified Nightly is a release."""
    out, found = {}, False
    for n in sorted(nightlies, key=lambda n: n["tag"], reverse=True):
        if not found and not title_qualified(n.get("title", "")):
            out[n["tag"]], found = False, True
        else:
            out[n["tag"]] = True
    return out


def prerelease_by_launcher(launcher: str) -> dict[str, bool] | None:
    try:
        r = subprocess.run([launcher, "versions", "--json"], capture_output=True, text=True,
                           timeout=180, encoding="utf-8")
        if r.returncode != 0:
            log(f"launcher versions failed ({r.returncode}): {r.stderr.strip()[:500]}")
            return None
        return {v["tag"]: bool(v.get("prerelease")) for v in json.loads(r.stdout)}
    except Exception as e:  # noqa: BLE001 - any launcher trouble falls back to the rule
        log(f"launcher versions failed: {e}")
        return None


def fetch_linux_launcher(index: Index, work: Path) -> str | None:
    """Download Horizon's Linux launcher (sha256 from the index) and return its path."""
    tag = next((t for t in index.order if t.startswith("launcher@")), None)
    name = "horizon-launcher-linux-x86_64.tar.gz"
    if not tag or not index.file_sha(tag, name):
        log("no Linux launcher in the index")
        return None
    dest = work / "launcher" / tag.replace("@", "-")
    archive = fetch_to(index.url(tag, name), dest / name, index.file_sha(tag, name))
    out = dest / "x"
    if not out.exists():
        with tarfile.open(archive) as t:
            t.extractall(out, filter="data")
    for p in out.rglob("horizon-launcher"):
        if p.is_file():
            p.chmod(0o755)
            return str(p)
    log("horizon-launcher not found in the Linux launcher archive")
    return None


def sdk_info(index: Index, tag: str) -> dict:
    """The nightly's sdk.json (checked against the signed index's sha256)."""
    sha = index.file_sha(tag, "sdk.json")
    data = fetch(index.url(tag, "sdk.json"))
    if sha and hashlib.sha256(data).hexdigest() != sha:
        raise RuntimeError(f"{tag}/sdk.json does not match the index")
    return json.loads(data)


def cargo_cmd(args, rust: str) -> tuple[list[str], dict]:
    env = dict(os.environ)
    if args.cargo:
        cargo = Path(args.cargo)
        rustc = cargo.with_name("rustc" + cargo.suffix)
        if rustc.exists():
            env["RUSTC"] = str(rustc)
        env["PATH"] = str(cargo.parent) + os.pathsep + env.get("PATH", "")
        return [str(cargo)], env
    if shutil.which("rustup"):
        if args.install_toolchain:
            subprocess.run(["rustup", "toolchain", "install", rust, "--profile", "minimal"],
                           check=True, stdout=sys.stderr)
        return ["cargo", f"+{rust}"], env
    return ["cargo"], env


def set_native_pin(toml: Path, game: str, horizon: str, mixins: str):
    text = toml.read_text(encoding="utf-8")
    for key, val in (("game", game), ("horizon", horizon), ("mixins", mixins)):
        text, n = re.subn(rf'(?m)^{key}\s*=\s*"[^"]*"', f'{key} = "{val}"', text)
        if n != 1:
            raise RuntimeError(f"horizon-mod.toml has no single [native] {key}")
    toml.write_text(text, encoding="utf-8")


def compile_check(args, index: Index, commit: str, sdk: dict, work: Path) -> tuple[bool, str]:
    sdk_tag = f"sdk-{commit}"
    if sdk_tag not in index.tags:
        return False, f"no {sdk_tag} in the index"
    asset = sdk.get("assets", {}).get("api-source.tar.xz", {})
    archive = fetch_to(index.url(sdk_tag, "api-source.tar.xz"),
                       work / "sdk" / commit / "api-source.tar.xz", asset.get("sha256"))
    api = work / "sdk" / commit / "api"
    if not (api / "Cargo.toml").exists():
        shutil.rmtree(api, ignore_errors=True)
        with tarfile.open(archive) as t:
            t.extractall(api, filter="data")

    mod = work / "mod" / commit
    shutil.rmtree(mod, ignore_errors=True)
    shutil.copytree(MOD_DIR, mod, ignore=shutil.ignore_patterns("target", ".horizon", "assets"))
    register = mod / "src" / "register.rs"
    if not register.exists():  # package_mod.py writes it from the pack, so it isn't in the repository
        register.write_text('pub const DATA: &str = "{}";\n', encoding="utf-8")
    (mod / ".horizon" / "sdk").mkdir(parents=True)
    shutil.copytree(api, mod / ".horizon" / "sdk" / "api")
    if (api / "Cargo.lock").exists():  # the SDK's lock: same dependency versions as the launcher
        shutil.copy2(api / "Cargo.lock", mod / "Cargo.lock")
    set_native_pin(mod / "horizon-mod.toml", sdk["build"]["game"], commit, sdk["mixins"]["rev"])

    rust = sdk.get("toolchain", {}).get("rust", "stable")
    cmd, env = cargo_cmd(args, rust)
    env["CARGO_TARGET_DIR"] = str(work / "target" / commit)
    env.setdefault("CARGO_TERM_COLOR", "never")
    log(f"  cargo check against {commit[:7]} (Rust {rust}) ...")
    r = subprocess.run(cmd + ["check", "--quiet", "--message-format", "short"], cwd=mod, env=env,
                       capture_output=True, text=True, encoding="utf-8", errors="replace")
    errors = [l for l in r.stderr.splitlines() if "error" in l]
    return r.returncode == 0, "\n".join(errors[:20]) if r.returncode else ""


def choose_default(versions: list[dict], old_default: str = "") -> str:
    """Tag to preselect, from versions sorted newest first (see the header for the order)."""
    usable = [v for v in versions if v.get("compiles", True)]
    tested = [v for v in usable if v.get("status") == "tested"]
    releases = [v for v in usable if v.get("release")]
    return (tested or releases or usable or [{"tag": old_default}])[0]["tag"]


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--launcher", help="Horizon launcher binary, for its pre-release flags")
    ap.add_argument("--fetch-launcher", action="store_true", help="download Horizon's Linux launcher")
    ap.add_argument("--cargo", help="cargo binary to use (default: rustup's cargo +<SDK Rust>)")
    ap.add_argument("--install-toolchain", action="store_true", help="rustup-install each SDK's Rust")
    ap.add_argument("--work", help="work folder (default: a temp folder)")
    ap.add_argument("--no-check", action="store_true", help="do not compile; keep existing statuses")
    ap.add_argument("--dry-run", action="store_true", help="do not write versions.json")
    ap.add_argument("--index", help="read the release index from this file instead of the web")
    args = ap.parse_args()

    work = Path(args.work) if args.work else Path(tempfile.mkdtemp(prefix="horizon-versions-"))
    work.mkdir(parents=True, exist_ok=True)
    index = Index(Path(args.index).read_bytes() if args.index else fetch(INDEX_URL))
    nightlies = index.nightlies()
    log(f"index issued {index.payload.get('issued_at')}: {len(nightlies)} nightlies")

    launcher = args.launcher or (fetch_linux_launcher(index, work) if args.fetch_launcher else None)
    pre = prerelease_by_launcher(launcher) if launcher else None
    pre_source = "launcher" if pre else "title rule"
    if not pre:
        pre = prerelease_by_rule(nightlies)

    old = json.loads(VERSIONS.read_text(encoding="utf-8")) if VERSIONS.exists() else {}
    old_entries = {v["tag"]: v for v in old.get("versions", [])}
    entries: dict[str, dict] = {t: v for t, v in old_entries.items() if v.get("status") == "tested"}
    report = []

    for n in nightlies:
        tag = n["tag"]
        m = NIGHTLY_RE.match(tag)
        if not m:
            report.append((tag, "skipped", "tag not in nightly-DATE-COMMIT form"))
            continue
        try:
            sdk = sdk_info(index, tag)
        except Exception as e:  # noqa: BLE001
            report.append((tag, "skipped", f"no sdk.json: {e}"))
            continue
        commit, game = sdk["build"]["commit"], sdk["build"]["game"]
        mixins = (sdk.get("mixins") or {}).get("rev")
        if not commit.startswith(m.group(2)) or not mixins:
            report.append((tag, "skipped", "sdk.json commit/mixins missing or not this nightly"))
            continue
        info = f"{commit[:7]} MC {game} mixins {mixins[:7]} {'pre-release' if pre.get(tag, True) else 'release'}"
        if tag in entries:
            if args.no_check:
                ok, why = entries[tag].get("compiles", True), ""
            else:
                ok, why = compile_check(args, index, commit, sdk, work)
                entries[tag] = {k: v for k, v in entries[tag].items() if k != "compiles"}
                if not ok:
                    entries[tag]["compiles"] = False
            note = "tested (hand-set, kept)" + ("" if ok else "; WARNING: no longer compiles, hidden")
            report.append((tag, note, info + ("\n" + why if why else "")))
            continue
        if args.no_check:
            if tag in old_entries:
                entries[tag] = old_entries[tag]
                report.append((tag, "kept (not checked)", info))
            else:
                report.append((tag, "not listed (not checked)", info))
            continue
        ok, why = compile_check(args, index, commit, sdk, work)
        if ok:
            entries[tag] = {
                "tag": tag, "date": m.group(1), "game": game or n.get("minecraft", ""),
                "horizon": commit, "mixins": mixins, "release": not pre.get(tag, True),
                "status": "compiles",
            }
            report.append((tag, "compiles", info))
        else:
            report.append((tag, "FAILS - hidden", info + "\n" + why))

    for tag in entries:
        if tag not in index.tags:
            report.append((tag, "tested (hand-set, kept)", "WARNING: no longer in Horizon's index"))

    versions = sorted(entries.values(), key=lambda v: (v.get("date", ""), v["tag"]), reverse=True)
    default = choose_default(versions, old.get("default", ""))
    new = {"_about": ABOUT, "default": default, "versions": versions}

    changed = json.dumps(new, sort_keys=True) != json.dumps(old, sort_keys=True)
    lines = [f"Horizon index issued {index.payload.get('issued_at')}; pre-release flags from the {pre_source}.", ""]
    lines += ["| Nightly | Result | Details |", "|---|---|---|"]
    for tag, res, det in report:
        lines.append(f"| {tag} | {res} | {det.splitlines()[0]} |")
    lines += ["", f"default: {default}", f"versions.json {'changed' if changed else 'unchanged'}"]
    fails = [(t, d) for t, r, d in report if "\n" in d]
    for t, d in fails:
        lines += ["", f"<details><summary>{t} errors</summary>", "", "```", *d.splitlines()[1:], "```", "</details>"]
    text = "\n".join(lines)
    print(text)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("## Horizon versions\n\n" + text + "\n")
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as f:
            f.write(f"changed={'true' if changed else 'false'}\n")

    if changed and not args.dry_run:
        VERSIONS.write_text(json.dumps(new, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
