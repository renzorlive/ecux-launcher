// ECUX theme for E-Sys (Launch options > Modern look). Loaded by bootstrap.js before E-Sys starts.
//
// E-Sys 25 and 26 already draw their window with FlatLaf (lib\3rd-party\flatlaf-*.jar): Framework.initLookAndFeel
// installs FlatLightLaf, or FlatDarkLaf when E-Sys's own dark mode is on. This swaps in the newer themes FlatLaf
// ships in the same jar (FlatMacLightLaf / FlatMacDarkLaf), keeps E-Sys's light/dark choice, and adds ECUX's
// defaults: accent colour, rounded controls, thin scroll bars, roomier trees and tables, and restyles the parts E-Sys
// draws itself (etched buttons, grey frames, grey navigation bar). Nothing is written anywhere; an E-Sys started any other way looks as it always does. Any problem leaves E-Sys's own look.
(function () {
  var System = java.lang.System;
  var UIManager = javax.swing.UIManager;

  function note(msg) {
    try {
      var w = new java.io.FileWriter(String(System.getProperty("ocm.log")), true);
      w.write("[" + new java.text.SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS").format(new java.util.Date()) + "] " + msg + "\r\n");
      w.close();
    } catch (e) {}
  }

  var FlatLaf, Light, Dark;
  try {
    FlatLaf = Java.type("com.formdev.flatlaf.FlatLaf");
    Light = Java.type("com.formdev.flatlaf.themes.FlatMacLightLaf");
    Dark = Java.type("com.formdev.flatlaf.themes.FlatMacDarkLaf");
  } catch (e) {
    note("Modern look: this E-Sys has no FlatLaf themes (" + e + "), keeping its own look");
    return;
  }

  var extra = new java.util.HashMap();
  function put(k, v) { extra.put(k, v); }
  put("@accentColor", "#2F6FEB");
  // shapes
  put("Component.arc", "8");
  put("Button.margin", "2,8,2,8");             // E-Sys sizes its buttons for narrower margins: no cut-off labels
  put("Button.arc", "10");
  put("TextComponent.arc", "8");
  put("CheckBox.arc", "5");
  put("ProgressBar.arc", "8");
  put("Component.focusWidth", "1");
  put("Component.innerFocusWidth", "0");
  // scroll bars: thin, rounded, no arrow buttons
  put("ScrollBar.width", "11");
  put("ScrollBar.thumbArc", "999");
  put("ScrollBar.thumbInsets", "2,2,2,2");
  put("ScrollBar.trackArc", "999");
  put("ScrollBar.showButtons", "false");
  // trees and tables (FA, SVT, CAFD, FDL): roomier rows, selection as a rounded highlight
  put("Tree.rowHeight", "22");
  put("Tree.selectionArc", "6");
  put("Tree.selectionInsets", "0,2,0,2");
  put("Tree.showDefaultIcons", "true");
  put("Table.rowHeight", "24");
  put("Table.showHorizontalLines", "true");
  put("Table.showVerticalLines", "false");
  put("Table.intercellSpacing", "0,1");
  put("Table.selectionArc", "6");
  put("Table.selectionInsets", "0,2,0,2");
  put("List.selectionArc", "6");
  put("List.selectionInsets", "0,2,0,2");
  put("TableHeader.height", "26");
  put("TableHeader.separatorColor", "$TableHeader.background");
  // tabs, menus, title bar
  put("TabbedPane.tabHeight", "30");
  put("TabbedPane.tabArc", "8");
  put("TabbedPane.tabSelectionArc", "8");
  put("TabbedPane.showTabSeparators", "false");
  put("MenuItem.selectionArc", "6");
  put("MenuItem.selectionInsets", "0,4,0,4");
  put("PopupMenu.borderCornerRadius", "8");
  put("Popup.borderCornerRadius", "8");
  put("TitlePane.unifiedBackground", "true");
  put("SplitPaneDivider.style", "plain");

  var swapping = false;
  function modernize(old) {
    var dark = old instanceof Java.type("com.formdev.flatlaf.FlatDarkLaf") || (old && old.isDark && old.isDark());
    swapping = true;
    try {
      FlatLaf.setGlobalExtraDefaults(extra);
      UIManager.setLookAndFeel(dark ? new Dark() : new Light());
      if (FlatLaf.updateUI) FlatLaf.updateUI();
      note("Modern look: " + (dark ? "dark" : "light") + " (" + old.getClass().getSimpleName() + " -> "
           + (dark ? "FlatMacDarkLaf" : "FlatMacLightLaf") + ")");
    } catch (e) {
      note("Modern look: couldn't apply (" + e + "), keeping E-Sys's look");
      try { FlatLaf.setGlobalExtraDefaults(null); UIManager.setLookAndFeel(old); } catch (e2) {}
    } finally {
      swapping = false;
    }
  }

  // E-Sys draws some parts itself, past the theme: etched buttons in the navigation bar, grey 1-pixel frames around
  // its panels, a grey navigation background, etched tool and status bars. Restyle those as they appear (windows
  // opening, panels added), debounced to one pass per burst. Only those exact styles are replaced, so a pass over an
  // already restyled window changes nothing.
  var Border = javax.swing.BorderFactory, AbstractButton = javax.swing.AbstractButton;
  var Etched = javax.swing.border.EtchedBorder, Titled = javax.swing.border.TitledBorder;
  var FlatLineBorder = Java.type("com.formdev.flatlaf.ui.FlatLineBorder");
  var NAV_GREY = 0xa0a0a3, FRAME_GREY = 0x808080;
  function lineColor() { return UIManager.getColor("Component.borderColor") || java.awt.Color.LIGHT_GRAY; }
  function rgb(c) { return c ? (c.getRGB() & 0xffffff) : -1; }
  function greyLine(b) {
    if (!b) return false;
    var n = String(b.getClass().getSimpleName());
    if (n.indexOf("LineBorder") < 0 || n === "FlatLineBorder") return false;
    try { return rgb(b.getLineColor()) === FRAME_GREY; } catch (e) { return false; }
  }
  function frame(c, b) {
    var i = b.getBorderInsets(c);
    return new FlatLineBorder(new java.awt.Insets(Math.max(i.top, 2), Math.max(i.left, 2), Math.max(i.bottom, 2),
                                                  Math.max(i.right, 2)), lineColor(), 1, 10);
  }
  function restyle(c) {
    if (c instanceof javax.swing.JComponent) {
      var b = c.getBorder(), cn = String(c.getClass().getName());
      if (cn.indexOf("com.formdev.flatlaf.") !== 0) {
        if (b instanceof Etched) {
          if (c instanceof AbstractButton) {
            c.setBorder(UIManager.getBorder("Button.border"));
            c.putClientProperty("FlatLaf.style", "arc: 10");
          } else if (cn.indexOf("StatusBar") >= 0) {
            c.setBorder(Border.createCompoundBorder(Border.createMatteBorder(1, 0, 0, 0, lineColor()), Border.createEmptyBorder(2, 4, 2, 4)));
          } else {
            c.setBorder(Border.createCompoundBorder(Border.createMatteBorder(0, 0, 1, 0, lineColor()), Border.createEmptyBorder(2, 4, 2, 4)));
          }
        } else if (greyLine(b)) {
          var n = String(b.getClass().getSimpleName()), ins = b.getBorderInsets(c);
          c.setBorder(n.indexOf("UnderLine") >= 0
            ? Border.createCompoundBorder(Border.createMatteBorder(0, 0, 1, 0, lineColor()),
                                          Border.createEmptyBorder(ins.top, ins.left, Math.max(ins.bottom - 1, 0), ins.right))
            : frame(c, b));
        } else if (b instanceof Titled && (b.getBorder() instanceof Etched || greyLine(b.getBorder()))) {
          b.setBorder(new FlatLineBorder(new java.awt.Insets(4, 4, 4, 4), lineColor(), 1, 10));
          c.repaint();
        }
      }
      if (c instanceof javax.swing.JViewport && c.isBackgroundSet() && rgb(c.getBackground()) === NAV_GREY) {
        c.setBackground(UIManager.getColor("Panel.background"));
      }
    }
    if (c instanceof java.awt.Container) {
      var kids = c.getComponents();
      for (var k = 0; k < kids.length; k++) restyle(kids[k]);
    }
  }
  var pass = new javax.swing.Timer(250, function () {
    try {
      Java.from(java.awt.Window.getWindows()).forEach(function (w) { if (w.isShowing()) restyle(w); });
    } catch (e) {
      note("Modern look: restyle stopped (" + e + ")");
      java.awt.Toolkit.getDefaultToolkit().removeAWTEventListener(listener);
    }
  });
  pass.setRepeats(false);
  var listener = new java.awt.event.AWTEventListener({
    eventDispatched: function (ev) {
      var id = ev.getID();
      if (id === java.awt.event.WindowEvent.WINDOW_OPENED || id === java.awt.event.ContainerEvent.COMPONENT_ADDED
          || id === java.awt.event.ComponentEvent.COMPONENT_SHOWN) pass.restart();
    }
  });
  java.awt.Toolkit.getDefaultToolkit().addAWTEventListener(listener,
    java.awt.AWTEvent.WINDOW_EVENT_MASK | java.awt.AWTEvent.CONTAINER_EVENT_MASK | java.awt.AWTEvent.COMPONENT_EVENT_MASK);

  // E-Sys installs its look in Framework.initLookAndFeel, and again when its dark mode is switched: follow it.
  UIManager.addPropertyChangeListener(new java.beans.PropertyChangeListener({
    propertyChange: function (ev) {
      if (swapping || String(ev.getPropertyName()) !== "lookAndFeel") return;
      var laf = ev.getNewValue();
      if (!laf || !(laf instanceof FlatLaf)) return;
      var cn = String(laf.getClass().getName());
      if (cn === "com.formdev.flatlaf.FlatLightLaf" || cn === "com.formdev.flatlaf.FlatDarkLaf") modernize(laf);
    }
  }));
})();
