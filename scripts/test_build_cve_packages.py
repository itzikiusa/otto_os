import importlib.util
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location("cve", Path(__file__).with_name("build-cve-packages.py"))
cve = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cve)


def registry(known):
    found = cve.Registry(Path(tempfile.gettempdir()) / "no-such-registry.json")
    found.known = known
    return found


class Packages(unittest.TestCase):
    def test_package_is_read_from_url_and_collection(self):
        self.assertEqual(cve.package({"packageURL": "pkg:npm/%40a/b@1.0"}), ("npm", "@a/b"))
        for url in ("https://npmjs.com/qs", "https://www.npmjs.com", "https://registry.npmjs.org"):
            self.assertEqual(cve.package({"collectionURL": url, "packageName": "qs"}), ("npm", "qs"))
        self.assertEqual(cve.package({"collectionURL": "https://pypi.org", "packageName": "x"}), ("pypi", "x"))
        self.assertIsNone(cve.package({"collectionURL": "https://wordpress.org/plugins", "packageName": "qs"}))
        self.assertIsNone(cve.package({"vendor": "a", "product": "b"}))

    def test_written_ranges(self):
        read = lambda text: cve.ranges({"versions": [{"version": text, "status": "affected"}]})
        self.assertEqual(read("< 1.4.3"), [["0", "1.4.3", False]])
        self.assertEqual(read(">= 5.0.0, <= 5.4.1"), [["5.0.0", "5.4.1", True]])
        self.assertEqual(read("= 2.0.0"), [["2.0.0", "2.0.0", True]])
        self.assertEqual(read("4.4.1"), [["4.4.1", "4.4.1", True]])
        for unclear in ("> 1.0.0", ">= 1.0.0", "all", "< main", "1.x"):
            self.assertEqual(read(unclear), [], unclear)

    def test_registry_must_confirm_the_project(self):
        entry = {"vendor": "digitalbazaar", "product": "forge"}
        found = cve.projects(entry, "https://github.com/digitalbazaar/forge/pull/1 https://github.com/someone/poc")
        self.assertEqual(found, {("digitalbazaar", "forge")})
        self.assertIn("node-forge", cve.names(entry, found))
        same = registry({"npm|node-forge": ["digitalbazaar/forge"], "npm|forge": ["other/forge"]})
        self.assertEqual(same.package(entry, found), ("npm", "node-forge"))
        other = registry({"npm|forge": ["other/forge"]})
        self.assertIsNone(other.package(entry, found))

    def test_project_on_two_registries_is_left_out(self):
        entry = {"vendor": "a", "product": "tool"}
        both = registry({"npm|tool": ["a/tool"], "pypi|tool": ["a/tool"]})
        self.assertIsNone(both.package(entry, {("a", "tool")}))

    def test_a_written_package_wins_over_the_project_name(self):
        entry = {"vendor": "withastro", "product": "astro"}
        found = {("withastro", "astro")}
        known = registry({"npm|astro": ["withastro/astro"], "npm|@astrojs/solid-js": ["withastro/astro"]})
        self.assertEqual(known.package(entry, found, "XSS in astro"), ("npm", "astro"))
        self.assertEqual(known.package(entry, found, "XSS in @astrojs/solid-js."), ("npm", "@astrojs/solid-js"))
        self.assertIsNone(known.package(entry, found, "XSS in @astrojs/other"))
        self.assertEqual(cve.names(entry, found, "mail a@b.com/c"), cve.names(entry, found))

    def test_reviewed_advisories_overrule_raw_records(self):
        row = {"id": "CVE-1", "eco": "pypi", "pkg": "My_Pkg", "alias": ["GHSA-1"]}
        for sure in (True, False):
            self.assertFalse(cve.settled(row, {}, sure))
            self.assertFalse(cve.settled(row, {("npm", "CVE-1"): {"my-pkg"}}, sure))
            self.assertTrue(cve.settled(row, {("pypi", "GHSA-1"): {"my-pkg", "other"}}, sure))
        other = {("pypi", "CVE-1"): {"other"}}
        self.assertTrue(cve.settled(row, other, sure=False))
        self.assertFalse(cve.settled(row, other, sure=True))

    def test_a_refused_request_is_not_a_missing_package(self):
        def answer(code):
            error = urllib.error.HTTPError("u", code, "", {}, None)
            return mock.patch.object(cve.urllib.request, "urlopen", side_effect=error)

        url = "https://registry.npmjs.org/qs/latest"
        with mock.patch.object(cve.time, "sleep"):
            with answer(404):
                self.assertIsNone(cve.fetch(url))
            with answer(429), self.assertRaises(RuntimeError):
                cve.fetch(url)


if __name__ == "__main__":
    unittest.main()
