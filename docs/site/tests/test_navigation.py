from pathlib import Path
import unittest

from mkdocs.config import load_config

ROOT = Path(__file__).resolve().parents[3]
MANUAL = ROOT / "docs" / "manual"


def page_title(path: Path) -> str:
    with path.open(encoding="utf-8") as source:
        for line in source:
            if line.startswith("# "):
                return line[2:].strip()
    raise AssertionError(f"page has no H1 title: {path}")


def navigation_entries(items):
    for item in items:
        label, value = next(iter(item.items()))
        if isinstance(value, str):
            yield label, value
        else:
            yield label, None
            yield from navigation_entries(value)


class NavigationTitleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.config = load_config(str(ROOT / "docs" / "site" / "mkdocs.yml"))
        cls.entries = list(navigation_entries(cls.config["nav"]))
        cls.translations = next(
            language["nav_translations"]
            for language in cls.config["plugins"]["i18n"].config["languages"]
            if language["locale"] == "zh-CN"
        )

    def test_english_navigation_titles_match_page_headings(self):
        for label, path in self.entries:
            if path is None or Path(path).name == "README.md":
                continue
            with self.subTest(path=path):
                self.assertEqual(label, page_title(MANUAL / path))

    def test_chinese_navigation_titles_match_page_headings(self):
        for label, path in self.entries:
            if path is None or Path(path).name == "README.md":
                continue
            source = Path(path)
            translated_path = source.with_name(
                f"{source.stem}.zh-CN{source.suffix}"
            )
            with self.subTest(path=path):
                self.assertEqual(
                    self.translations[label],
                    page_title(MANUAL / translated_path),
                )

    def test_translation_keys_match_navigation_labels(self):
        labels = {label for label, _ in self.entries}
        self.assertEqual(set(self.translations), labels)


if __name__ == "__main__":
    unittest.main()
