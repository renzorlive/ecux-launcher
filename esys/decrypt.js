// Headless decryption of your own psdzdata with E-Sys's own PsdZ logic. Runs on your machine only;
// the decrypted files stay in your workspace and are never committed.
//   python ocm\esys.py run esys\decrypt.js <outDir> <mainSeries|ALL> <fafpOut> [limit] [idFilterCsv] [legacyRoot]
// idFilterCsv: CAFD ids (00001ef6: every version) or exact files (00001ef6.caf.006_064_013).
// Use "-" as the filter for an FAFP-only run. legacyRoot is the folder containing psdzdata, if overriding Path.Home.
// Writes <outDir>\cafd_<id>_<main>_<sub>_<patch>.xml.gz for every CAFD whose fpInfo lists <mainSeries>,
// and <fafpOut> = the newest FA->FP mapping (fafp) of that main series.
// Keeps a manifest (manifest.tsv) so reruns skip files already handled.
// Exit code: 0 = done; 3 = done, but some files could not be decrypted (ERR lines, "err" in the manifest; the next
// run retries them): callers keep what was decrypted; anything else (PsdZ didn't start, a crash) = failed.
var File = java.io.File;
var Files = java.nio.file.Files;
var Copy = java.nio.file.StandardCopyOption;
var outDir = new File(arguments[0]);
var series = String(arguments[1] || "G020");
var fafpOut = arguments.length > 2 && arguments[2] ? new File(arguments[2]) : null;
var limit = arguments.length > 3 ? parseInt(arguments[3], 10) : 0;
var idFilter = arguments.length > 4 && arguments[4] ? String(arguments[4]).toLowerCase().split(",") : null;
var legacyRoot = arguments.length > 5 && arguments[5] ? new File(arguments[5]).getAbsolutePath() : null;
if (fafpOut && series === "ALL") throw new Error("FAFP output requires a specific main series");
outDir.mkdirs();

var configClass = "com.bmw.esys.domain.psdz.PsdzConfiguration";
var hasConfiguration = true;
try {
  java.lang.Thread.currentThread().getContextClassLoader().loadClass(configClass);
} catch (e) {
  if (!(e instanceof java.lang.ClassNotFoundException)) throw e;
  hasConfiguration = false;
}
var root, pl;
if (hasConfiguration) {
  if (legacyRoot) throw new Error("legacyRoot only applies to the legacy E-Sys Psdz API");
  var cfg = Java.type(configClass).getInstance();
  cfg.setPsdzRoot();
  root = cfg.getRoot();
  pl = Java.type("com.bmw.esys.domain.psdz.PsdzLogic").getInstance();
} else {
  var LegacyPsdz = Java.type("com.bmw.esys.domain.psdz.Psdz");
  pl = LegacyPsdz.getInstance();
  if (legacyRoot) pl.setPsdzRoot(legacyRoot);
  root = LegacyPsdz.getRoot();
}
var sweDir = new File(root, "psdzdata\\swe");
var tf = javax.xml.transform.TransformerFactory.newInstance().newTransformer();

// manifest: filename \t status(keep|skip|err) \t note
var manifestFile = new File(outDir, "manifest.tsv");
var done = {};
if (manifestFile.exists()) {
  var lines = Files.readAllLines(manifestFile.toPath(), java.nio.charset.Charset.defaultCharset());
  for (var i = 0; i < lines.size(); i++) {
    var entry = String(lines.get(i)).split("\t");
    if (entry.length >= 3) done[entry[0]] = {status: entry[1], series: entry[2].split(",")};
  }
}

function listFiles(dir) {
  var files = dir.listFiles();
  if (files === null) throw new Error("Cannot list " + dir);
  java.util.Arrays.sort(files);
  return files;
}

function writeXml(doc, output, gzip) {
  output = output.getAbsoluteFile();
  var parent = output.getParentFile();
  parent.mkdirs();
  var temp = Files.createTempFile(parent.toPath(), ".decrypt-", ".tmp");
  try {
    var raw = Files.newOutputStream(temp);
    try {
      var stream = gzip ? new java.util.zip.GZIPOutputStream(raw) : raw;
      try {
        tf.transform(new javax.xml.transform.dom.DOMSource(doc), new javax.xml.transform.stream.StreamResult(stream));
      } finally {
        if (gzip) stream.close();
      }
    } finally {
      raw.close();
    }
    Files.move(temp, output.toPath(), Copy.ATOMIC_MOVE, Copy.REPLACE_EXISTING);
  } finally {
    Files.deleteIfExists(temp);
  }
}

function seriesOf(doc) {
  var out = [];
  // fpInfo/mainSeries[@name] lists every series the CAFD serves; DOM may or may not be NS-aware.
  var nl = doc.getElementsByTagNameNS("*", "mainSeries");
  if (nl.getLength() === 0) nl = doc.getElementsByTagName("mainSeries");
  for (var i = 0; i < nl.getLength(); i++) {
    var n = nl.item(i).getAttribute("name");
    if (n && out.indexOf(String(n)) < 0) out.push(String(n));
  }
  return out;
}

var files = idFilter && idFilter.length === 1 && idFilter[0] === "-" ? [] : listFiles(new File(sweDir, "cafd"));
var t0 = java.lang.System.currentTimeMillis();
var n = 0, kept = 0, errs = 0;
var mw = new java.io.BufferedWriter(new java.io.FileWriter(manifestFile, true));
try {
  for (var i = 0; i < files.length; i++) {
    var f = files[i];
    var name = String(f.getName());
    var m = name.match(/^cafd_([0-9a-f]{8})\.caf\.(\d{3}_\d{3}_\d{3})$/i);
    if (!m || !f.isFile()) continue;
    if (idFilter) {
      if (idFilter.indexOf(m[1].toLowerCase()) < 0 && idFilter.indexOf(name.substring(5).toLowerCase()) < 0) continue;
    }
    var output = new File(outDir, "cafd_" + m[1].toUpperCase() + "_" + m[2] + ".xml.gz");
    var prior = done[name];
    if (prior && ((prior.status === "keep" && output.isFile() && output.length() > 0) ||
        (prior.status === "skip" && series !== "ALL" && prior.series.indexOf(series) < 0))) continue;
    if (limit && n >= limit) break;
    n++;
    var status, note;
    try {
      var doc = pl.decryptVerifyCAF(f);
      var ser = seriesOf(doc);
      note = ser.join(",");
      status = "skip";
      if (series === "ALL" || ser.indexOf(series) >= 0) {
        writeXml(doc, output, true);
        kept++;
        status = "keep";
      }
    } catch (e) {
      errs++;
      java.lang.System.err.println("ERR " + name + ": " + e);
      status = "err";
      note = String(e).replace(/[\r\n\t]/g, " ");
    }
    mw.write(name + "\t" + status + "\t" + note + "\r\n");
    if (n % 100 === 0) {
      mw.flush();
      var dt = (java.lang.System.currentTimeMillis() - t0) / 1000;
      java.lang.System.err.println("PROGRESS " + n + " processed, " + kept + " kept, " + errs + " errors, " + dt.toFixed(0) + "s");
    }
  }
} finally {
  mw.close();
}

// FA->FP mapping for the series (labels FP criteria as option codes / type keys / dates)
if (fafpOut) {
  var best = null, bestVer = "", failed = 0;
  var fapDir = new File(sweDir, "fafp");
  var fapFiles = fapDir.exists() ? listFiles(fapDir) : [];
  for (var j = 0; j < fapFiles.length; j++) {
    var fn = String(fapFiles[j].getName());
    var mv = fn.match(/^fafp_[0-9a-f]{8}\.fap\.(\d{3}_\d{3}_\d{3})$/i);
    if (!mv) continue;
    try {
      var fdoc = pl.decryptVerifyCAF(fapFiles[j]);
      var hdrs = fdoc.getElementsByTagNameNS("*", "sweHeader");
      if (hdrs.getLength() === 0) hdrs = fdoc.getElementsByTagName("sweHeader");
      var ms = hdrs.getLength() ? String(hdrs.item(0).getAttribute("mainSeries")) : "";
      if (ms === series && mv[1] > bestVer) { best = fdoc; bestVer = mv[1]; }
    } catch (eF) {
      failed++;
      java.lang.System.err.println("NOTE fafp " + fn + ": " + eF);
    }
  }
  if (best) {
    writeXml(best, fafpOut, false);
    java.lang.System.err.println("PROGRESS fafp for " + series + " (" + bestVer + ") -> " + fafpOut);
  } else if (failed) {
    errs++;
    java.lang.System.err.println("ERR no FAFP found for " + series + " (" + failed + " decryption failures)");
  } else {
    java.lang.System.err.println("NOTE no fafp found for " + series + " (option-code labels will be missing)");
  }
}
java.lang.System.err.println("DONE " + n + " processed, " + kept + " kept, " + errs + " errors, " +
  ((java.lang.System.currentTimeMillis() - t0) / 1000).toFixed(0) + "s");
var EXIT_SOME_FAILED = 3;
java.lang.System.exit(errs ? EXIT_SOME_FAILED : 0);
