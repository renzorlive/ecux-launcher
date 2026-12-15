// Headless check of ECUX's fault code page (esys/ecux_dtc.js): builds it with E-Sys's FlatLaf themes, fills it with
// sample results (as dtc.readAll returns them; fault texts from data\dtc\) and saves a picture of it, light and dark.
// No car and no E-Sys window are needed.
//   python ocm\esys.py run esys\test_ecux_dtc.js <output folder>
var File = java.io.File, System = java.lang.System, err = System.err;
var here = new File(String(__DIR__)), outDir = new File(String(arguments[0]));
outDir.mkdirs();
System.setProperty("ocm.agent", new File(here, "agent.js").getAbsolutePath());
System.setProperty("ocm.log", new File(outDir, "test_ecux_dtc.log").getAbsolutePath());
function log(m) { err.println("NOTE " + m); }

var dtc = load(new File(here, "dtc.js").getPath())({ log: log, cls: function () { return null; },
                                                     dataDir: new File(here.getParentFile(), "data") });
function fault(addr, code, status) {
  var t = dtc.textFor(addr, code);
  return { code: code, status: status, state: dtc.statusText(status), text: t.text, others: t.others };
}
var results = [
  { addr: 0x01, faults: [fault(0x01, "0093A8", 0x09), fault(0x01, "0093A9", 0x08)] },
  { addr: 0x12, faults: [fault(0x12, "000001", 0x2C)] },
  { addr: 0x40, faults: [fault(0x40, "000002", 0x89)] },
  { addr: 0x63, faults: [] }, { addr: 0x10, faults: [] }, { addr: 0x30, faults: [] }, { addr: 0x60, faults: [] },
  { addr: 0x29, error: "no answer" }
];

var UIManager = javax.swing.UIManager, ok = true;
["com.formdev.flatlaf.themes.FlatMacLightLaf", "com.formdev.flatlaf.themes.FlatMacDarkLaf"].forEach(function (laf, i) {
  var name = i ? "dark" : "light";
  javax.swing.SwingUtilities.invokeAndWait(function () {
    try {
      UIManager.setLookAndFeel(laf);
      var tools = load(new File(here, "ecux_tools.js").getPath())({ log: log, dark: function () { return i === 1; } });
      var root = tools.dtcView(dtc);
      var frame = new javax.swing.JFrame();
      frame.setUndecorated(true);
      frame.setContentPane(root);
      frame.setSize(1500, 760);
      frame.addNotify();
      frame.validate();
      function shot(tag) {
        frame.validate();
        var img = new java.awt.image.BufferedImage(1500, 760, java.awt.image.BufferedImage.TYPE_INT_RGB);
        var g = img.createGraphics();
        root.paint(g);
        g.dispose();
        var f = new File(outDir, "ecux_dtc_" + name + "_" + tag + ".png");
        javax.imageio.ImageIO.write(img, "png", f);
        err.println("OK " + f);
      }
      shot("empty");
      var inst = tools.dtcPage ? tools.dtcPage() : null;   // the page dtcView built
      if (inst) {
        inst.show(results, { 0x01: "ACSM", 0x12: "DME", 0x40: "BDC", 0x63: "HU_MGU", 0x10: "ZGW", 0x30: "EPS", 0x60: "KOMBI" },
                  "tcp://169.254.0.8:6801", { "1|0093A8": true });
        shot("read");
      } else { err.println("ERR no page instance"); ok = false; }
      frame.dispose();
    } catch (e) {
      err.println("ERR " + name + ": " + e);
      if (e instanceof java.lang.Throwable) e.printStackTrace();
      ok = false;
    }
  });
});
System.exit(ok ? 0 : 1);
