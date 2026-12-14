//! The side of `tsmusic setup` that changes the system. Every change goes through `Runner`,
//! which in a dry run only collects the commands to show them.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, bail};
use tempfile::TempDir;

use super::plan::{self, Download, Form, Package, PackageManager, Tool};

/// The last lines of a failed command shown in the error.
const OUTPUT_TAIL_LINES: usize = 15;

/// In memory on systemd, so plain secrets never reach the disk.
const RUN_DIR: &str = "/run";
/// The private directories of plain secrets in `RUN_DIR`.
const SECRETS_PREFIX: &str = "tsmusic-secrets-";

pub struct Runner {
    dry_run: bool,
    /// The commands of a dry run since the last `take_shown`.
    shown: Vec<String>,
    /// Downloads and files before they are installed: a new directory with a random name,
    /// created on first use and removed on drop. A name another user could guess, such as
    /// one with the PID, could be prepared by them in `/tmp` with links inside, and setup
    /// runs as root and executes a downloaded binary from here.
    work: Option<TempDir>,
    /// Plain secrets before they are encrypted or after they are decrypted: like `work`,
    /// but in `/run`, which lives in memory.
    secret: Option<TempDir>,
}

impl Runner {
    pub fn new(dry_run: bool) -> Self {
        Self {
            dry_run,
            shown: Vec::new(),
            work: None,
            secret: None,
        }
    }

    pub fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// The commands a dry run would have run, since the last call.
    pub fn take_shown(&mut self) -> Vec<String> {
        std::mem::take(&mut self.shown)
    }

    /// Runs `args` and waits. The output is kept for the error only, so it does not break
    /// the spinner. apt asks nothing with `DEBIAN_FRONTEND`, the others ignore it.
    pub fn run(&mut self, args: &[&str]) -> anyhow::Result<()> {
        if self.dry_run {
            self.shown.push(args.join(" "));
            return Ok(());
        }
        output(args).map(drop)
    }

    /// Installs `contents` as `dest` with `mode` and the owner `user:group`.
    pub fn write_file(
        &mut self,
        contents: &str,
        dest: &str,
        mode: &str,
        owner: (&str, &str),
    ) -> anyhow::Result<()> {
        let temp = self.work_file(Path::new(dest).file_name().unwrap_or_default())?;
        if !self.dry_run {
            fs::write(&temp, contents)
                .with_context(|| format!("cannot write {}", temp.display()))?;
        }
        install_file(self, &temp, dest, mode, owner)
    }

    /// Downloads a file from a GitHub release into the work directory and checks its sum.
    pub fn download(&mut self, download: &Download) -> anyhow::Result<PathBuf> {
        let file = self.work_file(&download.file)?;
        let sums = self.work_file(format!("{}.sums", download.file))?;
        self.fetch(&download.url, &file)?;
        self.fetch(&download.sums_url, &sums)?;
        if !self.dry_run {
            verify(&file, &sums, &download.file)?;
        }
        Ok(file)
    }

    /// Installs `tool` from its GitHub release into `TOOLS_DIR`, after checking its sum.
    /// Returns a warning to show once the step is done.
    pub fn install_download(
        &mut self,
        tool: Tool,
        download: &Download,
    ) -> anyhow::Result<Option<String>> {
        let file = self.download(download)?;
        let program = match download.form {
            Form::Program => file,
            Form::Zip => {
                let dir = self.work_file(format!("{}-unzipped", tool.name()))?;
                let (zip, dir_text) = (file.display().to_string(), dir.display().to_string());
                self.run(&["python3", "-I", "-m", "zipfile", "-e", &zip, &dir_text])?;
                dir.join(tool.name())
            }
            Form::Zipapp => return self.install_zipapp(tool, &file, &plan::unpacked_dir(tool)),
        };
        let dest = format!("{}/{}", plan::TOOLS_DIR, tool.name());
        install_file(self, &program, &dest, "0755", ("root", "root"))?;
        Ok(None)
    }

    /// Unpacks the zipapp `file` of `tool` into `dir` and compiles it, then installs its
    /// launcher. The old copy is moved away and the new one in with two renames, for that
    /// moment there is none. Returns a warning when the zipapp could not be compiled.
    fn install_zipapp(
        &mut self,
        tool: Tool,
        file: &Path,
        dir: &str,
    ) -> anyhow::Result<Option<String>> {
        let (new, old) = (format!("{dir}.new"), format!("{dir}.old"));
        let zip = file.display().to_string();
        // Left by a setup that stopped halfway.
        self.run(&["rm", "-rf", &new, &old])?;
        let lib = ["install", "-d", "-m", "0755", "-o", "root", "-g", "root"];
        self.run(&[&lib[..], &[plan::LIB_DIR]].concat())?;
        self.run(&["python3", "-I", "-m", "zipfile", "-e", &zip, &new])?;
        // Python cannot save what it compiles here, the service may not write to `/usr`.
        // The whole copy is replaced at once, so the files need no check against their
        // sources. Without them yt-dlp works, only slower, so a failure does not stop setup.
        let compiled = self.run(&[
            "python3",
            "-I",
            "-m",
            "compileall",
            "-q",
            "--invalidation-mode",
            "unchecked-hash",
            &new,
        ]);
        // Readable by the service whatever the umask of setup.
        self.run(&["chmod", "-R", "u=rwX,go=rX", &new])?;
        if look(dir, self.dry_run)? != Some(false) {
            self.run(&["mv", "-T", dir, &old])?;
        }
        self.run(&["mv", "-T", &new, dir])?;
        let launcher = format!("{}/{}", plan::TOOLS_DIR, tool.name());
        self.write_file(&plan::launcher(dir), &launcher, "0755", ("root", "root"))?;
        self.run(&["rm", "-rf", &old])?;
        Ok(compiled.err().map(|err| {
            format!(
                "{} could not be compiled and starts slower: {err:#}",
                tool.name()
            )
        }))
    }

    /// Downloads `url` to `dest` over HTTPS only.
    fn fetch(&mut self, url: &str, dest: &Path) -> anyhow::Result<()> {
        let dest = dest.display().to_string();
        self.run(&[&CURL[..], &["-fsSL", "-o", &dest, url]].concat())
    }

    /// A path in the work directory, which is created on first use. A dry run creates
    /// nothing and shows a placeholder for the random part of the name.
    fn work_file(&mut self, name: impl AsRef<Path>) -> anyhow::Result<PathBuf> {
        let temp = std::env::temp_dir();
        file_in(&mut self.work, self.dry_run, "tsmusic-setup-", &temp, name)
    }

    /// A path in the directory for plain secrets, like `work_file` but in `/run`.
    pub fn secret_file(&mut self, name: impl AsRef<Path>) -> anyhow::Result<PathBuf> {
        let run = Path::new(RUN_DIR);
        file_in(&mut self.secret, self.dry_run, SECRETS_PREFIX, run, name)
    }
}

/// `name` in the private directory of `slot`, created in `parent` on first use. A dry run
/// creates nothing and shows `XXXXXX` for the random part of the name.
fn file_in(
    slot: &mut Option<TempDir>,
    dry_run: bool,
    prefix: &str,
    parent: &Path,
    name: impl AsRef<Path>,
) -> anyhow::Result<PathBuf> {
    if dry_run {
        return Ok(parent.join(format!("{prefix}XXXXXX")).join(name));
    }
    let dir = match slot {
        Some(dir) => dir,
        None => slot.insert(private_dir(prefix, parent)?),
    };
    Ok(dir.path().join(name))
}

/// Created atomically under a random name, owned by the running user with mode `0700`.
/// `tempfile` follows the umask unless told otherwise, so the mode is set explicitly.
fn private_dir(prefix: &str, parent: &Path) -> anyhow::Result<TempDir> {
    tempfile::Builder::new()
        .prefix(prefix)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .with_context(|| format!("cannot create a private directory in {}", parent.display()))
}

pub fn install_file(
    runner: &mut Runner,
    source: &Path,
    dest: &str,
    mode: &str,
    (user, group): (&str, &str),
) -> anyhow::Result<()> {
    let source = source.display().to_string();
    runner.run(&[
        "install", "-m", mode, "-o", user, "-g", group, &source, dest,
    ])
}

/// Compares the SHA-256 of `file` with its line in `sums`.
fn verify(file: &Path, sums: &Path, name: &str) -> anyhow::Result<()> {
    let sums = fs::read_to_string(sums).context("cannot read the checksums")?;
    let expected = plan::expected_hash(&sums, name)
        .with_context(|| format!("the checksums do not list {name}"))?;
    let output = Command::new("sha256sum")
        .arg(file)
        .output()
        .context("cannot start sha256sum")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let actual = text.split_whitespace().next().unwrap_or_default();
    if !output.status.success() || !actual.eq_ignore_ascii_case(expected) {
        bail!("the checksum of {name} does not match, the download was not installed");
    }
    Ok(())
}

/// A program by its name in `PATH`.
pub fn in_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            fs::metadata(dir.join(program))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

/// The version `tool` prints, `None` when it does not run.
pub fn installed_version(tool: Tool) -> Option<String> {
    crate::deps::probe(Path::new(tool.name()), tool.version_flag())
        .ok()?
        .ok()
}

pub fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

/// systemd runs as the init system, not only installed.
pub fn has_systemd() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

pub fn user_exists(name: &str) -> bool {
    Command::new("id")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// `systemd-creds` of systemd `MIN_SYSTEMD_CREDS` or newer, which can encrypt the secrets.
pub fn can_encrypt() -> bool {
    output(&["systemd-creds", "--version"]).is_ok_and(|text| plan::creds_supported(&text))
}

/// Whether `path` exists. A dry run without root may not see into `/etc/tsmusic` and gets
/// `None`, a real run stops instead of guessing.
pub fn look(path: &str, dry_run: bool) -> anyhow::Result<Option<bool>> {
    match Path::new(path).try_exists() {
        Ok(found) => Ok(Some(found)),
        Err(_) if dry_run => Ok(None),
        Err(err) => Err(err).with_context(|| format!("cannot check whether {path} exists")),
    }
}

/// Held while setup or `secrets edit` runs, so two of them never change the secrets at once.
pub fn lock() -> anyhow::Result<fs::File> {
    lock_file(Path::new(LOCK_FILE))
}

const LOCK_FILE: &str = "/run/tsmusic-setup.lock";

fn lock_file(path: &Path) -> anyhow::Result<fs::File> {
    let file = fs::File::create(path)
        .with_context(|| format!("cannot create the lock {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            bail!("another tsmusic setup or secrets edit is running, wait for it to finish")
        }
        Err(fs::TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("cannot lock {}", path.display()))
        }
    }
}

/// Private directories of plain secrets an earlier run left behind when it was killed. Only
/// called under `lock`, so none of them belongs to a running setup.
pub fn remove_stale_secrets() -> anyhow::Result<()> {
    remove_stale_in(Path::new(RUN_DIR))
}

fn remove_stale_in(parent: &Path) -> anyhow::Result<()> {
    for entry in
        fs::read_dir(parent).with_context(|| format!("cannot list {}", parent.display()))?
    {
        let entry = entry?;
        let stale = entry
            .file_name()
            .to_string_lossy()
            .starts_with(SECRETS_PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if stale {
            fs::remove_dir_all(entry.path()).with_context(|| {
                format!(
                    "cannot remove the old plain secrets in {}",
                    entry.path().display()
                )
            })?;
        }
    }
    Ok(())
}

/// The text of the file `path`, refused when it is a symlink or not a regular file: the
/// group of the bot may write `/etc/tsmusic` and could point the name at a file of root.
pub fn read_regular(path: &Path) -> anyhow::Result<String> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(path)
        .with_context(|| format!("cannot open {}, it must be a plain file", path.display()))?;
    if !file.metadata()?.is_file() {
        bail!("{} is not a plain file", path.display());
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(text)
}

pub fn service_active() -> bool {
    Command::new("systemctl")
        .args(["is-active", "--quiet", plan::SERVICE])
        .status()
        .is_ok_and(|status| status.success())
}

/// The shell of a system user that cannot log in, where this distribution keeps it.
pub fn nologin_shell() -> &'static str {
    ["/usr/sbin/nologin", "/sbin/nologin", "/usr/bin/nologin"]
        .into_iter()
        .find(|path| Path::new(path).exists())
        .unwrap_or("/bin/false")
}

/// Installs `packages` with `manager`.
pub fn install_packages(
    runner: &mut Runner,
    manager: PackageManager,
    packages: &[Package],
) -> anyhow::Result<()> {
    for command in manager.install_commands(packages) {
        runner.run(&command)?;
    }
    Ok(())
}

/// Copies the running binary to `BIN`, unless it already runs from there.
pub fn install_binary(runner: &mut Runner) -> anyhow::Result<bool> {
    let current = std::env::current_exe().context("cannot find the running binary")?;
    if current == Path::new(plan::BIN) {
        return Ok(false);
    }
    install_file(runner, &current, plan::BIN, "0755", ("root", "root"))?;
    Ok(true)
}

/// `curl` over HTTPS only, with two retries, the start of every download.
pub const CURL: [&str; 5] = ["curl", "--proto", "=https", "--retry", "2"];

/// Runs `args`, waits and returns what it printed. Also in a dry run, only for commands
/// that change nothing, so it is not a step of `Runner`.
pub fn output(args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new(args[0])
        .args(&args[1..])
        .env("DEBIAN_FRONTEND", "noninteractive")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot start {}", args[0]))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let text = String::from_utf8_lossy(&output.stderr).into_owned()
        + &String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines[lines.len().saturating_sub(OUTPUT_TAIL_LINES)..].join("\n");
    bail!("`{}` failed ({}):\n{tail}", args.join(" "), output.status)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn the_work_directory_is_private_and_new() {
        let mut runner = Runner::new(false);
        let file = runner.work_file("yt-dlp").unwrap();
        let dir = file.parent().unwrap().to_path_buf();
        let meta = fs::metadata(&dir).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o700);
        assert_eq!(meta.uid(), rustix::process::geteuid().as_raw());
        assert_ne!(
            dir.file_name().unwrap().to_string_lossy(),
            format!("tsmusic-setup-{}", std::process::id())
        );
        assert_eq!(
            runner.work_file("sums").unwrap().parent(),
            Some(dir.as_path())
        );
    }

    #[test]
    fn a_prepared_directory_with_the_old_name_is_not_used() {
        let prepared = std::env::temp_dir().join(format!("tsmusic-setup-{}", std::process::id()));
        fs::create_dir_all(&prepared).unwrap();
        let mut runner = Runner::new(false);
        let file = runner.work_file("yt-dlp").unwrap();
        assert!(!file.starts_with(&prepared));
        fs::remove_dir_all(&prepared).unwrap();
    }

    #[test]
    fn every_runner_gets_its_own_directory() {
        let mut first = Runner::new(false);
        let mut second = Runner::new(false);
        assert_ne!(
            first.work_file("x").unwrap().parent(),
            second.work_file("x").unwrap().parent()
        );
    }

    #[test]
    fn the_work_directory_is_removed_with_the_runner() {
        let mut runner = Runner::new(false);
        let file = runner.work_file("yt-dlp").unwrap();
        fs::write(&file, b"x").unwrap();
        let dir = file.parent().unwrap().to_path_buf();
        drop(runner);
        assert!(!dir.exists());
    }

    #[test]
    fn a_dry_run_creates_nothing() {
        let mut runner = Runner::new(true);
        let file = runner.work_file("yt-dlp").unwrap();
        assert!(file.to_string_lossy().contains("tsmusic-setup-XXXXXX"));
        assert!(!file.parent().unwrap().exists());
    }

    #[test]
    fn a_second_lock_is_refused_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("setup.lock");
        let first = lock_file(&path).unwrap();
        let err = lock_file(&path).unwrap_err().to_string();
        assert!(
            err.contains("another tsmusic setup or secrets edit is running"),
            "{err}"
        );
        drop(first);
        lock_file(&path).unwrap();
    }

    #[test]
    fn only_the_old_secrets_directories_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("tsmusic-secrets-AbC123")).unwrap();
        fs::write(dir.path().join("tsmusic-secrets-AbC123/secrets.toml"), "x").unwrap();
        fs::create_dir(dir.path().join("tsmusic-setup-XyZ")).unwrap();
        fs::write(dir.path().join("tsmusic-secrets-file"), "not a directory").unwrap();
        remove_stale_in(dir.path()).unwrap();
        assert!(!dir.path().join("tsmusic-secrets-AbC123").exists());
        assert!(dir.path().join("tsmusic-setup-XyZ").exists());
        assert!(dir.path().join("tsmusic-secrets-file").exists());
    }

    #[test]
    fn a_symlink_is_not_read_as_the_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("root-only");
        fs::write(&target, "secret of root").unwrap();
        let link = dir.path().join("secrets.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(read_regular(&link).is_err());
        assert_eq!(read_regular(&target).unwrap(), "secret of root");
        assert!(read_regular(dir.path()).is_err());
    }

    #[test]
    fn a_dry_run_may_not_see_a_file_a_real_run_must() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let path = file.to_str().unwrap();
        assert_eq!(look(path, false).unwrap(), Some(false));
        fs::write(&file, "").unwrap();
        assert_eq!(look(path, true).unwrap(), Some(true));
        let inside_a_file = format!("{path}/config.toml");
        assert_eq!(look(&inside_a_file, true).unwrap(), None);
        let err = look(&inside_a_file, false).unwrap_err().to_string();
        assert!(err.contains("cannot check whether"), "{err}");
    }

    fn zipapp_commands(dir: &str) -> Vec<String> {
        let mut runner = Runner::new(true);
        let installed = runner
            .install_zipapp(Tool::YtDlp, Path::new("/work/yt-dlp"), dir)
            .unwrap();
        assert_eq!(installed, None);
        runner.take_shown()
    }

    #[test]
    fn a_zipapp_is_unpacked_and_compiled_before_it_replaces_the_old_one() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path().join("yt-dlp");
        fs::create_dir(&dir).unwrap();
        let dir = dir.display().to_string();
        let shown = zipapp_commands(&dir);
        let at = |command: String| {
            shown
                .iter()
                .position(|shown| *shown == command)
                .unwrap_or_else(|| panic!("{command} not in {shown:#?}"))
        };
        let order = [
            at(format!("rm -rf {dir}.new {dir}.old")),
            at("install -d -m 0755 -o root -g root /usr/local/lib/tsmusic".to_owned()),
            at(format!("python3 -I -m zipfile -e /work/yt-dlp {dir}.new")),
            at(format!(
                "python3 -I -m compileall -q --invalidation-mode unchecked-hash {dir}.new"
            )),
            at(format!("chmod -R u=rwX,go=rX {dir}.new")),
            at(format!("mv -T {dir} {dir}.old")),
            at(format!("mv -T {dir}.new {dir}")),
            at(format!(
                "install -m 0755 -o root -g root {}/tsmusic-setup-XXXXXX/yt-dlp /usr/local/bin/yt-dlp",
                std::env::temp_dir().display()
            )),
            at(format!("rm -rf {dir}.old")),
        ];
        assert!(order.is_sorted(), "{shown:#?}");
        assert_eq!(shown.len(), order.len(), "{shown:#?}");
    }

    #[test]
    fn a_first_zipapp_has_no_old_copy_to_move_away() {
        let lib = tempfile::tempdir().unwrap();
        let dir = lib.path().join("yt-dlp").display().to_string();
        let shown = zipapp_commands(&dir);
        assert!(
            !shown
                .iter()
                .any(|shown| shown.starts_with(&format!("mv -T {dir} "))),
            "{shown:#?}"
        );
        assert!(
            shown.contains(&format!("mv -T {dir}.new {dir}")),
            "{shown:#?}"
        );
    }

    const BINARY_SHA256: &str = "9a3a45d01531a20e89ac6ae10b0b0beb0492acd7216a368aa062d1a5fecaf9cd";

    fn download(sums: &str) -> (TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tsmusic");
        fs::write(&file, b"binary").unwrap();
        let sums_file = dir.path().join("SHA256SUMS");
        fs::write(&sums_file, sums).unwrap();
        (dir, file, sums_file)
    }

    #[test]
    fn a_download_with_its_checksum_is_accepted() {
        for sums in [
            format!("{BINARY_SHA256}  tsmusic\n"),
            format!("{}  *tsmusic\n", BINARY_SHA256.to_uppercase()),
        ] {
            let (_dir, file, sums) = download(&sums);
            verify(&file, &sums, "tsmusic").unwrap();
        }
    }

    #[test]
    fn a_download_with_another_checksum_is_refused() {
        let (_dir, file, sums) = download(&format!("{}  tsmusic\n", "0".repeat(64)));
        let err = verify(&file, &sums, "tsmusic").unwrap_err().to_string();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn a_download_the_checksums_do_not_list_is_refused() {
        let (_dir, file, sums) = download(&format!("{BINARY_SHA256}  other\n"));
        let err = verify(&file, &sums, "tsmusic").unwrap_err().to_string();
        assert!(err.contains("do not list tsmusic"), "{err}");
    }
}
