#!/bin/sh
# Serve the web build at http://localhost:8090 (a browser gives a page its storage and crypto
# on localhost or https only).
cd "$(dirname "$0")/dist" && exec python3 -m http.server "${1:-8090}"
