"""Check sparse retention against a real archive and an independent source decode."""
import hashlib
import unittest

from evidence import plans, replay
from media import fixture, pictures
from test_ingest import IngestFixture


class Decisions(unittest.TestCase):
    def test_unassessed_is_distinct_from_reviewed_quiet(self):
        reports = {0: ({9}, set()), 1: (set(), set()), 2: (set(), {50}),
                   5: (set(), set()), 6: (set(), set())}
        # Windows 3 and 4 have no report. Hold both, plus a margin in 2 and 5.
        self.assertEqual(plans(7, reports), {
            'object': {0, 3, 4}, 'motion': {2, 3, 4}, 'either': {0, 2, 3, 4},
            'padded': {0, 2, 3, 4, 5}, 'context': {0, 1, 2, 3, 4, 5},
        })
        self.assertEqual(plans(3, {})['padded'], {0, 1, 2})

    def test_boundary_trigger_and_misassigned_time(self):
        quiet = (set(), set())
        result = plans(4, {0: quiet, 1: ({20}, {30}), 2: quiet, 3: quiet})
        self.assertEqual(result['padded'], {0, 1, 2})
        with self.assertRaisesRegex(ValueError, 'report time'):
            plans(2, {0: (set(), {20})})

    def test_only_opening_sample_of_a_stationary_visit_fires(self):
        quiet = (set(), set())
        result = plans(5, {0: quiet, 1: quiet, 2: ({40}, set()), 3: quiet, 4: quiet})
        # The visit occupies [40, 60). One second on both sides requires ticks 30..69.
        self.assertEqual(result['padded'], {1, 2})
        self.assertEqual(result['context'], {1, 2, 3})


class SparseArchive(IngestFixture):
    def test_drop_one_fragment_but_keep_its_file_and_the_timeline(self):
        path = self.runtime / 'source.ts'
        fixture(path, 'sd', 8)
        self.reference = pictures(path, {})
        self.start()
        self.connection.sendall(path.read_bytes())
        rows = self.assert_archive(8000, [(0, 2000, 0), (2000, 4000, 20),
                                          (4000, 6000, 40), (6000, 8000, 60)], [])
        chunks = [(self.camera / name, int(header), int(size))
                  for _, name, header, _, size, _, _ in rows]
        first, _, _ = chunks[0]
        second, _, omitted = chunks[2]
        self.assertNotEqual(first, second)
        self.assertEqual(chunks[3][0], second)
        before = {p: hashlib.sha256(p.read_bytes()).digest() for p in (first, second)}
        byte_count, frames = replay(chunks, {0, 1, 3}, {})
        self.assertEqual(byte_count, first.stat().st_size + second.stat().st_size - omitted)
        self.assertEqual(frames, self.reference[:40] + self.reference[60:])
        self.assertEqual(int(frames[40][0]), 540000)
        self.assertEqual(replay(chunks, set(), {}), (0, []))
        self.assertEqual(before, {p: hashlib.sha256(p.read_bytes()).digest() for p in before})


if __name__ == '__main__':
    unittest.main()
