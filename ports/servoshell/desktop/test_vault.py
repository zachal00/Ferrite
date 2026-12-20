import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import vault


class MigrationTests(unittest.TestCase):
    def test_browser_files(self):
        html = '<A HREF="https://example.org/">A &amp; B</A><a href="javascript:bad">bad</a><a href="https://example.org/">dup</a>'
        self.assertEqual(vault.parse_export(html, "bookmarks", set()), [["https://example.org/", "A & B"]])
        history = '{"Browser History":[{"url":"https://example.org/"},{"url":"file:///bad"}]}'
        self.assertEqual(vault.parse_export(history,"history",set()),[["https://example.org/","https://example.org/"]])
        self.assertFalse(vault.parse_export(history,"history",{"https://example.org/"}))

    def test_csv(self):
        csv = 'Title,URL,Username,Password,Notes\nExample,https://example.org/,test,"a,b",note\n'
        records = vault.parse_export(csv,"passwords",{})
        self.assertEqual(list(records.values()),[["https://example.org/","test","a,b"]])
        self.assertFalse(vault.parse_export(csv,"passwords",records))
        with self.assertRaises(ValueError):
            vault.parse_export("URL,Title", "passwords", {})

    def test_window_and_encryption(self):
        root = vault.tk.Tk()
        root.withdraw()
        self.addCleanup(root.destroy)
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)
            window = vault.Window(root,path/"profile.json")
            with patch.dict(vault.os.environ,{},clear=True):
                window.signin("apple")
                self.assertIn("configured",window.account.get())
            csv = path/"synthetic.csv"
            csv.write_text('name,url,username,password\nExample,https://example.org/,test,"synthetic,secret"\n',encoding="utf-8-sig")
            target = path/"test.grove"
            phrase = "synthetic passphrase"
            window.vault = vault.Vault(target,phrase,True)
            window.clear()
            window.panel()
            with patch.object(vault.filedialog,"askopenfilename",return_value=str(csv)), patch.object(vault.messagebox,"askokcancel",return_value=True), patch.object(vault.messagebox,"askyesno",return_value=True), patch.object(window,"emit") as send:
                window.migrate("passwords")
                send.assert_not_called()
            self.assertNotIn(b"synthetic,secret",target.read_bytes())
            reopened = vault.Vault(target,phrase)
            self.assertEqual(list(reopened.data["logins"].values())[0][2],"synthetic,secret")


if __name__ == "__main__":
    unittest.main()
