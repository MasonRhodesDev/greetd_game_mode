# Game Mode Service

A greetd-integrated couch gaming setup: press the Guide button on a gamepad at
the login greeter, approve the request with a passkey on your phone, and the
machine boots straight into Steam Big Picture inside gamescope. Exiting Steam
("Switch to Desktop") lands back on the greeter.

## Overview

Three cooperating pieces:

1. **game-mode daemon** (Rust, `src/`) — runs as the `greeter` user alongside
   greetd, listens for the gamepad Guide button while the greeter is on screen.
2. **Approval verifier** (Rust, `verifier/`) — a WebAuthn relying party +
   Web Push sender. Entering game mode requires a passkey approval from your
   phone; the approval is one notification tap + one biometric.
3. **greetd dispatch** — `/etc/greetd/config.toml` is one static file: a
   permanent `[initial_session]` running `game-mode-dispatch` and a
   `[default_session]` running the vigil greeter. The daemon arms a one-shot
   flag in `/run/game-mode` and restarts greetd; the dispatcher execs
   gamescope + Steam while the flag is fresh and exits to the greeter
   otherwise. No config is ever rewritten (vigil#29).

## Approval flow

```mermaid
sequenceDiagram
    participant Pad as Gamepad
    participant Daemon as game-mode daemon<br/>(greeter user, gilrs)
    participant Verifier as access-gate-verifier<br/>(user access-gate, tiny_http on 127.0.0.1,<br/>HTTPS via tailscale serve at the tailnet FQDN)
    participant Phone as Phone<br/>(passkey + push)
    participant Greetd as greetd

    Pad->>Daemon: Guide button at the greeter
    Note over Daemon: fail-closed gate, built into the binary (src/approval.rs)
    Daemon->>Verifier: one JSON request line on /run/access-gate/ctrl.sock<br/>(unix socket, 0660 access-gate:greeter)
    Verifier-->>Daemon: {"id"} reply, immediate
    Verifier->>Phone: Web Push "Enter game mode?" (Urgency: high)
    Daemon->>Daemon: show "Approval sent to your phone" on the login screen
    Phone->>Verifier: tap notification, approve page auto-fires the passkey prompt
    Phone->>Verifier: WebAuthn assertion (user verification required)
    Verifier-->>Daemon: verify, then {"status"} line on the same socket (no polling)
    Daemon->>Daemon: blank VT, rm /run/greetd.run
    Daemon->>Greetd: 5s cancel countdown (banner + gamepad B), arm /run/game-mode/armed,<br/>rm runfile + restart greetd (exact-match sudoers grants)
    Greetd->>Greetd: [initial_session] launches gamescope + Steam Big Picture (bwrap $HOME mask)
    Note over Daemon,Greetd: one-shot — the armed flag is consumed (and self-expires),<br/>and exiting Steam returns to the greeter
```

Test the gate without a gamepad: `sudo -u greeter game-mode --test-approval`

To disable the gate temporarily, set `AG_DISABLED=1` in
`/etc/game-mode/approval.env` and restart `game-mode.service` — the Guide
button then enters game mode directly, no push, no phone. Remove the line
(and restart) to re-arm. This opt-out is the only way past the gate; every
error path still fails closed.

Security model:

- **Trust is the single enrolled passkey** (phone secure element + biometric).
  The push notification carries no authority — anyone who sees it can only
  open the approve page, which requires the passkey assertion.
- The verifier's control plane is a unix socket owned `access-gate:greeter`
  mode 0660 — only the daemon can create requests (a localhost TCP port
  would be reachable by any local process). The tailnet-exposed web plane
  can answer requests but never create or read them.
- The WebAuthn origin is the machine's **Tailscale FQDN** served over HTTPS
  via `tailscale serve` (WebAuthn requires a real TLS origin; MagicDNS
  domains are on the Public Suffix List, so the FQDN is a valid RP ID).
- Deny, timeout, verifier down, daemon errors: all stay at the greeter
  (fail-closed). The daemon logs every outcome and shows it on the login
  screen. A refusal goes away after 10 seconds.

Components on disk after install:

| Path | What |
|---|---|
| `/usr/bin/game-mode` | daemon binary (incl. the approval client and the `setup` subcommand) |
| `/usr/bin/game-mode-wrapper` | game session entrypoint (bwrap home mask → Steam Big Picture) |
| `/usr/bin/steamos-session-select` | Steam "Switch to Desktop" hook (logs to `/tmp/steamos-session-select.log`) |
| `/usr/bin/access-gate-verifier` | verifier (Rust: webauthn-rs + web-push, `verifier/`) |
| `/usr/share/game-mode/greetd/` | greetd config templates, rendered into `/etc/greetd` by `game-mode setup` |
| `/etc/game-mode/config.toml` | runtime config (VT, session user/group, game library dir) — written by `game-mode setup` |
| `/run/access-gate/ctrl.sock` | control socket (created by the verifier at start) |
| `/etc/game-mode/approval.env` | verifier + daemon config (RP ID, socket, timeout, `AG_DISABLED` opt-out) |
| `/var/lib/access-gate/` | enrolled passkey, push subscription, VAPID key (system user `access-gate`) |
| `/etc/greetd/` | greeter + game session configs (rendered/deployed by `game-mode setup`) |
| `/etc/sudoers.d/greeter-greetd` | exact-match grants: restart greetd and remove the greetd runfile |

### One-time phone setup

After `sudo game-mode setup` (only while not already done):

1. **Enroll** — open `https://<tailnet-fqdn>/enroll` on the phone (after
   `sudo -u access-gate touch /var/lib/access-gate/enroll-open`), tap
   "Create passkey", save it in your phone's passkey provider (Google
   Password Manager, Bitwarden, …). Gated by the `enroll-open` flag file and
   only possible while no key is enrolled.
2. **Notifications** — open `https://<tailnet-fqdn>/setup`, tap "Enable
   notifications". Registers a Web Push subscription (sent with high urgency
   so a locked/dozing phone still buzzes). No extra app needed — the pushes
   go through the browser.

To redo either later:

```bash
sudo -u access-gate touch /var/lib/access-gate/enroll-open   # + delete credential.json first if re-enrolling
sudo -u access-gate touch /var/lib/access-gate/push-open
```

then open `https://<tailnet-fqdn>/enroll` or `/setup` on the phone.

Note: with Bitwarden as the provider you may get two biometric prompts
(vault unlock + passkey user verification). Google Password Manager does it
in one, or relax Bitwarden's vault timeout.

## Requirements

- Arch Linux (primary; Fedora best-effort via COPR). `[multilib]` enabled
  (Steam).
- Packages beyond the hard deps (`greetd`, `gamescope`, `vigil` — the
  greeter, from the [mason] repo / COPR solaris765/vigil): `steam`,
  `bubblewrap`, `swaybg`, `tailscale`, `discord`, `discover-overlay` (AUR).
- **Tailscale up and logged in** before running setup — the verifier's HTTPS
  origin is the tailnet FQDN.
- A phone on the tailnet with a passkey provider, and a gamepad with a
  Guide/Mode button.
- The game session autologin user, group, VT, and game library directory
  live in `/etc/game-mode/config.toml`, written interactively by
  `sudo game-mode setup` (defaults come from `src/config.rs`).

## Installation

Arch, from the [mason] pacman repo:

```ini
# /etc/pacman.conf
[mason]
# Import the signing key first: https://github.com/MasonRhodesDev/arch-repo#use-it
SigLevel = Required DatabaseRequired
Server = https://masonrhodesdev.github.io/arch-repo/x86_64
```

```bash
sudo pacman -Sy game-mode
```

Fedora (best-effort — steam is in RPM Fusion, tailscale in Tailscale's repo):

```bash
sudo dnf copr enable solaris765/game-mode
sudo dnf install game-mode
```

Nix, from this repository's flake (x86_64-linux and aarch64-linux):

```bash
nix build github:MasonRhodesDev/greetd_game_mode
```

The flake also has `overlays.default`, which adds `pkgs.game-mode`, and
`devShells.default` with the build tools. The package has the same files as the
Arch package, and its systemd units start the programs from the Nix store. It
does not set up the host. `game-mode setup` and the game session look for
`gamescope`, `vigil` and this package's own files under `/usr`, so they do not
work from the Nix store yet. The setup steps below are for Arch and Fedora.

The package installs files only. Provision the host afterwards:

```bash
sudo game-mode setup
```

`game-mode setup` prompts for the game-session user/group/library dir and
writes `/etc/game-mode/config.toml`, creates the games user, sets up
`/etc/greetd` permissions, renders the one static greetd config (vigil
greeter + game-mode-dispatch), sets `[greeter] banner_file` in
`/etc/greetd/vigil.toml` so that the login screen shows the approval messages
(your other settings in that file stay as they are, and a `banner_file` that
you already set is used), installs the sudoers grant, checks tailscale
+ writes the approval env, configures `tailscale serve`, and enables the
services. You can run it again after upgrades or to reconfigure.

A later run keeps what you changed in `/etc/game-mode/config.toml`, including
`[session] command` and your comments. It updates only your answers and
`banner_file`. It replaces two files in `/etc/greetd`: the login background
`bg.png`, and `config.toml`. If you changed one of them, setup first saves your
file beside it as `bg.png.bak` or `config.toml.bak`. It never overwrites a
backup. If that name is taken, it uses `.bak.1`, then `.bak.2`. To use your
file again, copy it back after setup. If your old `config.toml` has the line
`source_profile = false`, leave it out, because it can hide desktop sessions on
the login screen.

Note: setup offers to restart greetd at the end. The restart ends the running
desktop or game session, so save your work first.

## Usage

1. At the greeter, press the **Guide** button.
2. The phone buzzes with the approval push.
3. Tap the notification → fingerprint → a 5-second countdown shows on the
   greeter (vigil's banner; press **B** on the pad to cancel) → Steam Big
   Picture starts (HDR enabled in gamescope) on the highest-resolution
   16:9 display, falling back to the others in resolution order. To pin a
   display instead, add `"-O", "<connector>"` to `[session] command` in
   `/etc/game-mode/config.toml`.
4. In Big Picture: power menu → **Switch to Desktop** ends the session and
   returns to the greeter (Steam runs with `-steamos3`, which is what makes
   it invoke the `steamos-session-select` hook).

Game mode is one-shot by design: the armed flag is consumed at dispatch
(and self-expires after 60s regardless), so any later greetd restart lands
on the greeter.

### Remote wake from Steam Link (optional)

`game-mode-wol` lets the Steam Link app start game mode while the machine
sits at the greeter, with nobody at the desk. When Steam Link opens the
connect screen for a host it has streamed from before but cannot find, it
sends a Wake-on-LAN magic packet to UDP 9. The listener checks the packet
names one of this machine's own interface MACs (read from
`/sys/class/net` on every packet, never configured), applies the same
greeter checks as the Guide button, and sends the same phone approval,
showing the sender's address. Once approved, the normal switch runs. Steam
Link keeps retrying for up to five minutes and connects by itself once
Steam is up. The listener holds no Steam account state and speaks no Steam
protocol.

Enable it explicitly; it opens a UDP port on the LAN:

    sudo systemctl enable --now game-mode-wol

Limits:

- Only the Steam Link app sends the packet. Desktop Steam clients and
  Steam Decks acting as clients never send WOL, so they cannot wake a host
  sitting at the greeter.
- Steam Link learns the host's MAC from an earlier session, so the first
  pairing still has to happen with Steam running on the host.
- A magic packet is unauthenticated: anyone on the LAN can send one. The
  phone approval is the gate; the packet only starts it. `AG_DISABLED=1`
  disables that gate for this trigger too.
- Repeat packets within 30 seconds of a wake attempt are ignored, so one
  tap in Steam Link means at most one phone prompt.

## Filesystem mask

The game session runs Steam inside a bubblewrap sandbox with a curated view
of `$HOME`: secrets (.ssh, .gnupg, browser profiles, repos, …) are absent,
and `$HOME` is read-only except for explicit binds. The wrapper
(`greetd/scripts/game-mode-wrapper.sh`) exposes Steam, Discord and the common
engine save dirs (Godot, Unity, Valve). If a game needs more, such as a mod
manager or launcher state, list it in `/etc/game-mode/binds`, one
`rw <path>` or `ro <path>` per line, relative to the session user's home;
`/usr/share/game-mode/binds.example` has the format. The session refuses to
start if bubblewrap is unavailable.

## Discord Integration

Discord runs **inside** the gamescope session with full controller support:

- **Client**: launch the "Discord" non-Steam shortcut from Big Picture once
  per session — it runs `discord` in the sandbox under Steam's reaper, so
  gamescope presents the window natively and Steam Input's desktop layout
  drives it (right stick/pad = mouse, A = click). Its `~/.config/discord`
  state is bound in, so login carries over from the desktop. Pressing Guide
  and returning to BP leaves it running in the background: voice and the
  overlay stay live until you "Stop" it from BP.
  (Autostarting Discord outside Steam was tried and reverted: windows of
  clients Steam didn't launch lack gamescope's STEAM_GAME tagging and can't
  be presented properly.)
- **In-game voice overlay**: `discover-overlay` (X11 backend under
  gamescope's Xwayland, autostarted by the wrapper with retries; log at
  `/tmp/discover-overlay.log`) renders who's talking over BP and games.
- **Decky Loader** (Big Picture QAM plugins): install once under the game
  user's `~/homebrew` (https://decky.xyz) and enable its
  `plugin_loader.service`.

The "Discord" non-Steam shortcut is written into `shortcuts.vdf` by
`game-mode-steam-shortcut` (Rust, binary-VDF, idempotent, backs the file up;
requires Steam to be closed). One-time, as the games user:

```bash
game-mode-steam-shortcut --name Discord --exe /usr/bin/game-mode-discord
```

discover-overlay needs no
config: its defaults show the voice overlay whenever you're in a channel
(`discover-overlay --configure` on the desktop only to restyle/reposition).

First-use notes:

- The first time the overlay connects, Discord shows an authorization prompt —
  approve it once (works in-session via the controller with the Discord
  shortcut focused, or on the desktop).
- Discord's default mic mode is already **Voice Activity**; only check
  Settings → Voice & Video if you previously set push-to-talk.

## Logging & troubleshooting

| Where | What |
|---|---|
| `/etc/greetd/logs/game-mode.log` | daemon (RUST_LOG=game_mode=debug in the unit) |
| `/etc/greetd/logs/game-mode-wol.log` | Wake-on-LAN listener: received magic packets and their outcome |
| `journalctl -u access-gate-verifier` | verifier: requests, push sends (logs FCM status), WebAuthn verifies |
| `/tmp/steamos-session-select.log` | Switch to Desktop invocations + `steam -shutdown` exit |
| `/tmp/game-mode-watchdog.log` | idle-config decisions + black-screen watchdog recoveries |
| `journalctl -u greetd` | session starts/ends |

**Black-screen prevention:**
`-steamos3` gives Steam console-style idle suspend; if system suspend is
masked/inhibited the attempt wedges BP black. `game-mode-steam-config` (run by
the wrapper before Steam) zeroes Steam's idle-suspend exactly when suspend is
unavailable and restores it when it isn't, and `game-mode-watchdog` recovers
CEF GPU-crash black screens in-session (webhelper restart + controller
re-sync) without touching running games.

Known gotchas:

- The greeter is vigil, which talks straight to DRM/libinput: no
  compositor sits in the login path at all, so a compositor upgrade cannot
  break it.
- **Guide button does nothing after boot**: greetd only honours
  `[initial_session]` when `/run/greetd.run` is absent; the daemon removes
  it before each entry (sudoers grant). If entries stop working, check that
  grant survives (`sudo -u greeter sudo -n /usr/bin/rm -f /run/greetd.run`).
- **No push arrives with the phone locked**: pushes are sent with
  `Urgency: high`; if they still don't arrive, exempt the browser from
  battery optimization on the phone.

## License

MIT — see [LICENSE](LICENSE).
