"""Synthetic gate behavior tests; fixtures never constitute native acceptance."""
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from ci import native_contracts as n

class GateTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.root=Path(self.tmp.name)
        self.revision="a"*40
        self.rows=[{"id":"P01","contract":"process","linux":"case::real","windows":"case::real","scope":"test"},
                   {"id":"F08","contract":"old mechanism","linux":"NA","windows":"NA","scope":"removed"}]
        self.patcher=patch.object(n,"rows",return_value=self.rows)
        self.patcher.start()
        self.map_patcher=patch.object(n,"source_map_digests",return_value={n.sha(n.MAP)})
        self.map_patcher.start()
    def tearDown(self):
        self.patcher.stop()
        self.map_patcher.stop()
        self.tmp.cleanup()
    def report(self,target,verdict="ok",revision=None,profile="full"):
        root=self.root/target
        root.mkdir(exist_ok=True)
        phases={}
        for name in n.PHASES:
            p=root/(name+".log")
            p.write_text("test case::real ... "+verdict+"\n" if name=="workspace" else "actual fixture command\n",encoding="utf-8")
            phases[name]={"status":"passed","exit_code":0,"log_sha256":n.sha(p)}
        tests={"case::real":verdict}
        data={"platform":target,"native_platform":target,"revision":revision or self.revision,
              "profile":profile,"coverage_sha256":n.sha(n.MAP),
              "phases":phases,"coverage":n.evaluate(target,phases,tests),
              "artifacts":{"fixture-runtime-archive": "b"*64}}
        p=root/"report.json"
        p.write_text(json.dumps(data),encoding="utf-8")
        return p
    def gate(self,*paths,passed):
        out=self.root/"gate.json"
        with contextlib.redirect_stdout(io.StringIO()):
            if passed:
                n.gate(list(paths),self.revision,out)
            else:
                with self.assertRaises(SystemExit):
                    n.gate(list(paths),self.revision,out)
        self.assertEqual(json.loads(out.read_text())["passed"],passed)
    def test_two_required_pass(self):
        self.gate(self.report("windows-x86_64"),self.report("linux-x86_64"),passed=True)
    def test_optional_is_not_substitute(self):
        self.gate(self.report("windows-x86_64"),self.report("linux-aarch64"),passed=False)
    def test_no_required_coverage_from_ignored(self):
        self.gate(self.report("windows-x86_64",verdict="ignored"),self.report("linux-x86_64"),passed=False)
    def test_map_line_endings_normalize(self):
        self.assertEqual(n.map_digest(b"a\nb\n"),n.map_digest(b"a\r\nb\r\n"))
    def test_wrong_source_mapping(self):
        a=self.report("windows-x86_64")
        data=json.loads(a.read_text())
        data["coverage_sha256"]="c"*64
        a.write_text(json.dumps(data),encoding="utf-8")
        self.gate(a,self.report("linux-x86_64"),passed=False)
    def test_wrong_revision(self):
        self.gate(self.report("windows-x86_64",revision="c"*40),self.report("linux-x86_64"),passed=False)
    def test_subset_is_not_full(self):
        self.gate(self.report("windows-x86_64",profile="core"),self.report("linux-x86_64"),passed=False)
    def test_log_changed(self):
        a=self.report("windows-x86_64")
        (a.parent/"workspace.log").write_text("tampered",encoding="utf-8")
        self.gate(a,self.report("linux-x86_64"),passed=False)
    def test_missing_phase(self):
        a=self.report("windows-x86_64")
        (a.parent/"package.log").unlink()
        self.gate(a,self.report("linux-x86_64"),passed=False)
    def test_duplicate_platform(self):
        a=self.report("windows-x86_64")
        self.gate(a,a,self.report("linux-x86_64"),passed=False)
    def test_coverage_gap(self):
        self.rows[0]["windows"]="GAP"
        self.gate(self.report("windows-x86_64"),self.report("linux-x86_64"),passed=False)
    def test_serial_interleaved_child_stderr(self):
        tests={}
        log="test case::one ... [KernelPreflight] message\nchild output\nok\ntest case::two ... FAILED\n"
        n.parse_tests(log,tests,serial=True)
        self.assertEqual(tests,{"case::one":"ok","case::two":"FAILED"})
        tests={}
        n.parse_tests(log,tests)
        self.assertEqual(tests,{"case::two":"FAILED"})
    def test_serial_missing_verdict_cannot_pass(self):
        tests={}
        n.parse_tests("test case::missing ... child log\ntest result: ok\nok\n",tests,serial=True)
        self.assertEqual(tests,{})
    def test_gate_uses_verified_witness_not_derived_summary(self):
        a=self.report("windows-x86_64")
        r=json.loads(a.read_text())
        r["coverage"]=[]
        a.write_text(json.dumps(r),encoding="utf-8")
        self.gate(a,self.report("linux-x86_64"),passed=True)
    def test_failed_witness_is_sticky(self):
        tests={}
        n.parse_tests("test test::name ... FAILED\ntest test::name ... ok\n",tests)
        self.assertEqual(tests["test::name"],"FAILED")

if __name__=="__main__":
    unittest.main()
