//! The secrets encrypted with systemd credentials: `systemd-creds` in and out of
//! `SECRETS_CRED`, and `tsmusic secrets edit`. Setup and `secrets edit` keep plain secrets
//! in a private directory in `/run`, which lives in memory. An editor may still keep copies
//! of its own, vim and neovim are told not to.

use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, bail};
use cliclack::{confirm, intro, log, outro, outro_cancel};
use tokio::signal::unix::{Signal, SignalKind, signal};

use super::{
    plan,
    system::{self, Runner, install_file},
};
use crate::secrets::{CREDENTIAL_NAME, Secrets, SecretsError};

/// The credential is named, so systemd refuses it under any other name.
fn name_arg() -> String {
    format!("--name={CREDENTIAL_NAME}")
}

/// Encrypts the file `source` into `SECRETS_CRED`, which only root reads. The new file is
/// decrypted once to check it and replaces the old one in a single rename, so a failure
/// leaves the old secrets as they were.
pub fn encrypt(runner: &mut Runner, source: &Path) -> anyhow::Result<()> {
    let encrypted = runner.secret_file("secrets.cred")?;
    let check = runner.secret_file("check.toml")?;
    let name = name_arg();
    let [source_arg, encrypted_arg, check_arg] =
        [source, &encrypted, &check].map(|path| path.display().to_string());
    // Not bound to PCR 7, the state of Secure Boot: an update of the firmware or of its keys
    // would lock the secrets out for good.
    runner.run(&[
        "systemd-creds",
        "encrypt",
        &name,
        "--tpm2-pcrs=",
        &source_arg,
        &encrypted_arg,
    ])?;
    runner.run(&[
        "systemd-creds",
        "decrypt",
        &name,
        &encrypted_arg,
        &check_arg,
    ])?;
    if !runner.dry_run() {
        let same = fs::read(source).context("cannot read the secrets to compare them")?
            == fs::read(&check).context("cannot read the decrypted secrets")?;
        if !same {
            bail!("the encrypted secrets do not decrypt to the same text, nothing was changed");
        }
    }
    install_file(
        runner,
        &encrypted,
        plan::SECRETS_CRED_NEW,
        "0600",
        ("root", "root"),
    )?;
    runner.run(&["mv", "-f", plan::SECRETS_CRED_NEW, plan::SECRETS_CRED])
}

/// Decrypts `SECRETS_CRED` into a new file in the private directory and returns it.
pub fn decrypt(runner: &mut Runner) -> anyhow::Result<PathBuf> {
    let plain = runner.secret_file("secrets.toml")?;
    let name = name_arg();
    let target = plain.display().to_string();
    runner.run(&[
        "systemd-creds",
        "decrypt",
        &name,
        plan::SECRETS_CRED,
        &target,
    ])?;
    Ok(plain)
}

/// Decrypts `SECRETS_CRED` into the plain `SECRETS_FILE`, which the bot reads only when it
/// is its own and private.
pub fn decrypt_to_plain(runner: &mut Runner) -> anyhow::Result<()> {
    let plain = decrypt(runner)?;
    install_secrets_file(runner, &plain)
}

/// Writes `text` as the plain `SECRETS_FILE` through the private directory, so the
/// passwords never pass through the temporary directory on the disk.
pub fn install_plain(runner: &mut Runner, text: &str) -> anyhow::Result<()> {
    let plain = write_plain(runner, text)?;
    install_secrets_file(runner, &plain)
}

fn install_secrets_file(runner: &mut Runner, plain: &Path) -> anyhow::Result<()> {
    let service = plan::SERVICE;
    install_file(
        runner,
        plain,
        plan::SECRETS_FILE,
        "0600",
        (service, service),
    )
}

/// Puts `text` into a new file in the private directory, to install or encrypt it from there.
pub fn write_plain(runner: &mut Runner, text: &str) -> anyhow::Result<PathBuf> {
    let plain = runner.secret_file("secrets.toml")?;
    if !runner.dry_run() {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&plain)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .context("cannot write the secrets into the private directory")?;
    }
    Ok(plain)
}

/// `tsmusic secrets edit`: decrypts the secrets, opens them in the editor, checks them like
/// the bot would, encrypts them again and restarts a running service.
pub fn edit() -> anyhow::Result<()> {
    if !system::is_root() {
        bail!("the secrets are encrypted by root, run it as root: sudo tsmusic secrets edit");
    }
    let _lock = system::lock()?;
    system::remove_stale_secrets()?;
    let cred = system::look(plan::SECRETS_CRED, false)? == Some(true);
    let drop_in = system::look(plan::DROP_IN_FILE, false)? == Some(true);
    match (cred, drop_in) {
        (false, _) => bail!(
            "the secrets are not encrypted, edit {} itself, `sudo tsmusic setup` encrypts them",
            plan::SECRETS_FILE
        ),
        (true, false) => bail!(
            "the service does not get {} yet, run `sudo tsmusic setup` first",
            plan::SECRETS_CRED
        ),
        (true, true) => {}
    }
    let _signals = hold_signals()?;
    intro(" tsmusic secrets edit ")?;
    match edit_steps() {
        Err(err) if super::is_cancel(&err) => {
            outro_cancel("Cancelled, the secrets stay as they were.")?;
            Ok(())
        }
        result => result,
    }
}

fn edit_steps() -> anyhow::Result<()> {
    let mut runner = Runner::new(false);
    let plain = decrypt(&mut runner)?;
    let before = fs::read_to_string(&plain).context("cannot read the decrypted secrets")?;
    loop {
        open_editor(&plain)?;
        let after = fs::read_to_string(&plain).context("cannot read the edited secrets")?;
        match edited(&before, &after) {
            Edited::Unchanged => {
                outro(
                    "No changes, the secrets stay as they were. An editor that returns at once \
                     needs its wait option, like `code --wait`.",
                )?;
                return Ok(());
            }
            Edited::Valid => break,
            Edited::Invalid(err) => {
                log::error(err.to_string())?;
                if !confirm("Edit them again? No keeps the old secrets.")
                    .initial_value(true)
                    .interact()?
                {
                    outro_cancel("The secrets stay as they were.")?;
                    return Ok(());
                }
            }
        }
    }
    encrypt(&mut runner, &plain)?;
    if system::service_active() {
        runner
            .run(&["systemctl", "restart", plan::SERVICE])
            .context(
                "the secrets are saved, but the service did not restart, \
                 `journalctl -u tsmusic` shows why",
            )?;
        outro("Saved, the service restarted with the new secrets.")?;
    } else {
        outro("Saved, the service reads them when it starts.")?;
    }
    Ok(())
}

/// What the admin did to the secrets in the editor.
#[derive(Debug)]
enum Edited {
    Unchanged,
    Valid,
    /// Never encrypted, the service would not start with it.
    Invalid(SecretsError),
}

fn edited(before: &str, after: &str) -> Edited {
    if before == after {
        return Edited::Unchanged;
    }
    match Secrets::parse(after, Path::new(plan::SECRETS_CRED)) {
        Ok(_) => Edited::Valid,
        Err(err) => Edited::Invalid(err),
    }
}

/// While the editor runs, a hangup of the terminal or Ctrl-C reaches only the editor, so this
/// process lives to remove the plain secrets. The editor gets the default handling back when
/// it starts.
fn hold_signals() -> anyhow::Result<Vec<Signal>> {
    [
        SignalKind::interrupt(),
        SignalKind::hangup(),
        SignalKind::terminate(),
        SignalKind::quit(),
    ]
    .into_iter()
    .map(|kind| signal(kind).context("cannot catch the signals while the editor runs"))
    .collect()
}

fn open_editor(file: &Path) -> anyhow::Result<()> {
    let variables = ["SUDO_EDITOR", "VISUAL", "EDITOR"]
        .map(|name| std::env::var_os(name).map(|value| value.to_string_lossy().into_owned()));
    let (program, args) = editor_command(variables, system::in_path("editor"));
    let status = Command::new(&program)
        .args(&args)
        .arg(file)
        .status()
        .with_context(|| format!("cannot start the editor {program}"))?;
    if !status.success() {
        bail!("the editor {program} failed ({status}), the secrets stay as they were");
    }
    Ok(())
}

/// The first of `$SUDO_EDITOR`, `$VISUAL` and `$EDITOR` that is set, then Debian's `editor`,
/// then `vi`. The value may carry options, like `code --wait`.
fn editor_command(variables: [Option<String>; 3], has_editor: bool) -> (String, Vec<String>) {
    let line = variables
        .into_iter()
        .flatten()
        .find(|value| !value.trim().is_empty())
        .unwrap_or_else(|| if has_editor { "editor" } else { "vi" }.to_owned());
    let mut words = line.split_whitespace().map(str::to_owned);
    let program = words.next().unwrap_or_else(|| "vi".to_owned());
    let mut args: Vec<String> = words.collect();
    // They keep swap, backup and undo files and their history in the home of root, on the disk.
    let name = Path::new(&program)
        .file_name()
        .and_then(|name| name.to_str());
    if matches!(name, Some("vim" | "nvim")) {
        args.extend(
            [
                "-n",
                "-i",
                "NONE",
                "--cmd",
                "set nobackup nowritebackup noundofile",
            ]
            .map(str::to_owned),
        );
    }
    (program, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "/run/tsmusic-secrets-XXXXXX";

    #[test]
    fn encrypting_checks_the_result_and_replaces_the_old_file_at_once() {
        let mut runner = Runner::new(true);
        encrypt(&mut runner, Path::new(&format!("{RUN}/secrets.toml"))).unwrap();
        assert_eq!(
            runner.take_shown(),
            [
                format!(
                    "systemd-creds encrypt --name=secrets --tpm2-pcrs= {RUN}/secrets.toml \
                     {RUN}/secrets.cred"
                ),
                format!("systemd-creds decrypt --name=secrets {RUN}/secrets.cred {RUN}/check.toml"),
                format!(
                    "install -m 0600 -o root -g root {RUN}/secrets.cred \
                     /etc/tsmusic/secrets.cred.new"
                ),
                "mv -f /etc/tsmusic/secrets.cred.new /etc/tsmusic/secrets.cred".to_owned(),
            ]
        );
    }

    #[test]
    fn decrypted_secrets_go_through_memory_and_belong_to_the_bot() {
        let mut runner = Runner::new(true);
        decrypt_to_plain(&mut runner).unwrap();
        assert_eq!(
            runner.take_shown(),
            [
                format!(
                    "systemd-creds decrypt --name=secrets /etc/tsmusic/secrets.cred \
                     {RUN}/secrets.toml"
                ),
                format!(
                    "install -m 0600 -o tsmusic -g tsmusic {RUN}/secrets.toml \
                     /etc/tsmusic/secrets.toml"
                ),
            ]
        );
    }

    #[test]
    fn new_plain_secrets_go_through_memory_and_belong_to_the_bot() {
        let mut runner = Runner::new(true);
        install_plain(&mut runner, "[teamspeak]\n").unwrap();
        assert_eq!(
            runner.take_shown(),
            [format!(
                "install -m 0600 -o tsmusic -g tsmusic {RUN}/secrets.toml \
                 /etc/tsmusic/secrets.toml"
            )]
        );
        let plain = write_plain(&mut Runner::new(true), "x").unwrap();
        assert_eq!(plain, Path::new(RUN).join("secrets.toml"));
        assert!(!plain.exists());
    }

    #[test]
    fn invalid_secrets_are_never_encrypted() {
        let valid = "[teamspeak]\nchannel_password = \"lobby\"\n";
        assert!(matches!(edited(valid, valid), Edited::Unchanged));
        assert!(matches!(edited("", valid), Edited::Valid));
        let Edited::Invalid(err) = edited(valid, "[teamspeak]\nnick = \"hunter2\"\n") else {
            panic!("an unknown key must be refused");
        };
        assert!(!err.to_string().contains("hunter2"), "{err}");
    }

    fn command(variables: [Option<&str>; 3], has_editor: bool) -> (String, Vec<String>) {
        editor_command(variables.map(|value| value.map(str::to_owned)), has_editor)
    }

    #[test]
    fn the_editor_comes_from_sudo_editor_then_visual_then_editor() {
        let nano = ("nano".to_owned(), Vec::new());
        assert_eq!(
            command([Some("nano"), Some("code"), Some("ed")], false),
            nano
        );
        assert_eq!(command([Some("  "), Some("nano"), Some("ed")], false), nano);
        assert_eq!(command([None, None, Some("nano")], false), nano);
        assert_eq!(command([None, None, None], true).0, "editor");
        assert_eq!(command([None, None, None], false).0, "vi");
        assert_eq!(
            command([None, Some("code --wait"), None], false),
            ("code".to_owned(), vec!["--wait".to_owned()])
        );
    }

    #[test]
    fn vim_and_neovim_keep_no_copies_on_the_disk() {
        for editor in ["vim", "/usr/bin/nvim"] {
            let (_, args) = command([None, None, Some(editor)], false);
            assert_eq!(args[..3], ["-n", "-i", "NONE"], "{editor}");
            assert!(
                args.iter().any(|arg| arg.contains("noundofile")),
                "{editor}"
            );
        }
        assert!(command([None, None, Some("nano")], false).1.is_empty());
    }
}
