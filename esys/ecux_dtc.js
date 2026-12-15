// ECUX's fault code page in E-Sys, laid out like a workshop tester: ECUX's own file, not OpenCAFDMap's.
//
// The reading and clearing are DTC's (esys/dtc.js: HSFZ to the gateway, 19 02 0C per module, 14 FF FF FF to clear,
// E-Sys's connection borrowed and given back); this file is only the page around them:
//   band       Fault codes, what was read and when, and the actions: Save report, Clear faults..., Read faults
//   summary    how many faults are present now and stored, modules without faults, modules that didn't answer;
//              while reading, a progress bar with the module being read
//   modules    every module that answered, with a status dot and its number of faults, faulty ones first
//   faults     the faults of the selected module (or all), and under them the selected fault: its status byte in
//              words (present now, stored, pending, warning lamp), and the other descriptions ISTA has for the code
//   clearing   one confirmation (with BMW's info memory as an option), then a read-back that marks faults that came back
// Loaded by esys/ecux_tools.js when the DTC tool opens.
(function (h) {
  var Sw = javax.swing, Awt = java.awt, Color = Awt.Color, System = java.lang.System, File = java.io.File;
  var D = h.dtc, U = h.ui, log = h.log || function () {};

  function hex2(n) { var s = (n & 0xFF).toString(16).toUpperCase(); return s.length < 2 ? "0" + s : s; }
  function esc(s) { return String(s === null || s === undefined ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;"); }
  function ui(fn) { Sw.SwingUtilities.invokeLater(new java.lang.Runnable({ run: fn })); }
  function hexColor(c) { return "#" + (0x1000000 + (c.getRGB() & 0xFFFFFF)).toString(16).substring(1); }

  // ------------------------------------------------------------------ status: words and colours
  // ISO 14229 DTC status byte
  var BITS = [
    [0x01, "Present now", "the module sees the fault at this moment"],
    [0x02, "Failed during this drive cycle", ""],
    [0x04, "Pending", "seen, not yet confirmed"],
    [0x08, "Stored", "confirmed and kept in the fault memory"],
    [0x20, "Failed since the memory was last cleared", ""],
    [0x80, "Warning lamp requested", "the module asks for a lamp in the instrument cluster"]
  ];
  var LEVEL = {                    // dot / text colours for light and dark E-Sys
    present: [0xDC2626, 0xB42318, 0xF87171, 0xF87171],
    stored:  [0xD97706, 0xB54708, 0xFBBF24, 0xFBBF24],
    pending: [0xD97706, 0xB54708, 0xFBBF24, 0xFBBF24],
    ok:      [0x16A34A, 0x067647, 0x34D399, 0x34D399],
    error:   [0x9CA3AF, 0x6B7280, 0x6B7280, 0x9CA3AF]
  };
  function dot(level) { var v = LEVEL[level] || LEVEL.error; return new Color(U.dark() ? v[2] : v[0]); }
  function ink(level) { var v = LEVEL[level] || LEVEL.error; return new Color(U.dark() ? v[3] : v[1]); }
  function levelOf(status) { return status & 0x01 ? "present" : status & 0x08 ? "stored" : "pending"; }
  var WORD = { present: "Present", stored: "Stored", pending: "Pending" };

  // a filled status dot (or a ring for "no answer"), drawn at any scale
  function dotIcon(level, size) {
    size = size || 10;
    return new Sw.Icon({
      getIconWidth: function () { return size; },
      getIconHeight: function () { return size; },
      paintIcon: function (c, g0, x, y) {
        var g = g0.create();
        try {
          g.setRenderingHint(Awt.RenderingHints.KEY_ANTIALIASING, Awt.RenderingHints.VALUE_ANTIALIAS_ON);
          g.setColor(dot(level));
          if (level === "error") {
            g.setStroke(new Awt.BasicStroke(1.5));
            g.draw(new Awt.geom.Ellipse2D.Double(x + 1, y + 1, size - 2, size - 2));
          } else {
            g.fill(new Awt.geom.Ellipse2D.Double(x, y, size, size));
          }
        } finally { g.dispose(); }
      }
    });
  }

  // ------------------------------------------------------------------ the page
  function build() {
    var root = new Sw.JPanel(new Awt.BorderLayout(0, 10));
    root.setBorder(Sw.BorderFactory.createEmptyBorder(12, 14, 12, 14));

    // state: what was last read
    var S = { modules: [], read: null, url: "", before: null, busy: false, note: "", noteLevel: null };

    // --- band
    var bRead = new Sw.JButton("Read faults"), bClear = new Sw.JButton("Clear faults..."), bSave = new Sw.JButton("Save report...");
    U.primary(bRead);
    U.onNavy(bClear, true);
    U.onNavy(bSave, false);
    bClear.setToolTipText("Clear the fault memory of every module, then read it back");
    bSave.setToolTipText("Save the faults read as a table (opens in Excel or any editor)");
    var band = U.makeBand("Fault codes", "Read the car's fault memory, and clear it after coding.", [bSave, bClear, bRead]);
    root.add(band.panel, Awt.BorderLayout.NORTH);

    // --- summary row: counts (or progress) on the left, the gateway on the right
    var chips = new Sw.JPanel(new Awt.FlowLayout(Awt.FlowLayout.LEFT, 0, 0));
    chips.setOpaque(false);
    function chip(level, word) {
      var p = new Sw.JPanel(new Awt.FlowLayout(Awt.FlowLayout.LEFT, 6, 0));
      p.setOpaque(false);
      p.setBorder(Sw.BorderFactory.createEmptyBorder(0, 0, 0, 18));
      var n = new Sw.JLabel("0", dotIcon(level, 9), Sw.SwingConstants.LEADING);
      n.setIconTextGap(7);
      n.putClientProperty("FlatLaf.styleClass", "h3");
      var w = new Sw.JLabel(word);
      w.setForeground(U.muted());
      p.add(n); p.add(w);
      chips.add(p);
      return { panel: p, count: n, word: w };
    }
    var cPresent = chip("present", "present now"), cStored = chip("stored", "stored"),
        cOk = chip("ok", "modules without faults"), cSilent = chip("error", "didn't answer");
    var note = new Sw.JLabel(" ");
    note.setForeground(U.muted());
    var progress = new Sw.JProgressBar();
    progress.setStringPainted(false);
    progress.setPreferredSize(new Awt.Dimension(240, 6));
    var progressText = new Sw.JLabel(" ");
    var progressRow = new Sw.JPanel(new Awt.FlowLayout(Awt.FlowLayout.LEFT, 10, 0));
    progressRow.setOpaque(false);
    progressRow.add(progress); progressRow.add(progressText);
    var leftCards = new Awt.CardLayout(), left = new Sw.JPanel(leftCards);
    left.setOpaque(false);
    var summaryLine = new Sw.JPanel(new Awt.BorderLayout(14, 0));
    summaryLine.setOpaque(false);
    summaryLine.add(chips, Awt.BorderLayout.WEST);
    summaryLine.add(note, Awt.BorderLayout.CENTER);
    var startLine = new Sw.JLabel("Connect E-Sys to the car (Open Connection), then Read faults.");
    startLine.setForeground(U.muted());
    left.add(startLine, "start");
    left.add(summaryLine, "summary");
    left.add(progressRow, "progress");

    var gw = new Sw.JTextField();
    gw.putClientProperty("JTextField.placeholderText", "E-Sys's connection");
    gw.setToolTipText("<html>Empty: the car E-Sys is connected to (each address it was found at).<br>" +
                      "Or a gateway address, e.g. 169.254.1.2 or tcp://192.168.0.10:6801</html>");
    gw.setPreferredSize(new Awt.Dimension(220, gw.getPreferredSize().height));
    var gwRow = new Sw.JPanel(new Awt.FlowLayout(Awt.FlowLayout.RIGHT, 8, 0));
    gwRow.setOpaque(false);
    var gwLabel = new Sw.JLabel("Gateway");
    gwLabel.setForeground(U.muted());
    gwRow.add(gwLabel); gwRow.add(gw);

    var summary = new Sw.JPanel(new Awt.BorderLayout(12, 0));
    summary.setOpaque(false);
    summary.setBorder(Sw.BorderFactory.createCompoundBorder(Sw.BorderFactory.createMatteBorder(0, 0, 1, 0, U.line()),
                                                            Sw.BorderFactory.createEmptyBorder(4, 2, 10, 0)));
    summary.add(left, Awt.BorderLayout.CENTER);
    summary.add(gwRow, Awt.BorderLayout.EAST);

    // --- modules (left)
    var view = { rows: [] };                       // [{all: true} | module]
    var mCols = ["Module", "Address", "Faults"];
    var mModel = new Sw.table.AbstractTableModel({
      getRowCount: function () { return view.rows.length; },
      getColumnCount: function () { return 3; },
      getColumnName: function (c) { return mCols[c]; },
      getValueAt: function (r, c) {
        var m = view.rows[r];
        if (m.all) return c === 0 ? "All modules" : c === 2 ? String(countAll()) : "";
        if (c === 0) return m.name;
        if (c === 1) return "0x" + hex2(m.addr);
        return m.error ? "no answer" : String(m.faults.length);
      },
      isCellEditable: function () { return false; }
    });
    var mTable = new Sw.JTable(mModel);
    mTable.setSelectionMode(Sw.ListSelectionModel.SINGLE_SELECTION);
    mTable.setRowHeight(28);
    mTable.setShowHorizontalLines(false);
    mTable.getTableHeader().setReorderingAllowed(false);
    var mBase = new Sw.table.DefaultTableCellRenderer();
    mTable.setDefaultRenderer(java.lang.Object.class, new Sw.table.TableCellRenderer({
      getTableCellRendererComponent: function (t, v, sel, foc, r, c) {
        var comp = mBase.getTableCellRendererComponent(t, v, sel, false, r, c), m = view.rows[r];
        comp.setIcon(c === 0 && m && !m.all ? dotIcon(m.state, 9) : null);
        comp.setIconTextGap(9);
        comp.setHorizontalAlignment(c === 2 ? Sw.SwingConstants.TRAILING : Sw.SwingConstants.LEADING);
        comp.setFont(t.getFont().deriveFont(c !== 1 && m && (m.all || m.faults && m.faults.length) ? Awt.Font.BOLD : Awt.Font.PLAIN));
        comp.setBorder(Sw.BorderFactory.createEmptyBorder(0, c === 0 ? 10 : 6, 0, c === 2 ? 12 : 6));
        var none = m && !m.all && (m.error || !m.faults.length);
        if (!sel) comp.setForeground(c === 1 || (c === 2 && none) || (m && m.error) ? U.muted()
                                     : c === 2 && m && !m.all ? ink(m.state) : t.getForeground());
        return comp;
      }
    }));
    var mcm = mTable.getColumnModel();
    mcm.getColumn(0).setPreferredWidth(180); mcm.getColumn(1).setPreferredWidth(60); mcm.getColumn(2).setPreferredWidth(70);
    U.hint(mTable, function () { return "The car's modules show up here."; }, function () { return view.rows.length === 0; });
    var onlyFaulty = new Sw.JCheckBox("Only modules with faults");
    onlyFaulty.setOpaque(false);
    var mHead = new Sw.JPanel(new Awt.BorderLayout());
    mHead.setOpaque(false);
    mHead.setBorder(Sw.BorderFactory.createEmptyBorder(0, 0, 6, 0));
    var mTitle = new Sw.JLabel("Modules");
    mTitle.putClientProperty("FlatLaf.styleClass", "semibold");
    mHead.add(mTitle, Awt.BorderLayout.WEST);
    mHead.add(onlyFaulty, Awt.BorderLayout.EAST);
    var mPane = new Sw.JPanel(new Awt.BorderLayout());
    mPane.setOpaque(false);
    mPane.add(mHead, Awt.BorderLayout.NORTH);
    mPane.add(new Sw.JScrollPane(mTable), Awt.BorderLayout.CENTER);
    mPane.setMinimumSize(new Awt.Dimension(260, 100));

    // --- faults (right, top)
    var faults = [];                               // rows shown: {m, f}
    var fCols = ["Module", "Code", "Status", "Description"];
    var fModel = new Sw.table.AbstractTableModel({
      getRowCount: function () { return faults.length; },
      getColumnCount: function () { return 4; },
      getColumnName: function (c) { return fCols[c]; },
      getValueAt: function (r, c) {
        var x = faults[r];
        if (c === 0) return x.m.name;
        if (c === 1) return x.f.code;
        if (c === 2) return WORD[x.level] + (x.back ? ", came back" : "");
        return x.f.text || "No description for this code";
      },
      isCellEditable: function () { return false; }
    });
    var fTable = new Sw.JTable(fModel);
    fTable.setSelectionMode(Sw.ListSelectionModel.SINGLE_SELECTION);
    fTable.setRowHeight(28);
    fTable.getTableHeader().setReorderingAllowed(false);
    var fBase = new Sw.table.DefaultTableCellRenderer();
    fTable.setDefaultRenderer(java.lang.Object.class, new Sw.table.TableCellRenderer({
      getTableCellRendererComponent: function (t, v, sel, foc, r, c) {
        var comp = fBase.getTableCellRendererComponent(t, v, sel, false, r, c), x = faults[r];
        comp.setIcon(c === 2 && x ? dotIcon(x.level, 8) : null);
        comp.setIconTextGap(7);
        comp.setBorder(Sw.BorderFactory.createEmptyBorder(0, 10, 0, 6));
        comp.setFont(t.getFont().deriveFont(c === 1 ? Awt.Font.BOLD : Awt.Font.PLAIN));
        if (!sel) comp.setForeground(c === 2 && x ? ink(x.level) : c === 3 && x && !x.f.text ? U.muted() : t.getForeground());
        comp.setToolTipText(c === 3 && x && x.f.text ? String(x.f.text) : null);
        return comp;
      }
    }));
    var fcm = fTable.getColumnModel();
    fcm.getColumn(0).setPreferredWidth(150); fcm.getColumn(1).setPreferredWidth(80);
    fcm.getColumn(2).setPreferredWidth(130); fcm.getColumn(3).setPreferredWidth(560);
    U.hint(fTable, function () {
      if (!S.read) return "Faults show up here after Read faults.";
      var sel = selectedModule();
      if (sel && sel.error) return "This module didn't answer: its fault memory couldn't be read.";
      return sel ? "No faults in " + sel.name + "." : "No faults in any module.";
    }, function () { return faults.length === 0; });
    var fTitle = new Sw.JLabel("Faults");
    fTitle.putClientProperty("FlatLaf.styleClass", "semibold");
    var fHead = new Sw.JPanel(new Awt.BorderLayout());
    fHead.setOpaque(false);
    fHead.setBorder(Sw.BorderFactory.createEmptyBorder(0, 0, 6, 0));
    fHead.add(fTitle, Awt.BorderLayout.WEST);

    // --- the selected fault (right, bottom)
    var detail = new Sw.JEditorPane("text/html", "");
    detail.setEditable(false);
    detail.putClientProperty(Sw.JEditorPane.HONOR_DISPLAY_PROPERTIES, java.lang.Boolean.TRUE);
    detail.setBorder(Sw.BorderFactory.createEmptyBorder(10, 12, 10, 12));
    U.hint(detail, function () { return S.read && faults.length ? "Select a fault to see what its status means." : ""; }, function () {
      try { return String(detail.getDocument().getText(0, detail.getDocument().getLength())).trim() === ""; } catch (e) { return false; }
    });
    var fPane = new Sw.JPanel(new Awt.BorderLayout());
    fPane.setOpaque(false);
    fPane.add(fHead, Awt.BorderLayout.NORTH);
    var detailScroll = new Sw.JScrollPane(detail);
    detailScroll.setPreferredSize(new Awt.Dimension(0, 230));            // room for the status in words
    var fBody = new Sw.JPanel(new Awt.BorderLayout(0, 8));
    fBody.setOpaque(false);
    fBody.add(new Sw.JScrollPane(fTable), Awt.BorderLayout.CENTER);     // the table takes the extra height
    fBody.add(detailScroll, Awt.BorderLayout.SOUTH);
    fPane.add(fBody, Awt.BorderLayout.CENTER);

    fHead.setPreferredSize(new Awt.Dimension(0, mHead.getPreferredSize().height));   // both titles on one line
    [mTable, fTable].forEach(function (t) {                                // headers line up with the cells
      var hr = t.getTableHeader().getDefaultRenderer();
      if (hr instanceof Sw.JLabel) hr.setHorizontalAlignment(Sw.SwingConstants.LEADING);
      t.getTableHeader().putClientProperty("FlatLaf.style", "cellMargins: 2,10,2,6");   // same left edge as the cells
    });
    var split = new Sw.JSplitPane(Sw.JSplitPane.HORIZONTAL_SPLIT, mPane, fPane);
    split.setDividerLocation(330);
    split.setBorder(null);
    var body = new Sw.JPanel(new Awt.BorderLayout(0, 10));
    body.setOpaque(false);
    body.add(summary, Awt.BorderLayout.NORTH);
    body.add(split, Awt.BorderLayout.CENTER);
    root.add(body, Awt.BorderLayout.CENTER);

    // ------------------------------------------------------------------ filling it
    function countAll() { return S.modules.reduce(function (n, m) { return n + (m.faults ? m.faults.length : 0); }, 0); }
    function selectedModule() {
      var r = mTable.getSelectedRow(), m = r >= 0 ? view.rows[r] : null;
      return m && !m.all ? m : null;
    }
    function showModules(keepAddr) {
      var mods = S.modules.filter(function (m) { return !onlyFaulty.isSelected() || (m.faults && m.faults.length); });
      view.rows = S.modules.length ? [{ all: true }].concat(mods) : [];
      mModel.fireTableDataChanged();
      var at = 0;
      if (keepAddr !== undefined && keepAddr !== null)
        for (var i = 0; i < view.rows.length; i++) if (!view.rows[i].all && view.rows[i].addr === keepAddr) at = i;
      if (view.rows.length) mTable.setRowSelectionInterval(at, at);
      showFaults();
    }
    function showFaults() {
      var sel = selectedModule(), list = sel ? [sel] : S.modules;
      faults = [];
      list.forEach(function (m) {
        (m.faults || []).forEach(function (f) { faults.push({ m: m, f: f, level: levelOf(f.status), back: !!f.back }); });
      });
      var order = { present: 0, stored: 1, pending: 2 };
      faults.sort(function (a, b) { return (order[a.level] - order[b.level]) || (a.m.addr - b.m.addr); });
      fModel.fireTableDataChanged();
      fTitle.setText(sel ? "Faults in " + sel.name : "Faults");
      if (faults.length) fTable.setRowSelectionInterval(0, 0); else showDetail(null);
    }
    function showDetail(x) {
      if (!x) { detail.setText(""); detail.repaint(); return; }
      var m = x.m, f = x.f, mute = hexColor(U.muted());
      var bits = BITS.filter(function (b) { return f.status & b[0]; }).map(function (b) {
        return "<li><b>" + esc(b[1]) + "</b>" + (b[2] ? "<span style='color:" + mute + "'>: " + esc(b[2]) + "</span>" : "") + "</li>";
      }).join("");
      var html = "<html><body style='margin:0'>" +
        "<div style='font-size:1.15em'><b>" + esc(f.code) + "</b>&nbsp;&nbsp;<span style='color:" + hexColor(ink(x.level)) + "'>" +
        esc(WORD[x.level]) + "</span>" + (x.back ? "&nbsp;&nbsp;<span style='color:" + hexColor(ink("present")) +
        "'>came back after clearing</span>" : "") + "</div>" +
        "<div style='margin-top:4px'>" + esc(f.text || "No description for this code in the fault tables.") + "</div>" +
        "<div style='margin-top:4px;color:" + mute + "'>" + esc(m.name) + ", address 0x" + hex2(m.addr) +
        ", status byte 0x" + hex2(f.status) + "</div>" +
        (bits ? "<ul style='margin-top:6px;margin-left:16px'>" + bits + "</ul>" : "") +
        (f.others && f.others.length ? "<div style='margin-top:6px;color:" + mute + "'>Also described as:</div><ul style='margin-left:16px'>" +
          f.others.map(function (o) { return "<li>" + esc(o) + "</li>"; }).join("") + "</ul>" : "") +
        "</body></html>";
      detail.setText(html);
      detail.setCaretPosition(0);
    }
    function showSummary() {
      var present = 0, stored = 0, ok = 0, silent = 0;
      S.modules.forEach(function (m) {
        if (m.error) { silent++; return; }
        if (!m.faults.length) ok++;
        m.faults.forEach(function (f) { if (f.status & 0x01) present++; else stored++; });
      });
      cPresent.count.setText(String(present)); cStored.count.setText(String(stored));
      cOk.count.setText(String(ok)); cSilent.count.setText(String(silent));
      cSilent.panel.setVisible(silent > 0);
      cOk.word.setText(ok === 1 ? "module without faults" : "modules without faults");
      note.setText(S.note || " ");
      note.setForeground(S.noteLevel ? ink(S.noteLevel) : U.muted());
      var t = S.read ? new java.text.SimpleDateFormat("HH:mm").format(S.read) : "";
      band.sub.setText(S.read ? "Read at " + t + " from " + S.url + ": " + S.modules.length + " modules." :
                                "Read the car's fault memory, and clear it after coding.");
      if (!S.read) {                               // before the first read, a problem shows where the start line is
        startLine.setText(S.note || "Connect E-Sys to the car (Open Connection), then Read faults.");
        startLine.setForeground(S.note && S.noteLevel ? ink(S.noteLevel) : U.muted());
      }
      leftCards.show(left, S.read ? "summary" : "start");
    }
    mTable.getSelectionModel().addListSelectionListener(function (e) { if (!e.getValueIsAdjusting()) showFaults(); });
    fTable.getSelectionModel().addListSelectionListener(function (e) {
      if (e.getValueIsAdjusting()) return;
      var r = fTable.getSelectedRow();
      showDetail(r >= 0 ? faults[r] : null);
    });
    onlyFaulty.addActionListener(function () { var s = selectedModule(); showModules(s ? s.addr : null); });

    // results of dtc.readAll -> S.modules; before: the faults read before clearing, to mark the ones that came back
    function take(results, names, url, before) {
      var order = { present: 0, stored: 1, error: 2, ok: 3 };
      S.modules = results.map(function (r) {
        var m = { addr: r.addr, name: names[r.addr] || D.moduleTitle(r.addr) || "Module 0x" + hex2(r.addr),
                  faults: r.faults || [], error: r.error || null };
        m.faults.forEach(function (f) { f.back = !!(before && before[m.addr + "|" + f.code]); });
        m.state = m.error ? "error" : !m.faults.length ? "ok" : m.faults.some(function (f) { return f.status & 0x01; }) ? "present" : "stored";
        return m;
      }).sort(function (a, b) { return (order[a.state] - order[b.state]) || (a.addr - b.addr); });
      S.read = new java.util.Date();
      S.url = url;
      var s = selectedModule();
      showModules(s ? s.addr : null);
      showSummary();
      bSave.setEnabled(true);
    }
    function faultKeys() {
      var k = {};
      S.modules.forEach(function (m) { (m.faults || []).forEach(function (f) { k[m.addr + "|" + f.code] = true; }); });
      return k;
    }

    // ------------------------------------------------------------------ talking to the car (DTC's own steps)
    function setBusy(b) {
      S.busy = b;
      [bRead, bClear, gw].forEach(function (x) { x.setEnabled(!b); });
      bSave.setEnabled(!b && !!S.read);
      if (b) { progress.setIndeterminate(true); progressText.setText("Connecting..."); leftCards.show(left, "progress"); }
      else showSummary();
    }
    function step(text, i, n) {
      ui(function () {
        if (n) { progress.setIndeterminate(false); progress.setMaximum(n); progress.setValue(i); }
        progressText.setText(text);
      });
    }
    function fail(msg) { S.note = msg; S.noteLevel = "present"; }
    function work(job) {
      if (S.busy) return;
      var typed = String(gw.getText()).trim();
      if (typed && !D.parseUrl(typed)) { fail("Not a gateway address: " + typed); showSummary(); return; }
      if (D.esysBusy()) { fail("E-Sys is busy: wait until it's done."); showSummary(); return; }
      S.note = ""; S.noteLevel = null;
      setBusy(true);
      new java.lang.Thread(function () {
        var c = null, borrowed = null;
        try {
          var urls = typed ? [typed] : D.esysUrls(true);          // before borrowing: needs E-Sys connected
          if (!urls.length) { fail("E-Sys isn't connected to a car: use Open Connection in E-Sys first."); return; }
          borrowed = D.borrow();
          step("Finding the car's modules...");
          c = D.connectAny(urls, borrowed ? 5 : 1);
          job(c.s, c.addrs, c.url);
        } catch (e) {
          log("DTC (ECUX page): " + e);
          fail("No connection to the car: " + e);
        } finally {
          if (c) c.s.close();
          if (borrowed && !D.giveBack(borrowed))
            S.note = (S.note ? S.note + " " : "") + "E-Sys's connection couldn't be reopened: use Open Connection.";
          ui(function () { setBusy(false); });
        }
      }, "ecux-dtc").start();
    }
    function readAll(s, addrs) {
      var names = D.svtNames();
      return D.readAll(s, addrs, function (i, n, a) {
        step("Reading " + (names[a] || D.moduleTitle(a) || "0x" + hex2(a)) + "  (" + (i + 1) + " of " + n + ")", i, n);
      });
    }
    bRead.addActionListener(function () {
      work(function (s, addrs, url) {
        var res = readAll(s, addrs), names = D.svtNames();
        ui(function () { take(res, names, url, null); });
        log("DTC (ECUX page): read " + addrs.length + " modules at " + s.where + ", " +
            res.reduce(function (n, m) { return n + (m.faults ? m.faults.length : 0); }, 0) + " faults");
      });
    });

    bClear.addActionListener(function () {
      var info = new Sw.JCheckBox("Also clear BMW's info memory");
      var text = new Sw.JLabel("<html><body style='width:340px'>Clears the fault memory of every module that answers, then " +
        "reads it back. A fault whose cause is still there comes back, and is marked so.</body></html>");
      var p = new Sw.JPanel(new Awt.BorderLayout(0, 10));
      p.add(text, Awt.BorderLayout.CENTER);
      p.add(info, Awt.BorderLayout.SOUTH);
      var opts = Java.to(["Clear faults", "Cancel"], "java.lang.Object[]");
      var pick = Sw.JOptionPane.showOptionDialog(root, p, "Clear the fault memory", Sw.JOptionPane.OK_CANCEL_OPTION,
                                                 Sw.JOptionPane.WARNING_MESSAGE, null, opts, opts[1]);
      if (pick !== 0) return;
      var withInfo = info.isSelected(), before = S.read ? faultKeys() : null;
      work(function (s, addrs, url) {
        step("Clearing the fault memory...");
        var r = D.clearAll(s, addrs, withInfo);
        log("DTC (ECUX page): cleared " + r.cleared + " of " + addrs.length + " modules at " + s.where +
            (r.refused.length ? ", refused: " + r.refused.join(" ") : "") + (r.silent.length ? ", no answer: " + r.silent.join(" ") : ""));
        step("Waiting for the modules to check again...");
        java.lang.Thread.sleep(1500);                    // let the modules re-run their checks before reading back
        var res = readAll(s, addrs), names = D.svtNames();
        ui(function () {
          take(res, names, url, before);
          var back = 0;
          S.modules.forEach(function (m) { m.faults.forEach(function (f) { if (f.back) back++; }); });
          S.note = "Cleared " + r.cleared + " of " + addrs.length + " modules" +
                   (r.refused.length ? "; refused by " + r.refused.join(", ") : "") +
                   (r.silent.length ? "; no answer from " + r.silent.join(", ") : "") + "." +
                   (back ? " " + back + (back === 1 ? " fault came back." : " faults came back.") : "");
          S.noteLevel = r.refused.length || r.silent.length ? "stored" : back ? "stored" : "ok";
          showSummary();
        });
      });
    });

    bSave.addActionListener(function () {
      if (!S.read) return;
      var dir = System.getProperty("ocm.datadir") ? new File(String(System.getProperty("ocm.datadir"))) : null;
      var stamp = new java.text.SimpleDateFormat("yyyy-MM-dd HHmm").format(S.read);
      var fc = new Sw.JFileChooser(dir && dir.isDirectory() ? dir : null);
      fc.setSelectedFile(new File(fc.getCurrentDirectory(), "Fault codes " + stamp + ".tsv"));
      fc.setFileFilter(new Sw.filechooser.FileNameExtensionFilter("Tab-separated text (*.tsv)", "tsv"));
      if (fc.showSaveDialog(root) !== Sw.JFileChooser.APPROVE_OPTION) return;
      var out = fc.getSelectedFile();
      if (!/\.tsv$/i.test(String(out.getName()))) out = new File(out.getPath() + ".tsv");
      try {
        writeReport(out);
        S.note = "Saved to " + out; S.noteLevel = null;
      } catch (e) { fail("Couldn't save: " + e); }
      showSummary();
    });
    function writeReport(out) {
      function clean(s) { return s === null || s === undefined ? "" : String(s).replace(/[\t\r\n]+/g, " "); }
      var L = ["# ECUX fault codes, read " + new java.text.SimpleDateFormat("yyyy-MM-dd HH:mm").format(S.read) + " from " + S.url,
               ["module", "address", "code", "status", "status_byte", "came_back", "description"].join("\t")];
      S.modules.forEach(function (m) {
        if (m.error) { L.push([clean(m.name), "0x" + hex2(m.addr), "", "no answer", "", "", clean(m.error)].join("\t")); return; }
        if (!m.faults.length) { L.push([clean(m.name), "0x" + hex2(m.addr), "", "no faults", "", "", ""].join("\t")); return; }
        m.faults.forEach(function (f) {
          L.push([clean(m.name), "0x" + hex2(m.addr), f.code, WORD[levelOf(f.status)], "0x" + hex2(f.status),
                  f.back ? "yes" : "", clean(f.text)].join("\t"));
        });
      });
      var w = new java.io.OutputStreamWriter(new java.io.FileOutputStream(out), "UTF-8");
      try { w.write("﻿" + L.join("\r\n") + "\r\n"); } finally { w.close(); }
    }

    bSave.setEnabled(false);
    showSummary();
    try { D.textFor(0, "000000"); } catch (e) {}       // load the fault texts now, not on the first read
    current = { take: take, root: root };
    return root;
  }

  var current = null;
  return {
    build: build,
    // for esys/test_ecux_dtc.js: fill the last page built with results as dtc.readAll gives them
    show: function (results, names, url, before) { current.take(results, names || {}, url || "tcp://169.254.0.8:6801", before || null); }
  };
});
