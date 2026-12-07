#!/bin/sh
# Opens test-page.html as a Chromium app window. Extra arguments go to Chromium.
dir=$(cd "$(dirname "$0")" && pwd)
browser=$(command -v chromium || command -v chromium-browser || command -v google-chrome) ||
	{
		echo "chromium.sh: no chromium, chromium-browser or google-chrome" >&2
		exit 127
	}

# A profile per compositor: instances started in one compositor share it (a second
# one hands its window over to the first), while compositors running at the same
# time (smoke tests from other checkouts) don't. The instance that creates it waits
# for Chromium and removes it; the others hand over and exit.
base="${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}/agent-compositor-chromium-$(basename "${WAYLAND_DISPLAY:-wayland-0}")"
if [ -d "$base" ] && ! kill -0 "$(cat "$base/owner" 2>/dev/null)" 2>/dev/null; then
	rm -rf "$base" # left by an owner that was killed
fi
owner=
if mkdir -m 700 "$base" 2>/dev/null; then
	owner=1
	echo $$ >"$base/owner"
	trap 'rm -rf "$base"' EXIT
	trap 'exit 143' TERM
	trap 'exit 130' INT
fi

# GNOME turns middle click paste off by default, and Chromium follows it; the smoke
# test needs it, so give Chromium its own settings
mkdir -p "$base/config/glib-2.0/settings"
printf '[org/gnome/desktop/interface]\ngtk-enable-primary-paste=true\n' \
	>"$base/config/glib-2.0/settings/keyfile"
export GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME="$base/config"
# Chrome for Testing (such as Playwright's) shows an infobar that would move the page
# down; Chromium refuses to run as root without --no-sandbox
[ "$(id -u)" -ne 0 ] || set -- --no-sandbox "$@"
set -- --disable-infobars --ozone-platform=wayland --disable-gpu --no-first-run \
	--no-default-browser-check --user-data-dir="$base/profile" \
	--window-size=700,500 --app="file://$dir/test-page.html" "$@"
[ -n "$owner" ] || exec "$browser" "$@"
"$browser" "$@"
