use anyhow::{bail, Context, Result};
use dialoguer::{Confirm, Input};
use serde_json::Value;
use std::fs;
use std::io::{ErrorKind, IsTerminal};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use toml_edit::DocumentMut;

use game_mode::config::{self, Config};
use game_mode::game_mode_switch;

const SHARE_GREETD: &str = "/usr/share/game-mode/greetd";
const SUDOERS_TEMPLATE: &str = "/usr/share/game-mode/sudoers/greeter-greetd";
const SUDOERS_PATH: &str = "/etc/sudoers.d/greeter-greetd";
const ETC_DIR: &str = "/etc/game-mode";
const APPROVAL_ENV: &str = "/etc/game-mode/approval.env";
const VIGIL_CONFIG: &str = "/etc/greetd/vigil.toml";

const STATIC_FILES: &[&str] = &["bg.png"];
const TEMPLATE_FILES: &[&str] = &["config.toml"];

pub fn run() -> Result<()> {
    if unsafe { libc::geteuid() } != 0 {
        bail!("game-mode setup must run as root: sudo game-mode setup");
    }
    let interactive = std::io::stdin().is_terminal();

    let cfg = Config::load()?;
    let mut user = cfg.session.user.clone();
    let mut group = cfg.session.group.clone();
    let mut dir = cfg.session.dir.clone();
    let vt = cfg.terminal.vt;

    if interactive {
        println!("Configure the game session (Enter accepts the default):");
        user = Input::new()
            .with_prompt("  autologin user")
            .default(user)
            .interact_text()?;
        group = Input::new()
            .with_prompt("  group")
            .default(group)
            .interact_text()?;
        dir = Input::new()
            .with_prompt("  game library dir")
            .default(dir)
            .interact_text()?;
    } else {
        println!("Non-interactive: using user={user} group={group} dir={dir}");
    }

    let banner = share_banner_with_vigil(Path::new(VIGIL_CONFIG), &cfg.greeter.banner_file)
        .unwrap_or_else(|e| {
            println!("WARN: the login screen will not show approval messages: {e:#}");
            println!("      Set this in {VIGIL_CONFIG}, then restart greetd:");
            println!("      [greeter]");
            println!("      banner_file = \"{}\"", cfg.greeter.banner_file);
            cfg.greeter.banner_file.clone()
        });
    write_runtime_config(
        Path::new(config::CONFIG_TOML),
        vt,
        &user,
        &group,
        &dir,
        &banner,
    )?;
    ensure_games_identity(&user, &group)?;
    setup_games_dir(&dir, &group)?;
    apply_sysusers_tmpfiles();
    setup_greetd_dir()?;
    deploy_greetd_files(vt, &user)?;
    verify_greeter_binaries()?;
    install_sudoers(config::GREETER_USER)?;
    game_mode_switch::disarm();
    tailscale_approval_env()?;
    enable_services(interactive)?;
    print_next_steps();
    Ok(())
}

fn run_checked(program: &str, args: &[&str]) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .status()
        .with_context(|| format!("failed to run {program}"))?;
    if !status.success() {
        bail!("{program} {} failed ({status})", args.join(" "));
    }
    Ok(())
}

fn backup_if_changed(path: &Path, new_contents: &[u8]) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let current =
        fs::read(path).with_context(|| format!("failed to read {} for backup", path.display()))?;
    if current == new_contents {
        return Ok(());
    }
    let mut bak = path.with_added_extension("bak");
    let mut copies = 0;
    loop {
        match fs::read(&bak) {
            Ok(saved) if saved == current => {
                println!("{} is already saved in {}", path.display(), bak.display());
                return Ok(());
            }
            Ok(_) => {
                copies += 1;
                bak = path.with_added_extension(format!("bak.{copies}"));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => {
                return Err(e).with_context(|| format!("failed to read {}", bak.display()));
            }
        }
    }
    fs::write(&bak, current)
        .with_context(|| format!("failed to backup {} -> {}", path.display(), bak.display()))?;
    println!("Backed up {} -> {}", path.display(), bak.display());
    Ok(())
}

fn share_banner_with_vigil(vigil_config: &Path, banner: &str) -> Result<String> {
    let text = match fs::read_to_string(vigil_config) {
        Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
        read => read.with_context(|| format!("failed to read {}", vigil_config.display()))?,
    };
    let mut document: DocumentMut = text
        .parse()
        .with_context(|| format!("{} is not valid TOML", vigil_config.display()))?;
    let greeter = document
        .entry("greeter")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .with_context(|| format!("greeter in {} is not a table", vigil_config.display()))?;
    if let Some(existing) = greeter.get("banner_file") {
        let existing = existing
            .as_str()
            .filter(|path| !path.is_empty())
            .with_context(|| format!("banner_file in {} is not a path", vigil_config.display()))?;
        println!("{} already shows {existing}", vigil_config.display());
        return Ok(existing.to_string());
    }
    greeter.insert("banner_file", toml_edit::value(banner));

    let text = document.to_string();
    if let Some(dir) = vigil_config.parent() {
        fs::create_dir_all(dir)?;
    }
    let created = !vigil_config.exists();
    backup_if_changed(vigil_config, text.as_bytes())?;
    fs::write(vigil_config, text)
        .with_context(|| format!("failed to write {}", vigil_config.display()))?;
    if created {
        fs::set_permissions(vigil_config, fs::Permissions::from_mode(0o644))?;
    }
    println!("Set banner_file in {}", vigil_config.display());
    Ok(banner.to_string())
}

fn write_runtime_config(
    path: &Path,
    vt: u32,
    user: &str,
    group: &str,
    dir: &str,
    banner: &str,
) -> Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(existing) => update_runtime_config(&existing, vt, user, group, dir, banner)
            .with_context(|| format!("failed to update {}", path.display()))?,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            new_runtime_config(vt, user, group, dir, banner)
        }
        Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text).with_context(|| format!("failed to write {}", path.display()))?;
    println!("Wrote {}", path.display());
    Ok(())
}

fn update_runtime_config(
    existing: &str,
    vt: u32,
    user: &str,
    group: &str,
    dir: &str,
    banner: &str,
) -> Result<String> {
    let mut document: DocumentMut = existing.parse()?;
    let settings: [(&str, &str, toml_edit::Value); 5] = [
        ("terminal", "vt", i64::from(vt).into()),
        ("session", "user", user.into()),
        ("session", "group", group.into()),
        ("session", "dir", dir.into()),
        ("greeter", "banner_file", banner.into()),
    ];
    for (section, key, mut value) in settings {
        let table = document
            .entry(section)
            .or_insert_with(toml_edit::table)
            .as_table_like_mut()
            .with_context(|| format!("{section} is not a table"))?;
        match table.get_mut(key).and_then(|item| item.as_value_mut()) {
            Some(current) => {
                *value.decor_mut() = current.decor().clone();
                *current = value;
            }
            None => {
                table.insert(key, value.into());
            }
        }
    }
    Ok(document.to_string())
}

fn new_runtime_config(vt: u32, user: &str, group: &str, dir: &str, banner: &str) -> String {
    let command = toml::Value::Array(
        config::default_game_command()
            .into_iter()
            .map(toml::Value::String)
            .collect(),
    );
    format!(
        "# game-mode runtime configuration — written by `game-mode setup`.\n\
         # Read by the game-mode daemon, game-mode-dispatch, and the\n\
         # game-mode-wrapper session script. Re-run `sudo game-mode setup`\n\
         # after changing user/group/vt (identities and /etc/greetd are\n\
         # provisioned from these values); `command` is read live.\n\
         \n\
         [terminal]\n\
         vt = {vt}\n\
         \n\
         [session]\n\
         user = \"{user}\"\n\
         group = \"{group}\"\n\
         dir = \"{dir}\"\n\
         # argv game-mode-dispatch execs for an armed entry.\n\
         command = {command}\n\
         \n\
         [greeter]\n\
         # The login screen shows the approval messages and the countdown from\n\
         # this file. {VIGIL_CONFIG} must name the same file.\n\
         banner_file = {banner}\n",
        banner = toml::Value::from(banner),
    )
}

fn exists_group(name: &str) -> bool {
    Command::new("getent")
        .args(["group", name])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn exists_user(name: &str) -> bool {
    Command::new("getent")
        .args(["passwd", name])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn ensure_games_identity(user: &str, group: &str) -> Result<()> {
    if !exists_group(group) {
        println!("Creating group {group}...");
        run_checked("groupadd", &[group])?;
    }
    if !exists_user(user) {
        println!("Creating user {user}...");
        run_checked("useradd", &["-m", "-g", group, "-s", "/bin/bash", user])?;
    }
    Ok(())
}

fn setup_games_dir(dir: &str, group: &str) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("failed to create {dir}"))?;
    run_checked("chgrp", &["-R", group, dir])?;
    run_checked("chmod", &["-R", "g+rwxs", dir])?;
    Ok(())
}

fn apply_sysusers_tmpfiles() {
    let _ = Command::new("systemd-sysusers").status();
    let _ = Command::new("systemd-tmpfiles").arg("--create").status();
}

fn setup_greetd_dir() -> Result<()> {
    let greetd_dir = Path::new(config::GREETD_DIR);
    let greeter = config::GREETER_USER;
    fs::create_dir_all(greetd_dir.join("logs"))?;
    run_checked("chown", &["root:root", greetd_dir.to_str().unwrap()])?;
    run_checked("chmod", &["755", greetd_dir.to_str().unwrap()])?;
    let logs = greetd_dir.join("logs");
    run_checked(
        "chown",
        &[
            "-R",
            &format!("{greeter}:{greeter}"),
            logs.to_str().unwrap(),
        ],
    )?;
    Ok(())
}

fn install_static_file(src: &Path, dst: &Path) -> Result<()> {
    let shipped = fs::read(src).with_context(|| format!("failed to read {}", src.display()))?;
    backup_if_changed(dst, &shipped)?;
    fs::copy(src, dst)
        .with_context(|| format!("failed to copy {} -> {}", src.display(), dst.display()))?;
    Ok(())
}

fn deploy_greetd_files(vt: u32, games_user: &str) -> Result<()> {
    let greetd_dir = Path::new(config::GREETD_DIR);
    for name in STATIC_FILES {
        install_static_file(&Path::new(SHARE_GREETD).join(name), &greetd_dir.join(name))?;
    }
    for name in TEMPLATE_FILES {
        let src = Path::new(SHARE_GREETD).join(name);
        let text = fs::read_to_string(&src)
            .with_context(|| format!("failed to read template {}", src.display()))?
            .replace("{{vt}}", &vt.to_string())
            .replace("{{games_user}}", games_user);
        let dst = greetd_dir.join(name);
        backup_if_changed(&dst, text.as_bytes())?;
        let tmp = greetd_dir.join(format!("{name}.new"));
        fs::write(&tmp, text).with_context(|| format!("failed to write {}", tmp.display()))?;
        fs::rename(&tmp, &dst).with_context(|| format!("failed to install {}", dst.display()))?;
        run_checked("chown", &["root:root", dst.to_str().unwrap()])?;
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o644))?;
    }
    for stale in ["config_default.toml", "game_mode_login.toml"] {
        let _ = fs::remove_file(greetd_dir.join(stale));
    }
    println!("Deployed greetd configs to {}", greetd_dir.display());
    Ok(())
}

fn verify_greeter_binaries() -> Result<()> {
    for bin in [
        "/usr/bin/vigil",
        "/usr/bin/systemd-cat",
        "/usr/bin/gamescope",
    ] {
        if !Path::new(bin).exists() {
            bail!("{bin} not found — the login path cannot work without it");
        }
    }
    Ok(())
}

fn install_sudoers(greeter_user: &str) -> Result<()> {
    let text = fs::read_to_string(SUDOERS_TEMPLATE)
        .with_context(|| format!("failed to read {SUDOERS_TEMPLATE}"))?
        .replace("{{greeter_user}}", greeter_user);
    backup_if_changed(Path::new(SUDOERS_PATH), text.as_bytes())?;
    let tmp = format!("{SUDOERS_PATH}.tmp");
    fs::write(&tmp, text)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o440))?;
    if let Err(e) = run_checked("visudo", &["-c", "-f", &tmp]) {
        let _ = fs::remove_file(&tmp);
        return Err(e.context("rendered sudoers file failed visudo -c"));
    }
    fs::rename(&tmp, SUDOERS_PATH)?;
    println!("Installed {SUDOERS_PATH}");
    Ok(())
}

fn tailscale_approval_env() -> Result<()> {
    let out = match Command::new("tailscale")
        .args(["status", "--json"])
        .output()
    {
        Ok(out) => out,
        Err(_) => {
            println!("WARN: tailscale not installed — the passkey approval gate needs it.");
            println!("      pacman -S tailscale && sudo systemctl enable --now tailscaled");
            println!("      && sudo tailscale up, then re-run: sudo game-mode setup");
            return Ok(());
        }
    };
    if !out.status.success() {
        println!("WARN: tailscale is not running or not logged in.");
        println!("      sudo systemctl enable --now tailscaled && sudo tailscale up");
        println!("      then re-run: sudo game-mode setup");
        return Ok(());
    }
    let status: Value =
        serde_json::from_slice(&out.stdout).context("failed to parse `tailscale status --json`")?;
    let Some(fqdn) = status["Self"]["DNSName"]
        .as_str()
        .map(|s| s.trim_end_matches('.'))
    else {
        println!("WARN: could not determine the tailnet FQDN; skipping approval.env");
        return Ok(());
    };

    if Path::new(APPROVAL_ENV).exists() {
        println!("{APPROVAL_ENV} already exists; leaving it untouched");
    } else {
        fs::create_dir_all(ETC_DIR)?;
        let text = format!(
            "AG_RP_ID={fqdn}\n\
             AG_ORIGIN=https://{fqdn}\n\
             AG_DATA_DIR=/var/lib/access-gate\n\
             AG_CTRL_SOCKET=/run/access-gate/ctrl.sock\n\
             AG_APPROVE_BASE=https://{fqdn}/approve\n\
             AG_TIMEOUT=90\n\
             AG_VAPID_SUB=access-gate@{fqdn}\n"
        );
        fs::write(APPROVAL_ENV, text)?;
        fs::set_permissions(APPROVAL_ENV, fs::Permissions::from_mode(0o644))?;
        println!("Wrote {APPROVAL_ENV} (RP ID {fqdn})");
    }

    let served = Command::new("tailscale")
        .args(["serve", "--bg", "--https=443", "http://127.0.0.1:8730"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !served {
        println!("WARN: run manually: sudo tailscale serve --bg --https=443 http://127.0.0.1:8730");
    }
    Ok(())
}

fn enable_services(interactive: bool) -> Result<()> {
    run_checked("systemctl", &["daemon-reload"])?;
    run_checked("systemctl", &["enable", "game-mode.service"])?;
    run_checked("systemctl", &["enable", "access-gate-verifier.service"])?;
    if Path::new(APPROVAL_ENV).exists() {
        run_checked("systemctl", &["restart", "access-gate-verifier.service"])?;
    } else {
        println!("access-gate-verifier not started (no {APPROVAL_ENV} yet)");
    }

    let restart = interactive
        && Confirm::new()
            .with_prompt("Restart greetd now to apply the new greeter config?")
            .default(false)
            .interact()?;
    if restart {
        run_checked("systemctl", &["restart", "greetd.service"])?;
    } else {
        println!("Skipping greetd restart; apply later with: sudo systemctl restart greetd");
    }
    Ok(())
}

fn print_next_steps() {
    println!();
    println!("Setup complete. Remaining one-time steps:");
    println!("  1. Phone passkey enrollment (only while no key is enrolled):");
    println!("       sudo -u access-gate touch /var/lib/access-gate/enroll-open");
    println!("     then open https://<tailnet-fqdn>/enroll on the phone");
    println!("     (and https://<tailnet-fqdn>/setup for push notifications).");
    println!("  2. \"Discord\" non-Steam shortcut (with Steam closed, as the games user):");
    println!("       game-mode-steam-shortcut --name Discord --exe /usr/bin/game-mode-discord");
    println!("  3. Test the approval gate without a gamepad:");
    println!("       sudo -u greeter game-mode --test-approval");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const BANNER: &str = "/run/vigil/banner";

    fn vigil_config(name: &str, contents: Option<&str>) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("game-mode-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("greetd/vigil.toml");
        if let Some(contents) = contents {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
        }
        path
    }

    #[test]
    fn missing_vigil_config_is_created() {
        let path = vigil_config("missing", None);
        assert_eq!(share_banner_with_vigil(&path, BANNER).unwrap(), BANNER);
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "[greeter]\nbanner_file = \"/run/vigil/banner\"\n"
        );
    }

    #[test]
    fn existing_vigil_settings_and_comments_are_kept() {
        let before = "# mine\n[greeter]\nuser = \"alice\" # me\n\n[sessions]\ndefault = \"Desk\"\n";
        let path = vigil_config("existing", Some(before));
        share_banner_with_vigil(&path, BANNER).unwrap();
        let after = fs::read_to_string(&path).unwrap();
        assert_eq!(
            after.replace("banner_file = \"/run/vigil/banner\"\n", ""),
            before
        );
        let parsed: toml::Table = after.parse().unwrap();
        assert_eq!(parsed["greeter"]["banner_file"].as_str(), Some(BANNER));

        share_banner_with_vigil(&path, BANNER).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), after);
    }

    #[test]
    fn banner_file_chosen_for_vigil_wins() {
        let before = "greeter = { banner_file = \"/run/other/banner\" }\n";
        let path = vigil_config("chosen", Some(before));
        assert_eq!(
            share_banner_with_vigil(&path, BANNER).unwrap(),
            "/run/other/banner"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn vigil_config_that_cannot_be_extended_is_left_alone() {
        for (name, before) in [
            ("invalid", "not [ valid toml"),
            ("not-a-table", "greeter = 3\n"),
            ("not-a-path", "[greeter]\nbanner_file = 3\n"),
        ] {
            let path = vigil_config(name, Some(before));
            assert!(share_banner_with_vigil(&path, BANNER).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), before);
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("game-mode-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn second_setup_keeps_a_changed_command_and_comments() {
        let path = scratch("runtime-kept").join("etc/config.toml");
        let write = |user: &str| write_runtime_config(&path, 2, user, "games", "/games", BANNER);
        write("games").unwrap();
        let first = Config::load_from(path.to_str().unwrap()).unwrap();
        assert_eq!(first.session.command, config::default_game_command());

        let written = fs::read_to_string(&path).unwrap();
        let start = written.find("command = ").unwrap();
        let end = start + written[start..].find('\n').unwrap();
        let mine = "command = [\n  \"/usr/bin/gamescope\", # left screen\n  \"-O\", \"DP-1\",\n]";
        let changed = format!("{}{mine}{}", &written[..start], &written[end..])
            .replace("vt = 2", "vt = 2 # my seat");
        fs::write(&path, &changed).unwrap();

        write("games").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);

        write("player").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            changed.replace("user = \"games\"", "user = \"player\"")
        );
        let config = Config::load_from(path.to_str().unwrap()).unwrap();
        assert_eq!(config.session.command, ["/usr/bin/gamescope", "-O", "DP-1"]);
        assert_eq!(config.session.user, "player");
    }

    #[test]
    fn setup_completes_a_partial_runtime_config() {
        let path = scratch("runtime-partial").join("config.toml");
        fs::write(&path, "[session]\ncommand = [\"mine\"]\n").unwrap();
        write_runtime_config(&path, 3, "player", "players", "/srv/games", BANNER).unwrap();
        let config = Config::load_from(path.to_str().unwrap()).unwrap();
        assert_eq!(config.terminal.vt, 3);
        assert_eq!(config.session.user, "player");
        assert_eq!(config.session.group, "players");
        assert_eq!(config.session.dir, "/srv/games");
        assert_eq!(config.session.command, ["mine"]);
        assert_eq!(config.greeter.banner_file, BANNER);
    }

    #[test]
    fn changed_background_is_backed_up_and_the_backup_survives_later_setups() {
        let dir = scratch("background");
        let shipped = dir.join("shipped.png");
        let greetd = dir.join("greetd");
        fs::create_dir_all(&greetd).unwrap();
        let background = greetd.join("bg.png");
        let setup_with = |picture: &str| {
            fs::write(&shipped, picture).unwrap();
            install_static_file(&shipped, &background).unwrap();
            assert_eq!(fs::read_to_string(&background).unwrap(), picture);
        };
        let saved = |name: &str| fs::read_to_string(greetd.join(name)).unwrap();

        setup_with("shipped");
        setup_with("shipped");
        assert_eq!(file_names(&greetd), ["bg.png"]);

        fs::write(&background, "mine").unwrap();
        setup_with("shipped");
        setup_with("shipped");
        assert_eq!(file_names(&greetd), ["bg.png", "bg.png.bak"]);
        assert_eq!(saved("bg.png.bak"), "mine");

        setup_with("newly shipped");
        assert_eq!(saved("bg.png.bak"), "mine");

        fs::write(&background, "mine too").unwrap();
        setup_with("newly shipped");
        assert_eq!(saved("bg.png.bak"), "mine");
        assert_eq!(saved("bg.png.bak.2"), "mine too");

        fs::write(&background, "mine").unwrap();
        setup_with("newly shipped");
        assert_eq!(
            file_names(&greetd),
            ["bg.png", "bg.png.bak", "bg.png.bak.1", "bg.png.bak.2"]
        );
    }
}
