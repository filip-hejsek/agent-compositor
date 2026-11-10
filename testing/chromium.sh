#!/bin/sh
# Opens test-page.html as a Chromium app window. Extra arguments go to Chromium.
dir=$(cd "$(dirname "$0")" && pwd)
exec chromium --ozone-platform=wayland --disable-gpu --no-first-run \
	--no-default-browser-check --user-data-dir="${TMPDIR:-/tmp}/agent-compositor-chromium" \
	--window-size=700,500 --app="file://$dir/test-page.html" "$@"
