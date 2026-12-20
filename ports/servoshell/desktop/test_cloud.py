import io
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError

import mail


class File(io.BytesIO):
    headers = {"Content-Length": "3"}


class CloudTests(unittest.TestCase):
    def test_drive_listing(self):
        data = {"files":[{"id":"1","name":"Folder","mimeType":"application/vnd.google-apps.folder"},
                         {"id":"2","name":"Doc","mimeType":"application/vnd.google-apps.document"}],"nextPageToken":"cursor"}
        with patch.object(mail,"api",return_value=data) as api:
            result = mail.run(dict(op="list",provider="Drive",secret="test"))
            self.assertTrue(result["items"][0]["folder"])
            self.assertTrue(result["items"][1]["pdf"])
            self.assertEqual(result["next"],"cursor")
            self.assertIn("drive/v3/files",api.call_args.args[0])

    def test_graph_listing(self):
        with patch.object(mail,"api",return_value={"value":[{"id":"1","name":"Folder","folder":{}}]}) as api:
            result=mail.run(dict(op="list",provider="OneDrive",secret="test",folder="A!2"))
            self.assertTrue(result["items"][0]["folder"])
            self.assertIn("items/A%212/children",api.call_args.args[0])
            result=mail.run(dict(op="list",provider="OneDrive",secret="test",cursor="https://example.invalid"))
            self.assertIn("error",result)
            api.assert_called_once()

    def test_download(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(mail.urllib.request,"build_opener") as make:
            target=Path(tmp)/"example.txt"
            redirect=HTTPError("https://graph.microsoft.com/",302,"",{"Location":"https://example.invalid/signed"},None)
            fetch=make.return_value.open
            fetch.side_effect=[redirect,File(b"abc"),File(b"xyz")]
            req=dict(provider="OneDrive",op="download",id="1",path=str(target),secret="test")
            self.assertTrue(mail.run(req)["saved"])
            self.assertFalse(fetch.call_args_list[1].args[0].has_header("Authorization"))
            self.assertIn("error",mail.run(req))
            self.assertEqual(target.read_bytes(),b"abc")
            self.assertEqual(list(Path(tmp).iterdir()),[target])


if __name__=="__main__":
    unittest.main()