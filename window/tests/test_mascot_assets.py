import json
from pathlib import Path
import unittest
import numpy as np
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]

class MascotAssetsTests(unittest.TestCase):
    def test_embedded_sequence_is_present(self):
        self.assertTrue((ROOT / 'assets/mascot/manifest.json').exists(), 'approved mascot sequence has not been processed')

    def test_frames_colour_budget_and_continuity(self):
        manifest_path = ROOT / 'assets/mascot/manifest.json'
        self.assertTrue(manifest_path.exists(), 'approved mascot sequence has not been processed')
        meta = json.loads(manifest_path.read_text())
        frames = sorted((ROOT / 'assets/mascot').glob('frame-*.jpg'))
        self.assertEqual(len(frames), meta['frames'])
        self.assertEqual(meta['fps'], 16)
        self.assertGreater(len(frames), 120)
        self.assertLess(meta['embedded_bytes'], 4_500_000)
        arrays = []
        for p in frames:
            with Image.open(p) as im:
                self.assertEqual(im.size, (400, 400))
                arr = np.asarray(im.convert('RGB'))
                edge = np.concatenate([arr[0], arr[-1], arr[:, 0], arr[:, -1]])
                self.assertTrue(np.all(edge == [230, 234, 240]), f'{p.name}: non-matching rail edge')
                arrays.append(arr.astype(np.float32))
        diffs = np.array([np.abs(arrays[(i+1) % len(arrays)] - arr).mean() for i, arr in enumerate(arrays)])
        self.assertGreater(float(diffs.mean()), 0.05, 'sequence does not animate')
        self.assertLessEqual(float(diffs[-1]), float(np.percentile(diffs, 95)) * 1.5, 'wrap is a bigger discontinuity than normal movement')
        self.assertTrue((ROOT / 'ui/mascot-frames.slint').exists())

if __name__ == '__main__':
    unittest.main()
