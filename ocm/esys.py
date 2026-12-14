#!/usr/bin/env python3
r"""Run E-Sys: headless helper scripts, or E-Sys itself with Open CAFD Map's labels.

    python ocm\esys.py launch          start E-Sys with Open CAFD Map (same as the OpenLauncher button)
    python ocm\esys.py run <script.js> [args...]   headless Nashorn script on E-Sys's classpath

How the labelling gets into E-Sys
  Only through OpenLauncher. E-Sys is started in a NEW process with E-Sys's own JRE, classpath and
  VM options (as in E-Sys.bat), but with Java's built-in JavaScript runner as the entry point:
  esys\bootstrap.js loads esys\agent.js and then calls E-Sys's normal main class.
  - nothing is written into the E-Sys folder (no patched .bat, jar, config or -javaagent hook);
  - E-Sys started any other way (E-Sys.exe, E-Sys.bat, another launcher) never sees our code;
  - bootstrap.js and agent.js refuse to run unless OpenLauncher's -Docm.launcher flag is present.
"""
import datetime
import functools
import os
import re
import shlex
import subprocess
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import config  # noqa: E402

# Built-in launch recipe = E-Sys 25.10's E-Sys.bat. Only used when the user's own E-Sys.bat can't be read.
MAIN_CLASS = "com.bmw.esys.gui.control.Framework"
CP_DIRS = ["3rd-party", "PsdZ", "UUID", "environment", "estcm", "", "fs", "odxchecker",
           os.path.join("odxchecker", "odx201", "lib"), "xml"]
NO_WINDOW = 0x08000000 if os.name == "nt" else 0
# decrypt.js finished, but some files could not be decrypted (listed as ERR in its log; the next run retries them):
# keep what was decrypted instead of failing the whole step.
DECRYPT_SOME_FAILED = 3
NASHORN_LAST = 14          # Java's JavaScript runner (Nashorn) was removed in Java 15
# Java 15+ (E-Sys 26.x): standalone Nashorn takes its place. Put nashorn-core + its ASM jars in
# ocm\vendor\nashorn\ and E-Sys starts through org.openjdk.nashorn.tools.Shell instead.
NASHORN_VENDOR = os.path.join(HERE, "vendor", "nashorn")
NASHORN_SHIM_MAIN = "org.openjdk.nashorn.tools.Shell"
TESTED_ESYS = ("25.",)     # E-Sys versions the in-E-Sys tools were tested on (others: Cheat Sheet Apply needs "Try anyway")


def check_esys(cfg):
    d = cfg.get("esys_dir") or ""
    need = [os.path.join(d, "jre", "bin", "java.exe"), os.path.join(d, "lib", "esysGui.jar")]
    missing = [p for p in need if not os.path.exists(p)]
    if not d or missing:
        raise SystemExit(f"E-Sys not found in '{d}' (missing {', '.join(missing) or 'folder'}). "
                         "Set the E-Sys folder in OpenLauncher.")
    return d


def builtin_classpath(esys_dir):
    lib = os.path.join(esys_dir, "lib")
    return [os.path.join(lib, d, "*") if d else os.path.join(lib, "*") for d in CP_DIRS]


def classpath(esys_dir):
    return ";".join(launch_spec(esys_dir)["classpath"])


# ------------------------------------------------------------------ versions
@functools.lru_cache(maxsize=None)
def java_major(esys_dir):
    """Major version of E-Sys's bundled JRE (8, 11, ...), or 0 if unknown."""
    jre = os.path.join(esys_dir, "jre")
    try:
        m = re.search(r'JAVA_VERSION="([^"]+)"', open(os.path.join(jre, "release"), encoding="latin-1").read())
        if m:
            return _major(m.group(1))
    except OSError:
        pass
    if os.path.exists(os.path.join(jre, "lib", "rt.jar")):
        return 8                                   # only Java 8 and older ship rt.jar
    try:
        pr = subprocess.run([os.path.join(jre, "bin", "java.exe"), "-version"], capture_output=True, text=True,
                            errors="replace", creationflags=NO_WINDOW, stdin=subprocess.DEVNULL, timeout=30,
                            env=env_for(esys_dir))
        m = re.search(r'version "([^"]+)"', pr.stderr or "")
        return _major(m.group(1)) if m else 0
    except (OSError, subprocess.SubprocessError):
        return 0


def _major(v):
    parts = v.split(".")
    return int(parts[1]) if parts[0] == "1" and len(parts) > 1 else int(re.match(r"\d+", parts[0]).group())


@functools.lru_cache(maxsize=None)
def esys_version(esys_dir):
    """E-Sys version from esysGui.jar's manifest (e.g. '25.10.03', '3.35.3'), or '' if unknown."""
    try:
        with zipfile.ZipFile(os.path.join(esys_dir, "lib", "esysGui.jar")) as z:
            m = re.search(r"^Implementation-Version:\s*(\S+)", z.read("META-INF/MANIFEST.MF").decode("latin-1"), re.M)
            if m:
                return m.group(1)
    except (OSError, KeyError, zipfile.BadZipFile):
        pass
    for f in os.listdir(esys_dir) if os.path.isdir(esys_dir) else []:
        m = re.match(r"RELEASENOTES_(\d+(?:\.\d+)+)", f, re.I)
        if m:
            return m.group(1)
    return ""


def nashorn_options(esys_dir):
    """-Dnashorn.args only where the JRE knows the flag (Java 11-14); Java 8 refuses to start with it, and
    standalone Nashorn on Java 15+ doesn't need it."""
    return ["-Dnashorn.args=--no-deprecation-warning"] if 11 <= java_major(esys_dir) <= NASHORN_LAST else []


def nashorn_shim(esys_dir):
    """Standalone Nashorn jars for a JRE that doesn't have it (Java 15+); [] when not needed or not installed."""
    if java_major(esys_dir) <= NASHORN_LAST:
        return []
    try:
        return sorted(os.path.join(NASHORN_VENDOR, f) for f in os.listdir(NASHORN_VENDOR) if f.endswith(".jar"))
    except OSError:
        return []


def shell_main(esys_dir):
    """Main class of Java's JavaScript runner: the JRE's own, or standalone Nashorn on Java 15+."""
    return NASHORN_SHIM_MAIN if nashorn_shim(esys_dir) else "jdk.nashorn.tools.Shell"


def check_java(esys_dir):
    j = java_major(esys_dir)
    if j > NASHORN_LAST and not nashorn_shim(esys_dir):
        raise SystemExit(f"This E-Sys ({esys_version(esys_dir) or 'unknown version'}) uses Java {j}, which no longer "
                         f"has Java's JavaScript runner (removed in Java 15). Put nashorn-core and its ASM jars in "
                         f"{NASHORN_VENDOR} to start it anyway, or use an E-Sys version with Java {NASHORN_LAST} or "
                         "older (25.10 and 3.35.3 are tested).")
    return j


# ------------------------------------------------------------------ E-Sys.bat
_VAR = re.compile(r"%([^%\s]+?)%")
KEEP_PREFIXES = ("-X", "-D")                       # VM options taken from E-Sys.bat; other additions are dropped
# Java 9+ options E-Sys itself needs (26.10: --add-opens java.base/java.lang=ALL-UNNAMED). Each takes a value,
# either as the next token or after "=".
KEEP_VALUE_OPTS = ("--add-opens", "--add-exports", "--add-modules", "--enable-native-access")


def _expand(s, env, esys_dir):
    s = re.sub(r"%~dp0", lambda m: esys_dir.rstrip("\\/") + "\\", s, flags=re.I)
    return _VAR.sub(lambda m: env.get(m.group(1).split(":", 1)[0].upper(), ""), s)


def parse_bat(esys_dir):
    """Read the launch recipe from E-Sys's own E-Sys.bat: classpath, working folder, VM options, main class.

    Only a small, safe subset is interpreted: `set`, `cd`, the `findstr` property lookups and the line that
    starts javaw. Anything else is ignored, and from the javaw line we keep only -X/-D VM options, Java 9+
    module options (--add-opens, --add-exports, --add-modules, --enable-native-access), the classpath and
    the main class (no -javaagent or other launcher additions). Returns None if the bat is missing or
    doesn't look like an E-Sys launcher."""
    bat = os.path.join(esys_dir, "E-Sys.bat")
    if not os.path.exists(bat):
        return None
    props = config.esys_properties({"esys_dir": esys_dir})
    env = {k.upper(): v for k, v in os.environ.items()}
    env.pop("CLASSPATH", None)
    cwd, dropped = os.path.join(esys_dir, "lib", "environment"), []
    for raw in open(bat, encoding="latin-1"):
        line = raw.strip()
        low = line.lower()
        if not line or low.startswith(("rem", "::", "@", "echo")):
            continue
        m = re.match(r'for\s+/f\s.*findstr\s+/r\s+"\^([^"=]+?)="\s.*\bdo\s+set\s+"?(\w+)=([^"%]*)%%a"?\s*$', line, re.I)
        if m:                                       # for /f ... findstr "^Key=" ... do set "VAR=prefix%%a"
            key = m.group(1).replace("\\.", ".")
            if key in props:
                env[m.group(2).upper()] = m.group(3) + props[key]
            continue
        if low.startswith(("if ", "for ", "goto", ":", "pushd", "popd", "exit")):
            continue                                # conditionals (e.g. the optional TLS -javaagent) are skipped
        m = re.match(r'set\s+"?(\w+)=(.*?)"?\s*$', line, re.I)
        if m:
            env[m.group(1).upper()] = _expand(m.group(2), env, esys_dir)
            continue
        m = re.match(r"cd\s+(?:/d\s+)?(.+)$", line, re.I)
        if m:
            cwd = os.path.normpath(_expand(m.group(1).strip('"'), env, esys_dir))
            continue
        if re.search(r'(^|\s|")javaw(\.exe)?"?(\s|$)', low):
            toks = shlex.split(_expand(line, env, esys_dir).replace("\\", "/"), posix=True)
            i = next(n for n, t in enumerate(toks) if re.search(r"javaw(\.exe)?$", t, re.I))
            opts, cp, main, rest = [], None, None, toks[i + 1:]
            k = 0
            while k < len(rest):
                t = rest[k]
                if t in ("-cp", "-classpath") and k + 1 < len(rest):
                    cp = rest[k + 1].split(";")
                    k += 2
                    continue
                if t.startswith("-splash:"):
                    pass                            # we show our own splash
                elif t.startswith(KEEP_VALUE_OPTS):
                    # keep module options as they are (slashes are part of module names), value joined with "="
                    # so it stays one argument for the command line and the log
                    if "=" in t:
                        opts.append(t)
                    elif k + 1 < len(rest) and not rest[k + 1].startswith("-"):
                        k += 1
                        opts.append(f"{t}={rest[k]}")
                    else:
                        opts.append(t)
                elif t.startswith(KEEP_PREFIXES):
                    opts.append(t.replace("/", "\\"))
                elif t.startswith("-"):
                    dropped.append(t)
                else:
                    main = t
                    break
                k += 1
            if cp is None:
                cp = env.get("CLASSPATH", "").split(";")
            cp = [os.path.normpath(c) for c in cp if c.strip()]
            if not main or not cp:
                return None
            return {"source": "E-Sys.bat", "classpath": cp, "cwd": cwd, "vm_options": opts, "main": main,
                    "dropped": dropped}
    return None


def builtin_spec(esys_dir):
    props = config.esys_properties({"esys_dir": esys_dir})
    cacerts = os.path.join(esys_dir, "jre", "lib", "security", "cacerts")
    opts = ["-Xmx1024m", "-XX:ThreadStackSize=1024", "-Dcom.sun.management.jmxremote", "-XX:+UseG1GC",
            f"-Djavax.net.ssl.trustStore={cacerts}", "-Djavax.net.ssl.trustStoreType=jks",
            "-Dcom.sun.security.enableAIAcaIssuers=true",
            f"-DmaxHttpThroughput={props.get('HttpUpdate.MaxHttpThroughput', '10000000')}",
            "-Dsun.java2d.uiScale.enabled=true", f"-Dsun.java2d.uiScale={props.get('UI.Scale', 'auto')}"]
    if java_major(esys_dir) >= 9:              # E-Sys itself needs this on Java 9+ (26.10's -D options can't express it)
        opts.append("--add-opens=java.base/java.lang=ALL-UNNAMED")   # one token: run_script keeps it whole
    return {"source": "built-in (E-Sys 25.10 layout)", "classpath": builtin_classpath(esys_dir),
            "cwd": os.path.join(esys_dir, "lib", "environment"), "vm_options": opts, "main": MAIN_CLASS, "dropped": []}


def launch_spec(esys_dir):
    """How this E-Sys is started: from its own E-Sys.bat, or the built-in 25.10 recipe as a fallback."""
    try:
        spec = parse_bat(esys_dir)
    except Exception as e:  # noqa: BLE001 - a bat we don't understand must never block the launch
        spec = None
        print(f"NOTE could not read E-Sys.bat ({type(e).__name__}: {e}); using the built-in recipe")
    if spec and not os.path.isdir(spec["cwd"]):
        spec = None
    return spec or builtin_spec(esys_dir)


def env_for(esys_dir):
    env = dict(os.environ)
    jre = os.path.join(esys_dir, "jre")
    env["JAVA_HOME"] = jre
    env["PATH"] = os.pathsep.join([os.path.join(jre, "bin"), env.get("PATH", ""), r"C:\EDIABAS\Bin",
                                   r"C:\EC-Apps\EDIABAS\Bin"])
    for k in ("JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS"):
        env.pop(k, None)  # start from a clean JVM: nobody else's agents in our process
    return env


def pythonw():
    """Python without a console window, for the agent's on-demand definition builds."""
    exe = sys.executable
    w = os.path.join(os.path.dirname(exe), "pythonw.exe")
    return w if os.path.exists(w) else exe


def prepare(cfg=None, out=print):
    """Before E-Sys starts: the FA->FP mapping (option-code labels) and FP_<series>.xml, if there's no build yet.
    Quick, and only does anything the first time."""
    cfg = cfg or config.load()
    p = config.Paths(cfg)
    if os.path.exists(p.fafp) and os.path.exists(os.path.join(p.generated, f"FP_{cfg['series']}.xml")):
        return 0
    py = sys.executable
    if py.lower().endswith("pythonw.exe"):
        py = py[:-len("pythonw.exe")] + "python.exe"
    pr = subprocess.run([py, "-u", os.path.join(HERE, "runtime_defs.py"),
                         "--prepare"], capture_output=True, text=True, encoding="utf-8", errors="replace",
                        env=dict(os.environ, PYTHONIOENCODING="utf-8"), creationflags=NO_WINDOW,
                        stdin=subprocess.DEVNULL)
    for line in (pr.stdout or "").splitlines():
        if line.startswith(("Reading", "PROGRESS", "NOTE", "wrote")):
            out(line)
    if pr.returncode:
        out(f"Preparing labels failed (exit {pr.returncode}); E-Sys starts anyway. {(pr.stderr or '').strip()[-300:]}")
    return pr.returncode


# Launch options (OpenLauncher > Launch options; config.json). All on by default; "launch_clean" starts E-Sys.bat as is.
LAUNCH_OPTIONS = [  # key, label, help
    ("launch_labels", "Name Injection", "Names and value labels in the CAF / FDL trees and the vehicle profile"),
    ("launch_on_demand", "Build labels on demand", "New CAFD versions are labelled in the background"),
    ("launch_tools", "Additional Utilities", "Compare NCD, Cheat Sheet, FA Helper and DTC in E-Sys's navigation bar"),
    ("launch_performance", "Performance boost", "More memory for E-Sys when the PC has it (up to 4 GB instead of 1 GB) and less memory spent on duplicate strings"),
    ("launch_theme", "Modern look", "E-Sys in ECUX's theme: FlatLaf's newest light / dark look (E-Sys's own dark mode is kept), rounded controls, roomier trees"),
    ("launch_connect", "Target auto-detect", "Selects the target that matches the car's VIN in E-Sys's Connection dialog"),
    ("launch_backup", "FA / SVT auto-backup", "Copies every FA / SVT read from the car (and every calculated SVT target) to FA\\FABak and SVT\\SVTBak, named after the VIN"),
]
OPTION_LABELS = {k: label for k, label, _ in LAUNCH_OPTIONS}
OPTION_LABELS["launch_clean"] = "Clean boot"
FEATURES = (("labels", "launch_labels"), ("tools", "launch_tools"), ("backup", "launch_backup"),
            ("connect", "launch_connect"), ("theme", "launch_theme"))  # -Docm.feature.*


def option(cfg, key):
    """A launch option's value (defaults: config.DEFAULTS, i.e. every feature on, clean boot off)."""
    return bool(cfg.get(key, config.DEFAULTS[key]))


def options_off(cfg):
    """Labels of the features that are off ('Build labels on demand' also counts as off when labels are off)."""
    labels = option(cfg, "launch_labels")
    return [lbl for k, lbl, _ in LAUNCH_OPTIONS
            if not option(cfg, k) or (k == "launch_on_demand" and not labels)]


def splash_image():
    """OpenLauncher's animated splash (assets/openlauncher.gif); E-Sys's own splash.gif if it's missing."""
    own = os.path.join(config.ROOT, "assets", "openlauncher.gif")
    return own if os.path.exists(own) else "../splash.gif"


def launch_clean(cfg=None):
    """Clean boot (troubleshooting): run the E-Sys folder's own E-Sys.bat exactly as it is - none of OpenLauncher's
    launch changes, no agent, the normal environment. Returns the process of the .bat (E-Sys.bat starts javaw itself
    and exits), so OpenLauncher can't watch E-Sys's startup in this mode."""
    cfg = cfg or config.load()
    d = check_esys(cfg)
    bat = os.path.join(d, "E-Sys.bat")
    if not os.path.exists(bat):
        raise SystemExit(f"Clean boot needs {bat}, which doesn't exist in this E-Sys folder.")
    return subprocess.Popen(["cmd", "/c", bat], cwd=d, creationflags=NO_WINDOW, stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# OpenLauncher > Settings > E-Sys UI scale: for E-Sys started by OpenLauncher only, overrides E-Sys's own UI.Scale
# (config\Esys.properties, which isn't changed). "" = E-Sys's own setting. A fixed scale can stop the window from being
# redrawn in the wrong places when Windows scales the display (125 %, 150 %, ...).
UI_SCALES = [("", "E-Sys default (its own UI.Scale)"), ("1", "1 - no scaling"), ("1.25", "1.25"), ("1.5", "1.5"),
             ("2", "2")]


def ui_scale_label(value):
    return dict(UI_SCALES).get((value or "").strip(), (value or "").strip())


def ui_scale_value(text):
    """Settings text -> value for config.json ('' = E-Sys default): a listed label, or a number typed in."""
    t = (text or "").strip()
    for v, label in UI_SCALES:
        if t == label:
            return v
    m = re.match(r"^\d+(\.\d+)?$", t.split(" ")[0]) if t else None
    return m.group(0) if m else ""

# OpenLauncher > Settings > E-Sys language: for E-Sys started by OpenLauncher only. E-Sys picks its language once while
# it starts, from language= in config\Esys.properties (which isn't changed): esys/bootstrap.js sets it in E-Sys's
# settings in memory for that start-up. "" = E-Sys's own setting.
ESYS_LANGUAGES = [("", "E-Sys default (its own language setting)"), ("en", "English"), ("de", "German (Deutsch)")]


def esys_language_label(value):
    return dict(ESYS_LANGUAGES).get((value or "").strip(), dict(ESYS_LANGUAGES)[""])


def esys_language_value(text):
    """Settings text (or a stored value) -> value for config.json: '', 'en' or 'de'."""
    t = (text or "").strip()
    for v, label in ESYS_LANGUAGES:
        if t in (v, label) and t:
            return v
    return ""


def ram_mb():
    """Physical memory in MB (0 if unknown)."""
    if os.name != "nt":
        return 0
    import ctypes

    class MemStatus(ctypes.Structure):
        _fields_ = [("dwLength", ctypes.c_ulong), ("dwMemoryLoad", ctypes.c_ulong), ("ullTotalPhys", ctypes.c_ulonglong),
                    ("ullAvailPhys", ctypes.c_ulonglong), ("ullTotalPageFile", ctypes.c_ulonglong),
                    ("ullAvailPageFile", ctypes.c_ulonglong), ("ullTotalVirtual", ctypes.c_ulonglong),
                    ("ullAvailVirtual", ctypes.c_ulonglong), ("ullAvailExtendedVirtual", ctypes.c_ulonglong)]
    m = MemStatus()
    m.dwLength = ctypes.sizeof(m)
    try:
        return m.ullTotalPhys // (1024 * 1024) if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(m)) else 0
    except (AttributeError, OSError):
        return 0


HEAP_CAP_MB = 4096          # E-Sys's own is 1024 MB: enough for most, tight for big SVT / TAL calculations


def _mb(opt):
    """'-Xmx1024m' -> 1024, '-Xmx2g' -> 2048, None if not a size."""
    m = re.fullmatch(r"-Xmx(\d+)([kKmMgG]?)", opt)
    if not m:
        return None
    n, u = int(m.group(1)), m.group(2).lower()
    return n // 1024 if u == "k" else n * 1024 if u == "g" else n if u == "m" else n // (1024 * 1024)


def performance_options(cfg, esys_dir, opts, ram=None):
    """Launch options > Performance boost: a bigger heap when the PC has the memory (a quarter of it, up to 4 GB,
    never less than E-Sys's own) and G1 string deduplication (E-Sys keeps many equal strings: ECU names, CAFD
    ids, FA codes). No class-data cache: recording one made the first start 3.5x slower on E-Sys 26."""
    opts = list(opts)
    ram = ram_mb() if ram is None else ram
    own = [o for o in opts if _mb(o) is not None]
    cur = _mb(own[-1]) if own else 0
    want = min(HEAP_CAP_MB, ram // 4) if ram else 0
    if want > cur:
        opts = [o for o in opts if _mb(o) is None] + [f"-Xmx{want}m"]
    if "-XX:+UseG1GC" in opts and "-XX:+UseStringDeduplication" not in opts:
        opts.append("-XX:+UseStringDeduplication")
    return opts


def vm_options(cfg, spec, esys_dir=None):
    """E-Sys's VM options (from its E-Sys.bat), with OpenLauncher's UI-scale override when one is set and the
    performance options when they're on."""
    opts = list(spec["vm_options"])
    if esys_dir and option(cfg, "launch_performance"):
        opts = performance_options(cfg, esys_dir, opts)
    scale = ui_scale_value(cfg.get("esys_ui_scale"))
    if scale:
        opts = [o for o in opts if not o.startswith("-Dsun.java2d.uiScale=")] + [f"-Dsun.java2d.uiScale={scale}"]
        if "-Dsun.java2d.uiScale.enabled=true" not in opts:
            opts.append("-Dsun.java2d.uiScale.enabled=true")
    return opts


def launch_command(cfg, spec=None):
    d = check_esys(cfg)
    check_java(d)
    spec = spec or launch_spec(d)
    p = config.Paths(cfg)
    # no build needed: CAFDs without a definition file get one on demand (ocm/runtime_defs.py)
    os.makedirs(p.generated, exist_ok=True)
    os.makedirs(p.logs, exist_ok=True)
    javaw = os.path.join(d, "jre", "bin", "javaw.exe")
    home = config.esys_properties(cfg).get("Path.Home", "")
    props = [
        "-Docm.launcher=1",                                   # the only switch that enables our code
        f"-Docm.defs={p.generated}",
        f"-Docm.contrib={config.CONTRIB}",                    # contributed definition XMLs (fallback)
        f"-Docm.agent={os.path.join(config.ESYS_SCRIPTS, 'agent.js')}",
        f"-Docm.log={os.path.join(p.logs, 'agent.log')}",
        f"-Docm.series={cfg['series']}",
        f"-Docm.python={pythonw()}",
    ] + [f"-Docm.feature.{name}={int(option(cfg, key))}" for name, key in FEATURES] + [  # the agent skips what is off
        f"-Docm.tools={HERE}",
        f"-Docm.cafdir={os.path.join(home, 'CAF')}",          # Compare NCD default
        f"-Docm.datadir={home}",                              # FA/SVT backups (FA\FABak, SVT\SVTBak)
        f"-Docm.cheatdir={cfg.get('cheat_sheets_dir') or ''}",  # your local cheat sheets (Cheat Sheet window)
        f"-Docm.main={spec['main']}",                         # E-Sys's main class (from E-Sys.bat)
        f"-Docm.esysVersion={esys_version(d)}",
        f"-Docm.testedEsys={','.join(TESTED_ESYS)}",
        f"-Docm.tryUntested={'1' if cfg.get('try_untested_esys') else '0'}",
        f"-Docm.esysLanguage={esys_language_value(cfg.get('esys_language'))}",  # E-Sys's language, "" = its own  # Cheat Sheet Apply on untested versions
    ] + nashorn_options(d)
    if option(cfg, "launch_labels") and option(cfg, "launch_on_demand"):   # CAFDs without a definition get one on demand
        props.append(f"-Docm.runtime={os.path.join(p.workspace, 'runtime_cafd', cfg['series'])}")
    return [javaw] + vm_options(cfg, spec, d) + props + [
        "-cp", ";".join(nashorn_shim(d) + spec["classpath"]), f"-splash:{splash_image()}",
        shell_main(d), os.path.join(config.ESYS_SCRIPTS, "bootstrap.js")]


def esys_log(cfg):
    return os.path.join(config.Paths(cfg).logs, "esys.log")


def launch(cfg=None):
    """Start E-Sys. Its console output goes to logs\\esys.log (the previous run's is kept as esys.prev.log)."""
    cfg = cfg or config.load()
    d = check_esys(cfg)
    spec = launch_spec(d)
    cmd = launch_command(cfg, spec)
    log = esys_log(cfg)
    if os.path.exists(log):
        try:
            os.replace(log, log[:-4] + ".prev.log")
        except OSError:
            pass
    lf = open(log, "w", encoding="utf-8")
    off = options_off(cfg)
    lf.write(f"# OpenLauncher {config.app_version() or '(source checkout)'} starting E-Sys {datetime.datetime.now():%Y-%m-%d %H:%M:%S}\n"
             f"# E-Sys {esys_version(d) or '?'} in {d}, Java {java_major(d) or '?'}\n"
             f"# launch recipe: {spec['source']}; main class {spec['main']}; working folder {spec['cwd']}\n"
             + (f"# options in E-Sys.bat not used: {' '.join(spec['dropped'])}\n" if spec["dropped"] else "")
             + (f"# launch options off: {', '.join(off)}\n" if off else "")
             + (f"# UI scale set in OpenLauncher: {ui_scale_value(cfg.get('esys_ui_scale'))}\n"
                if ui_scale_value(cfg.get("esys_ui_scale")) else "")
             + (f"# E-Sys language set in OpenLauncher: {esys_language_label(cfg.get('esys_language'))}\n"
                if esys_language_value(cfg.get("esys_language")) else "")
             + f"# command: {subprocess.list2cmdline(cmd)}\n\n")
    lf.flush()
    try:
        return subprocess.Popen(cmd, cwd=spec["cwd"], env=env_for(d), creationflags=NO_WINDOW,
                                stdin=subprocess.DEVNULL, stdout=lf, stderr=subprocess.STDOUT)
    finally:
        lf.close()   # the child keeps its own handle


def log_tail(cfg, n=15):
    """Last lines of E-Sys's console output (for "E-Sys stopped during startup" messages)."""
    try:
        lines = [l.rstrip() for l in open(esys_log(cfg), encoding="utf-8", errors="replace")
                 if l.strip() and not l.startswith("#")]
        return lines[-n:]
    except OSError:
        return []


def run_script(script, args, cfg=None, log=None, on_line=None):
    """Headless Nashorn script with E-Sys's classpath (PsdZ decryption etc.). stderr lines go to
    on_line (progress) and the log; PsdZ's very noisy stdout is discarded. Returns the exit code."""
    cfg = cfg or config.load()
    d = check_esys(cfg)
    check_java(d)
    spec = launch_spec(d)
    java = os.path.join(d, "jre", "bin", "java.exe")
    dopts = [o for o in spec["vm_options"] if o.startswith("-D") or o.startswith(KEEP_VALUE_OPTS)]   # e.g. java.endorsed.dirs on E-Sys 3.x
    cmd = [java, "-Xmx2048m"] + dopts + nashorn_options(d) + ["-cp", ";".join(nashorn_shim(d) + spec["classpath"]),
                                                               shell_main(d), script, "--"] + [str(a) for a in args]
    lf = open(log, "a", encoding="utf-8") if log else None
    pr = subprocess.Popen(cmd, cwd=spec["cwd"], env=env_for(d), creationflags=NO_WINDOW,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace")
    for line in pr.stderr:
        line = line.rstrip()
        if lf:
            lf.write(line + "\n")
        if on_line and line.startswith(("PROGRESS", "DONE", "ERR", "OK", "RESULT", "SAMPLE", "NOTE")):
            on_line(line)
    rc = pr.wait()
    if lf:
        lf.close()
    return rc


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("launch", "run"):
        sys.exit(__doc__)
    if sys.argv[1] == "launch":
        prepare()
        pr = launch()
        print(f"E-Sys started with Open CAFD Map (pid {pr.pid})")
    else:
        sys.exit(run_script(os.path.abspath(sys.argv[2]), sys.argv[3:], on_line=print))


if __name__ == "__main__":
    main()
