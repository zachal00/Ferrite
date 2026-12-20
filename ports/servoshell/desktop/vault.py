"""Standalone Ferrite vault. The browser only receives explicitly shared web data."""
import json
import os
import secrets
import sys
import tempfile
import time
from pathlib import Path
from urllib.parse import urlsplit
import tkinter as tk
from tkinter import filedialog, messagebox, ttk

from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from cryptography.hazmat.primitives.kdf.scrypt import Scrypt

import csv
import io
import queue
import re
import threading
import webbrowser
from html.parser import HTMLParser
from urllib.parse import urlencode, parse_qs


def read_export(path):
    with Path(path).open("rb") as source:
        raw = source.read(16_000_001)
    if len(raw) > 16_000_000:
        raise ValueError("Export too large")
    return raw.decode("utf-8-sig")


def web_url(value):
    try:
        if not value or len(value) > 8192 or "\\" in value or any(ord(c)<32 for c in value):
            return False
        url = urlsplit(value)
        return (url.scheme in ("http", "https") and bool(url.hostname)
                and url.username is None and url.port != 0)
    except ValueError:
        return False


class Bookmarks(HTMLParser):
    def __init__(self):
        super().__init__()
        self.items = {}
        self.href = None

    def handle_starttag(self, tag, attrs):
        if tag == "a":
            self.href = dict(attrs).get("href")
            self.title = []

    def handle_data(self, data):
        if self.href:
            self.title.append(data)

    def handle_endtag(self, tag):
        if tag == "a" and self.href:
            if web_url(self.href):
                label = "".join(self.title).strip() or self.href
                self.items.setdefault(self.href, label[:256])
            self.href = None


def parse_export(text, kind, existing):
    if kind == "bookmarks":
        parser = Bookmarks()
        parser.feed(text)
        parser.close()
        return [[url, label] for url, label in parser.items.items() if url not in existing]
    if kind == "history":
        data = json.loads(text)
        if isinstance(data, dict):
            data = data.get("Browser History", data.get("history"))
        if not isinstance(data, list):
            raise ValueError
        found = {}
        for item in data:
            if isinstance(item, dict):
                url = item.get("url")
                if isinstance(url, str) and web_url(url) and url not in existing:
                    found.setdefault(url, str(item.get("title") or url)[:256])
        return list(map(list, found.items()))
    reader = csv.DictReader(io.StringIO(text, newline=""), strict=True)
    fields = [s.strip().lower() for s in reader.fieldnames or []]
    if len(set(fields)) != len(fields) or not {"url","username","password"} <= set(fields):
        raise ValueError
    reader.fieldnames = fields
    records = {}
    for row in reader:
        url, user, password = row["url"], row["username"], row["password"]
        if (None in row or not web_url(url) or user is None or not password
                or "\0" in user+password or len(user)+len(password)>16384):
            continue
        key = url+"  /  "+user
        if key not in existing:
            records.setdefault(key, [url,user,password])
    return records


# Optional hosted identity service. Only the public project key belongs in Ferrite.
def authenticate(project, key, provider):
    import base64
    import hashlib
    import urllib.request
    from http.server import HTTPServer, BaseHTTPRequestHandler

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self,*args):
            return None

    class Callback(BaseHTTPRequestHandler):
        def log_message(self,*args):
            pass

        def setup(self):
            self.request.settimeout(3)
            super().setup()

        def do_GET(self):
            target = urlsplit(self.path)
            args = parse_qs(target.query)
            if (self.headers.get("Host") != "127.0.0.1:48765" or target.path != "/callback"
                    or len(args.get("code",[])) != 1):
                self.send_error(400)
                return
            self.server.code = args["code"][0]
            self.send_response(200)
            self.send_header("Content-Type","text/plain")
            self.send_header("Cache-Control","no-store")
            self.send_header("Referrer-Policy","no-referrer")
            self.end_headers()
            self.wfile.write(b"Return to Ferrite to check your sign-in.")

    auth = "https://"+project+".supabase.co/auth/v1/"
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip("=")
    params = dict(provider=provider, redirect_to="http://127.0.0.1:48765/callback",
                  code_challenge=challenge, code_challenge_method="s256")
    if provider == "azure":
        params["scopes"] = "email"
    with HTTPServer(("127.0.0.1",48765),Callback) as server:
        server.timeout = 1
        server.code = None
        if not webbrowser.open(auth+"authorize?"+urlencode(params)):
            raise RuntimeError
        deadline = time.monotonic()+180
        while not server.code and time.monotonic()<deadline:
            server.handle_request()
        if not server.code:
            raise TimeoutError
        payload = json.dumps(dict(auth_code=server.code,code_verifier=verifier)).encode()
    opener = urllib.request.build_opener(NoRedirect())
    req = urllib.request.Request(auth+"token?grant_type=pkce",payload,
                                 {"apikey":key,"Content-Type":"application/json"})
    with opener.open(req,timeout=15) as res:
        result = json.loads(res.read(262144))
    user = result["user"]
    if not user.get("id") or not result.get("access_token") or not user.get("email"):
        raise ValueError
    return user["email"], min(3600,int(result["expires_in"]))



MAGIC = b"GROVE1\0"
LIMIT = 8_000_000


def derive(password, salt):
    return Scrypt(salt=salt, length=32, n=2**17, r=8, p=1).derive(password.encode())


def load_bytes(path):
    with path.open("rb") as f:
        data = f.read(LIMIT + 1)
    if not data.startswith(MAGIC) or len(data) > LIMIT:
        raise ValueError("Invalid vault")
    return data


class Vault:
    def __init__(self, path, password, create=False):
        self.path = path
        self.last = None
        if create:
            if len(password) < 14:
                raise ValueError("Use at least 14 characters")
            self.header = MAGIC + secrets.token_bytes(16)
            self.key = AESGCM(derive(password, self.header[len(MAGIC):]))
            self.data = {"logins": {}, "bookmarks": [], "history": [], "session": []}
            self.save()
        else:
            raw = load_bytes(path)
            self.header = raw[:len(MAGIC)+16]
            self.key = AESGCM(derive(password, self.header[len(MAGIC):]))
            self.refresh()

    def refresh(self):
        raw = load_bytes(self.path)
        if self.last == raw:
            return False
        if not raw.startswith(self.header):
            raise ValueError("Vault replaced")
        n = len(self.header)
        self.data = json.loads(self.key.decrypt(raw[n:n+12], raw[n+12:], self.header))
        self.last = raw
        return True

    def save(self):
        nonce = secrets.token_bytes(12)
        raw = self.header + nonce + self.key.encrypt(nonce, json.dumps(self.data).encode(), self.header)
        if len(raw) > LIMIT:
            raise ValueError("Vault too large")
        if self.last is None:
            with self.path.open("xb") as f:
                f.write(raw)
        else:
            with tempfile.NamedTemporaryFile(dir=self.path.parent, delete=False) as f:
                tmp = Path(f.name)
                f.write(raw)
            try:
                if load_bytes(self.path) != self.last:
                    raise ValueError("Concurrent update")
                os.replace(tmp, self.path)
            finally:
                tmp.unlink(missing_ok=True)
        self.last = raw


def pages(items):
    result = {}
    for item in items:
        if isinstance(item, list) and len(item) == 2 and all(isinstance(x, str) for x in item):
            url = urlsplit(item[0])
            if url.scheme in ("https", "http") and url.hostname and not url.username and not url.password:
                result.setdefault(item[0], item[1][:256])
    return list(map(list, result.items()))


def exchange(vault, profile, history):
    local = json.loads(profile.read_bytes()) if profile.exists() else {}
    shared = {}
    for key, limit in (("bookmarks", 1500), ("history", 300)):
        if key == "history" and not history:
            continue
        old = pages(vault.data[key])
        merged = pages(local.get(key, []) + old)[:limit]
        if merged != old:
            vault.data[key] = merged
            vault.save()
        shared[key] = merged
    return shared


class Window:
    def __init__(self, root, profile):
        self.root, self.profile = root, profile
        root.title("Ferrite  /  Vault and sync")
        root.geometry("650x740")
        root.minsize(620, 690)
        root.configure(bg="#0b3429")
        tk.Label(root, text="Ferrite Accounts & Vault", font=("Georgia", 22), bg="#0b3429", fg="#e4f4df").pack(pady=18)
        self.accounts = ttk.Frame(root,padding=(18,10,18,0))
        self.accounts.pack(fill="x",padx=18)
        self.account_panel()
        self.frame = ttk.Frame(root, padding=18)
        self.frame.pack(fill="both", expand=True, padx=18, pady=(0,18))
        self.status = tk.StringVar()
        self.vault = None
        self.touch()
        root.bind_all("<KeyPress>", self.touch)
        root.bind_all("<ButtonPress>", self.touch)
        self.login()
        root.after(1000, self.tick)

    def touch(self, *_):
        self.active = time.monotonic()

    def clear(self):
        for widget in self.frame.winfo_children():
            widget.destroy()
        self.status.set("")

    def account_panel(self):
        self.account = tk.StringVar(value="Optional sign-in for this window. Imports work offline.")
        ttk.Label(self.accounts,textvariable=self.account,wraplength=530).pack(anchor="w")
        row = ttk.Frame(self.accounts)
        row.pack(anchor="w",pady=6)
        self.providers = []
        for name, provider in (("Google","google"),("Microsoft","azure"),("Apple","apple")):
            button = ttk.Button(row,text="Sign in with "+name,command=lambda p=provider:self.signin(p))
            button.pack(side="left")
            self.providers.append(button)
        self.logout = ttk.Button(row,text="Sign out",command=self.signout,state="disabled")
        self.logout.pack(side="left")
        ttk.Label(self.accounts,text="Import browser data",font=("Segoe UI",12)).pack(anchor="w",pady=(10,3))
        row = ttk.Frame(self.accounts)
        row.pack(anchor="w")
        for name, kind in (("Bookmarks HTML","bookmarks"),("Chrome history JSON","history")):
            ttk.Button(row,text=name,command=lambda k=kind:self.migrate(k)).pack(side="left")
        ttk.Label(self.accounts,text="For passwords, unlock or create a vault below, then choose Import passwords.",wraplength=520).pack(anchor="w",pady=6)
        ttk.Separator(self.accounts).pack(fill="x",pady=9)

    def signout(self):
        self.emit({"identity":""})
        self.account.set("Signed out of Ferrite in this window.")
        self.logout.configure(state="disabled")
        for button in self.providers:
            button.configure(state="normal")
        if getattr(self,"expiry",None):
            self.root.after_cancel(self.expiry)
            self.expiry = None

    def signin(self, provider):
        project = os.environ.get("GROVE_AUTH_PROJECT","")
        key = os.environ.get("GROVE_AUTH_PUBLISHABLE_KEY","")
        if not re.fullmatch("[a-z0-9]{20}",project) or not key.startswith("sb_publishable_"):
            self.account.set("Provider sign-in needs a configured Ferrite Auth project. Local imports are available.")
            return
        for button in self.providers:
            button.configure(state="disabled")
        self.account.set("Finish signing in through your system browser…")
        result = queue.Queue()
        def worker():
            try:
                result.put(authenticate(project,key,provider))
            except Exception:
                result.put(None)
        def poll():
            if result.empty():
                self.root.after(250,poll)
                return
            answer = result.get()
            if not answer:
                self.signout()
                self.account.set("Sign-in failed or timed out. Check provider configuration.")
                return
            email, seconds = answer
            self.emit({"identity":email[:180]})
            self.account.set("Signed in as "+email[:180])
            self.logout.configure(state="normal")
            self.expiry = self.root.after(seconds*1000,self.signout)
        threading.Thread(target=worker,daemon=True).start()
        poll()

    def migrate(self, kind):
        passwords = kind=="passwords"
        if passwords and not self.vault:
            return
        if passwords and not messagebox.askokcancel("Password import",
                "Choose a password CSV you exported yourself. The file contains readable passwords. Remove it after checking the import. Notes and verification codes are skipped."):
            return
        pattern = {"bookmarks":"*.html *.htm","history":"*.json","passwords":"*.csv"}[kind]
        path = filedialog.askopenfilename(filetypes=[(kind.title(),pattern)])
        if not path:
            return
        try:
            if passwords:
                existing = self.vault.data["logins"]
            else:
                profile = json.loads(self.profile.read_bytes()) if self.profile.exists() else {}
                existing = {entry[0] for entry in profile.get(kind,[])}
            items = parse_export(read_export(path),kind,existing)
        except Exception:
            self.status.set("Cannot read export. Use UTF-8 HTML, Chrome history JSON or a password CSV with URL, Username and Password.")
            return
        limit = 1500 if kind=="bookmarks" else max(0,300-len(existing))
        count = len(items) if passwords else min(limit,len(items))
        if not count:
            self.status.set("No new supported entries or the history is full.")
            return
        destination = "the encrypted vault" if passwords else "this local browser profile"
        if not messagebox.askyesno("Ferrite import",f"Add {count} {kind} to {destination}? Existing entries are kept. Duplicate or unsupported entries are skipped."):
            return
        if passwords:
            try:
                if self.vault.refresh():
                    self.reset()
                    self.status.set("Vault changed. Retry the import.")
                    return
                existing.update(items)
                self.vault.save()
                self.reset()
                self.status.set(f"Imported {count} logins. Check them before removing your CSV.")
            except Exception:
                self.failed()
        else:
            self.emit({kind:items[:count]})
            self.status.set(f"Sent {count} entries to Ferrite. Only valid web addresses are kept.")



    def login(self):
        self.vault = None
        self.clear()
        f = self.frame
        ttk.Label(f, text="Unlock an existing vault or create an encrypted file.", font=("Segoe UI", 12)).pack(anchor="w")
        ttk.Label(f, text="Choose a private synced folder to share it between PCs. Use the same file on both. Keep a backup. A lost passphrase cannot be recovered.", wraplength=470).pack(anchor="w", pady=12)
        ttk.Label(f, text="Vault passphrase").pack(anchor="w")
        self.password = ttk.Entry(f, show="*")
        self.password.pack(fill="x", pady=5)
        ttk.Button(f, text="Unlock file", command=lambda:self.unlock(False)).pack(anchor="w", pady=5)
        ttk.Label(f, text="For new files only, repeat the passphrase (14+ characters)").pack(anchor="w", pady=(16,0))
        self.confirm = ttk.Entry(f, show="*")
        self.confirm.pack(fill="x", pady=5)
        ttk.Button(f, text="Create new vault", command=lambda:self.unlock(True)).pack(anchor="w", pady=5)
        ttk.Label(f, textvariable=self.status, wraplength=460).pack(anchor="w")

    def unlock(self, create):
        pwd = self.password.get()
        if create and (len(pwd)<14 or pwd!=self.confirm.get()):
            self.status.set("Use at least 14 characters and match both entries.")
            return
        name = (filedialog.asksaveasfilename(defaultextension=".grove", initialfile="Private.grove")
                if create else filedialog.askopenfilename())
        if not name:
            return
        try:
            self.vault = Vault(Path(name), pwd, create)
        except Exception:
            self.status.set("Cannot create or unlock this file. Check the passphrase and use a new filename when creating.")
            return
        self.clear()
        self.touch()
        self.panel()

    def panel(self):
        f = self.frame
        top = ttk.Frame(f)
        top.pack(fill="x")
        ttk.Label(top, text="Locks after 5 minutes of inactivity").pack(side="left")
        ttk.Button(top, text="Lock", command=self.root.destroy).pack(side="right")
        ttk.Button(top,text="Import passwords (CSV)",command=lambda:self.migrate("passwords")).pack(side="right")
        self.names = ttk.Combobox(f, state="readonly")
        self.names.pack(fill="x", pady=6)
        self.names.bind("<<ComboboxSelected>>", self.select)
        self.fields = []
        for label in ("Site or label", "Username", "Password"):
            row = ttk.Frame(f)
            row.pack(fill="x", pady=2)
            ttk.Label(row, text=label, width=15).pack(side="left")
            entry = ttk.Entry(row, show="*" if label=="Password" else "")
            entry.pack(side="left", fill="x", expand=True)
            self.fields.append(entry)
        buttons = ttk.Frame(f)
        buttons.pack(anchor="w", pady=8)
        for name, fn in (("New",self.reset),("Generate",self.generate),("Show / hide",self.reveal),("Save",self.store),("Delete",lambda:self.store(True))):
            ttk.Button(buttons, text=name, command=fn).pack(side="left")
        self.reset()
        ttk.Separator(f).pack(fill="x", pady=6)
        self.auto, self.history = tk.BooleanVar(),tk.BooleanVar()
        ttk.Checkbutton(f, text="Merge bookmarks every 30 seconds while unlocked", variable=self.auto, command=self.sync).pack(anchor="w")
        ttk.Checkbutton(f, text="Include history", variable=self.history).pack(anchor="w")
        ttk.Label(f, text="Merging adds entries to local browser data. Deletions do not propagate.",wraplength=480).pack(anchor="w")
        row = ttk.Frame(f)
        row.pack(anchor="w",pady=6)
        ttk.Button(row,text="Share saved session",command=lambda:self.session(True)).pack(side="left")
        ttk.Button(row,text="Import shared session",command=lambda:self.session(False)).pack(side="left")
        ttk.Label(f,textvariable=self.status,wraplength=480).pack(anchor="w")

    def reset(self):
        self.names.set("")
        self.names.configure(values=sorted(self.vault.data["logins"]))
        for field in self.fields:
            field.delete(0, "end")
        self.fields[2].configure(show="*")

    def select(self, *_):
        item = self.vault.data["logins"][self.names.get()]
        for field, value in zip(self.fields, item):
            field.delete(0,"end")
            field.insert(0,value)
        self.fields[2].configure(show="*")

    def generate(self):
        self.fields[2].delete(0,"end")
        self.fields[2].insert(0,secrets.token_urlsafe(24))

    def reveal(self):
        entry=self.fields[2]
        entry.configure(show="" if entry.cget("show") else "*")

    def store(self, delete=False):
        values = [field.get() for field in self.fields]
        if not values[0] or not values[2]:
            self.status.set("Enter a site and password.")
            return
        key = values[0]+"  /  "+values[1]
        try:
            if self.vault.refresh():
                self.reset()
                self.status.set("The file changed. Select the entry again.")
                return
            records = self.vault.data["logins"]
            if delete:
                if key not in records or not messagebox.askyesno("Ferrite","Delete this saved login?"):
                    return
                del records[key]
            else:
                if key in records and not messagebox.askyesno("Ferrite","Replace this saved login?"):
                    return
                records[key]=values
            self.vault.save()
            self.reset()
            self.status.set("Saved.")
        except Exception:
            self.failed()

    def failed(self):
        self.login()
        self.status.set("File changed or unavailable. Locked to avoid overwriting changes.")

    def emit(self, data):
        print(json.dumps(data),flush=True)

    def session(self, publish):
        try:
            if publish:
                data=json.loads(self.profile.read_bytes()) if self.profile.exists() else {}
                if not data.get("session"):
                    self.status.set("Save a session under Tabs first.")
                    return
                self.vault.data["session"]=data["session"][:50]
                self.vault.save()
                self.status.set("Saved session shared.")
            elif self.vault.data["session"] and messagebox.askyesno("Ferrite","Replace the locally saved session?"):
                self.emit({"session":self.vault.data["session"]})
                self.status.set("Use Tabs to reopen the session.")
            else:
                self.status.set("No session imported.")
        except Exception:
            self.failed()

    def sync(self):
        if self.auto.get():
            try:
                if self.vault.refresh():
                    self.reset()
                self.emit(exchange(self.vault,self.profile,self.history.get()))
                self.status.set("Merged at "+time.strftime("%H:%M:%S"))
                self.next_sync=time.monotonic()+30
            except Exception:
                self.failed()

    def tick(self):
        if self.vault:
            if time.monotonic()-self.active>300:
                self.root.destroy()
                return
            if self.auto.get() and time.monotonic()>=self.next_sync:
                self.sync()
        self.root.after(1000,self.tick)


if __name__=="__main__":
    root=tk.Tk()
    Window(root,Path(sys.argv[1]))
    root.mainloop()

