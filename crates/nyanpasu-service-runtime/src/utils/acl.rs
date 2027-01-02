use crate::core_store::guard::Directory;
use anyhow::{Result, ensure};
use nyanpasu_windows_security::{acl::validate_sid_encoding, store::create_private_file};
use std::io::{Read, Write};

const ACL_FILE_NAME: &str = "acl.list";

fn config() -> Result<Directory> {
    let config = Directory::open(&crate::utils::dirs::service_config_dir())?;
    config.verify_private()?;
    Ok(config)
}

pub fn read_acl_file() -> Result<String> {
    let file = config()?.file(ACL_FILE_NAME)?;
    ensure!(file.metadata()?.len() <= 256, "invalid desktop binding");
    let mut sid = String::new();
    file.take(256).read_to_string(&mut sid)?;
    validate_sid_encoding(&sid)?;
    Ok(sid)
}

/// Only called after a reset. CREATE_NEW refuses every pre-existing name,
/// including dangling reparse points and hard links.
pub fn write_acl_file(sid: &str) -> Result<()> {
    validate_sid_encoding(sid)?;
    let config = config()?;
    let mut file = create_private_file(&config.path.join(ACL_FILE_NAME))?;
    file.write_all(sid.as_bytes())?;
    file.sync_all()?;
    drop(file);
    ensure!(read_acl_file()? == sid, "desktop SID verification failed");
    Ok(())
}
