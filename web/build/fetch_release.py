"""Refresh release.json from the latest GitHub release, then run build.py.

    python3 web/build/fetch_release.py

The download and what's new pages only link files listed in release.json, so a
file missing from a release never becomes a broken link.
"""
import json
import os
import urllib.request

URL = "https://api.github.com/repos/ims-asb/ember/releases/latest"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "release.json")

req = urllib.request.Request(URL, headers={"Accept": "application/vnd.github+json", "User-Agent": "ember-site-build"})
r = json.load(urllib.request.urlopen(req, timeout=20))
data = {
    "assets": [{"name": a["name"], "size": a["size"], "url": a["browser_download_url"]} for a in r["assets"]],
    "name": r["name"] or r["tag_name"],
    "published": r["published_at"],
    "tag": r["tag_name"],
    "url": r["html_url"],
}
with open(OUT, "w") as f:
    json.dump(data, f, sort_keys=True)
print(f"{data['tag']}: {len(data['assets'])} files")
