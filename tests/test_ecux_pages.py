"""ECUX's Settings groups and the Backup Editor's look (ocm/ecux_settings.py, ocm/ecux_bc.py)."""
import os
import sys
import tkinter as tk
import tkinter.ttk  # noqa: F401
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "ocm"))
sys.path.insert(0, ROOT)


class SettingsGroups(unittest.TestCase):
    def test_every_field_in_exactly_one_group(self):
        import openlauncher
        import ecux_settings
        grouped = [k for _, _, keys in ecux_settings.GROUPS for k in keys]
        self.assertEqual(sorted(grouped), sorted(k for k, *_ in openlauncher.FIELDS))


    def test_shorter_help_only_for_real_fields(self):
        import openlauncher
        import ecux_settings
        self.assertLessEqual(set(ecux_settings.HELP), {k for k, *_ in openlauncher.FIELDS})


class Shell(unittest.TestCase):
    def test_nav_icons_for_every_page(self):
        import openlauncher
        for key in openlauncher.PAGES:
            for state in ("off", "on"):
                self.assertTrue(os.path.exists(os.path.join(ROOT, "assets", f"nav-{key}-{state}.png")), (key, state))


class BackupEditorLook(unittest.TestCase):
    def test_restyled_editor(self):
        import bc_gui
        try:
            app = bc_gui.App()
        except tk.TclError as e:          # no display
            self.skipTest(str(e))
        try:
            app.withdraw()
            self.assertIn("ECUX", app.title())
            self.assertEqual(app.tb.heading("ecu")["text"], "ECU")
            self.assertEqual(app.tp.heading("label")["text"], "Meaning")
            write = [w for w in app.nametowidget(app.pan.panes()[2]).winfo_children()
                     if isinstance(w, tk.ttk.Button) and str(w.cget("text")) == "Write new backup"]
            self.assertEqual(str(write[0].cget("style")), "BgAccent.TButton")
            app.say("staged", "ok")
            self.assertEqual(str(app.stage_lbl.cget("foreground")), __import__("ui_theme").C["ok"])
        finally:
            app.destroy()


if __name__ == "__main__":
    unittest.main()
