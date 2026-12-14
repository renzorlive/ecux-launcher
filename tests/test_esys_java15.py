"""E-Sys on Java 15+ (26.x): standalone Nashorn and the Java 9+ module options (ocm/esys.py). No E-Sys needed."""
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ocm"))
import esys  # noqa: E402


def fake_esys(root, java_version, bat=None):
    os.makedirs(os.path.join(root, "jre"), exist_ok=True)
    with open(os.path.join(root, "jre", "release"), "w") as f:
        f.write(f'JAVA_VERSION="{java_version}"\n')
    if bat is not None:
        with open(os.path.join(root, "E-Sys.bat"), "w") as f:
            f.write(bat)
    return root


class Nashorn(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.vendor = os.path.join(self.tmp.name, "vendor")
        os.makedirs(self.vendor)
        p = mock.patch.object(esys, "NASHORN_VENDOR", self.vendor)
        p.start()
        self.addCleanup(p.stop)
        self.addCleanup(self.tmp.cleanup)

    def test_java_11_uses_the_jre_runner(self):
        d = fake_esys(os.path.join(self.tmp.name, "e25"), "11.0.20")
        open(os.path.join(self.vendor, "nashorn-core-15.6.jar"), "w").close()
        self.assertEqual(esys.nashorn_shim(d), [])
        self.assertEqual(esys.shell_main(d), "jdk.nashorn.tools.Shell")
        self.assertEqual(esys.nashorn_options(d), ["-Dnashorn.args=--no-deprecation-warning"])
        self.assertEqual(esys.check_java(d), 11)

    def test_java_17_needs_the_standalone_jars(self):
        d = fake_esys(os.path.join(self.tmp.name, "e26"), "17.0.12")
        with self.assertRaises(SystemExit) as cm:
            esys.check_java(d)
        self.assertIn(self.vendor, str(cm.exception))
        for jar in ("nashorn-core-15.6.jar", "asm-9.8.jar"):
            open(os.path.join(self.vendor, jar), "w").close()
        open(os.path.join(self.vendor, "README.txt"), "w").close()
        self.assertEqual([os.path.basename(j) for j in esys.nashorn_shim(d)], ["asm-9.8.jar", "nashorn-core-15.6.jar"])
        self.assertEqual(esys.shell_main(d), "org.openjdk.nashorn.tools.Shell")
        self.assertEqual(esys.nashorn_options(d), [])
        self.assertEqual(esys.check_java(d), 17)


class ModuleOptions(unittest.TestCase):
    def test_builtin_spec_keeps_add_opens_as_one_argument(self):
        """run_script keeps -D and module options only: a two-token --add-opens would lose its value."""
        with tempfile.TemporaryDirectory() as t:
            d = fake_esys(t, "17.0.12")
            with mock.patch.object(esys, "builtin_classpath", return_value=[]), \
                 mock.patch.object(esys.config, "esys_properties", return_value={}):
                opts = esys.builtin_spec(d)["vm_options"]
        self.assertIn("--add-opens=java.base/java.lang=ALL-UNNAMED", opts)
        self.assertNotIn("--add-opens", opts)

    def test_builtin_spec_java_8_has_no_module_options(self):
        with tempfile.TemporaryDirectory() as t:
            d = fake_esys(t, "1.8.0_202")
            with mock.patch.object(esys, "builtin_classpath", return_value=[]), \
                 mock.patch.object(esys.config, "esys_properties", return_value={}):
                opts = esys.builtin_spec(d)["vm_options"]
        self.assertFalse([o for o in opts if o.startswith("--")])


if __name__ == "__main__":
    unittest.main()
