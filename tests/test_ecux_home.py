"""ECUX's Home (ocm/ecux_home.py): the car and the backup list come from E-Sys's FA\\FABak and SVT\\SVTBak."""
import os
import sys
import tempfile
import time
import unittest
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ocm"))
import ecux_home as H  # noqa: E402

VIN = "WBA12345670A12345"           # not a real car
FA = '<?xml version="1.0"?><fa><header typeKey="5V31"/><faList/></fa>'
SVT = "<svt><ecu>a</ecu><ecu>b</ecu><ecu>c</ecu></svt>"


class Garage(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp()
        for sub in ("FA/FABak", "SVT/SVTBak"):
            os.makedirs(os.path.join(self.home, sub))
        self.put("FA/FABak", f"G020_{VIN}_FA.xml", FA, 100)
        self.put("SVT/SVTBak", f"G020_{VIN}_SVT_IST.xml", SVT, 200)
        self.put("SVT/SVTBak", f"G020_{VIN}_SVT_SOLL.xml", SVT, 300)
        self.p = mock.patch.object(H, "_home", lambda cfg: self.home)
        self.p.start()

    def tearDown(self):
        self.p.stop()

    def put(self, sub, name, text, age):
        p = os.path.join(self.home, sub, name)
        with open(p, "w", encoding="utf-8") as f:
            f.write(text)
        t = time.time() - age
        os.utime(p, (t, t))

    def test_backups_newest_first_with_kinds(self):
        self.assertEqual([k for k, _, _ in H.backups({})], ["FA", "SVT actual", "SVT target"])

    def test_car_from_fa_type_key_and_svt(self):
        c = H.car({"series": "G020"})
        if c.get("typekey"):                         # needs data\fa\typekeys.tsv.gz
            self.assertEqual(c["chassis"], "G20")
            self.assertEqual(c["model"], "318d Sedan")
            self.assertEqual(c["engine"], "B47")
        self.assertEqual(c["vin7"], VIN[-7:])
        self.assertEqual(c["ecus"], 3)

    def test_no_backups_falls_back_to_settings(self):
        self.p.stop()
        with mock.patch.object(H, "_home", lambda cfg: ""):
            c = H.car({"series": "G020"})
        self.p.start()
        self.assertEqual(c["series"], "G020")
        self.assertFalse(c["vin7"])

    def test_when(self):
        self.assertTrue(H.when(time.time()).startswith("today "))
        self.assertTrue(H.when(time.time() - 86400).startswith("yesterday "))
        self.assertRegex(H.when(0), r"\d{2} \w{3} 19\d\d")


class CarPicture(unittest.TestCase):
    def test_every_size_is_shipped(self):
        for w in H.CAR_WIDTHS:
            self.assertTrue(os.path.exists(os.path.join(H.config.ROOT, "assets", f"ecux-car-{w}.png")), w)

    def test_largest_that_fits(self):
        import tkinter as tk
        try:
            root = tk.Tk()
        except tk.TclError as e:
            self.skipTest(str(e))
        try:
            root.withdraw()
            self.assertEqual(H.car_image(root, 500).width(), 460)
            self.assertEqual(H.car_image(root, 100).width(), H.CAR_WIDTHS[0])
        finally:
            root.destroy()


if __name__ == "__main__":
    unittest.main()
