//! A private D-Bus session bus for the started apps ([`SessionBus`]).
//!
//! Apps expect a session bus: toolkits find the accessibility bus (AT-SPI) through
//! it, and portals, settings and notifications live on it. The host's bus, if there
//! is one, would let apps of different compositors see each other and reach the
//! host's services, so each compositor starts its own `dbus-daemon`. It activates
//! nothing: services on it are started by the compositor, under its supervision.

use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, BufRead, BufReader},
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
};

use proctree::{Command, Stdio, Supervisor, Tree};

/// A `dbus-daemon` that runs as long as this value lives.
pub(crate) struct SessionBus {
    daemon: Tree,
    /// Holds the socket and the configuration.
    dir: PathBuf,
    address: String,
}

impl SessionBus {
    /// Starts a session bus whose socket and configuration are in `dir`, which must
    /// not exist yet.
    pub(crate) fn start(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir(&dir)?;
        let mut supervisor = Supervisor::new();
        match start_daemon(&mut supervisor, &dir) {
            Ok((daemon, address)) => Ok(Self {
                daemon,
                dir,
                address,
            }),
            Err(err) => {
                let _ = fs::remove_dir_all(&dir);
                Err(err)
            }
        }
    }

    /// The address apps connect to (`DBUS_SESSION_BUS_ADDRESS`).
    pub(crate) fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for SessionBus {
    /// Stops the daemon, without waiting: its shim terminates it.
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Starts `dbus-daemon` with its socket and configuration in `dir`, and returns it
/// with its address once it listens.
fn start_daemon(supervisor: &mut Supervisor, dir: &Path) -> io::Result<(Tree, String)> {
    let config = dir.join("bus.conf");
    fs::write(&config, config_xml(&dir.join("bus")))?;
    let (read, write) = io::pipe()?;
    let mut daemon = supervisor.spawn(
        Command::new("dbus-daemon")
            .arg("--nofork")
            .arg("--nosyslog")
            .arg(OsString::from_iter([
                OsStr::new("--config-file="),
                config.as_os_str(),
            ]))
            .arg("--print-address=1")
            .stdin(Stdio::Null)
            .stdout(Stdio::Fd(OwnedFd::from(write))),
    )?;
    // The daemon prints its address once it listens
    let mut address = String::new();
    BufReader::new(read).read_line(&mut address)?;
    let address = address.trim().to_string();
    if address.is_empty() {
        let status = daemon
            .take_events()
            .and_then(|mut events| events.wait().ok().flatten());
        return Err(io::Error::other(format!("dbus-daemon exited: {status:?}")));
    }
    Ok((daemon, address))
}

/// A session bus configuration that listens on `socket` and activates nothing.
fn config_xml(socket: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <keep_umask/>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        xml_escape(&dbus_escape(socket.as_os_str())),
    )
}

/// Escapes a value for a D-Bus address: bytes other than `[-0-9A-Za-z_/.\*]` become
/// `%xx`.
fn dbus_escape(value: &OsStr) -> String {
    let mut escaped = String::new();
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-_/.\\*".contains(&byte) {
            escaped.push(byte as char);
        } else {
            escaped += &format!("%{byte:02x}");
        }
    }
    escaped
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_addresses() {
        assert_eq!(
            dbus_escape(OsStr::new("/run/user/1000/wayland-1.bus/bus")),
            "/run/user/1000/wayland-1.bus/bus"
        );
        assert_eq!(dbus_escape(OsStr::new("/tmp/a b,c")), "/tmp/a%20b%2cc");
    }
}
