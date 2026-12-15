// ECUX look for the tools section in E-Sys (esys/tools.js): ECUX's own file, not OpenCAFDMap's.
//
// tools.js loads this when it is next to it and asks it, through a few one-line hooks, for:
//   barName      the section's name in E-Sys's navigation bar ("ECUX")
//   sectionBg    the section's background: E-Sys's panel colour under the Modern look, E-Sys's grey otherwise
//   entry/mark   each tool as a line icon over its name (the same name as its page), in one style with the launcher's sidebar; hover and the open
//                tool as a rounded highlight instead of E-Sys's lowered bevel
//   view         a tool's page: a title and one line on what it does instead of the framed "(Open CAFD Map)" caption,
//                the controls in a rounded frame, the main action in the accent colour, placeholders instead of
//                "Search" labels, a grey line in each empty table saying what fills it, fields at a readable width,
//                and status colours that stay readable in E-Sys's dark mode
// Only looks and labels change: the tools, their buttons and what they do stay OpenCAFDMap's. Any problem here leaves
// that part as tools.js draws it.
(function (h) {
  var Sw = javax.swing, Awt = java.awt, UIManager = Sw.UIManager, Color = Awt.Color;
  var log = h.log || function () {};

  function dark() {
    try {
      var laf = UIManager.getLookAndFeel();
      if (laf && typeof laf.isDark === "function") return !!laf.isDark();
    } catch (e) {}
    try { return !!(h.dark && h.dark()); } catch (e2) { return false; }
  }
  function ui(key, fallback) { return UIManager.getColor(key) || fallback; }
  function alpha(c, a) { return new Color(c.getRed(), c.getGreen(), c.getBlue(), a); }
  function accent() { return dark() ? new Color(0x60A5FA) : new Color(0x2F6FEB); }   // theme.js's accent, lighter on dark
  function text() { return ui("Label.foreground", dark() ? new Color(0xE0E0E0) : Color.BLACK); }
  // secondary text: the label colour 62% over the panel, about 6:1 on E-Sys's light and dark panels (the disabled
  // text colour E-Sys uses is about 2:1, too faint for anything meant to be read)
  function muted() {
    var f = text(), b = ui("Panel.background", dark() ? new Color(0x2B2D30) : new Color(0xF6F6F6)), k = 0.62;
    function mix(x, y) { return Math.round(x * k + y * (1 - k)) | 0; }
    // one packed int: Nashorn would pick Color(float, float, float) for three JavaScript numbers
    return new Color((mix(f.getRed(), b.getRed()) << 16) | (mix(f.getGreen(), b.getGreen()) << 8) | mix(f.getBlue(), b.getBlue()));
  }
  function line() { return ui("Component.borderColor", Color.LIGHT_GRAY); }
  function modern() {
    try { return String(UIManager.getLookAndFeel().getClass().getName()).indexOf("com.formdev.flatlaf.themes.FlatMac") === 0; }
    catch (e) { return false; }
  }

  // ------------------------------------------------------------------ icons: one line style, drawn at any scale
  // A 24-unit grid like the launcher's sidebar icons (assets/make_ecux_nav.py): round caps and joins, one colour.
  var Path = Awt.geom.Path2D.Double;
  var SHAPES = {
    compare: function (g, u) {                       // two pages side by side, the right one with a changed line
      g.draw(rr(2.5, 4, 8.5, 16, 2, u)); g.draw(rr(13, 4, 8.5, 16, 2, u));
      seg(g, u, 5, 9, 8.5, 9); seg(g, u, 5, 12.5, 8.5, 12.5); seg(g, u, 5, 16, 7.5, 16);
      seg(g, u, 15.5, 9, 19, 9); seg(g, u, 15.5, 16, 18, 16);
      g.fill(new Awt.geom.Ellipse2D.Double(16.2 * u, 11.3 * u, 2.4 * u, 2.4 * u));
    },
    cheat: function (g, u) {                         // a checklist
      for (var i = 0; i < 3; i++) {
        var y = 6.5 + i * 5.5, p = new Path();
        p.moveTo(3.5 * u, y * u); p.lineTo(5.3 * u, (y + 1.8) * u); p.lineTo(8.5 * u, (y - 1.6) * u);
        g.draw(p);
        seg(g, u, 11.5, y, 20.5, y);
      }
    },
    fahelper: function (g, u) {                      // a clipboard: the vehicle order and its options
      g.draw(rr(4.5, 4.5, 15, 17, 2.5, u));
      g.draw(rr(8.5, 2.5, 7, 4, 1.5, u));
      seg(g, u, 8, 11, 8.1, 11); seg(g, u, 11, 11, 16, 11);
      seg(g, u, 8, 14.5, 8.1, 14.5); seg(g, u, 11, 14.5, 16, 14.5);
      seg(g, u, 8, 18, 8.1, 18); seg(g, u, 11, 18, 14, 18);
    },
    dtc: function (g, u) {                           // a warning triangle
      var p = new Path();
      p.moveTo(12 * u, 3.5 * u); p.lineTo(21.5 * u, 20 * u); p.lineTo(2.5 * u, 20 * u); p.closePath();
      g.draw(p);
      seg(g, u, 12, 9.5, 12, 14);
      seg(g, u, 12, 17, 12, 17.05);
    }
  };
  function rr(x, y, w, h2, r, u) { return new Awt.geom.RoundRectangle2D.Double(x * u, y * u, w * u, h2 * u, 2 * r * u, 2 * r * u); }
  function seg(g, u, x1, y1, x2, y2) { g.draw(new Awt.geom.Line2D.Double(x1 * u, y1 * u, x2 * u, y2 * u)); }

  function icon(id, size, on) {
    var draw = SHAPES[id];
    if (!draw) return null;
    return new Sw.Icon({
      getIconWidth: function () { return size; },
      getIconHeight: function () { return size; },
      paintIcon: function (c, g0, x, y) {
        var g = g0.create();
        try {
          g.setRenderingHint(Awt.RenderingHints.KEY_ANTIALIASING, Awt.RenderingHints.VALUE_ANTIALIAS_ON);
          g.setRenderingHint(Awt.RenderingHints.KEY_STROKE_CONTROL, Awt.RenderingHints.VALUE_STROKE_PURE);
          g.translate(x, y);
          var u = size / 24;
          g.setColor(on ? accent() : text());
          g.setStroke(new Awt.BasicStroke(1.7 * u, Awt.BasicStroke.CAP_ROUND, Awt.BasicStroke.JOIN_ROUND));
          draw(g, u);
        } finally { g.dispose(); }
      }
    });
  }

  // ------------------------------------------------------------------ the section's entries
  var entries = [];   // { id, panel, button, label, on, hover }
  function entryOf(b) {
    for (var i = 0; i < entries.length; i++) if (entries[i].button === b) return entries[i];
    return null;
  }
  // the highlight is the entry's border: a border paints after the panel's background and before its children
  function pill(e) {
    return new Sw.border.Border({
      getBorderInsets: function () { return new Awt.Insets(7, 6, 7, 6); },
      isBorderOpaque: function () { return false; },
      paintBorder: function (c, g0, x, y, w, h2) {
        if (!e.on && !e.hover) return;
        var g = g0.create();
        try {
          g.setRenderingHint(Awt.RenderingHints.KEY_ANTIALIASING, Awt.RenderingHints.VALUE_ANTIALIAS_ON);
          g.setColor(e.on ? alpha(accent(), dark() ? 46 : 34) : alpha(text(), dark() ? 22 : 16));
          g.fill(new Awt.geom.RoundRectangle2D.Double(x + 6, y + 1, w - 12, h2 - 2, 14, 14));
        } finally { g.dispose(); }
      }
    });
  }
  function paintEntry(e) {
    e.button.setIcon(icon(e.id, 28, e.on));
    e.label.setForeground(e.on ? accent() : text());
    e.panel.repaint();
  }
  // the same name in the bar as on the tool's page
  var NAMES = { "DTC": "Fault codes", "Cheat Sheet": "Cheat sheets" };
  function entry(id, panel, button, label) {
    if (!SHAPES[id]) return;
    if (NAMES[String(label.getText())]) label.setText(NAMES[String(label.getText())]);
    var e = { id: id, panel: panel, button: button, label: label, on: false, hover: false };
    entries.push(e);
    panel.setBorder(pill(e));
    panel.setMaximumSize(new Awt.Dimension(java.lang.Integer.MAX_VALUE, panel.getPreferredSize().height));
    button.setContentAreaFilled(false);
    button.setBorderPainted(false);
    button.setBorder(Sw.BorderFactory.createEmptyBorder(2, 0, 0, 0));
    label.setBorder(Sw.BorderFactory.createEmptyBorder(1, 4, 0, 4));
    var hand = Awt.Cursor.getPredefinedCursor(Awt.Cursor.HAND_CURSOR);
    var hover = new Awt.event.MouseAdapter({
      mouseEntered: function () { e.hover = true; panel.repaint(); },
      mouseExited: function () { e.hover = panel.getMousePosition(true) !== null; panel.repaint(); },
      mouseClicked: function (ev) { if (ev.getSource() !== button) button.doClick(0); }
    });
    [panel, button, label].forEach(function (c) { c.addMouseListener(hover); c.setCursor(hand); });
    paintEntry(e);
    panel.setMaximumSize(new Awt.Dimension(java.lang.Integer.MAX_VALUE, panel.getPreferredSize().height));
  }
  function mark(button, on) {
    var e = entryOf(button);
    if (!e) return false;
    e.on = !!on;
    paintEntry(e);
    return true;
  }

  // ------------------------------------------------------------------ a tool's page
  // ------------------------------------------------------------------ helpers for the pages
  function of(root, type, txt) {
    return all(root).filter(function (c) { return c instanceof type && (txt === undefined || String(c.getText()) === txt); });
  }
  function width(c, w) {
    if (!c) return;
    var d = c.getPreferredSize();
    c.setPreferredSize(new Awt.Dimension(w, d.height));
  }
  function regrid(c, fn) {
    var lay = c && c.getParent() ? c.getParent().getLayout() : null;
    if (!(lay instanceof Awt.GridBagLayout)) return;
    var k = lay.getConstraints(c);
    fn(k);
    lay.setConstraints(c, k);
  }
  // a short grey line in an empty table (or results pane) that says what fills it: painted by the component's border
  // (after its background, before any child), so the tool's own table and model stay as they are
  function hint(c, message, empty) {
    var inner = c.getBorder();
    if (c instanceof Sw.JTable) c.setFillsViewportHeight(true);
    c.setBorder(new Sw.border.Border({
      getBorderInsets: function (x) { return inner ? inner.getBorderInsets(x) : new Awt.Insets(0, 0, 0, 0); },
      isBorderOpaque: function () { return false; },
      paintBorder: function (x, g0, bx, by, w, h2) {
        if (inner) inner.paintBorder(x, g0, bx, by, w, h2);
        if (!empty()) return;
        var msg = message();
        if (!msg) return;
        var g = g0.create();
        try {
          var dh = Awt.Toolkit.getDefaultToolkit().getDesktopProperty("awt.font.desktophints");
          if (dh) g.addRenderingHints(dh);
          g.setFont(x.getFont());
          g.setColor(muted());
          var fm = g.getFontMetrics(), vr = x.getVisibleRect();
          g.drawString(msg, vr.x + 12, vr.y + 36 + fm.getAscent());
        } finally { g.dispose(); }
      }
    }));
  }
  function noRows(t) { return function () { return t.getRowCount() === 0; }; }
  function typed(f) { return f && String(f.getText() || "").trim() !== ""; }
  // the tool's buttons that wait for something: say what, while they're off
  function needs(b, why) {
    if (!b) return;
    var own = b.getToolTipText();
    if (own && /^Apply is off/.test(String(own))) return;     // off for the E-Sys version: that reason stays
    function show() { b.setToolTipText(b.isEnabled() ? own : why); }
    b.addPropertyChangeListener("enabled", new java.beans.PropertyChangeListener({ propertyChange: show }));
    show();
  }
  var SEMIBOLD = { "NCD 1": 1, "NCD 2": 1, "Options (SALAPA)": 1, "HO-words": 1, "E-words": 1 };

  // ------------------------------------------------------------------ a tool's page
  // Each tool's captioned panel: its title, one line on what it does, and what the page needs beyond the common look.
  var HEADS = {
    "Compare Net Coding Data (Open CAFD Map)": {
      title: "Compare NCD", sub: "Two coding files side by side, with names. What differs is marked.", left: true, action: "Compare",
      prep: function (panel, pg) {
        of(panel, Sw.JTextField).forEach(function (f) {
          width(f, 560);
          f.putClientProperty("JTextField.placeholderText", "An .ncd file: Browse, or paste its path");
        });
        // Compare moves up into the band: Differences only takes its place, above Clear
        var go = of(panel, Sw.JButton, "Compare")[0], only = of(panel, Sw.JCheckBox, "Differences only")[0], gx = -1;
        regrid(go, function (k) { gx = k.gridx; });
        if (gx >= 0) regrid(only, function (k) { k.gridx = gx; });
        var saved = of(panel, Sw.JButton, "Save diff")[0];
        var done = function () { return saved && saved.isEnabled(); };
        var tables = of(pg, Sw.JTable);
        if (tables[0]) hint(tables[0], function () { return done() ? "No differences" : "Pick two NCD files, then Compare."; }, noRows(tables[0]));
        if (tables[1]) hint(tables[1], function () { return done() ? "No differences" : ""; }, noRows(tables[1]));
      }
    },
    "Cheat sheets (Open CAFD Map)": {
      title: "Cheat sheets", sub: "Checked against the CAFD open on the left.",
      prep: function (panel, pg) {
        var info = of(panel, Sw.JLabel)[0], tables = of(pg, Sw.JTable);
        var noCafd = function () { return !info || String(info.getText()).indexOf("Load an NCD") === 0; };
        if (tables[0]) hint(tables[0], function () {
          return noCafd() ? "Load an NCD in the FDL editor on the left." : "No cheat sheet entries match.";
        }, noRows(tables[0]));
        if (tables[1]) hint(tables[1], function () { return noCafd() ? "" : "Pick an entry above to see its steps."; },
                            noRows(tables[1]));
      }
    },
    "FA / VO Helper (Open CAFD Map)": {
      title: "FA Helper", sub: "Edit the vehicle order. Options are checked against the type key and your psdzdata.", left: true,
      action: "Read from E-Sys",
      prep: function (panel, pg) {
        of(panel, Sw.JComboBox).filter(function (b) { return b.isEditable(); }).forEach(function (b) { width(b, 420); });
        var save = of(pg, Sw.JButton, "Save FA as...")[0];
        var loaded = function () { return save && save.isEnabled(); };
        of(pg, Sw.JTable).forEach(function (t, i) {
          var sp = Sw.SwingUtilities.getAncestorOfClass(Sw.JScrollPane.class, t);
          var search = sp && sp.getParent() ? of(sp.getParent(), Sw.JTextField)[0] : null;
          hint(t, function () {
            if (typed(search)) return "Nothing matches the search";
            if (loaded()) return "None";
            return i === 0 ? "Read the FA from E-Sys, or open an FA file." : "No FA yet";
          }, noRows(t));
        });
        of(pg, Sw.JEditorPane).forEach(function (e) {
          hint(e, function () { return loaded() ? "" : "Checks of the FA show up here once you read or open one."; }, function () {
            try { return String(e.getDocument().getText(0, e.getDocument().getLength())).trim() === ""; } catch (x) { return false; }
          });
        });
        ["Check CAFDs (PsdZ)", "Apply to E-Sys FA", "Save FA as...", "Revert"].forEach(function (n) {
          needs(of(pg, Sw.JButton, n)[0], "Read the FA from E-Sys or open an FA file first");
        });
      }
    },
    "DTC": {
      title: "Fault codes", sub: "Read the car's faults, and clear them after coding.", left: true, action: "Read faults",
      prep: function (panel, pg) {
        of(panel, Sw.JTextField).forEach(function (f) { width(f, 260); });
        of(pg, Sw.JTable).forEach(function (t) { hint(t, function () { return "Each module and its faults show up here after Read faults."; }, noRows(t)); });
      }
    }
  };
  var PRIMARY = { "Compare": 1, "Read faults": 1, "Read from E-Sys": 1, "Apply": 1 };
  var DANGER = { "Clear all faults...": 1 };

  function all(root) {
    var out = [];
    (function walk(c) {
      out.push(c);
      if (c instanceof Awt.Container) {
        var kids = c.getComponents();
        for (var i = 0; i < kids.length; i++) walk(kids[i]);
      }
    })(root);
    return out;
  }

  // ECUX's navy (the launcher's cards, ocm/brand.py THEME): the one strong element on a tool's page, so the page reads
  // as ECUX's next to E-Sys's grey modules. Everything under it stays quiet.
  var NAVY = 0x111827, NAVY_TEXT = 0xE8EDF5, NAVY_MUTED = 0x9AA7BA, RADIUS = 12;

  // a rounded navy plate, painted by the band's border (before its children): no panel subclass needed
  function plate() {
    return new Sw.border.Border({
      getBorderInsets: function () { return new Awt.Insets(12, 16, 12, 12); },
      isBorderOpaque: function () { return false; },
      paintBorder: function (c, g0, x, y, w, h2) {
        var g = g0.create();
        try {
          g.setRenderingHint(Awt.RenderingHints.KEY_ANTIALIASING, Awt.RenderingHints.VALUE_ANTIALIAS_ON);
          g.setColor(new Color(NAVY));
          g.fill(new Awt.geom.RoundRectangle2D.Double(x, y, w, h2, RADIUS, RADIUS));
        } finally { g.dispose(); }
      }
    });
  }

  // The navy band: title, one line under it, and the page's actions on the right (the main one last).
  // Returns {panel, title, sub} so a page can change the line under the title.
  function makeBand(titleText, subText, actions) {
    var band = new Sw.JPanel(new Awt.BorderLayout(16, 0));
    band.setOpaque(false);
    band.setBorder(plate());
    var title = new Sw.JLabel(titleText);
    title.putClientProperty("FlatLaf.styleClass", "h2");
    title.setForeground(new Color(NAVY_TEXT));
    var sub = new Sw.JLabel(subText);
    sub.setForeground(new Color(NAVY_MUTED));
    var words = new Sw.JPanel(new Awt.BorderLayout(0, 3));
    words.setOpaque(false);
    words.add(title, Awt.BorderLayout.NORTH);
    words.add(sub, Awt.BorderLayout.CENTER);
    band.add(words, Awt.BorderLayout.CENTER);
    if (actions && actions.length) {
      var slot = new Sw.JPanel(new Awt.GridBagLayout());   // centred vertically in the band
      slot.setOpaque(false);
      actions.forEach(function (b, i) {
        var k = new Awt.GridBagConstraints();
        k.gridx = i; k.insets = new Awt.Insets(0, i ? 8 : 0, 0, 0);
        slot.add(b, k);
      });
      band.add(slot, Awt.BorderLayout.EAST);
    }
    return { panel: band, title: title, sub: sub };
  }
  // secondary buttons on the navy band: quiet, light on dark
  function onNavy(b, isDanger) {
    styled(b, isDanger
      ? "background: #1F2937; foreground: #FCA5A5; hoverBackground: #3A1F24; pressedBackground: #4A242B; borderColor: #5C2B31; focusedBorderColor: #9DBBF7"
      : "background: #1F2937; foreground: #E8EDF5; hoverBackground: #2A3649; pressedBackground: #334155; borderColor: #334155; focusedBorderColor: #9DBBF7");
    // off (e.g. Save report before a read): dimmed on the navy, not E-Sys's light disabled button
    styled(b, String(b.getClientProperty("FlatLaf.style")) + "; disabledBackground: #182030; disabledText: #5B6779; disabledBorderColor: #243044");
    b.setBackground(new Color(0x1F2937));
    b.setForeground(new Color(isDanger ? 0xFCA5A5 : 0xE8EDF5));
  }

  // Page layout:  [ navy band: title, one line          main action ]
  //                 controls (left-aligned, a hairline under them)
  //                 the tool's tables
  function header(panel, t) {
    var parent = panel.getParent();
    if (!parent) return;
    // where the panel sits in its page, read before it moves
    var lay = parent.getLayout();
    var where = lay instanceof Awt.BorderLayout ? lay.getConstraints(panel) : null;
    var at = java.util.Arrays.asList(parent.getComponents()).indexOf(panel);
    var go = t.action ? of(panel, Sw.JButton, t.action)[0] : null;
    parent.remove(panel);

    if (go) go.getParent().remove(go);           // the page's main action, always in the same place: the band
    var band = makeBand(t.title, t.sub, go ? [go] : []).panel;

    // the controls on the page itself, no frame: a hairline separates them from the results
    var strip = panel;
    if (t.left) {
      strip = new Sw.JPanel(new Awt.BorderLayout());
      strip.setOpaque(false);
      strip.add(panel, Awt.BorderLayout.WEST);   // at their own width: fields stay readable, buttons beside them
    }
    panel.setBorder(null);
    strip.setBorder(Sw.BorderFactory.createCompoundBorder(Sw.BorderFactory.createMatteBorder(0, 0, 1, 0, line()),
                                                          Sw.BorderFactory.createEmptyBorder(8, 0, 8, 0)));
    var box = new Sw.JPanel(new Awt.BorderLayout(0, 4));
    box.setOpaque(false);
    box.add(band, Awt.BorderLayout.NORTH);
    box.add(strip, Awt.BorderLayout.CENTER);
    if (where !== null) parent.add(box, where); else parent.add(box, at);
    // the page's own 4 px edge: roomier, like the launcher's pages
    var pb = parent.getBorder();
    if (pb instanceof Sw.border.EmptyBorder && pb.getBorderInsets().top <= 4)
      parent.setBorder(Sw.BorderFactory.createEmptyBorder(12, 14, 12, 14));
  }

  // status colours of the tools' tables: OpenCAFDMap's are dark shades for a light table; on dark, lighter ones
  var ON_DARK = {};
  ON_DARK[0xB42318] = 0xF87171;   // red: faults, conflicts, differences
  ON_DARK[0xB55A00] = 0xFBBF24;   // amber: stored, warnings, partly
  ON_DARK[0x0B7A3E] = 0x34D399;   // green: no faults, compatible
  ON_DARK[0x2A5DA8] = 0x60A5FA;   // blue: already set
  ON_DARK[0xFDE2E0] = 0x46222A;   // the background of a differing row (Compare NCD)
  function recolour(c) {
    if (!dark() || !c) return c;
    var fg = c.getForeground(), bg = c.getBackground(), k;
    if (fg && (k = ON_DARK[fg.getRGB() & 0xFFFFFF]) !== undefined) c.setForeground(new Color(k));
    if (bg && (k = ON_DARK[bg.getRGB() & 0xFFFFFF]) !== undefined) c.setBackground(new Color(k));
    if (fg && (fg.getRGB() & 0xFFFFFF) === 0x808088) c.setForeground(muted());
    return c;
  }
  function wrapRenderers(t) {
    if (t.getClientProperty("ecux.renderers")) return;
    t.putClientProperty("ecux.renderers", true);
    function wrap(r) {
      if (!r || r instanceof Sw.table.DefaultTableCellRenderer) return null;   // only the tools' own renderers
      return new Sw.table.TableCellRenderer({
        getTableCellRendererComponent: function (tb, v, sel, foc, row, col) {
          var c = r.getTableCellRendererComponent(tb, v, sel, foc, row, col);
          return sel ? c : recolour(c);
        }
      });
    }
    [java.lang.Object.class, java.lang.String.class].forEach(function (k) {
      var w = wrap(t.getDefaultRenderer(k));
      if (w) t.setDefaultRenderer(k, w);
    });
  }

  // Buttons by role. Colours are given to FlatLaf as a style with fixed values: colours read from the theme are
  // UIResources, which FlatLaf treats as "not set" on a button (that drew black text on the blue).
  function styled(b, css) {
    try { b.putClientProperty("FlatLaf.style", css); } catch (e) { log("ECUX look: button style: " + e); }
  }
  function primary(b) {
    b.setBackground(new Color(0x2F6FEB));       // plain colours first, in case this FlatLaf refuses the style
    b.setForeground(new Color(0xFFFFFF));
    styled(b, "background: #2F6FEB; foreground: #FFFFFF; hoverBackground: #4A82F0; pressedBackground: #2458C4;" +
              " focusedBackground: #2F6FEB; borderColor: #2F6FEB; focusedBorderColor: #9DBBF7; font: bold");
    var d = b.getPreferredSize();
    b.setPreferredSize(new Awt.Dimension(Math.max(d.width + 24, 112) | 0, Math.max(d.height, 30) | 0));
  }
  function danger(b) {
    styled(b, dark()
      ? "foreground: #F87171; background: #00000000; hoverBackground: #3A1F24; pressedBackground: #4A242B; borderColor: #5C2B31"
      : "foreground: #B42318; background: #00000000; hoverBackground: #FDECEA; pressedBackground: #FAD7D2; borderColor: #EFC2BC");
  }

  // Only inside a tool's own page (the panel holding its captioned controls): the Cheat Sheet's page sits beside
  // E-Sys's FDL Editor, whose buttons and fields stay E-Sys's.
  function page(root) {
    all(root).forEach(function (c) {
      if (!(c instanceof Sw.JComponent)) return;
      if (c instanceof Sw.JTable) {
        wrapRenderers(c);
        var hr = c.getTableHeader() ? c.getTableHeader().getDefaultRenderer() : null;
        if (hr instanceof Sw.JLabel) hr.setHorizontalAlignment(Sw.SwingConstants.LEADING);   // headers line up with the cells
      }
      if (c instanceof Sw.JLabel && SEMIBOLD[String(c.getText())]) c.putClientProperty("FlatLaf.styleClass", "semibold");
      if (c instanceof Sw.JButton) {
        var txt = String(c.getText() || "");
        if (PRIMARY[txt]) primary(c);
        else if (DANGER[txt]) danger(c);
        else if (txt === "...") c.setText("Browse");
      }
      // a "Search" label next to its field: the field says it instead
      if (c instanceof Sw.JLabel && /^Search:?$/.test(String(c.getText()))) {
        var p = c.getParent(), fields = p ? Java.from(p.getComponents()).filter(function (x) { return x instanceof Sw.JTextField; }) : [];
        if (fields.length === 1) {
          fields[0].putClientProperty("JTextField.placeholderText", "Search");
          fields[0].putClientProperty("JTextField.showClearButton", true);
          c.setVisible(false);
        }
      }
    });
  }

  function view(root) {
    if (!root || !(root instanceof Sw.JComponent) || root.getClientProperty("ecux.page")) return;
    root.putClientProperty("ecux.page", true);
    try {
      all(root).filter(function (c) {
        var b = c instanceof Sw.JComponent ? c.getBorder() : null;
        return b instanceof Sw.border.TitledBorder && HEADS[String(b.getTitle())];
      }).forEach(function (c) {
        var pg = c.getParent(), t = HEADS[String(c.getBorder().getTitle())];
        try { if (t.prep) t.prep(c, pg); } catch (eP) { log("ECUX look: " + t.title + " page: " + eP); }
        header(c, t);
        if (pg) { page(pg); pg.revalidate(); pg.repaint(); }
      });
    } catch (e) {
      log("ECUX look for a tool page stopped: " + e);
    }
  }

  var ecuxDtc = null;
  // what ECUX's own pages share with this file's look
  var helpers = {
    dark: dark, text: text, muted: muted, line: line, accent: accent, makeBand: makeBand, primary: primary,
    onNavy: onNavy, danger: danger, hint: hint, wrapRenderers: wrapRenderers
  };

  return {
    barName: "ECUX",
    sectionBg: function (esysGrey) { return modern() ? ui("Panel.background", esysGrey) : esysGrey; },
    entry: function (id, panel, button, label) {
      try { entry(id, panel, button, label); } catch (e) { log("ECUX look for the tool '" + id + "' stopped: " + e); }
    },
    mark: function (button, on) { try { return mark(button, on); } catch (e) { return false; } },
    view: view,
    // ECUX's own fault code page (esys/ecux_dtc.js), on DTC's reading and clearing (esys/dtc.js)
    dtcView: function (dtc) {
      try {
        if (!ecuxDtc) {
          var f = new java.io.File(new java.io.File(String(java.lang.System.getProperty("ocm.agent"))).getParentFile(), "ecux_dtc.js");
          ecuxDtc = load(f.getPath())({ log: log, dtc: dtc, ui: helpers });
        }
        return ecuxDtc.build();
      } catch (e) {
        log("ECUX fault code page not built, DTC's own page instead: " + e);
        return dtc.build();
      }
    },
    helpers: function () { return helpers; },
    dtcPage: function () { return ecuxDtc; }          // for esys/test_ecux_dtc.js
  };
});
