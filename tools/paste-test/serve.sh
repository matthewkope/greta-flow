#!/bin/bash
# Serve only the disposable fixture, on two different loopback origins.
set -euo pipefail
cd "$(dirname "$0")"
site=$(mktemp -d)
trap 'rm -rf "$site"' EXIT
cp index.html frame.html events.js "$site/"
cd "$site"
# Use the npm cache if available. No page scripts load from the network.
npm pack --prefer-offline --silent --ignore-scripts https://registry.npmjs.org/preact/-/preact-10.24.3.tgz
tar -xOf preact-10.24.3.tgz package/dist/preact.umd.js > preact.js
echo '690684b754dba8c5fa319e0961e4720a8b97157cc532ef8fee98dd1783391df5  preact.js' | shasum -a 256 -c -
rm preact-10.24.3.tgz
python3 - <<'PY'
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from pathlib import Path

with ThreadingHTTPServer(("127.0.0.1", 0), SimpleHTTPRequestHandler) as main, \
     ThreadingHTTPServer(("127.0.0.1", 0), SimpleHTTPRequestHandler) as frame:
    for page in [Path("index.html"), Path("events.js")]:
        page.write_text(page.read_text().replace("MAIN_PORT", str(main.server_port))
                        .replace("FRAME_PORT", str(frame.server_port)))
    Thread(target=frame.serve_forever, daemon=True).start()
    print(f"Open http://127.0.0.1:{main.server_port}/ and use only disposable test text.", flush=True)
    try:
        main.serve_forever()
    except KeyboardInterrupt:
        pass
PY
