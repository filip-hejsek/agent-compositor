#!/bin/sh
# Opens test-page.html as a Chromium app window. Extra arguments go to Chromium.
dir=$(cd "$(dirname "$0")" && pwd)
# GNOME turns middle click paste off by default, and Chromium follows it; the smoke
# test needs it, so give Chromium its own settings
config="${TMPDIR:-/tmp}/agent-compositor-chromium-config"
mkdir -p "$config/glib-2.0/settings"
printf '[org/gnome/desktop/interface]\ngtk-enable-primary-paste=true\n' \
	>"$config/glib-2.0/settings/keyfile"
export GSETTINGS_BACKEND=keyfile XDG_CONFIG_HOME="$config"
# Chrome for Testing (such as Playwright's) shows an infobar that would move the page
# down; Chromium refuses to run as root without --no-sandbox
browser=$(command -v chromium || command -v chromium-browser || command -v google-chrome) ||
	{ echo "chromium.sh: no chromium, chromium-browser or google-chrome" >&2; exit 127; }
[ "$(id -u)" -ne 0 ] || set -- --no-sandbox "$@"
exec "$browser" --disable-infobars --ozone-platform=wayland --disable-gpu --no-first-run \
	--no-default-browser-check --user-data-dir="${TMPDIR:-/tmp}/agent-compositor-chromium" \
	--window-size=700,500 --app="file://$dir/test-page.html" "$@"
