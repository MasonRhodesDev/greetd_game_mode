%bcond_without check

Name:           game-mode
Version:        0.3.1
Release:        1%{?dist}
Summary:        Console-style greetd game mode with gamepad entry and passkey approval
License:        MIT
URL:            https://github.com/MasonRhodesDev/greetd_game_mode
Source0:        %{url}/archive/v%{version}/%{name}-%{version}.tar.gz
Source1:        %{name}-%{version}-vendor.tar.xz

BuildRequires:  cargo-rpm-macros >= 24
BuildRequires:  systemd-rpm-macros
BuildRequires:  systemd-devel
BuildRequires:  openssl-devel
Requires:       bubblewrap
Requires:       greetd
Requires:       gamescope
Requires:       vigil
%{?systemd_requires}
Recommends:     steam
Recommends:     tailscale

%description
Turns a greetd machine into a console: pressing the gamepad Guide button at
the login greeter swaps the greetd config and boots straight into Steam Big
Picture (inside gamescope, under a bubblewrap home mask), gated by a phone
passkey approval (WebAuthn verifier + Web Push over tailscale). The package
installs files only; host provisioning is `sudo game-mode setup`.

%prep
%autosetup -p1 -a1
%cargo_prep -v vendor

%build
%cargo_build
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies

%install
%cargo_install
(cd verifier && %cargo_install)

install -Dpm0755 greetd/scripts/game-mode-wrapper.sh %{buildroot}%{_bindir}/game-mode-wrapper
install -Dpm0755 greetd/scripts/game-mode-discord %{buildroot}%{_bindir}/game-mode-discord
install -Dpm0755 greetd/scripts/game-mode-overlay %{buildroot}%{_bindir}/game-mode-overlay
install -Dpm0755 greetd/scripts/steamos-session-select %{buildroot}%{_bindir}/steamos-session-select

install -Dpm0644 dist/game-mode.service %{buildroot}%{_unitdir}/game-mode.service
install -Dpm0644 dist/game-mode-wol.service %{buildroot}%{_unitdir}/game-mode-wol.service
install -Dpm0644 dist/greetd-skip-initial.conf %{buildroot}%{_unitdir}/greetd.service.d/10-game-mode-skip-initial.conf
install -Dpm0644 dist/access-gate-verifier.service %{buildroot}%{_unitdir}/access-gate-verifier.service
install -Dpm0644 dist/game-mode.sysusers %{buildroot}%{_sysusersdir}/game-mode.conf
install -Dpm0644 dist/game-mode.tmpfiles %{buildroot}%{_tmpfilesdir}/game-mode.conf
install -Dpm0644 dist/70-game-mode-joystick.rules %{buildroot}%{_udevrulesdir}/70-game-mode-joystick.rules
install -d -m0700 %{buildroot}%{_sharedstatedir}/access-gate

for f in config.toml bg.png; do
    install -Dpm0644 "greetd/$f" "%{buildroot}%{_datadir}/game-mode/greetd/$f"
done
install -Dpm0644 dist/sudoers-greeter-greetd %{buildroot}%{_datadir}/game-mode/sudoers/greeter-greetd
install -Dpm0644 dist/binds.example %{buildroot}%{_datadir}/game-mode/binds.example

%if %{with check}
%check
%cargo_test
%endif

%post
%systemd_post game-mode.service game-mode-wol.service access-gate-verifier.service

%preun
%systemd_preun game-mode.service game-mode-wol.service access-gate-verifier.service

%postun
%systemd_postun_with_restart access-gate-verifier.service

%files
%license LICENSE LICENSE.dependencies
%doc README.md
%{_bindir}/game-mode
%{_bindir}/game-mode-steam-config
%{_bindir}/game-mode-watchdog
%{_bindir}/game-mode-steam-shortcut
%{_bindir}/game-mode-dispatch
%{_bindir}/game-mode-wol
%{_bindir}/access-gate-verifier
%{_bindir}/game-mode-wrapper
%{_bindir}/game-mode-discord
%{_bindir}/game-mode-overlay
%{_bindir}/steamos-session-select
%{_unitdir}/game-mode.service
%{_unitdir}/game-mode-wol.service
%{_unitdir}/greetd.service.d/10-game-mode-skip-initial.conf
%{_unitdir}/access-gate-verifier.service
%{_sysusersdir}/game-mode.conf
%{_tmpfilesdir}/game-mode.conf
%{_udevrulesdir}/70-game-mode-joystick.rules
%dir %attr(0700, access-gate, access-gate) %{_sharedstatedir}/access-gate
%{_datadir}/game-mode/

%changelog
* Thu Dec 31 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.3.1-1
- New: the login screen can show the approval messages, such as "Approval sent
  to your phone" or "Game mode entry denied". To turn this on, run
  sudo game-mode setup, then restart greetd or the computer. Restarting greetd
  ends the running session, so save your work first. If you skip this, game
  mode works as before without the messages.
- Setup keeps your changes in /etc/game-mode/config.toml. It saves a changed
  /etc/greetd/bg.png or /etc/greetd/config.toml beside the file before it
  replaces it, and never overwrites a backup.
- Security: update the web server library of the approval service, which had
  two known security holes. Restart the computer to be sure that the new
  version runs.

* Mon Dec 28 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.3.0-1
- Check before you upgrade: the "Hyprland (uwsm)" login entry is no longer
  part of this package. Make sure your desktop provides its own login entry.
- Check before you upgrade: the game session no longer exposes ~/.local/bin,
  PrismLauncher, Slay the Spire 2 or r2modman by default. If you use them, list
  them in /etc/game-mode/binds. /usr/share/game-mode/binds.example shows how.
- Do this once if you set up 0.2.4 or older: delete the line
  "source_profile = false" from /etc/greetd/config.toml. Without this, the
  login screen can hide desktop sessions that it cannot find on the PATH.
- Restart the computer after the upgrade.
- New: Steam Link can start game mode from the login screen with Wake-on-LAN.
  It still needs approval on your phone. It is off until you enable the
  game-mode-wol service.
- Big Picture starts on the 16:9 display with the highest resolution.
- The login screen appears about 1.6 seconds sooner on a normal boot.
- A failed switch to game mode no longer leaves game mode armed for the next
  login screen.
- Steam settings are applied to every Steam account on the machine, and every
  Bluetooth game controller is reconnected when Steam Input needs it.
- Security: update libraries with known security holes, and replace the library
  that sent the phone notifications. Your phone needs no new setup.

* Tue Aug 18 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.2.4-1
- Leave /usr/bin/start-hyprland owned by the stable Hyprland package; the
  game-mode session uses its private libexec launcher directly.

* Tue Aug 18 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.2.3-1
- Make the /usr/bin compatibility launcher a symlink to the canonical helper,
  avoiding RPM hardlinks across /usr/bin and /usr/libexec partitions.

* Tue Aug 18 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.2.2-1
- Rebuild through packaging-workflows v1.0.1 so the signed extra repository
  database is synchronized before resolving the Vigil dependency.

* Tue Aug 18 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.2.1-1
- Decouple authenticated UWSM startup from the system graphical target.
- Use a hyphen-free watchdog delegate so UWSM autoready resolves its unit.
- Reduce completed-session drain polling latency.
- Own the UWSM helper and login session entry so upgrades replace them.

* Thu Aug 13 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.2.0-1
- Static greetd config + armed dispatcher: /etc/greetd/config.toml is
  rendered once and never rewritten; game-mode-dispatch (new binary,
  permanent [initial_session]) execs the game session while the one-shot
  /run/game-mode/armed flag is fresh and exits to the vigil greeter
  otherwise. Deletes the config symlink swapping and the
  config_default/game_mode_login template pair.
- 5s entry countdown on the greeter (vigil banner_file) with gamepad-B
  cancel; approval progress lines surface on the banner too.
- Game session command moves to /etc/game-mode/config.toml
  ([session] command); greeter stderr journals via systemd-cat.
- Requires vigil instead of cage+regreet.

* Tue Jul 14 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.5-1
- Greeter: cage -m last -d — fullscreen on one output instead of a window
  centered across the multi-monitor span (cage cannot mirror outputs)

* Tue Jul 14 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.4-1
- Retire the Hyprland greeter: cage + regreet only. Drops greeter-launcher.sh,
  hypr.conf/hypr.lua, greeter-hint-sync, and the greeter config verification;
  the login path no longer depends on any compositor upgrade.

* Tue Jul 14 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.3-1
- Ship the launcher-based greeter chain: greeter-launcher.sh + hypr.lua in
  the greetd payload, uwsm-start-hyprland as /usr/bin/start-hyprland,
  Requires cage (the fallback compositor)

* Tue Jul 14 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.2-1
- setup: run greeter config verification as the greeter user with a
  throwaway XDG_RUNTIME_DIR (Hyprland refuses root; verify aborts unset)

* Fri Jul 03 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.1-1
- Fix first-run CI gates (see git log)

* Thu Jul 02 2026 Mason Rhodes <mrhodesdev@gmail.com> - 0.1.0-1
- Initial packaged release: runtime config in /etc/game-mode/config.toml,
  `game-mode setup` provisioning subcommand replaces install.sh
