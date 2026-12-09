use std::{fs, os::unix::fs::PermissionsExt, path::Path};

use secrecy::ExposeSecret;
use tempfile::TempDir;

use crate::secrets::{Secrets, SecretsError};

const SECRET: &str = "hunter2-very-secret";

fn private_file(contents: &str) -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secrets.toml");
    fs::write(&path, contents).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    (dir, path)
}

fn load(path: &Path) -> Result<Secrets, SecretsError> {
    Secrets::load_from(None, false, path)
}

fn assert_no_secret(err: &SecretsError) {
    assert!(!format!("{err}").contains(SECRET), "{err}");
    assert!(!format!("{err:?}").contains(SECRET), "{err:?}");
}

#[test]
fn missing_file_gives_empty_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = load(&dir.path().join("secrets.toml")).unwrap();
    assert!(secrets.teamspeak.server_password.is_none());
    assert!(secrets.youtube.proxy.is_none());
}

#[test]
fn encrypted_secrets_without_the_service_are_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("secrets.cred"), "encrypted").unwrap();
    let err = load(&dir.path().join("secrets.toml")).unwrap_err();
    assert!(
        matches!(&err, SecretsError::Encrypted(path) if path == &dir.path().join("secrets.cred")),
        "{err:?}"
    );
    assert!(err.to_string().contains("systemctl start tsmusic"), "{err}");
}

#[test]
fn a_service_without_the_credential_is_told_to_run_setup() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("secrets.cred"), "encrypted").unwrap();
    let err = Secrets::load_from(None, true, &dir.path().join("secrets.toml")).unwrap_err();
    assert!(matches!(err, SecretsError::NotHandedOver(_)), "{err:?}");
    assert!(err.to_string().contains("sudo tsmusic setup"), "{err}");
}

#[test]
fn the_service_reads_its_credential_despite_the_files_next_to_the_config() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("secrets.cred"), "encrypted").unwrap();
    let (_plain_dir, plain) = private_file("[teamspeak]\nchannel_password = \"old\"\n");
    fs::rename(&plain, dir.path().join("secrets.toml")).unwrap();
    let credentials = tempfile::tempdir().unwrap();
    fs::write(
        credentials.path().join("secrets"),
        "[teamspeak]\nchannel_password = \"lobby\"\n",
    )
    .unwrap();
    let secrets = Secrets::load_from(
        Some(credentials.path()),
        true,
        &dir.path().join("secrets.toml"),
    )
    .unwrap();
    assert_eq!(
        secrets.teamspeak.channel_password.unwrap().expose_secret(),
        "lobby"
    );
}

#[test]
fn the_plain_file_wins_over_encrypted_secrets() {
    let (dir, path) = private_file("[teamspeak]\nchannel_password = \"lobby\"\n");
    fs::write(dir.path().join("secrets.cred"), "encrypted").unwrap();
    let secrets = load(&path).unwrap();
    assert!(secrets.teamspeak.channel_password.is_some());
}

#[test]
fn values_are_read() {
    let (_dir, path) = private_file(&format!(
        "[teamspeak]\nserver_password = \"{SECRET}\"\nchannel_password = \"lobby\"\n"
    ));
    let secrets = load(&path).unwrap();
    assert_eq!(
        secrets.teamspeak.server_password.unwrap().expose_secret(),
        SECRET
    );
    assert_eq!(
        secrets.teamspeak.channel_password.unwrap().expose_secret(),
        "lobby"
    );
}

#[test]
fn debug_does_not_show_values() {
    let (_dir, path) = private_file(&format!("[teamspeak]\nchannel_password = \"{SECRET}\"\n"));
    let secrets = load(&path).unwrap();
    assert!(!format!("{secrets:?}").contains(SECRET));
}

#[test]
fn file_readable_by_others_is_refused() {
    let (_dir, path) = private_file("");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(load(&path), Err(SecretsError::File(_))));
}

#[test]
fn syntax_error_reports_the_line_without_the_value() {
    let (_dir, path) = private_file(&format!(
        "[teamspeak]\nchannel_password = \"x\"\nserver_password = \"{SECRET}\n"
    ));
    let err = load(&path).unwrap_err();
    assert!(format!("{err}").contains("line 3"), "{err}");
    assert_no_secret(&err);
}

#[test]
fn wrong_type_does_not_show_the_value() {
    let (_dir, path) = private_file("[teamspeak]\nchannel_password = 987654321\n");
    let err = load(&path).unwrap_err();
    assert!(format!("{err}").contains("line 2"), "{err}");
    assert!(!format!("{err:?}").contains("987654321"), "{err:?}");
}

#[test]
fn unknown_key_is_an_error() {
    let (_dir, path) = private_file(&format!("[teamspeak]\nchanel_password = \"{SECRET}\"\n"));
    let err = load(&path).unwrap_err();
    assert!(matches!(err, SecretsError::Parse { .. }));
    assert_no_secret(&err);
}

#[test]
fn empty_value_is_an_error() {
    let (_dir, path) =
        private_file("[teamspeak]\nserver_password = \"x\"\nchannel_password = \"  \"\n");
    let err = load(&path).unwrap_err();
    assert_eq!(
        format!("{err}"),
        format!(
            "invalid secrets file {}, line 3: must not be empty, remove the line instead",
            path.display()
        )
    );
}

#[test]
fn missing_values_are_fine() {
    let (_dir, path) = private_file("[teamspeak]\nchannel_password = \"lobby\"\n\n[youtube]\n");
    let secrets = load(&path).unwrap();
    assert!(secrets.teamspeak.server_password.is_none());
    assert!(secrets.youtube.proxy.is_none());
}

#[test]
fn systemd_credential_is_read_without_permission_check() {
    let dir = tempfile::tempdir().unwrap();
    let credential = dir.path().join("secrets");
    fs::write(
        &credential,
        "[teamspeak]\nchannel_password = \"from-systemd\"\n",
    )
    .unwrap();
    fs::set_permissions(&credential, fs::Permissions::from_mode(0o444)).unwrap();
    let secrets = Secrets::load_from(Some(dir.path()), true, Path::new("/nonexistent")).unwrap();
    assert_eq!(
        secrets.teamspeak.channel_password.unwrap().expose_secret(),
        "from-systemd"
    );
}

#[test]
fn missing_systemd_credential_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = Secrets::load_from(Some(dir.path()), true, Path::new("/nonexistent")).unwrap_err();
    assert!(matches!(err, SecretsError::Credential { .. }));
}

#[test]
fn the_proxy_is_read() {
    let url = format!("socks5h://bot:{SECRET}@127.0.0.1:1080");
    let (_dir, path) = private_file(&format!("[youtube]\nproxy = \"{url}\"\n"));
    let proxy = load(&path).unwrap().youtube.proxy.unwrap();
    assert_eq!(proxy.expose(), url);
}

#[test]
fn an_invalid_proxy_is_an_error_without_the_value() {
    let (_dir, path) = private_file(&format!(
        "[youtube]\nproxy = \"ftp://bot:{SECRET}@127.0.0.1\"\n"
    ));
    let err = load(&path).unwrap_err();
    assert_no_secret(&err);
    let message = err.to_string();
    assert!(message.contains("line 2"), "{message}");
    assert!(message.contains("must be a proxy URL"), "{message}");
}
