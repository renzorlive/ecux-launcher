"""ECUX's launcher look (ocm/brand.py THEME over ocm/ui_theme.py): complete palette, rounded cards and buttons."""
import os
import sys
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ocm"))
import brand  # noqa: E402
import ui_theme as ui  # noqa: E402


class Palette(unittest.TestCase):
    def test_brand_sets_every_colour(self):
        self.assertEqual(set(ui.C) - set(brand.THEME), set())
        for k, v in brand.THEME.items():
            self.assertRegex(v, r"^#[0-9a-f]{6}$", k)

    def test_icon_files_exist(self):
        assets = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "assets")
        for ext in (".ico", ".png", "-40.png"):
            self.assertTrue(os.path.isfile(os.path.join(assets, brand.ICON + ext)), ext)


class Widgets(unittest.TestCase):
    def setUp(self):
        import tkinter as tk
        try:
            self.root = tk.Tk()
        except tk.TclError as e:
            self.skipTest(f"no display: {e}")
        self.root.withdraw()

    def tearDown(self):
        self.root.destroy()

    def test_rounded_card_takes_its_contents_height(self):
        from tkinter import ttk
        ui.apply(self.root)
        c = ui.card(self.root)
        ttk.Label(c, text="x\ny\nz").pack()
        c.outer.pack()
        import time
        end = time.time() + 1
        while time.time() < end:
            self.root.update()
            time.sleep(0.02)
        self.assertGreaterEqual(c.outer.winfo_reqheight(), c.winfo_reqheight())

    def test_rounded_image_corners_blend_into_background(self):
        img = ui._rounded(self.root, "#ffffff", "#000000", 6)
        self.assertEqual(img.get(0, 0), (0, 0, 0))                 # corner: background
        self.assertEqual(img.get(7, 7), (255, 255, 255))           # middle: fill


if __name__ == "__main__":
    unittest.main()
