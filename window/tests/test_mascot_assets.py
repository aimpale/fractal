from pathlib import Path
import re
import unittest

import numpy as np
from PIL import Image


UI = Path(__file__).resolve().parents[1] / "r4" / "ui"


class MascotAssetsTests(unittest.TestCase):
    def assert_sequence(self, index_path, theme, prefix, size, background_token):
        index = index_path.read_text(encoding="utf-8")
        series = re.search(rf"\b{theme}:\s*\[(.*?)\];", index, re.S)
        self.assertIsNotNone(series, f"missing {theme} sequence in Slint")
        urls = re.findall(r'@image-url\("([^"]+)"\)', series[1])
        self.assertEqual(len(urls), 153, theme)

        palette = (UI / "theme.slint").read_text(encoding="utf-8")
        background = re.search(background_token, palette)
        self.assertIsNotNone(background, f"missing {theme} background")
        canvas = Image.new("RGBA", size, background[1])
        first = previous = None
        differences = []
        for i, url in enumerate(urls):
            path = index_path.parent / url
            with self.subTest(theme=theme, frame=i):
                self.assertEqual(path.name, f"{prefix}-{i:03}.png")
                self.assertTrue(path.is_file(), f"missing {theme} frame {i}: {url}")
                with Image.open(path) as frame:
                    self.assertEqual((frame.format, frame.mode, frame.size), ("PNG", "RGBA", size))
                    alpha = np.asarray(frame.getchannel("A"))
                    self.assertTrue(alpha.any(), f"invisible {path.name}")
                    self.assertFalse(any(edge.any() for edge in (alpha[0], alpha[-1], alpha[:, 0], alpha[:, -1])),
                                     f"non-transparent rail edge in {path.name}")
                    rgb = np.asarray(Image.alpha_composite(canvas, frame).convert("RGB"), dtype=np.int16)
                if first is None:
                    first = rgb
                else:
                    differences.append(float(np.abs(rgb - previous).mean()))
                previous = rgb

        self.assertEqual(len(differences), len(urls) - 1, f"incomplete {theme} cycle")
        seam = float(np.abs(first - previous).mean())
        differences.append(seam)
        self.assertGreater(float(np.mean(differences)), 0.05, f"stationary {theme} sequence")
        self.assertLessEqual(seam, float(np.percentile(differences, 95)) * 1.5,
                             f"{theme} sequence jumps at wraparound")

    def test_preview_light_sequence(self):
        index_path = UI.parents[1] / "preview" / "mascot-frames.slint"
        self.assert_sequence(index_path, "light", "frame", (400, 400), r"\bbg:\s*(#[0-9A-Fa-f]{6})\.mix")

    def test_workbench_dark_sequence(self):
        index_path = UI / "mascot-frames.slint"
        index = index_path.read_text(encoding="utf-8")
        self.assertRegex(index, r"\bfps:\s*16;")
        self.assertRegex(index, r"\blight:\s*\[\];")
        self.assert_sequence(index_path, "dark", "dark", (200, 200), r"\bdk-bg:\s*(#[0-9A-Fa-f]{6});")


if __name__ == "__main__":
    unittest.main()

