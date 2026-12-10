import unittest
from trace_writer_3a import Descriptor, TraceWriter


class TraceWriterTests(unittest.TestCase):
    def setUp(self):
        self.writer = TraceWriter("tracer", 3, (1, 20),
                                  frozenset({("tracer", 3), ("sender", 1)}))
        self.clean = [Descriptor("tracer", 3, (1, 20), True, True),
                      Descriptor("sender", 1, (1, 21), True, True)]

    def test_clean(self):
        self.assertEqual(self.writer.audit(self.clean), ())

    def test_inherited_extra(self):
        self.assertIn("unexpected_descriptor", self.writer.audit(
            self.clean + [Descriptor("sender", 4, (1, 22), True, True)]))

    def test_duplicate_writer(self):
        self.assertIn("duplicated_writer", self.writer.audit(
            self.clean + [Descriptor("sender", 4, (1, 20), True, True)]))

    def test_missing_cloexec(self):
        self.clean[0] = Descriptor("tracer", 3, (1, 20), True, False)
        self.assertIn("missing_cloexec", self.writer.audit(self.clean))
        self.assertEqual(self.writer.audit(self.clean, explicit_exec=("tracer", 3)), ())

    def test_wrong_exec_exception(self):
        with self.assertRaises(ValueError):
            self.writer.audit(self.clean, explicit_exec=("sender", 1))

    def test_substitution(self):
        self.clean[0] = Descriptor("tracer", 3, (1, 99), True, True)
        self.assertIn("writer_identity_changed", self.writer.audit(self.clean))

    def test_missing_writer(self):
        self.assertIn("missing_owned_writer", self.writer.audit(self.clean[1:]))
