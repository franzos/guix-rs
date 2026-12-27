# Guix GUI + Library (rust)

<p align="center">
  <img src="assets/logo.svg" alt="guix GUI" width="280">
</p>
<p align="center">
  The unofficial, missing GUI for day-to-day Guix usage — search, install, upgrade, and (with polkit) pull and reconfigure the system.
</p>

<p align="center">
  <a href="https://scorecard.dev/viewer/?uri=github.com/franzos/guix-rs"><img src="https://api.scorecard.dev/projects/github.com/franzos/guix-rs/badge" alt="OpenSSF Scorecard"></a>
</p>

## Description

Two pieces: a Rust library (`libguix`) that wraps the `guix` CLI and its machine-readable REPL, and a GUI (`guix-gui`, built on [Iced](https://iced.rs)) that uses the library to search packages, install / remove / upgrade them, and — with polkit — pull and reconfigure the system. The library surface also covers generation listing, switching, and rollback; the GUI doesn't expose those yet.

<p align="center">
  <img src="assets/home.png" alt="Home" width="18%">
  <img src="assets/search.png" alt="Search" width="18%">
  <img src="assets/installed.png" alt="Installed" width="18%">
  <img src="assets/updates.png" alt="Updates" width="18%">
  <img src="assets/settings.png" alt="Settings" width="18%">
</p>

## Install — GUI

Packaged on the [panther channel](https://codeberg.org/gofranz/panther). With the channel configured:

```bash
guix package -i guix-gui
```

Or build and run from source:

```bash
cargo run -p guix-gui --release
```

## Translations

The GUI ships in English plus German, Spanish, French, Italian, Brazilian Portuguese, and Simplified Chinese. It follows your system locale by default and falls back to English; you can also override the language in **Settings**, and the switch is live — no restart.

Strings live as [Fluent](https://projectfluent.org/) catalogues under [`guix-gui/i18n/`](guix-gui/i18n) — one `<lang>/guix-gui.ftl` per locale, embedded into the binary at build time. Adding a language is just dropping a new `i18n/<code>/guix-gui.ftl` (copy `en/` as the template) and rebuilding — no code change.

One caveat: only the English catalogue is hand-written. The rest are machine-translated and haven't had a native-speaker pass, so expect the odd rough edge. Corrections and new languages are very welcome — a PR against the relevant `.ftl` is the whole job.

## Build

The repo has a `manifest.scm` that pins every native dep `libguix` and `guix-gui` need — Rust toolchain, `gcc-toolchain` with `CC` set, `pkg-config`, `openssl` with `OPENSSL_DIR` set, plus the X11 / Wayland / Vulkan / fontconfig stack that Iced 0.14 (on wgpu) requires at build and run time.

```bash
guix shell -m manifest.scm -- cargo build --release
```

Or, à la carte:

```bash
guix shell rust rust:cargo gcc-toolchain -- sh -c "CC=gcc cargo build --release -p libguix"
```

## Usage — library

[![Crates.io](https://img.shields.io/crates/v/libguix.svg)](https://crates.io/crates/libguix)
[![Docs.rs](https://docs.rs/libguix/badge.svg)](https://docs.rs/libguix)

```toml
[dependencies]
libguix = "0.1"
```

```rust
use libguix::Guix;

let guix = Guix::discover().await?;
for hit in guix.package().search_fast("ripgrep").await? {
    println!("{} — {}", hit.name, hit.synopsis);
}
```

Long-running operations return an `Operation` with a coalesced event stream and a `CancelHandle`:

```rust
use futures_util::StreamExt;
use libguix::ProgressEvent;

let mut op = guix.package().install(&["ripgrep", "fd"])?;
while let Some(batch) = op.events_mut().next().await {
    for evt in batch {
        if let ProgressEvent::Line { text, .. } = evt {
            println!("{}", text);
        }
    }
}
op.await_completion().await?;
```

Except under `pkexec`, an operation runs in its own session, so Ctrl-C in a terminal doesn't reach it. A CLI built on libguix has to call `cancel()` or drop the `Operation` itself. `cancel().await` returns once the process is gone; a drop only takes effect while the Tokio runtime keeps running.

See `libguix/README.md` and `libguix/src/lib.rs` for the full surface.

## Polkit

Polkit is required **only for the privileged paths** — `SystemOps::reconfigure` / `reconfigure_latest` / `init`, `PullOps::as_root` and `ArchiveOps::authorize` — all of which need to mutate system state owned by root. Everything else (user-profile install/remove/upgrade, search, generation listing) runs unprivileged against `$GUIX_PROFILE` and needs no agent. (Library consumers that are already root, e.g. an installer on a TTY, can pass `Privilege::AlreadyRoot` to skip polkit entirely — see `libguix/README.md`.)

Three custom polkit actions ship under [`polkit/`](polkit):

- `org.libguix.system-reconfigure` — matches `/run/current-system/profile/bin/guix system …` (used for `system reconfigure` and `system init`)
- `org.libguix.system-pull` — matches `/run/current-system/profile/bin/guix pull …` (updates the root catalog at `/var/guix/profiles/per-user/root/current-guix`, used by `guix` in a root shell)
- `org.libguix.system-upgrade` — matches `/run/current-system/profile/bin/guix time-machine …` (used for `time-machine -- system reconfigure …`, which fetches the latest channels and reconfigures with them)

pkexec matches the program path and the first argument only, so `system-upgrade` covers any `guix time-machine -- …` command. All three use `auth_admin_keep`: for five minutes after you authenticate, any command from the same process that matches the action runs without another prompt. The prompt names the full command. Full rationale and install instructions are in [`polkit/README.md`](polkit/README.md).

### Authentication agent

`pkexec` only works if a polkit **authentication agent** is running in your session — the agent is what shows the password prompt. Without one, the privileged calls from the GUI will hang or fail silently. `libguix` detects this case and surfaces a clear error pointing at the polkit README.

Pick whichever agent matches your desktop:

| Agent | Notes |
|-------|-------|
| `lxqt-policykit-agent` | Lightweight, works under any WM. I run this one — `lxqt-policykit-agent &` from my session startup. |
| `polkit-gnome-authentication-agent-1` | GNOME |
| `polkit-kde-authentication-agent-1` | KDE Plasma |
| `mate-polkit`, `xfce-polkit`, `hyprpolkitagent` | matching desktops |

### Install the actions

The actions apply to Guix System only. Declare the policies via `polkit-service-type`. A reference package (`libguix-polkit`) lives in the [panther channel](https://codeberg.org/gofranz/panther) at `px/packages/libguix.scm` — lift it into any channel. See `polkit/README.md` for the `simple-service` snippet.

Verify:

```sh
pkaction --action-id org.libguix.system-reconfigure --verbose
pkaction --action-id org.libguix.system-pull        --verbose
pkaction --action-id org.libguix.system-upgrade     --verbose
```

## Packaging

For packagers — the app icon and a reference `.desktop` entry ship under [`assets/`](assets):

- [`assets/icon.svg`](assets/icon.svg) — square SVG. SVG icons are picked up directly by most desktops (GNOME, KDE, LXQt, Xfce) when installed to `share/icons/hicolor/scalable/apps/guix-gui.svg`. For desktops that insist on raster, render PNGs at 48/64/128/256 from the SVG.
- [`assets/guix-gui.desktop`](assets/guix-gui.desktop) — drop into `share/applications/`.

## Development

```bash
guix shell -m manifest.scm -- cargo test
```

`libguix` has a `live-tests` feature that actually shells out to a working `guix` on the host (rather than the controlled subprocess used by default). Off by default. The tests do real pulls and installs, so run them in a disposable VM, not on a daily-use machine:

```bash
guix shell -m manifest.scm -- cargo test -p libguix --features live-tests
```

Format via Podman (the rustfmt component isn't in the Guix toolchain):

```bash
podman run --rm -v $PWD:/work -w /work rust:latest \
  sh -c "rustup component add rustfmt && cargo fmt"
```

## License

Licensed per crate:

- **libguix** — MIT OR Apache-2.0 (permissive, so other tools can embed it freely). See `libguix/LICENSE-MIT` and `libguix/LICENSE-APACHE`.
- **guix-gui** — GPL-3.0-only (end-user binary). See the root `LICENSE` file.
