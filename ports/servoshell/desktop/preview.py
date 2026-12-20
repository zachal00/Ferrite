"""Read-only local previews. No macros, remote relationships or archive extraction."""
import os
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path
from xml.etree import ElementTree as ET


def pdf_tool(name):
    path = shutil.which(name)
    if not path or not Path(path).is_absolute():
        raise ValueError
    if os.name == "nt" and not Path(path).resolve().is_relative_to(Path(os.environ["ProgramFiles"]).resolve()):
        raise ValueError
    return path


def preview(path, page):
    ext = path.suffix.lower()
    if ext == ".pdf":
        if path.stat().st_size > 200_000_000 or page < 1:
            raise ValueError
        args = [pdf_tool("pdftoppm"), "-png", "-singlefile", "-scale-to", "1600",
                "-f", str(page), "-l", str(page), str(path)]
        return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                              timeout=25, check=True).stdout
    if ext in (".docx", ".odt"):
        if path.stat().st_size > 32_000_000:
            raise ValueError
        with zipfile.ZipFile(path) as archive:
            item = archive.getinfo("word/document.xml" if ext == ".docx" else "content.xml")
            if item.file_size > 8_000_000:
                raise ValueError
            xml = archive.read(item).decode("utf-8-sig")
        if "<!DOCTYPE" in xml or "<!ENTITY" in xml:
            raise ValueError
        tree = ET.fromstring(xml)
        lines = []
        for node in tree.iter():
            if node.tag.split("}")[-1] in ("p","h"):
                lines.append("".join(node.itertext()))
                if len(lines) > 20000:
                    break
        text = "\n".join(lines)
    elif ext in (".txt", ".md", ".csv", ".log"):
        with path.open(encoding="utf-8-sig",errors="replace") as f:
            text = f.read(300001)
    else:
        raise ValueError
    return (text[:300000] + ("\n[Preview shortened]" if len(text)>300000 else "")).encode()


if __name__ == "__main__":
    sys.stdout.buffer.write(preview(Path(sys.argv[1]), int(sys.argv[2])))
