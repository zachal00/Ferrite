import tempfile
import unittest
import zipfile
from pathlib import Path
from PIL import Image
from preview import preview


class ViewerTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_pdf(self):
        path = self.root / "two pages.pdf"
        first = Image.new("RGB",(200,100),"white")
        second = Image.new("RGB",(100,200),"blue")
        first.save(path,save_all=True,append_images=[second])
        a,b = preview(path,1),preview(path,2)
        self.assertTrue(a.startswith(b"\x89PNG"))
        self.assertNotEqual(a,b)

    def test_office(self):
        for ext, name in [("docx","word/document.xml"),("odt","content.xml")]:
            path = self.root / ("test."+ext)
            with zipfile.ZipFile(path,"w") as f:
                f.writestr(name,"<root><p>Hello <t>Grove</t></p></root>")
            self.assertEqual(preview(path,1),b"Hello Grove")

    def test_text(self):
        path = self.root / "notes.md"
        path.write_text("Plain text")
        self.assertEqual(preview(path,1),b"Plain text")

    def test_reject_doctype(self):
        path = self.root / "test.docx"
        with zipfile.ZipFile(path,"w") as f:
            f.writestr("word/document.xml","<!DOCTYPE root><root/>")
        with self.assertRaises(ValueError):
            preview(path,1)


if __name__=="__main__":
    unittest.main()
