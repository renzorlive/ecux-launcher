"""Launch options "Modern look" and "Performance boost" (ocm/esys.py): what reaches E-Sys's command line."""
import os
import sys
import unittest
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ocm"))
import config  # noqa: E402
import esys  # noqa: E402

BAT = ["-XX:ThreadStackSize=1024", "-Xmx1024m", "-XX:+UseG1GC"]


class PerformanceOptions(unittest.TestCase):
    def opts(self, ram, base=BAT):
        with mock.patch.object(esys, "java_major", return_value=17):
            return esys.performance_options({}, "x", base, ram=ram)

    def test_quarter_of_ram_capped_at_4_gb(self):
        self.assertIn("-Xmx4096m", self.opts(32 * 1024))
        self.assertIn("-Xmx2048m", self.opts(8 * 1024))

    def test_never_below_esys_own_heap(self):
        out = self.opts(2 * 1024)                       # a quarter is 512 MB: keep E-Sys's 1024m
        self.assertIn("-Xmx1024m", out)
        self.assertEqual(sum(o.startswith("-Xmx") for o in out), 1)
        self.assertIn("-Xmx3g", self.opts(8 * 1024, ["-Xmx3g", "-XX:+UseG1GC"]))   # 2 GB wanted < 3 GB set

    def test_one_heap_option_and_dedup_with_g1(self):
        out = self.opts(16 * 1024)
        self.assertEqual([o for o in out if o.startswith("-Xmx")], ["-Xmx4096m"])
        self.assertIn("-XX:+UseStringDeduplication", out)
        self.assertNotIn("-XX:+UseStringDeduplication", self.opts(16 * 1024, ["-Xmx1024m"]))

    def test_unknown_ram_keeps_esys_heap(self):
        self.assertEqual([o for o in self.opts(0) if o.startswith("-Xmx")], ["-Xmx1024m"])

    def test_off_means_esys_own_options(self):
        spec = {"vm_options": list(BAT)}
        cfg = dict(config.DEFAULTS, launch_performance=False)
        self.assertEqual(esys.vm_options(cfg, spec, "x"), BAT)


class LaunchFeatures(unittest.TestCase):
    def test_theme_and_performance_are_launch_options(self):
        keys = [k for k, _, _ in esys.LAUNCH_OPTIONS]
        self.assertIn("launch_theme", keys)
        self.assertIn("launch_performance", keys)
        self.assertIn(("theme", "launch_theme"), esys.FEATURES)
        self.assertTrue(config.DEFAULTS["launch_theme"] and config.DEFAULTS["launch_performance"])

    def test_theme_script_ships_next_to_the_agent(self):
        self.assertTrue(os.path.isfile(os.path.join(config.ESYS_SCRIPTS, "theme.js")))

    def test_ecux_tools_look_ships_next_to_the_tools(self):
        # tools.js loads ecux_tools.js only when it sits beside it
        self.assertTrue(os.path.isfile(os.path.join(config.ESYS_SCRIPTS, "ecux_tools.js")))

    def test_ecux_fault_code_page_ships_next_to_the_tools(self):
        # ecux_tools.js builds the fault code page from ecux_dtc.js (esys/test_ecux_dtc.js renders it without a car)
        self.assertTrue(os.path.isfile(os.path.join(config.ESYS_SCRIPTS, "ecux_dtc.js")))


if __name__ == "__main__":
    unittest.main()
