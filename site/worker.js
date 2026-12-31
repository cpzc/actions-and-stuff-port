// Runs the builds (tools/build_from_mcpack.py for the mod, tools/build_resource_pack.py for the
// Java resource pack) in the browser with Pyodide.
// Everything happens on this computer: the pack is never uploaded anywhere.
const PYODIDE = "https://cdn.jsdelivr.net/pyodide/v0.29.3/full/";
importScripts(PYODIDE + "pyodide.js");

const post = (type, data = {}) => self.postMessage({ type, ...data });
let ready = null;

async function setup() {
  post("stage", { text: "Loading the build tools", pct: 2 });
  const py = await loadPyodide({ indexURL: PYODIDE });
  py.setStdout({ batched: (line) => post("log", { text: line }) });
  py.setStderr({ batched: (line) => post("log", { text: line, err: true }) });
  await py.loadPackage("pillow");
  const r = await fetch("payload.zip", { cache: "no-cache" });
  if (!r.ok) throw new Error("payload.zip is missing from this site (HTTP " + r.status + ")");
  py.unpackArchive(await r.arrayBuffer(), "zip", { extractDir: "/repo" });
  return py;
}

function load() {
  if (!ready) ready = setup().catch((e) => { ready = null; throw e; });
  return ready;
}

// Points the mod at the chosen Horizon build: the [native] pin in horizon-mod.toml.
let manifest; // as the repository has it, for a second build with another choice
function pinHorizon(py, game, horizon, mixins) {
  const path = "/repo/horizon-mod/horizon-mod.toml";
  if (!manifest) manifest = py.FS.readFile(path, { encoding: "utf8" });
  let toml = manifest;
  // The changes to the game's own functions fit only the build the mod was written for. Without
  // them the rest works the same; only what they add is missing.
  const own = (toml.match(/^horizon\s*=\s*"([^"]*)"/m) || [])[1];
  if (horizon && horizon !== own) toml = toml.replace(/\n\[\[native\.mixin\]\][\s\S]*$/, "\n");
  if (game) toml = toml.replace(/^game\s*=\s*"[^"]*"/m, `game = "${game}"`);
  if (horizon) toml = toml.replace(/^horizon\s*=\s*"[^"]*"/m, `horizon = "${horizon}"`);
  if (mixins) toml = toml.replace(/^mixins\s*=\s*"[^"]*"/m, `mixins = "${mixins}"`);
  py.FS.writeFile(path, toml);
}

// Runs one of the repository's scripts as `python script args...`; returns its exit code.
function runScript(py, script, args) {
  py.globals.set("SCRIPT", script);
  py.globals.set("ARGS", py.toPy(args));
  py.runPython(`
import os, runpy, sys
sys.argv = [os.path.basename(SCRIPT), *ARGS]
os.chdir("/repo")
try:
    runpy.run_path(SCRIPT, run_name="__main__")
    CODE = 0
except SystemExit as e:
    CODE = e.code if isinstance(e.code, int) else (1 if e.code else 0)
sys.stdout.flush()
`);
  return py.globals.get("CODE");
}

function removeFiles(py, dir, test) {
  try { for (const f of py.FS.readdir(dir)) if (test(f)) py.FS.unlink(dir + "/" + f); } catch (e) { /* no folder yet */ }
}

self.onmessage = async (e) => {
  const msg = e.data;
  if (msg.type === "preload") {
    load().catch(() => {}); // a failure shows up when the build starts
    return;
  }
  const { file, subpack, game, horizon, mixins } = msg;
  const mod = msg.mod !== false, rp = msg.rp || null; // rp: "icons", "all" or null
  const name = file.name.replace(/[^\w.\- ]/g, "_");
  let py = null;
  try {
    py = await load();
    post("stage", { text: "Reading your pack", pct: 8 });
    py.FS.mkdirTree("/input");
    py.FS.writeFile("/input/" + name, new Uint8Array(await file.arrayBuffer()));
    const sub = subpack ? ["--subpack", subpack] : [];
    const outputs = [];
    let phase = 0;
    pinHorizon(py, game, horizon, mixins); // the resource pack build reads the game version too
    if (mod) {
      post("phase", { index: phase++ });
      removeFiles(py, "/repo/dist", (f) => f.endsWith(".hmod"));
      if (runScript(py, "/repo/tools/build_from_mcpack.py", ["/input/" + name, ...sub]))
        throw new Error("the build stopped (see the log for why)");
      const out = py.FS.readdir("/repo/dist").find((f) => f.endsWith(".hmod"));
      if (!out) throw new Error("the build finished without making a .hmod");
      outputs.push({ kind: "mod", name: out, bytes: py.FS.readFile("/repo/dist/" + out) });
    }
    if (rp) {
      post("phase", { index: phase++ });
      removeFiles(py, "/repo/dist", (f) => f.startsWith("Actions-and-Stuff-Java"));
      // The mod build has already unpacked the pack: use that copy rather than unpacking it again.
      const input = mod ? "/repo/build-work/pack" : "/input/" + name;
      if (runScript(py, "/repo/tools/build_resource_pack.py", [input, "--mode", rp, ...sub]))
        throw new Error("the resource pack build stopped (see the log for why)");
      const out = py.FS.readdir("/repo/dist").find((f) => f.startsWith("Actions-and-Stuff-Java") && f.endsWith(".zip"));
      if (!out) throw new Error("the build finished without making the resource pack");
      outputs.push({ kind: "rp", mode: rp, name: out, bytes: py.FS.readFile("/repo/dist/" + out) });
    }
    self.postMessage({ type: "done", outputs }, outputs.map((o) => o.bytes.buffer));
  } catch (err) {
    post("error", { text: String(err && err.message ? err.message : err) });
  } finally {
    if (py) try { py.FS.unlink("/input/" + name); } catch (e) { /* not written */ }
  }
};
