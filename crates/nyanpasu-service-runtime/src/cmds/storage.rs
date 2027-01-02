//! Maintenance operates only on platform-defined service paths, never desktop paths.
use crate::{consts::APP_NAME, core_store::guard::Directory, utils::dirs};
use anyhow::{Context, Result, ensure};
use nyanpasu_core_metadata::Sha256Hex;
#[cfg(any(unix, test))]
use std::fs;
use std::{fs::File, io::Seek, path::Path};

#[cfg(unix)]
use crate::utils::native_store_owner::{Binding, FsOwnerBindingStore};
#[cfg(windows)]
use nyanpasu_windows_security::{acl, store};
#[cfg(windows)]
type Binding = String;

#[cfg(windows)]
pub(super) fn binding(user: Option<&str>, _data: Option<&Path>) -> Result<Binding> {
    let sid = match user {
        Some(user) => user.to_owned(),
        None => acl::get_current_user_sid_string()?,
    };
    acl::validate_user_sid(&sid)?;
    Ok(sid)
}

#[cfg(unix)]
pub(super) fn binding(user: Option<&str>, data: Option<&Path>) -> Result<Binding> {
    if let (Some(user), Some(data)) = (user, data) {
        return FsOwnerBindingStore::binding(user, data);
    }
    // A bare update can retain only a previously verified, root-owned binding.
    let config = Directory::open(&dirs::service_config_dir())?;
    FsOwnerBindingStore::new(config.path, "")
        .read_binding()?
        .context("supply --user and --nyanpasu-data-dir to bind this installation")
}

#[cfg(windows)]
fn clear(recreate: bool) -> Result<()> {
    let data = dirs::service_data_dir();
    let root = data.parent().context("missing service root")?;
    let parent = Directory::ancestor(root.parent().context("missing ProgramData")?)?;
    ensure!(
        root == parent.path.join(APP_NAME)
            && data == root.join("data")
            && dirs::service_config_dir() == root.join("config"),
        "unexpected service path"
    );
    reset_windows(root, recreate)?;
    if recreate {
        crate::core_store::ensure_service_dirs()?;
    }
    Ok(())
}

#[cfg(windows)]
fn reset_windows(root: &Path, recreate: bool) -> Result<()> {
    store::remove_tree(root)?;
    if recreate {
        store::create_private(root)?;
        for name in ["data", "config"] {
            store::create_private(&root.join(name))?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn clear(recreate: bool) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    #[cfg(target_os = "linux")]
    let roots = [dirs::service_data_dir(), dirs::service_config_dir()];
    #[cfg(not(target_os = "linux"))]
    let roots = [dirs::service_data_dir()
        .parent()
        .context("missing service root")?
        .to_owned()];
    for root in roots {
        let parent = Directory::open(root.parent().context("missing service parent")?)?;
        ensure!(
            root == parent.path.join(APP_NAME),
            "unexpected service path"
        );
        match fs::symlink_metadata(&root) {
            Ok(meta) => {
                ensure!(meta.is_dir(), "refusing redirected service root");
                fs::remove_dir_all(&root)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    if recreate {
        for dir in [dirs::service_data_dir(), dirs::service_config_dir()] {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const RECEIPT: &str = "service-image.sha256";

#[cfg(target_os = "linux")]
fn remove_managed_image() -> Result<()> {
    use std::io::Read;
    let path = dirs::service_binary_path();
    let config = dirs::service_config_dir();
    if !path.try_exists()? || !config.join(RECEIPT).try_exists()? {
        return Ok(());
    }
    let mut expected = String::new();
    Directory::open(&config)?
        .file(RECEIPT)?
        .take(65)
        .read_to_string(&mut expected)?;
    let mut installed = Directory::open(Path::new("/usr/bin"))?.file(APP_NAME)?;
    if image_digest(&mut installed)?.to_string() == expected {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub(super) fn cleanup() -> Result<()> {
    #[cfg(target_os = "linux")]
    remove_managed_image()?;
    clear(false)
}

pub(super) fn image_digest(file: &mut File) -> Result<Sha256Hex> {
    use sha2::{Digest, Sha256};
    file.rewind()?;
    let mut hash = Sha256::new();
    ensure!(std::io::copy(file, &mut hash)? > 0, "empty service image");
    Ok(Sha256Hex(hash.finalize().into()))
}

/// Hold the source open across stop/reset. Recheck the staged bytes before
/// publication, including for a user-writable sidecar.
pub(super) struct Image {
    file: File,
    pub digest: Sha256Hex,
    same: bool,
}

impl Image {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        ensure!(
            file.metadata()?.is_file(),
            "service source must be a regular file"
        );
        let digest = image_digest(&mut file)?;
        let target = dirs::service_binary_path();
        #[cfg(windows)]
        let inspect = crate::core_store::ensure_service_dirs().is_ok();
        #[cfg(unix)]
        let inspect = true;
        let same = inspect && target.try_exists()? && same_file::is_same_file(path, &target)?;
        #[cfg(not(target_os = "linux"))]
        ensure!(
            !same,
            "run maintenance from a separate service binary outside the service store"
        );
        Ok(Self { file, digest, same })
    }

    pub fn installed_matches(&self) -> bool {
        #[cfg(windows)]
        if crate::core_store::ensure_service_dirs().is_err() {
            return false;
        }
        File::open(dirs::service_binary_path())
            .ok()
            .and_then(|mut f| image_digest(&mut f).ok())
            == Some(self.digest)
    }

    pub fn reset(mut self, binding: Binding) -> Result<()> {
        clear(true)?;
        #[cfg(windows)]
        crate::utils::acl::write_acl_file(&binding)?;
        #[cfg(unix)]
        FsOwnerBindingStore::new(dirs::service_config_dir(), "").save_binding(&binding)?;
        let target = dirs::service_binary_path();
        if self.same {
            ensure!(
                self.installed_matches(),
                "package-managed service changed during maintenance"
            );
            return Ok(());
        }
        let parent = target.parent().context("missing service binary parent")?;
        #[cfg(windows)]
        let staged = tempfile::Builder::new().make_in(parent, |path| {
            store::create_private_file(path).map_err(std::io::Error::other)
        })?;
        #[cfg(unix)]
        let staged = tempfile::NamedTempFile::new_in(parent)?;
        self.publish(staged, &target)?;
        #[cfg(unix)]
        File::open(parent)?.sync_all()?;
        #[cfg(target_os = "linux")]
        fs::write(
            dirs::service_config_dir().join(RECEIPT),
            self.digest.to_string(),
        )?;
        Ok(())
    }

    fn publish(&mut self, mut staged: tempfile::NamedTempFile, target: &Path) -> Result<()> {
        self.file.rewind()?;
        std::io::copy(&mut self.file, &mut staged)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        staged.as_file().sync_all()?;
        ensure!(
            image_digest(staged.as_file_mut())? == self.digest,
            "service source changed during maintenance"
        );
        staged
            .into_temp_path()
            .persist(target)
            .map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_is_atomic_and_rejects_changed_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let target = tmp.path().join("target");
        let original = tmp.path().join("original");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"old").unwrap();
        fs::hard_link(&target, &original).unwrap();
        let mut file = File::open(&source).unwrap();
        let mut image = Image {
            digest: image_digest(&mut file).unwrap(),
            file,
            same: false,
        };
        image
            .publish(
                tempfile::NamedTempFile::new_in(tmp.path()).unwrap(),
                &target,
            )
            .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::read(&original).unwrap(), b"old");
        fs::write(source, b"changed").unwrap();
        assert!(
            image
                .publish(
                    tempfile::NamedTempFile::new_in(tmp.path()).unwrap(),
                    &target
                )
                .is_err()
        );
        assert_eq!(fs::read(target).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_removes_inherited_legacy_tree_and_is_retryable() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(APP_NAME);
        let outside = tmp.path().join("desktop");
        fs::write(&outside, b"desktop").unwrap();
        for item in [
            "data/cores/old",
            "data/service.pid",
            "data/logs/app.log",
            "config/acl.list",
            "stale",
        ] {
            let path = root.join(item);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"old").unwrap();
        }
        fs::hard_link(&outside, root.join("linked")).unwrap();
        reset_windows(&root, false).unwrap();
        reset_windows(&root, false).unwrap();
        assert!(!root.exists());
        assert_eq!(fs::read(&outside).unwrap(), b"desktop");
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_never_follows_junctions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(APP_NAME);
        let outside = tmp.path().join("desktop");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"safe").unwrap();
        let link = root.join("data");
        junction::create(&outside, &link).unwrap();
        let rejected = reset_windows(&root, false).unwrap_err();
        assert!(rejected.to_string().contains("reparse"));
        assert!(outside.join("sentinel").exists());
        junction::delete(&link).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn elevated_reset_rebuilds_protected_directories() {
        if !crate::utils::must_check_elevation() {
            return;
        }
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(APP_NAME);
        fs::create_dir_all(root.join("data")).unwrap();
        fs::write(root.join("data/legacy"), b"old").unwrap();
        reset_windows(&root, true).unwrap();
        assert!(!root.join("data/legacy").exists());
        for path in [root.clone(), root.join("config"), root.join("data")] {
            let file = File::options()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(path)
                .unwrap();
            store::verify_private_directory(&file).unwrap();
        }
        let private = store::create_private_file(&root.join("data/service.exe")).unwrap();
        store::verify(&private, false, false).unwrap();
        drop(private);
        let alias = root.join("config/acl.list");
        let target = tmp.path().join("outside");
        fs::write(&target, b"outside").unwrap();
        fs::hard_link(&target, &alias).unwrap();
        assert!(store::create_private_file(&alias).is_err());
        assert_eq!(fs::read(target).unwrap(), b"outside");
        reset_windows(&root, false).unwrap();
    }
}
