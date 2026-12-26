"""The browser's part of smoke.sh: sign in, enrol, upload, play."""

import base64
import hashlib
import hmac
import http.cookiejar
import json
import ssl
import struct
import sys
import time
import urllib.error
import urllib.request

url, ca, wav, password = sys.argv[1:]
opener = urllib.request.build_opener(
    urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=ca)),
    urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()),
)


def call(method, path, body=None, headers=None):
    headers = {"Origin": url, **(headers or {})}
    if body is not None and not isinstance(body, bytes):
        body = json.dumps(body).encode()
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(url + path, body, headers, method=method)
    try:
        with opener.open(request, timeout=300) as response:
            return response.status, response.headers, response.read()
    except urllib.error.HTTPError as error:
        sys.exit(f"{method} {path}: {error.code} {error.read()[:200]!r}")


def ok(method, path, body=None, headers=None):
    data = call(method, path, body, headers)[2]
    return json.loads(data) if data else None


def totp(secret):
    key = base64.b32decode(secret + "=" * (-len(secret) % 8))
    mac = hmac.digest(key, struct.pack(">Q", int(time.time()) // 30), hashlib.sha1)
    offset = mac[-1] & 0x0F
    number = struct.unpack(">I", mac[offset : offset + 4])[0] & 0x7FFFFFFF
    return f"{number % 1_000_000:06}"


ok("POST", "/api/auth/login", {"email": "admin@smoke.invalid", "password": password})
secret = ok("POST", "/api/auth/totp/enroll")["secret"]
ok("POST", "/api/auth/totp/confirm", {"code": totp(secret)})

group = ok("POST", "/api/groups", {"name": "Smoke"})["id"]
with open(wav, "rb") as file:
    audio = file.read()
upload = ok("POST", f"/api/groups/{group}/uploads", {"filename": "noise.wav", "size": len(audio)})["id"]
# A small first chunk, then more than any default body limit in one request.
for start, end in ((0, 1 << 20), (1 << 20, len(audio))):
    item = ok("PATCH", f"/api/uploads/{upload}", audio[start:end], {"Upload-Offset": str(start)})
stream = f"/api/items/{item['id']}/stream"

status, headers, data = call("GET", stream + "?format=original")
assert status == 200 and data == audio, "the original does not come back"

for _ in range(120):
    _, headers, _ = call("HEAD", stream + "?format=mp3")
    if headers["Content-Type"] == "audio/mpeg":
        break
    time.sleep(1)
else:
    sys.exit("no MP3 after two minutes")
status, headers, data = call("GET", stream + "?format=mp3", headers={"Range": "bytes=100-199"})
assert status == 206 and len(data) == 100, f"range request: {status}, {len(data)} bytes"
print(f"uploaded {len(audio)} bytes, streamed the original and the MP3")
