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
exec chromium --ozone-platform=wayland --disable-gpu --no-first-run \
	--no-default-browser-check --user-data-dir="${TMPDIR:-/tmp}/agent-compositor-chromium" \
	--window-size=700,500 --app="file://$dir/test-page.html" "$@"
