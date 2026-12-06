# Build loveme packages locally

The Arch, Debian, and RPM recipes package the terminal client, daemon, and systemd user unit. Build each package on its target distribution so it uses that distribution’s libraries.

## Debian

From the repository root, with Cargo and `dpkg-dev` available, run:

```sh
cargo build --release --locked -p loveme -p lovemed
bash packaging/deb/build.sh 0.1.0 loveme_0.1.0.deb
dpkg-deb --contents loveme_0.1.0.deb
```

## Arch and Fedora

Create `loveme-0.1.0.tar.gz` with a top-level `loveme-0.1.0/` directory containing the workspace, lockfile, license, and packaging recipes. For a committed source revision, `git archive --prefix=loveme-0.1.0/ -o loveme-0.1.0.tar.gz HEAD` produces that layout.

- **Arch.** Put the archive beside `arch/PKGBUILD` and run `makepkg` from that directory. The local recipe accepts a developer-supplied archive. Pin its checksum when preparing a release.
- **Fedora.** Put the archive in the RPM build tree’s `SOURCES` directory and run `rpmbuild -bb packaging/rpm/loveme.spec` from the repository root.

## Start the daemon after installation

Run `systemctl --user start lovemed.service` to start it for the current session. To start it on future logins too, run `systemctl --user enable lovemed.service`. Open `loveme` from an interactive terminal. Reminder notifications use `notify-send` when available.
