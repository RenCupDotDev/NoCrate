NoCrate + NoDaemon — Encrypted Container Suite (Rust)
=====================================================

Architecture:
- src/bin/nodaemon.rs : Background service (auto-started by CLI, TUI, and GUI on 127.0.0.1:47892)
- src/bin/nocli.rs    : Command-line client
- src/bin/notui.rs    : Terminal UI client (ratatui)
- src/bin/nogui.rs    : Desktop GUI client (egui)
- src/container.rs    : .nocrate file format, encryption, storage modes
- src/mount.rs        : FUSE worker (WinFsp on Windows, libfuse 2 elsewhere)
- src/rpc.rs          : NoDaemon client
- src/form.rs         : Form logic shared by the TUI and GUI
- src/platform.rs     : Operating-system helpers

Requirements:
- To run on Windows: WinFsp (https://winfsp.dev)
- To run on Linux: libfuse 2 and fusermount; the GUI on X11 also needs libxkbcommon-x11.
  On Ubuntu 24.04 or newer:
    sudo apt install libfuse2t64 fuse3 libxkbcommon-x11-0
- To build: Rust. With the windows-gnu toolchain, MinGW-w64 must also be on PATH:
    winget install BrechtSanders.WinLibs.POSIX.MSVCRT

Build and test:
    cargo build --release
    cargo test --release

The programs land in target/release. Keep them in the same folder: the clients
start the nodaemon program that sits next to them.

Windows installer (needs NSIS: winget install NSIS.NSIS):
    makensis -DVERSION=x.y.z installer/nocrate.nsi
It installs for the current user without administrator rights. For a silent
install, run the setup program with /S, plus /NOPATH to leave PATH alone.

Usage:
- GUI: nogui
- TUI: notui
- CLI:
    nocli create vault.nocrate --mode fixed --size 100
    nocli mount vault.nocrate Z:
    nocli info vault.nocrate
    nocli status
    nocli unmount Z:
    nocli stop-daemon

On Linux, mount to a folder instead of a drive letter:
    nocli mount vault.nocrate ./unlocked_vault
Vaults do not store owners or permissions, so chmod and chown have no effect there.

Closing the GUI or TUI (or finishing a CLI command) leaves drives mounted in the
background. `nocli stop-daemon` unmounts everything and stops NoDaemon.

Saving: dynamic and capped vaults are written to <vault>.saving and then swapped
into place, so a crash cannot damage the vault. This needs free disk space for a
second copy of the vault. Fixed vaults are still updated in place; back them up.

Vaults made with the earlier Python version still open and work.

License: GNU General Public License, version 3 or (at your option) any later
version. See the LICENSE file. NoCrate comes with no warranty.
