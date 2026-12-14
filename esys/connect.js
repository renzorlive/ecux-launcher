// Connection target auto-detect. When E-Sys's Connection dialog is set to connect by VIN and shows a vehicle (found on
// the network through DoIP), the target that matches that car is selected in the target list:
//   VIN characters 4-7 are BMW's type key (WBA5V31... -> 5V31), data\fa\typekeys.tsv.gz gives every type key its KIS
//   group, and the KIS group is the target series E-Sys lists (S18A for a G20). Of that series' gateway targets
//   (not the _DIRECT ones), the newest project is selected.
// Only the selection in the open dialog changes: the user can pick another target before Connect, and nothing is
// written anywhere. A target the user (or E-Sys's last connection) already chose for that series is kept.
// Loaded by agent.js, only in an E-Sys started by OpenLauncher.
(function (api) {
  var File = java.io.File;
  var log = api.log;

  function cls(name) { try { return java.lang.Class.forName(name); } catch (e) { return null; } }
  function getField(obj, clazz, name) {
    for (var c = clazz; c; c = c.getSuperclass()) {
      try { var f = c.getDeclaredField(name); f.setAccessible(true); return f.get(obj); } catch (e) {}
    }
    return null;
  }

  var CD = cls("com.bmw.esys.gui.control.ConnectionDialog");
  var TABLE = api.tables ? new File(api.tables, "fa\\typekeys.tsv.gz") : null;
  if (!CD || !TABLE || !TABLE.isFile()) {
    log("Connection target auto-detect off: " + (!CD ? "this E-Sys has no connection dialog we know"
                                                       : "type key table missing (" + TABLE + ")"));
    return { tick: function () {}, pick: function () { return null; } };
  }

  // ------------------------------------------------------------------ VIN -> target series
  var groups = null;   // type key -> KIS group, read on the first VIN
  function kisGroup(tk) {
    if (groups === null) {
      groups = {};
      var r = new java.io.BufferedReader(new java.io.InputStreamReader(
        new java.util.zip.GZIPInputStream(new java.io.FileInputStream(TABLE)), "UTF-8"));
      try {
        var line = r.readLine(), head = String(line).split("\t"), col = head.indexOf("kis_group");
        while ((line = r.readLine()) !== null) {
          var f = String(line).split("\t");
          if (f[col]) groups[f[0]] = f[col];
        }
      } finally {
        r.close();
      }
    }
    return groups[tk] || null;
  }

  var VIN_RE = /[A-HJ-NPR-Z0-9]{17}/;
  function vinOf(item) {
    if (!item) return null;
    var texts = [];
    try { var id = item.getId(); texts.push(String(id.getId()), String(id.getAsString())); } catch (eI) {}
    texts.push(String(item));
    for (var i = 0; i < texts.length; i++) {
      var m = VIN_RE.exec(texts[i].toUpperCase());
      if (m) return m[0];
    }
    return null;
  }

  function natural(s) {
    return String(s).split(/(\d+)/).map(function (p) { return /^\d+$/.test(p) ? ("0000000000" + p).slice(-10) : p; }).join("");
  }
  function series(sel) { return String(sel.getBaureihenverbund()); }
  function direct(sel) { try { return !!sel.isDirect(); } catch (e) { return false; } }

  // The newest gateway target of the VIN's series among `selectors` (TargetSelector[] or a ListModel), or null
  function pick(selectors, vin) {
    var grp = vin ? kisGroup(vin.substring(3, 7)) : null;
    if (!grp) return null;
    var best = null, n = selectors.getSize ? selectors.getSize() : selectors.length;
    for (var i = 0; i < n; i++) {
      var s = selectors.getElementAt ? selectors.getElementAt(i) : selectors[i];
      if (!s || direct(s) || series(s) !== grp) continue;
      if (!best || natural(s.getProject()) > natural(best.getProject())) best = s;
    }
    return best;
  }

  // ------------------------------------------------------------------ the dialog
  var handled = null;   // VIN already handled while the dialog is open (reset when it closes)

  function openDialog() {   // E-Sys's Connection dialog when it's on screen (25.x and 26.x keep it differently)
    var wins = java.awt.Window.getWindows();
    for (var i = 0; i < wins.length; i++) if (CD.isInstance(wins[i]) && wins[i].isShowing()) return wins[i];
    return null;
  }

  function tick() {
    var dlg = openDialog();
    if (!dlg) { handled = null; return; }
    var pi = dlg.getPanelInterface(), pt = dlg.getPanelTarget();
    if (!pi || !pt) return;
    handle(getField(pi, pi.getClass(), "jRadioButtonB2V"), getField(pi, pi.getClass(), "jComboBoxB2V"),
           getField(pt, pt.getClass(), "jList"), getField(pt, pt.getClass(), "filterMainSeries"));
  }

  // byVin: the "VIN" radio button, vins: its combo box, list: the target list, filter: the main series filter
  function handle(byVin, vins, list, filter) {
    if (!byVin || !vins || !list || !byVin.isSelected()) return;          // only "connect by VIN"
    var vin = vinOf(vins.getSelectedItem());
    if (!vin || vin === handled) return;                                // none yet, several to choose from, or done
    handled = vin;
    var tk = vin.substring(3, 7), grp = kisGroup(tk), tail = "VIN ..." + vin.substring(10);
    if (!grp) { log("Connection: " + tail + ": type key " + tk + " isn't in the type key table, target left as is"); return; }
    var cur = list.getSelectedValue();
    if (cur && !direct(cur) && series(cur) === grp) {
      log("Connection: " + tail + " (" + tk + ") is " + grp + ", target " + cur.getProject() + " already selected");
      return;
    }
    var best = pick(list.getModel(), vin);
    if (!best) {
      // hidden by the main series filter: switch the filter to that series (E-Sys refilters the list on the change)
      var fm = filter ? filter.getModel() : null;
      for (var i = 0; fm && i < fm.getSize(); i++) {
        if (String(fm.getElementAt(i)) === grp) { filter.setSelectedItem(fm.getElementAt(i)); break; }
      }
      best = pick(list.getModel(), vin);
    }
    if (!best) {
      log("Connection: " + tail + " (" + tk + ") is " + grp + ", but the target list has no " + grp + " target");
      return;
    }
    list.setSelectedValue(best, true);
    log("Connection: " + tail + " (" + tk + ") is " + grp + ", selected target " + best.getProject());
  }

  log("Connection target auto-detect on");
  return { tick: tick, pick: pick, handle: handle, reset: function () { handled = null; } };
});
