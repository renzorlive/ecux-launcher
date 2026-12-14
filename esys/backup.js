// FA / SVT auto-backup: every FA or SVT that E-Sys reads from the vehicle, and every SVT target (SOLL) it calculates,
// is saved as a copy in E-Sys's data folder (Path.Home, e.g. H:\Data), named after the car:
//   FA\FABak\<series>_<VIN>_FA.xml,  SVT\SVTBak\<series>_<VIN>_SVT_IST.xml,  SVT\SVTBak\<series>_<VIN>_SVT_SOLL.xml
// (E-Sys's own faList / svt XML). If a backup with different content already exists, it is kept as
// <name>_<yyyyMMdd-HHmmss>.xml first. Save / Save As of an FA or SVT that has no file yet also suggests that name in
// E-Sys's file dialog. An FA whose Name and Kommentar are empty gets them filled with the car (model, VIN, details from
// Open CAFD Map's type key table) so the FA tree shows which car it is; this changes only E-Sys's FA list entry, not the
// vehicle order sent to the car. Loaded by agent.js, only in an E-Sys started by OpenLauncher.
//
// How it works: E-Sys keeps an FA or SVT document in a logic object (FalLogic / SvtLogic) that fires a PropertyChange
// when the document is replaced. We listen to that; when it fires, the matching file handling tells whether the new
// document came from a file (skipped) or was read from the vehicle (backed up). Nothing in E-Sys is modified.
// Watched: FA and SVT editors (any module), and the Coding module's "SVT Actual" (IST) and "SVT Target" (SOLL, backed up
// when E-Sys calculates it).
(function (api) {
  var System = java.lang.System;
  var File = java.io.File;
  var log = api.log;
  var DATA_DIR = api.dataDir ? new File(api.dataDir) : null;

  function cls(name) { try { return java.lang.Class.forName(name); } catch (e) { return null; } }
  var C = {
    // 26.x moved the singleton controller to guicontroller.EsysGUIController (still a static "instance" field)
    esys: cls("com.bmw.esys.gui.control.EsysController") || cls("com.bmw.esys.gui.control.guicontroller.EsysGUIController"),
    tree: cls("com.bmw.esys.gui.AbstractTreeController"),
    svtCmp: cls("com.bmw.esys.gui.svt.SvtCompareController"),
    fal: cls("com.bmw.esys.domain.fa.FalLogic"),
    svt: cls("com.bmw.esys.domain.svt.SvtLogic"),
    fh: cls("com.bmw.esys.gui.DefaultFileHandlingController"),
    fhs: cls("com.bmw.esys.gui.FileHandlingSupport")          // file menu / toolbar of a document (Save, Save As)
  };
  // Tested on E-Sys 25.x. Other versions are tried too (soft gate): it only reads E-Sys's documents and writes copies,
  // and it switches itself off if the classes it needs aren't there.
  var ESYS_VER = String(System.getProperty("ocm.esysVersion") || "");
  var TESTED = String(System.getProperty("ocm.testedEsys") || "25.").split(",").some(function (p) {
    return p && ESYS_VER.indexOf(p) === 0;
  });
  if (!DATA_DIR || !C.esys || !C.tree || !C.fal || !C.svt || !C.fh) {
    log("FA/SVT backup off: " + (!DATA_DIR ? "E-Sys data folder (Path.Home) unknown"
        : "this E-Sys " + (ESYS_VER || "") + " has no FA/SVT editors we know"));
    return { tick: function () {} };
  }
  if (!TESTED) log("FA/SVT backup on untested E-Sys " + (ESYS_VER || "(unknown version)") + ": check FABak/SVTBak after a read");

  function getField(obj, clazz, name) {
    var c = clazz;
    while (c) {
      try { var f = c.getDeclaredField(name); f.setAccessible(true); return f.get(obj); } catch (e) { c = c.getSuperclass(); }
    }
    return null;
  }

  // Listeners survive hot reloads of this script: they call through a System property to the current code.
  var props = System.getProperties();
  var hooked = props.get("ocm.backupHooked");
  if (!hooked) { hooked = java.util.Collections.synchronizedMap(new java.util.WeakHashMap()); props.put("ocm.backupHooked", hooked); }
  var pending = props.get("ocm.backupPending");
  if (!pending) { pending = new java.util.concurrent.ConcurrentHashMap(); props.put("ocm.backupPending", pending); }
  // logic -> its file handling, refreshed by every scan (listeners only report the logic, so reloads can't go stale)
  var fhOf = props.get("ocm.backupFh");
  if (!fhOf) { fhOf = java.util.Collections.synchronizedMap(new java.util.WeakHashMap()); props.put("ocm.backupFh", fhOf); }
  // SVT logic -> "IST" (actual, read from the vehicle) or "SOLL" (target, calculated)
  var roleOf = props.get("ocm.backupRole");
  if (!roleOf) { roleOf = java.util.Collections.synchronizedMap(new java.util.WeakHashMap()); props.put("ocm.backupRole", roleOf); }
  // SVT target logic -> the document last backed up: a calculation makes a new document, edits change it in place
  var lastSoll = props.get("ocm.backupSoll");
  if (!lastSoll) { lastSoll = java.util.Collections.synchronizedMap(new java.util.WeakHashMap()); props.put("ocm.backupSoll", lastSoll); }

  function kindOf(logic) { return C.fal.isInstance(logic) ? "FA" : C.svt.isInstance(logic) ? "SVT" : null; }

  // ------------------------------------------------------------------ find what to watch: (logic, file handling)
  function modules() {
    var inst = getField(null, C.esys, "instance");
    return inst ? getField(inst, C.esys, "cacheModules") : null;
  }

  function targets() {
    var out = [], seen = new java.util.IdentityHashMap(), mods = modules();
    if (!mods) return out;
    var queue = [];
    var it = mods.values().iterator();
    while (it.hasNext()) queue.push({ o: it.next(), d: 0 });
    while (queue.length) {
      var e = queue.shift(), o = e.o;
      if (!o || seen.containsKey(o)) continue;
      seen.put(o, true);
      if (C.svtCmp && C.svtCmp.isInstance(o)) {
        out.push({ logic: getField(o, C.svtCmp, "logicSvtActual"), fh: getField(o, C.svtCmp, "fileHandlingActual"),
                   where: "SVT Actual", role: "IST" });
        out.push({ logic: getField(o, C.svtCmp, "logicSvtTarget"), fh: getField(o, C.svtCmp, "fileHandlingTarget"),
                   where: "SVT Target", role: "SOLL" });
      } else if (C.tree.isInstance(o)) {
        var lg = null;
        try { lg = o.getLogic(); } catch (eL) {}
        if (lg && kindOf(lg)) out.push({ logic: lg, fh: getField(o, C.tree, "fileHandling"), where: o.getClass().getSimpleName(), ctl: o });
      }
      if (e.d >= 3) continue;
      var c = o.getClass();
      while (c && String(c.getName()).indexOf("com.bmw.esys.gui") === 0) {
        var fs = c.getDeclaredFields();
        for (var i = 0; i < fs.length; i++) {
          if (fs[i].getType().isPrimitive() || java.lang.reflect.Modifier.isStatic(fs[i].getModifiers())) continue;
          try {
            fs[i].setAccessible(true);
            var v = fs[i].get(o);
            if (v && String(v.getClass().getName()).indexOf("com.bmw.esys.gui") === 0) queue.push({ o: v, d: e.d + 1 });
          } catch (eF) {}
        }
        c = c.getSuperclass();
      }
    }
    return out;
  }

  var faLogics = [];   // FA logics seen, for the VIN of an SVT (an SVT doesn't carry one)
  var lastTargets = [];  // from the last scan: tree controllers showing a logic

  function hook() {
    var ts = targets();
    lastTargets = ts;
    faLogics = ts.filter(function (t) { return t.logic && C.fal.isInstance(t.logic); }).map(function (t) { return t.logic; });
    for (var i = 0; i < ts.length; i++) {
      var t = ts[i];
      if (!t.logic || !t.fh || !kindOf(t.logic)) continue;
      fhOf.put(t.logic, t.fh);
      if (kindOf(t.logic) === "SVT" && (t.role || !roleOf.containsKey(t.logic))) roleOf.put(t.logic, t.role || "IST");
      if (hooked.containsKey(t.logic)) continue;
      hooked.put(t.logic, true);
      (function (lg) {
        lg.getChangeSupport().addPropertyChangeListener(new java.beans.PropertyChangeListener({
          propertyChange: function (ev) {
            var f = System.getProperties().get("ocm.backupOnChange");
            if (f) f(lg);
          }
        }));
      })(t.logic);
      log("FA/SVT backup: watching " + kindOf(t.logic) + (t.role ? " " + t.role : "") + " (" + t.where + ")");
    }
  }

  props.put("ocm.backupOnChange", function (logic) {
    pending.put(logic, System.currentTimeMillis());
  });

  // ------------------------------------------------------------------ decide + write
  // E-Sys's own texts for a document without a file: gui.FRM "File read, not saved yet." (openRead: from the vehicle),
  // gui.FGM "File generated, not saved yet." (openGenerated: e.g. a calculated SVT target).
  // Read on first use, never at start-up: E-Sys's Messages caches its bundle on the first read, and this script runs
  // before E-Sys applies language= from Esys.properties. An early read on a Windows that isn't English or German locks
  // E-Sys's whole GUI into the German base bundle.
  var DESC = {};
  function desc(key) {
    if (!(key in DESC)) {
      DESC[key] = null;
      try { DESC[key] = String(Java.type("com.bmw.esys.gui.Messages").getString(key)); } catch (eM) {}
    }
    return DESC[key];
  }
  function source(fh) {
    var proxy = getField(fh, C.fh, "currentFile");
    // FileProxy is a non-public inner class: read its fields, its getters aren't callable from here
    var file = proxy ? getField(proxy, proxy.getClass(), "file") : null;
    var desc = proxy ? getField(proxy, proxy.getClass(), "description") : null;
    return { file: file, desc: desc ? String(desc) : "" };
  }

  function connection() {
    var inst = getField(null, C.esys, "instance");
    var cp = inst ? getField(inst, C.esys, "currentConnection") : null;
    if (!cp) return {};
    var vin = null, series = null;
    try { vin = cp.getGatewayVin(); } catch (e) {}
    try { series = cp.getSeries(); } catch (e2) {}
    return { vin: vin ? String(vin) : null, series: series ? String(series) : null };
  }

  function faIdentity(model) {
    try {
      var ids = model.getId();
      for (var i = 0; i < ids.size(); i++) {
        var fa = ids.get(i).getFa();
        if (!fa) continue;
        var vin = fa.getHeader() ? fa.getHeader().getVinLong() : null;
        var ser = fa.getStandardFA() ? fa.getStandardFA().getSeries() : null;
        if (vin) return { vin: String(vin), series: ser ? String(ser) : null };
      }
    } catch (e) {}
    return {};
  }

  // Same document? Compare by meaning: element local names, attributes in any order, text; the header (read date and
  // time) and E-Sys's list bookkeeping (noActivated, no) are ignored, so a re-read of an unchanged car isn't a new copy.
  var IGNORE_ATTR = { noActivated: 1, no: 1 };
  function canon(xml) {
    var dbf = javax.xml.parsers.DocumentBuilderFactory.newInstance();
    dbf.setNamespaceAware(true);
    var doc = dbf.newDocumentBuilder().parse(new org.xml.sax.InputSource(new java.io.StringReader(xml)));
    var sb = new java.lang.StringBuilder();
    (function walk(n) {
      var name = String(n.getLocalName() || n.getNodeName());
      if (name === "header") return;
      sb.append("<").append(name);
      var at = n.getAttributes(), list = [];
      for (var i = 0; i < at.getLength(); i++) {
        var a = at.item(i), an = String(a.getLocalName() || a.getNodeName());
        if (/^xmlns/.test(String(a.getNodeName())) || IGNORE_ATTR[an]) continue;
        list.push(an + "=" + a.getNodeValue());
      }
      sb.append(list.sort().join(" ")).append(">");
      var kids = n.getChildNodes();
      for (var k = 0; k < kids.getLength(); k++) {
        var c = kids.item(k);
        if (c.getNodeType() === 1) walk(c);
        else if (c.getNodeType() === 3 && String(c.getNodeValue()).trim()) sb.append(String(c.getNodeValue()).trim());
      }
      sb.append("</>");
    })(doc.getDocumentElement());
    return String(sb.toString());
  }

  function sameDocument(file, xml) {
    try {
      var old = String(new java.lang.String(java.nio.file.Files.readAllBytes(file.toPath()), "UTF-8"));
      return canon(old) === canon(xml);
    } catch (e) {
      return false;
    }
  }

  // <series>_<VIN>_FA / _SVT_IST / _SVT_SOLL (no extension)
  function docName(kind, role, id) {
    return (id.series || "UNKNOWN") + "_" + id.vin + "_" + (kind === "FA" ? "FA" : "SVT_" + (role || "IST"));
  }

  function identity(kind, model) {
    var id = connection();
    if (kind === "FA") {
      var fid = faIdentity(model);
      id = { vin: fid.vin || id.vin, series: fid.series || id.series };
    } else if (!id.vin || !id.series) {
      // SVT: the vehicle's FA as E-Sys has it loaded (connecting by VIN leaves the gateway VIN empty)
      for (var i = 0; i < faLogics.length && (!id.vin || !id.series); i++) {
        var m = null;
        try { m = faLogics[i].getModel(); } catch (eM) {}
        var f2 = m ? faIdentity(m) : {};
        id = { vin: id.vin || f2.vin, series: id.series || f2.series };
      }
    }
    return id;
  }

  function write(kind, role, logic) {
    var model = logic.getModel();
    if (!model) return;
    var what = kind + (role ? " " + role : "");
    var id = identity(kind, model);
    if (!id.vin || id.vin.length < 7) { log("FA/SVT backup: " + what + " changed, but no VIN is known - not saved"); return; }
    var xml = String(logic.marshal());
    var dir = new File(DATA_DIR, kind === "FA" ? "FA\\FABak" : "SVT\\SVTBak");
    dir.mkdirs();
    var name = docName(kind, role, id);
    var target = new File(dir, name + ".xml");
    if (target.exists()) {
      if (sameDocument(target, xml)) { log("FA/SVT backup: " + what + " unchanged since the last backup (" + target + ")"); return; }
      var stamp = new java.text.SimpleDateFormat("yyyyMMdd-HHmmss").format(new java.util.Date(target.lastModified()));
      var old = new File(dir, name + "_" + stamp + ".xml");
      if (target.renameTo(old)) log("FA/SVT backup: previous " + what + " backup kept as " + old.getName());
      else log("FA/SVT backup: could not keep the previous " + target.getName());
    }
    var tmp = new File(dir, name + ".xml.tmp");
    java.nio.file.Files.write(tmp.toPath(), new java.lang.String(xml).getBytes("UTF-8"));
    java.nio.file.Files.move(tmp.toPath(), target.toPath(), java.nio.file.StandardCopyOption.REPLACE_EXISTING);
    log("FA/SVT backup: saved " + what + (role === "SOLL" ? " calculated by E-Sys" : " read from the vehicle") + " to " + target);
  }

  // ------------------------------------------------------------------ FA Name / Kommentar: which car it is
  var TABLES = api.tables ? new File(api.tables, "fa\\typekeys.tsv.gz") : null;
  var typeKeys = {};   // type key -> row of typekeys.tsv.gz (or null), read on first use
  function typeKey(tk) {
    if (!tk || !TABLES || !TABLES.isFile()) return null;
    if (tk in typeKeys) return typeKeys[tk];
    typeKeys[tk] = null;
    var r = null;
    try {
      r = new java.io.BufferedReader(new java.io.InputStreamReader(
        new java.util.zip.GZIPInputStream(new java.io.FileInputStream(TABLES)), "UTF-8"));
      var line;
      while ((line = r.readLine()) !== null) {
        var f = String(line).split("\t");
        if (f[0] === tk) {
          typeKeys[tk] = { series: f[2], model: f[3], body: f[4], market: f[5], drive: f[6], engine: f[7] };
          break;
        }
      }
    } catch (eT) {
      log("FA name: type key table: " + eT);
    } finally {
      if (r) r.close();
    }
    return typeKeys[tk];
  }
  function str(f) { try { var v = f(); return v === null || v === undefined ? "" : String(v); } catch (e) { return ""; } }

  // Fills Name and Kommentar of every FA entry that has neither; true when something changed
  function labelFa(model) {
    var changed = false, ids = model.getId();
    for (var i = 0; i < ids.size(); i++) {
      var id = ids.get(i), fa = id.getFa();
      if (!fa || str(function () { return id.getName(); }).trim() || str(function () { return id.getComment(); }).trim()) continue;
      var hd = fa.getHeader(), st = fa.getStandardFA();
      var vin = hd ? str(function () { return hd.getVinLong(); }) : "";
      var tk = st ? str(function () { return st.getTypeKey(); }) : "";
      var series = st ? str(function () { return st.getSeries(); }) : "";
      var t = typeKey(tk);
      var name = [t && t.series || series, t && t.model, tk ? "(" + tk + ")" : "", vin].filter(function (x) { return x; }).join(" ");
      var tc = st ? str(function () { return st.getTimeCriteria(); }) : "";
      var colour = st ? str(function () { return st.getColourCode(); }) : "";
      var fabric = st ? str(function () { return st.getFabricCode(); }) : "";
      var date = hd ? (str(function () { return hd.getDate(); }) + " " + str(function () { return hd.getTime(); })).trim() : "";
      var comment = (t ? [t.body, t.market, t.drive, t.engine] : []).concat([
        /^\d{4}$/.test(tc) ? "built " + tc.substring(0, 2) + "/20" + tc.substring(2) : "",
        colour ? "paint " + colour : "", fabric ? "upholstery " + fabric : "", date ? "FA of " + date : ""
      ]).filter(function (x) { return x; }).join(", ");
      if (!name) continue;
      id.setName(name);
      if (comment) id.setComment(comment);
      changed = true;
    }
    return changed;
  }

  // Name / Kommentar labels read the FA when painted: repaint the trees that show this FA
  function refreshTrees(logic) {
    var ctls = lastTargets.filter(function (t) { return t.ctl && t.logic === logic; }).map(function (t) { return t.ctl; });
    if (!ctls.length) return;
    javax.swing.SwingUtilities.invokeLater(function () {
      ctls.forEach(function (c) {
        try {
          var tree = c.getTree(), m = tree.getModel();
          if (m instanceof javax.swing.tree.DefaultTreeModel) {
            (function walk(n) {
              m.nodeChanged(n);
              for (var i = 0; i < m.getChildCount(n); i++) walk(m.getChild(n, i));
            })(m.getRoot());
          }
          tree.repaint();
        } catch (eR) {}
      });
    });
  }

  var ticks = 0;
  function tick() {
    if (ticks++ % 5 === 0) {
      try { hook(); } catch (eH) { log("FA/SVT backup: " + eH); }
    }
    var now = System.currentTimeMillis();
    var it = pending.entrySet().iterator();
    while (it.hasNext()) {
      var en = it.next();
      if (now - en.getValue() < 500) continue;       // let E-Sys finish setting the file handling
      it.remove();
      var logic = en.getKey(), kind = kindOf(logic), role = kind === "SVT" ? (roleOf.get(logic) || "IST") : null;
      try {
        var fh = fhOf.get(logic);
        if (!fh || !C.fh.isInstance(fh)) { log("FA/SVT backup: " + kind + " replaced, file handling unknown - not saved"); continue; }
        if (kind === "FA" && logic.getModel()) {
          try {
            if (labelFa(logic.getModel())) { refreshTrees(logic); log("FA name: filled in for the FA in E-Sys"); }
          } catch (eN) {
            log("FA name: " + eN);
          }
        }
        var src = source(fh);
        if (src.file !== null && src.file.exists()) continue;   // opened from (or saved to) a file: not a vehicle read
        // E-Sys marks a document without a file as read ("File read, not saved yet."), generated or updated (e.g. an
        // FA changed by the FA Helper's Apply): an FA / SVT actual counts when read from the vehicle, an SVT target
        // when calculated (generated)
        var want = desc(role === "SOLL" ? "gui.FGM" : "gui.FRM");
        if (want && src.desc && src.desc !== want) continue;
        var model = logic.getModel();
        if (!model) continue;                                    // closed / cleared
        if (role === "SOLL") {
          if (lastSoll.get(logic) === model) continue;           // the same target, edited: not a new calculation
          lastSoll.put(logic, model);
        }
        write(kind, role, logic);
      } catch (eW) {
        log("FA/SVT backup failed for " + kind + ": " + eW);
      }
    }
  }

  // ------------------------------------------------------------------ Save As: suggest the backup name
  // E-Sys's Save As (FileHandlingSupport.saveAs) empties the file name before showing its file dialog. A press on a
  // Save / Save As button or menu item tells us which document it is for (the action's FileHandlingSupport); when that
  // document's dialog then opens with an empty name, the name is filled in. The user can still change it.
  var saveCtx = null;     // { name, t } from the last press on a Save action

  function suggestName(support, isTarget, saveOnly) {
    var ctl = getField(support, C.fhs, "controller");
    var logic = null;
    try { logic = ctl ? ctl.getLogic() : null; } catch (eL) {}
    var kind = logic ? kindOf(logic) : null;
    if (!kind || !logic.getModel()) return null;
    if (saveOnly && C.fh.isInstance(ctl)) {
      var src = source(ctl);
      if (src.file !== null && src.file.exists()) return null;   // plain Save of a document that has a file: no dialog
    }
    var role = kind === "SVT" ? (isTarget ? "SOLL" : (roleOf.get(logic) || "IST")) : null;
    var id = identity(kind, logic.getModel());
    return id.vin && id.vin.length >= 7 ? docName(kind, role, id) + ".xml" : null;
  }

  function hookChooser(fc) {
    if (!fc || hooked.containsKey(fc)) return;
    hooked.put(fc, true);
    fc.addHierarchyListener(new java.awt.event.HierarchyListener({
      hierarchyChanged: function (he) {
        if ((he.getChangeFlags() & java.awt.event.HierarchyEvent.SHOWING_CHANGED) === 0 || !he.getComponent().isShowing()) return;
        var f = System.getProperties().get("ocm.saveOnShow");
        if (f) f(he.getComponent());
      }
    }));
  }

  props.put("ocm.saveOnClick", function (ev) {
    var id = ev.getID();
    if (id !== java.awt.event.MouseEvent.MOUSE_PRESSED && id !== java.awt.event.MouseEvent.MOUSE_RELEASED) return;
    var b = ev.getSource();
    if (!(b instanceof javax.swing.AbstractButton)) return;
    var a = b.getAction();
    var cn = a ? String(a.getClass().getName()) : "";
    if (cn.indexOf("com.bmw.esys.gui.FileHandlingSupport$Save") !== 0) return;   // SaveAction, SaveAsAction, SaveAsSvtTargetAction
    try {
      var support = getField(a, a.getClass(), "this$0");
      if (!support || !C.fhs.isInstance(support)) return;
      hookChooser(getField(support, C.fhs, "fcSave"));
      var name = suggestName(support, cn.indexOf("SvtTarget") >= 0, cn === "com.bmw.esys.gui.FileHandlingSupport$SaveAction");
      saveCtx = name ? { name: name, t: System.currentTimeMillis() } : null;
    } catch (eC) {
      log("FA/SVT backup: Save As name: " + eC);
    }
  });

  props.put("ocm.saveOnShow", function (fc) {
    var ctx = saveCtx;
    if (!ctx || fc.getDialogType() !== javax.swing.JFileChooser.SAVE_DIALOG) return;
    saveCtx = null;
    if (System.currentTimeMillis() - ctx.t > 15000) return;
    var cur = fc.getSelectedFile();
    if (cur !== null && String(cur.getName()).length) return;
    javax.swing.SwingUtilities.invokeLater(function () {
      try { fc.setSelectedFile(new File(fc.getCurrentDirectory(), ctx.name)); } catch (eS) {}
    });
  });

  if (C.fhs && !props.get("ocm.saveClickHooked")) {
    props.put("ocm.saveClickHooked", true);
    java.awt.Toolkit.getDefaultToolkit().addAWTEventListener(new java.awt.event.AWTEventListener({
      eventDispatched: function (ev) {
        var f = System.getProperties().get("ocm.saveOnClick");
        if (f) f(ev);
      }
    }), java.awt.AWTEvent.MOUSE_EVENT_MASK);
  }

  log("FA/SVT backup on: " + DATA_DIR);
  return { tick: tick, docName: docName, labelFa: labelFa };
});
