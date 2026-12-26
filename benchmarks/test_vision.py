"""Small independent oracles for the offline vision scoring and sampling experiments."""
from contextlib import nullcontext
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from detectors import cv2, detector, np, score
from home import account, downsample, metrics, picture_tick, repair, repair_plan
from refine import changes, detail, refine, revisit, transient_regions
from scenes import detail_origin, detail_predictions
from pedestrians import occupancy
from shadow import sampling
from retention import cost, retained, triggers


class VisionTests(unittest.TestCase):
    def test_sparse_detector_keeps_original_cells_across_stride_changes(self):
        # Supply raw probabilities at the external engine boundary. The
        # two surviving boxes belong to different pyramid levels.
        output = np.zeros((3549, 85), np.float32)
        output[0, 4:6] = [.099, 1.]
        output[3, 4:6] = [.20, .1]
        output[107, :6] = [.5, .5, 0., 0., .8, .75]
        output[2838, :5] = [.5, .5, 0., 0., 1.]
        output[2838, 7] = .10
        with patch('detectors.engine', return_value=lambda _: output):
            predict = detector(Path('unused'), 'nano', 'ort')
        boxes, _ = predict(np.zeros((416, 416, 3), np.uint8))
        np.testing.assert_allclose(boxes, [[24, 16, 32, 24, .6, 0], [64, 80, 80, 96, .1, 2]])
        output.fill(0)
        empty, _ = predict(np.zeros((416, 416, 3), np.uint8))
        self.assertEqual(empty.shape, (0, 6))

    def test_native_crop_restores_border_coordinates_with_chroma_intact(self):
        yuv = np.random.default_rng(45).integers(0, 256, (540, 640), np.uint8)
        expected = cv2.cvtColor(yuv, cv2.COLOR_YUV2BGR_I420)[136:, 416:]

        def backend(tile):
            np.testing.assert_array_equal(tile, expected)
            return np.array([[176, 176, 184, 184, .9, 0], [160, 192, 168, 198, .7, 0]]), 0

        boxes = detail(yuv.tobytes(), (592, 312, 640, 360), backend, False, 224)
        self.assertEqual(boxes, [[592, 312, 600, 320, .9, 0]])

    def test_multiscale_stops_after_a_person_and_limits_unresolved_motion(self):
        base = np.full((180, 320, 3), 50, np.uint8)
        changed = base.copy()
        changed[80:100, 152:168] = 72
        yuv = np.full((540, 640), 127, np.uint8)
        yuv[:360] = 48
        received = []

        def backend(tile):
            self.assertTrue((tile[:, :, 0] == tile[:, :, 1]).all())
            self.assertGreater(int(tile.min()), 65)
            received.append(tile.shape[0])
            return np.empty((0, 6)), 0

        hit = [300, 150, 330, 200, .9, 0]
        car = [300, 150, 330, 200, .9, 2]
        result, calls = refine({1: [hit], 6: [car]}, {1: base, 6: changed},
                               {6: yuv.tobytes()}, backend, 'multiscale')
        self.assertEqual(calls, [(6, 224), (6, 256)])
        self.assertEqual(received, [224, 256])
        self.assertEqual(result, {1: [hit], 6: [car]})

        def resolved(tile):
            self.assertEqual(tile.shape, (224, 224, 3))
            return np.array([[96, 92, 128, 132, .75, 0]]), 0

        result, calls = refine({1: [hit], 6: [car]}, {1: base, 6: changed},
                               {6: yuv.tobytes()}, resolved, 'multiscale')
        self.assertEqual(calls, [(6, 224)])
        self.assertEqual(result[6], [car, [304, 160, 336, 200, .75, 0]])

    def test_simultaneous_changes_share_two_looks_without_starving_the_other_side(self):
        quiet = np.full((180, 320, 3), 110, np.uint8)
        people = quiet.copy()
        people[56:88, 40:80] = 170
        people[80:104, 248:264] = 180
        people[20:32, 160:172] = 160
        calls = []

        def backend(tile):
            calls.append(tile.shape)
            if len(calls) == 1:
                return np.empty((0, 6)), 0
            return np.array([[104, 104, 120, 120, .8, 0]]), 0

        frame = np.full((540, 640), 128, np.uint8)
        result, crops = refine({20: []}, {19: quiet, 20: people}, {20: frame.tobytes()},
                               backend, 'two-regions')
        self.assertEqual(crops, [(20, 224), (20, 224)])
        self.assertEqual(calls, [(224, 224, 3), (224, 224, 3)])
        self.assertEqual(result[20], [[504, 176, 520, 192, .8, 0]])

    def test_overwide_distractor_cannot_displace_two_local_regions(self):
        quiet = np.full((180, 320, 3), 90, np.uint8)
        active = quiet.copy()
        active[12:28, 80:240] = 140
        active[92:116, 44:76] = 140
        active[96:112, 220:236] = 140
        a = (88, 184, 152, 232)
        b = (440, 192, 472, 224)
        self.assertEqual(changes({19: quiet, 20: active}, True, 2), {20: [a, b]})
        frames = [np.full((360, 640), 90, np.uint8)] * 20
        frames[7] = cv2.resize(active[:, :, 0], (640, 360), interpolation=cv2.INTER_NEAREST)
        self.assertEqual(transient_regions(frames, {0}), [(7, a), (7, b)])

    def test_archive_revisit_finds_a_third_burst_and_an_unsampled_opener(self):
        quiet = np.full((540, 640), 80, np.uint8)
        frames = [quiet] * 20
        for t, x in [(0, 56), (3, 216), (4, 216), (8, 376), (16, 56)]:
            frames[t] = quiet.copy()
            frames[t][64:104, x:x+40] = 160
        # The opener and the last flash occupy the same location with a
        # quiet gap between them. A sample at tick 4 covers the run at 3..4.
        self.assertEqual(transient_regions(frames, {4, 8}),
                         [(0, (56, 64, 96, 104)), (16, (56, 64, 96, 104))])
        self.assertEqual(transient_regions(frames, {0, 4, 8}), [(16, (56, 64, 96, 104))])
        with self.assertRaises(ValueError):
            transient_regions(frames[:-1], {4, 8})

    def test_archive_revisit_bounds_work_and_rejects_whole_image_changes(self):
        quiet = np.full((540, 640), 70, np.uint8)
        frames = [quiet] * 20
        frames[5] = quiet + 50
        self.assertEqual(transient_regions(frames, {0, 1}), [])
        for t, level in [(1, 130), (8, 90), (10, 105), (17, 145)]:
            frames[t] = quiet.copy()
            frames[t][80:112, 160:200] = level
        self.assertEqual(transient_regions(frames, {0, 1}),
                         [(10, (160, 80, 200, 112)), (17, (160, 80, 200, 112))])

    def test_dim_crossing_outweighs_scattered_points_before_region_limit(self):
        for level, expected in [(60, [(13, (80, 32, 96, 56))]), (100, [])]:
            quiet = np.full((360, 640), level, np.uint8)
            frames = [quiet] * 20
            frame = frames[13] = quiet.copy()
            frame[32:56, 80:96] += 5
            frame[64:88, 80:96] += 4
            if level == 60:
                # Closing fills both 4×4 squares, but only four cells
                # in each square changed in the decoded picture.
                for x in (320, 480):
                    for dx in (0, 24):
                        for y in (128, 152):
                            frame[y:y+8, x+dx:x+dx+8] += 40
            self.assertEqual(transient_regions(frames, {0}), expected)

    def test_dim_exposure_change_preserves_a_coincident_local_arrival(self):
        base = np.tile(np.arange(80, dtype=np.uint8) + 26, (45, 1))
        quiet = cv2.resize(base, (640, 360), interpolation=cv2.INTER_NEAREST)
        frames = [quiet] * 20
        frames[13] = quiet // 2 + 22
        self.assertEqual(transient_regions(frames, {0}), [])
        frames[13][32:56, 80:96] += 8
        self.assertEqual(transient_regions(frames, {0}), [(13, (80, 32, 96, 56))])

    def test_revisit_decodes_real_files_and_rejects_mismatched_or_incomplete_evidence(self):
        quiet = np.full((540, 640), 128, np.uint8)
        active = quiet.copy()
        active[64:96, 120:168] = 220
        expected = cv2.cvtColor(active, cv2.COLOR_YUV2BGR_I420)[:224, 32:256]

        def backend(tile):
            np.testing.assert_array_equal(tile, expected)
            return np.array([[96, 68, 128, 92, .8, 0]]), 0

        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/'motion.y4m'
            with path.open('wb') as video:
                video.write(b'YUV4MPEG2 W640 H360 F10:1 Ip A0:0 C420jpeg\n')
                for tick in range(20):
                    video.write(b'FRAME\n')
                    video.write(active if tick == 7 else quiet)
            selected = {0: quiet.tobytes(), 20: quiet.tobytes()}
            extra, crops = revisit([path, path], selected, backend)
            self.assertEqual(crops, [(7, 224), (27, 224)])
            self.assertEqual(extra, {7: [[128, 68, 160, 92, .8, 0]], 27: [[128, 68, 160, 92, .8, 0]]})
            with self.assertRaisesRegex(ValueError, 'missing archive tail'):
                revisit([path], selected, backend)
            with self.assertRaisesRegex(ValueError, 'inconsistent'):
                revisit([path], {0: active.tobytes()}, backend)
            with path.open('r+b') as video:
                video.truncate(path.stat().st_size-quiet.nbytes-6)
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                revisit([path], {0: quiet.tobytes()}, backend)

    def test_a_matching_total_must_also_explain_the_distinct_deliveries(self):
        live = {4: (0,), 13: (0,), 21: (0,), 68: (0,)}
        self.assertEqual(account('analysis pairs=1\nanalysis sent=3 skipped=27', live, ()),
                         (4, 27, 0, 0))
        for log in ('analysis pairs=2\nanalysis sent=2 skipped=28',
                    'analysis sent=4 skipped=26'):
            with self.assertRaisesRegex(ValueError, 'unaccounted samples'):
                account(log, live, ())
        with self.assertRaisesRegex(ValueError, 'unaccounted samples'):
            account('analysis pairs=2\nanalysis sent=1 skipped=29', {10: (2,)}, ())

    def test_restarted_decoders_keep_individual_loss_reports(self):
        live = {4: (0,), 13: (0,), 21: (0,), 68: (0,)}
        valid = 'analysis pairs=1\nanalysis sent=1 skipped=0\ndecoder pid 2\nanalysis sent=2 skipped=27'
        self.assertEqual(account(valid, live, ()), (4, 27, 0, 0))
        # The total still adds up, but the first worker never sent that pair.
        for bad in ('analysis pairs=1\nanalysis sent=0 skipped=0\nanalysis sent=3 skipped=27',
                    valid + '\nanalysis pairs=1'):
            with self.assertRaisesRegex(ValueError, 'unaccounted samples'):
                account(bad, live, ())

    def test_interrupted_before_first_credit_still_recovers_the_whole_window(self):
        log = 'analysis pairs=1\nanalysis sent=30 skipped=0'
        after_restart = {t: (0,) for t in range(20, 600, 20)}
        with self.assertRaisesRegex(ValueError, 'unaccounted samples'):
            account(log, after_restart, ())
        with self.assertRaisesRegex(ValueError, 'unaccounted samples'):
            account(log, after_restart, (4,))
        self.assertEqual(account(log, after_restart, (None,)), (31, 0, 0, 2))
        deliveries = [(t, 0) for t in after_restart]
        self.assertEqual(repair_plan(deliveries, 30, (None,)), [0])

    def test_repair_requests_only_unseen_windows_and_possible_lost_second_pictures(self):
        # No delivery in the first, fourth and last windows. Both first
        # deliveries in window 1 survived. Window 2 may have lost its tail.
        self.assertEqual(repair_plan([(20, 1), (34, 0), (40, 0), (81, 3), (100, 0)], 7),
                         [0, 2, 3, 6])
        self.assertEqual(repair_plan([(1, 0), (20, 0), (44, 0)], 3), [])
        self.assertEqual(repair_plan([], 3), [0, 1, 2])
        # If a scheduler dies, its successor cannot report unread
        # pictures. Only unfinished pairs at a break need rechecking.
        self.assertEqual(repair_plan([(4, 0), (61, 0), (72, 0), (80, 0), (104, 0)], 6,
                                     interrupted=[4, 72, 104]), [0, 1, 2, 5])

    def test_replacements_are_spent_on_missing_windows_before_partial_pairs(self):
        # The scheduler replaced two pictures before 60. Both can belong
        # to interval 1 or only one, leaving a lost partner in interval 0.
        stream = [(2, 0), (60, 2)]
        self.assertEqual(repair_plan(stream, 3, fps=15, counts={1: 2}), [1])
        self.assertEqual(repair_plan(stream, 3, fps=15, counts={1: 1}), [0, 1])
        # Missing datagrams or a restart make their size insufficient
        # evidence of which pictures contributed to a loss counter.
        self.assertEqual(repair_plan(stream, 3, fps=15), [0, 1])
        self.assertEqual(repair_plan(stream, 3, (2,), fps=15, counts={1: 2}), [0, 1])

    def test_replacement_counts_do_not_carry_between_deliveries(self):
        # The first three losses came from two completely empty windows.
        # The fourth belongs to the partial pair starting at tick 60.
        stream = [(1, 0), (60, 3), (80, 1)]
        self.assertEqual(repair_plan(stream, 5, counts={1: 1, 2: 2}), [1, 2, 3])

    def test_skipped_datagram_cannot_explain_a_displaced_partner(self):
        # The same loss counter can mean a lost second picture (when
        # interval 1 never reached the scheduler) or all of interval 1.
        live = {0: (0,), 40: (1,), **{t: (0,) for t in range(60, 600, 20)}}
        quiet = bytes([128]) * 345600
        bright = bytes([235]) * 230400 + quiet[230400:]

        def detector_input(image):
            boxes = [[3, 4, 10, 20, .75, 0]] if image[0, 0, 0] > 240 else []
            return np.array(boxes), 0

        for skipped in (0, 1):
            reads = []
            first = {0: quiet, 11: bright} if skipped else {0: quiet}

            def read(window):
                reads.append(window)
                return {0: first, 1: {20: quiet}}[window]

            with patch('home.review', return_value=nullcontext(read)):
                requests, data = repair(Path('unused'), live, detector_input, (), 'sd', skipped)
            self.assertEqual(reads, [1, 0] if skipped else [1])
            self.assertEqual(requests, sorted(reads))
            predictions = {t: boxes for t, (_, boxes) in data.items()}
            expected = {20: []}
            if skipped:
                expected[11] = [[6, 8, 20, 40, .75, 0]]
            self.assertEqual(predictions, expected)

    def test_fifteen_fps_does_not_split_a_pair_at_the_twentieth_frame(self):
        # Pictures 1 and 29 belong together. The loss reported at 61
        # belongs to the partial pair that began at 41.
        live = {1: (0,), 29: (0,), 41: (0,), 61: (1,)}
        with self.assertRaises(ValueError):
            account('analysis sent=3 skipped=27', {1: (0,), 29: (0,), 61: (0,)}, (), fps=15)
        log = 'analysis pairs=2\nanalysis sent=3 skipped=27'
        self.assertEqual(account(log, live, (), fps=15), (5, 27, 1, 0))
        self.assertEqual(repair_plan([(1, 0), (29, 0), (41, 0), (61, 1)], 3, fps=15), [1])
        self.assertEqual(metrics(dict.fromkeys(live, ()), [], {}, fps=15)['windows'], 3)

    def test_source_time_accepts_only_the_exact_millisecond_grid(self):
        pts = [0, 66, 133, 200, 1933, 2000, 2066]
        self.assertEqual([picture_tick(t, 15) for t in pts], [0, 1, 2, 3, 29, 30, 31])
        with self.assertRaises(ValueError):
            picture_tick(67, 15)

    def test_preview_oracle_preserves_separate_chroma_planes_at_each_scale(self):
        rng = np.random.default_rng(12)
        sizes = [(320, 180), (160, 90), (160, 90)]
        for profile, scale in [('sd', 2), ('hevc', 4), ('hd', 6)]:
            planes = [rng.integers(0, 256, (h*scale, w*scale), np.uint8)
                      for w, h in sizes]
            raw = b''.join(p.tobytes() for p in planes)
            expected = b''.join(cv2.resize(p, wh, interpolation=cv2.INTER_NEAREST).tobytes()
                                for p, wh in zip(planes, sizes, strict=True))
            self.assertEqual(downsample(raw, profile), expected)

    def test_recovered_sample_is_not_automatically_a_detected_event(self):
        event = [('person', (0, 0, 10, 10))]
        good = [0, 0, 10, 10, .9, 0]
        # A true hit at 42 belongs only to the fourth appearance. The
        # empty-scene trigger at 43 must not become a hit for either one.
        results = metrics({12: [good], 15: [], 42: [good], 43: [good]},
                          [(10, 14, 1), (15, 16, 1), (39, 42, 1), (42, 43, 1)],
                          {12: event, 15: event, 41: event, 42: event})
        self.assertEqual(results, dict(samples=4, windows=2, unseen=[2], missed=[1, 2],
                                       empty=1, unmatched=1))

    def test_second_look_never_uses_a_future_fragment_or_a_stale_neighbor(self):
        quiet = np.zeros((180, 320, 3), np.uint8)
        arrival = quiet.copy()
        arrival[40:56, 48:72] = 60
        box = (96, 80, 144, 112)
        self.assertEqual(changes({10: arrival, 16: quiet}, True), {10: [box], 16: [box]})
        self.assertEqual(changes({10: arrival, 16: quiet}, False), {16: [box]})
        self.assertEqual(changes({19: arrival, 20: quiet}, True), {20: [box]})
        self.assertEqual(changes({9: arrival, 30: quiet}, True), {})
        self.assertEqual(changes({12: quiet, 15: quiet+30}, True), {})

    def test_overlapping_detections_do_not_inflate_recall_or_cross_classes(self):
        labels = [('person', (1, 1, 5, 5)), ('vehicle', (20, 20, 30, 30))]
        predictions = [(1, 1, 5, 5, 0.6, 0), (1, 1, 5, 5, 0.9, 0),
                       (20, 20, 30, 30, 0.8, 0), (20, 20, 30, 30, 0.2, 2)]
        self.assertEqual(score(predictions, labels, 0.25),
                         {'person_tp': 1, 'person_unmatched': 2, 'vehicle_fn': 1})

    def test_iou_and_confidence_boundaries(self):
        truth = [('vehicle', (0, 0, 10, 10))]
        predictions = [(0, 0, 4, 10, 0.8, 2), (0, 0, 5, 10, 0.25, 7)]
        self.assertEqual(score(predictions, truth, 0.25),
                         {'vehicle_tp': 1, 'vehicle_unmatched': 1})

    def test_detail_crop_ignores_specks_and_global_lighting_changes(self):
        base = np.zeros((45, 80), np.uint8)
        changed = base.copy()
        changed[:2, :2] = 255
        self.assertIsNone(detail_origin(base, changed))
        self.assertIsNone(detail_origin(base, base+80))
        changed[12:16, 40:44] = 25
        self.assertEqual(detail_origin(base, changed), (112, 0))

    def test_detail_restores_coordinates_and_respects_gaps_and_existing_hits(self):
        background = np.zeros((180, 320, 3), np.uint8)
        change = background.copy()
        change[164:, 304:] = 255
        frames = {0: background, 20: change, 41: background, 42: change}
        car = [10, 10, 80, 80, 0.7, 2]
        nearby = [560, 305, 625, 340, 0.6, 0]
        full = {0: [], 20: [car], 41: [], 42: [nearby]}

        def detect(crop):
            self.assertTrue(np.array_equal(crop, change[-112:, -112:]))
            return np.array([[96., 96., 112., 112., 0.75, 0.]]), 0

        boxes, calls = detail_predictions(frames, full, detect)
        self.assertEqual(calls, [20])
        self.assertEqual(boxes, {0: [], 20: [car, [608, 328, 640, 360, 0.75, 0]],
                                 41: [], 42: [nearby]})
        self.assertEqual(full[20], [car])

    def test_motion_burst_expires_and_does_not_see_future_labels(self):
        # A burst from tick 9 covers 9..13. A match at 14 cannot extend it.
        trace = [(t == 9, int(t in (5, 14, 25)), 0) for t in range(30)]
        self.assertEqual(sampling(trace, 10, True),
                         dict(calls=7, unmatched=0, first_hit_ms=[None]*5))
        self.assertEqual(sampling(trace, 10, False, 5),
                         dict(calls=3, unmatched=0, first_hit_ms=[100, None, 100, None, None]))

    def test_occupancy_distinguishes_misses_boundary_windows_and_off_zone_traffic(self):
        person = (120, 150, 150, 225, 0.25, 0)
        road = (380, 150, 410, 280, 0.9, 0)
        boxes = {0: [road], 1: [person], 521: [person], 541: [person, person],
                 560: [(*person[:-1], 2)], 740: [person]}
        self.assertEqual(occupancy(boxes, [0, 521, 541, 560, 740]),
                         dict(missed=[28, 29, 30, 31, 32, 33, 34], false_alarms=[37]))

    def test_confirmation_requires_a_distinct_recent_same_class_overlap(self):
        person = (0, 0, 10, 10, 0.9, 0)
        car = (0, 0, 10, 10, 0.8, 2)
        far = (9, 0, 19, 10, 0.7, 0)
        trace = [(False, []) for _ in range(41)]
        for t, boxes in [(0, [person, person]), (10, [car, far]), (20, [far]), (40, [far])]:
            trace[t] = (False, boxes)
        self.assertEqual(triggers(trace)['confirmed'], {20})

    def test_padding_and_an_unobserved_gap_keep_whole_fragments(self):
        self.assertEqual(retained({9}, 100, {69}), {0, 2, 3})
        self.assertEqual(retained({10, 99}, 100, set()), {0, 1, 4})


    def test_retention_counts_partial_loss_and_shared_file_costs(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp)/'a', Path(tmp)/'b'
            a.write_bytes(bytes(34))
            b.write_bytes(bytes(12))
            chunks = [(a, 4, 10), (a, 4, 8), (a, 4, 12), (b, 2, 10)]
            result = cost(chunks, {0, 1}, [(38, 47, 80), (62, 64, 80)])
            self.assertEqual(result, dict(kept_fragments=[0, 1], missed_frames_by_event=[7, 2],
                                          kept_bytes=22, whole_file_bytes=34, original_bytes=46))


if __name__ == '__main__':
    unittest.main()
