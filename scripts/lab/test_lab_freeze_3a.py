"""Offline guards for the preparation-only execution freeze."""
import ast
import importlib
from pathlib import Path
import unittest
from unittest.mock import Mock, patch

import closed_only_3a as lab
import confined_trace_3a as trace
import runtime_owner_3a as runtime


LAB_DIR = Path(__file__).resolve().parent
NEW_MODELS = (
    "trace_writer_3a", "tracee_lifecycle_3a", "watchdog_3a",
    "confinement_plan_3a",
)


class FreezeTests(unittest.TestCase):
    def test_unconditional_refusals(self):
        for fn, code in (
            (trace.require_phase_handoff, "trace_phase_handoff_not_implemented"),
            (trace.require_kernel_confinement, "trace_kernel_confinement_not_implemented"),
        ):
            with self.subTest(fn=fn.__name__):
                with self.assertRaisesRegex(lab.Blocked, code):
                    fn()
                with patch.object(trace, "EXECUTION_READY", True):
                    with self.assertRaisesRegex(lab.Blocked, code):
                        fn()
                # Neither function accepts arguments. Plausible approval
                # data must not introduce an alternate admission path.
                with self.assertRaises(TypeError):
                    fn({"run_authorized": True, "confined_trace_reviewed": True})
                with self.assertRaises(TypeError):
                    fn(reviewed=True)

    def test_drain_never_verified(self):
        group = Mock(spec=runtime.ext.FixedGroup)
        group.is_populated.return_value = False
        with patch.object(runtime, "gate"), patch.object(runtime, "fixture_identities",
                return_value=frozenset({(1, 2)})), patch.object(runtime, "scan_tasks",
                return_value=[]):
            inspector = runtime.DrainInspector({}, group, (),
                                               lambda: ("sealed", 0, 0))
            self.assertEqual(inspector.inspect(), "visible_drain_candidate_not_complete_proof")
            self.assertIs(inspector.verify(), False)

    def test_all_discovered_execution_switches_false(self):
        # Rule: every module-level bool whose name ends in _READY or
        # _ENABLED, including EXECUTION_READY, must be exactly False.
        # Inspect actual imported values; exclude test modules.
        modules = sorted(p.stem for p in LAB_DIR.glob("*_3a.py")
                         if not p.name.startswith("test_"))
        self.assertTrue(modules)
        seen = set()
        for name in modules:
            module = importlib.import_module(name)
            if hasattr(module, "EXECUTION_READY"):
                self.assertIs(module.EXECUTION_READY, False, name)
                seen.add(name)
            for key, value in vars(module).items():
                if key.endswith(("_READY", "_ENABLED")) and type(value) is bool:
                    self.assertIs(value, False, name + "." + key)
        self.assertTrue(set(NEW_MODELS) <= seen)
        self.assertIn("confined_trace_3a", seen)

    def test_models_remain_offline(self):
        # Four production models were added in slices 1-4, not five.
        # Literal 'exec' occurs legitimately in 'cloexec'/'explicit_exec'
        # and documentation. Check executable identifiers and calls
        # using AST, rather than treating those words as execution.
        banned = {"subprocess", "ctypes", "socket", "fork", "exec", "open",
                  "execve", "execv", "execvp", "system", "popen", "os"}
        for name in NEW_MODELS:
            module = importlib.import_module(name)
            self.assertIs(module.EXECUTION_READY, False)
            source = (LAB_DIR / (name + ".py")).read_text(encoding="utf-8")
            for term in ("subprocess", "os.system", "ctypes", "socket", "fork",
                         "open(", "import os"):
                self.assertNotIn(term, source, name)
            for node in ast.walk(ast.parse(source)):
                if isinstance(node, (ast.Import, ast.ImportFrom)):
                    names = [a.name.split(".")[0] for a in node.names]
                    if isinstance(node, ast.ImportFrom):
                        names.append((node.module or "").split(".")[0])
                    self.assertFalse(banned.intersection(names), name)
                if isinstance(node, ast.Call):
                    fn = node.func
                    symbol = (fn.id if isinstance(fn, ast.Name) else
                              fn.attr if isinstance(fn, ast.Attribute) else None)
                    self.assertNotIn(symbol, banned, name)
