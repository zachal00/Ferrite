"""Ferrite mail transport. Requests and responses travel only over private pipes."""
import base64
import email.policy
import imaplib
import json
import os
import re
import smtplib
import ssl
import sys
import urllib.error
import urllib.parse
import urllib.request
from email.message import EmailMessage
from email.parser import BytesParser
from email.utils import parseaddr
from html.parser import HTMLParser

SERVERS = {
    "Gmail": ("imap.gmail.com", "smtp.gmail.com", 465),
    "Yahoo": ("imap.mail.yahoo.com", "smtp.mail.yahoo.com", 465),
    "iCloud": ("imap.mail.me.com", "smtp.mail.me.com", 587),
}
TLS = ssl.create_default_context()
GRAPH = "https://graph.microsoft.com/v1.0/me/"
AUTH = "https://login.microsoftonline.com/common/oauth2/v2.0/"


class Text(HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
        self.hide = False

    def handle_starttag(self, tag, attrs):
        if tag in ("script", "style", "head"):
            self.hide = True
        if tag in ("br", "p", "div", "tr", "li"):
            self.parts.append("\n")

    def handle_endtag(self, tag):
        if tag in ("script", "style", "head"):
            self.hide = False

    def handle_data(self, data):
        if not self.hide:
            self.parts.append(data)


def parse(raw, uid):
    msg = BytesParser(policy=email.policy.default).parsebytes(raw)
    part = msg.get_body(preferencelist=("plain", "html"))
    body = ""
    if part:
        try:
            body = part.get_content()
        except (LookupError, UnicodeError):
            body = (part.get_payload(decode=True) or b"").decode(errors="replace")
        if part.get_content_subtype() == "html":
            parser = Text()
            parser.feed(body)
            body = "".join(parser.parts)
    return dict(id=uid, sender=str(msg.get("From", "")),
                reply=parseaddr(str(msg.get("Reply-To") or msg.get("From") or ""))[1],
                subject=str(msg.get("Subject") or "(No subject)"),
                date=str(msg.get("Date", "")), body=body.strip()[:100000])


def imap_request(r):
    host, smtp, port = SERVERS[r["provider"]]
    user, password = r["user"], r["secret"]
    if r["op"] == "send":
        msg = EmailMessage()
        msg["From"], msg["To"], msg["Subject"] = user, r["to"], r["subject"]
        msg.set_content(r["body"])
        if port == 465:
            client = smtplib.SMTP_SSL(smtp, port, context=TLS, timeout=25)
        else:
            client = smtplib.SMTP(smtp, port, timeout=25)
        try:
            if port == 587:
                client.starttls(context=TLS)
            client.login(user, password)
            client.send_message(msg, from_addr=user, to_addrs=[r["to"]])
            return {"sent": True}
        finally:
            client.close()
    with imaplib.IMAP4_SSL(host, ssl_context=TLS, timeout=25) as client:
        client.sock.settimeout(25)
        client.login(user, password)
        ok, data = client.select("INBOX", readonly=True)
        if ok != "OK":
            return {"error": "Could not open the inbox."}
        if r["op"] == "read":
            ok, rows = client.uid("fetch", r["id"], "(BODY.PEEK[]<0.1048576>)")
            if ok != "OK" or not rows or not isinstance(rows[0], tuple):
                return {"error": "Message unavailable. Refresh the inbox."}
            result = parse(rows[0][1], r["id"])
            if len(rows[0][1]) >= 1048576:
                result["body"] += "\n[Large message preview only]"
            return {"message": result}
        count = int(data[0])
        if not count:
            return {"items": []}
        ok, rows = client.fetch(f"{max(1,count-29)}:{count}",
                                "(UID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE REPLY-TO)])")
        if ok != "OK":
            return {"error": "Could not fetch messages."}
        return {"items": [parse(row[1], re.search(rb"UID (\d+)", row[0]).group(1).decode())
                          for row in reversed(rows) if isinstance(row, tuple)]}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def api(url, data=None, headers=None):
    request = urllib.request.Request(url, data, headers or {})
    with urllib.request.build_opener(NoRedirect).open(request, timeout=25) as response:
        return json.loads(response.read() or b"{}")


def microsoft(r):
    op = r["op"]
    if op in ("login", "poll"):
        client = os.environ.get("GROVE_MICROSOFT_CLIENT_ID")
        if not client:
            return {"error": "Microsoft app ID missing. Set GROVE_MICROSOFT_CLIENT_ID."}
        fields = dict(client_id=client)
        if op == "login":
            fields.update(scope="Files.Read" if r["provider"]=="OneDrive" else "User.Read Mail.Read Mail.Send")
        else:
            fields.update(grant_type="urn:ietf:params:oauth:grant-type:device_code",
                          device_code=r["secret"])
        try:
            result = api(AUTH + ("devicecode" if op == "login" else "token"),
                         urllib.parse.urlencode(fields).encode())
        except urllib.error.HTTPError as exc:
            if exc.code == 400 and json.loads(exc.read()).get("error") in ("authorization_pending", "slow_down"):
                return {"pending": True}
            return {"error": "Microsoft sign-in failed or expired. Check the app registration."}
        if op == "login":
            return {"code": result["user_code"], "device": result["device_code"],
                    "interval": result.get("interval", 5)}
        token = result["access_token"]
        if r["provider"]=="OneDrive":
            return {"token": token}
        me = api(GRAPH[:-1], headers={"Authorization": "Bearer " + token})
        return {"token": token, "user": me.get("mail") or me["userPrincipalName"]}
    headers = {"Authorization": "Bearer " + r["secret"], "Prefer": 'outlook.body-content-type="text"'}
    if op == "send":
        headers["Content-Type"] = "application/json"
        message = dict(subject=r["subject"], body=dict(contentType="Text", content=r["body"]),
                       toRecipients=[dict(emailAddress=dict(address=r["to"]))])
        api(GRAPH + "sendMail", json.dumps(dict(message=message)).encode(), headers)
        return {"sent": True}

    def convert(item):
        address = (item.get("from") or {}).get("emailAddress", {}).get("address", "")
        return dict(id=item["id"], sender=address, reply=address, subject=item.get("subject") or "(No subject)",
                    date=item["receivedDateTime"], body=item.get("body", {}).get("content", "")[:100000])

    if op == "read":
        return {"message": convert(api(GRAPH + "messages/" + urllib.parse.quote(r["id"], safe=""), headers=headers))}
    page = api(GRAPH + "mailFolders/inbox/messages?$top=30&$select=id,subject,from,receivedDateTime&$orderby=receivedDateTime%20desc", headers=headers)
    return {"items": [convert(item) for item in page["value"]]}


GMAIL = "https://gmail.googleapis.com/gmail/v1/users/me/"


def google_login(drive=False):
    import hashlib
    import secrets
    import time
    import webbrowser
    from http.server import BaseHTTPRequestHandler, HTTPServer

    client = os.environ.get("GROVE_GOOGLE_CLIENT_ID")
    if not client:
        return {"error": "Ferrite needs a Google desktop app registration."}
    state = secrets.token_urlsafe(32)
    verifier = secrets.token_urlsafe(64)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    result = {}

    class Callback(BaseHTTPRequestHandler):
        timeout = 3

        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urllib.parse.urlsplit(self.path)
            q = urllib.parse.parse_qs(path.query)
            if (self.headers.get("Host") != authority or path.path != "/"
                    or q.get("state") != [state] or not ("code" in q or "error" in q)):
                self.send_error(400)
                return
            result.update(q)
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            self.end_headers()
            self.wfile.write(b"Return to Ferrite to check your sign-in. You can close this tab.")

    with HTTPServer(("127.0.0.1", 0), Callback) as server:
        authority = "127.0.0.1:" + str(server.server_port)
        redirect = "http://" + authority + "/"
        args = dict(client_id=client, redirect_uri=redirect, response_type="code",
                    state=state, code_challenge=challenge, code_challenge_method="S256",
                    scope="https://www.googleapis.com/auth/drive.readonly" if drive else "https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.send")
        if not webbrowser.open("https://accounts.google.com/o/oauth2/v2/auth?" + urllib.parse.urlencode(args)):
            return {"error": "Could not open your default browser."}
        server.timeout = 1
        deadline = time.monotonic() + 180
        while not result and time.monotonic() < deadline:
            server.handle_request()
    if "error" in result or "code" not in result:
        return {"error": "Google sign-in was cancelled or timed out."}
    fields = dict(client_id=client, redirect_uri=redirect, grant_type="authorization_code",
                  code=result["code"][0], code_verifier=verifier)
    if os.environ.get("GROVE_GOOGLE_CLIENT_SECRET"):
        fields["client_secret"] = os.environ["GROVE_GOOGLE_CLIENT_SECRET"]
    token = api("https://oauth2.googleapis.com/token", urllib.parse.urlencode(fields).encode())["access_token"]
    if drive:
        return {"token": token}
    profile = api(GMAIL + "profile", headers={"Authorization": "Bearer " + token})
    return {"user": profile["emailAddress"], "token": token}


def gmail(r):
    if r["op"] == "login":
        return google_login()
    headers = {"Authorization": "Bearer " + r["secret"]}
    if r["op"] == "send":
        msg = EmailMessage()
        msg["From"], msg["To"], msg["Subject"] = r["user"], r["to"], r["subject"]
        msg.set_content(r["body"])
        headers["Content-Type"] = "application/json"
        raw = base64.urlsafe_b64encode(msg.as_bytes()).decode()
        api(GMAIL + "messages/send", json.dumps({"raw": raw}).encode(), headers)
        return {"sent": True}

    def fetch(uid, full=False):
        path = GMAIL + "messages/" + urllib.parse.quote(uid, safe="")
        if full:
            data = api(path + "?format=raw", headers=headers)["raw"]
            return parse(base64.urlsafe_b64decode(data + "==="), uid)
        data = api(path + "?format=metadata&metadataHeaders=From&metadataHeaders=Subject&metadataHeaders=Date", headers=headers)
        fields = {h["name"].lower(): h["value"] for h in data["payload"].get("headers", [])}
        return dict(id=uid, sender=fields.get("from", ""), subject=fields.get("subject", "(No subject)"),
                    date=fields.get("date", ""))

    if r["op"] == "read":
        return {"message": fetch(r["id"], True)}
    from concurrent.futures import ThreadPoolExecutor
    page = api(GMAIL + "messages?labelIds=INBOX&maxResults=30", headers=headers)
    with ThreadPoolExecutor(max_workers=5) as pool:
        return {"items": list(pool.map(fetch, [m["id"] for m in page.get("messages", [])]))}



def cloud_download(r, headers, google):
    from pathlib import Path
    import tempfile
    uid = r["id"]
    if not re.fullmatch(r"[a-zA-Z0-9_!.-]{1,512}",uid) or uid in (".",".."):
        raise ValueError
    uid = urllib.parse.quote(uid,safe="")
    if google:
        url = "https://www.googleapis.com/drive/v3/files/"+uid
        url += "/export?mimeType=application%2Fpdf" if r.get("pdf") else "?alt=media"
    else:
        url = GRAPH+"drive/items/"+uid+"/content"
    opener = urllib.request.build_opener(NoRedirect)
    try:
        response = opener.open(urllib.request.Request(url,headers=headers),timeout=45)
    except urllib.error.HTTPError as exc:
        if google or exc.code != 302:
            raise
        location = exc.headers["Location"]
        exc.close()
        parsed = urllib.parse.urlsplit(location)
        if parsed.scheme != "https" or not parsed.hostname or parsed.username is not None:
            raise ValueError
        # Microsoft returns a temporary file URL. Never forward the Graph token.
        response = opener.open(urllib.request.Request(location),timeout=45)
    path = Path(r["path"])
    with response, tempfile.NamedTemporaryFile(dir=path.parent,delete=False) as out:
        tmp = Path(out.name)
        try:
            size = 0
            while True:
                chunk = response.read(262144)
                if not chunk:
                    break
                size += len(chunk)
                if size > 1024**3:
                    return {"error":"File exceeds the 1 GiB transfer limit."}
                out.write(chunk)
            if size != int(response.headers.get("Content-Length",size)):
                raise ValueError
            out.close()
            if os.name=="nt":
                os.rename(tmp,path)
            else:
                os.link(tmp,path)
            return {"saved":True}
        except FileExistsError:
            return {"error":"Choose a new filename. Existing files are kept."}
        finally:
            out.close()
            tmp.unlink(missing_ok=True)


def cloud_request(r):
    google = r["provider"] == "Drive"
    if r["op"] in ("login", "poll"):
        return google_login(True) if google else microsoft(r)
    folder = r.get("folder") or "root"
    if not re.fullmatch(r"[a-zA-Z0-9_!.-]{1,512}", folder) or folder in (".",".."):
        return {"error": "Invalid folder identifier."}
    headers = {"Authorization": "Bearer " + r["secret"]}
    if r["op"]=="download":
        return cloud_download(r,headers,google)
    cursor = r.get("cursor")
    if google:
        params = dict(q=f"'{folder}' in parents and trashed = false", pageSize=100,
                      fields="nextPageToken,files(id,name,mimeType,webViewLink)", orderBy="folder,name_natural")
        if cursor:
            params["pageToken"] = cursor
        result = api("https://www.googleapis.com/drive/v3/files?" + urllib.parse.urlencode(params),headers=headers)
        return {"items":[dict(name=f["name"],id=f["id"],url=f.get("webViewLink",""),
                              pdf=f["mimeType"] in ("application/vnd.google-apps.document","application/vnd.google-apps.spreadsheet","application/vnd.google-apps.presentation"),folder=f["mimeType"]=="application/vnd.google-apps.folder")
                         for f in result["files"]], "next":result.get("nextPageToken")}
    base = GRAPH+"drive/"+("root" if folder=="root" else "items/"+urllib.parse.quote(folder,safe=""))+"/children"
    url = cursor or base+"?$select=id,name,webUrl,folder&$top=100"
    if not url.startswith("https://graph.microsoft.com/v1.0/"):
        raise ValueError
    result = api(url, headers=headers)
    return {"items":[dict(name=f["name"],id=f["id"],url=f.get("webUrl",""),folder="folder" in f)
                     for f in result["value"]], "next":result.get("@odata.nextLink")}


def run(r):
    if r["provider"] in ("Drive","OneDrive"):
        try:
            return cloud_request(r)
        except Exception:
            return {"error":"Storage unavailable. Check permissions or reconnect."}
    if r['provider'] == 'Gmail' and r['op'] == 'login':
        return google_login()
    for key in (["to"] if r["op"] == "send" else []) + ([] if r["provider"] == "Microsoft" else ["user"]):
        if not re.fullmatch(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}", r[key]):
            return {"error": "Enter one valid email address."}
    if "\r" in r["subject"] or "\n" in r["subject"]:
        return {"error": "Use one line for the subject."}
    if r['provider'] == 'Gmail' and r.get('oauth'):
        return gmail(r)
    return microsoft(r) if r["provider"] == "Microsoft" else imap_request(r)


if __name__ == "__main__":
    try:
        output = run(json.load(sys.stdin.buffer))
    except (imaplib.IMAP4.error, smtplib.SMTPAuthenticationError):
        output = {"error": "Mail server refused access. Check your email address and app password."}
    except Exception:
        output = {"error": "Mail request failed. Check connectivity or sign in again. Check Sent before retrying a send."}
    print(json.dumps(output))

