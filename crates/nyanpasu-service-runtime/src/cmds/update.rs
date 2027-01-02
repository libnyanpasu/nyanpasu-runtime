use super::{
    CommandError,
    storage::{self, Image, image_digest},
};
use crate::{
    consts::{APP_VERSION, SERVICE_LABEL},
    core_store::policy,
    utils,
};
use anyhow::{Result, ensure};
use nyanpasu_core_metadata::Sha256Hex;
use nyanpasu_ipc::{api::status::StatusResBody, client::shortcuts::Client};
use service_manager::ServiceStatus;
use std::{fs::File, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

pub(crate) fn build_id() -> Result<Sha256Hex> {
    #[cfg(target_os = "linux")]
    let path = PathBuf::from("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let path = std::env::current_exe()?;
    image_digest(&mut File::open(path)?)
}

#[derive(Debug, clap::Args)]
pub struct UpdateCommand {
    /// Report the maintenance plan without making changes.
    #[clap(long)]
    pub(super) check: bool,
    /// Reset and reinstall even if already aligned.
    #[clap(long)]
    force: bool,
    /// Use this service executable as the exact target image.
    #[clap(long, value_name = "PATH")]
    from: Option<PathBuf>,
    /// Desktop account (SID on Windows).
    #[clap(long)]
    #[cfg_attr(unix, clap(requires = "nyanpasu_data_dir"))]
    user: Option<String>,
    #[clap(long, requires = "user")]
    #[cfg_attr(windows, clap(requires = "nyanpasu_app_dir"))]
    nyanpasu_data_dir: Option<PathBuf>,
    /// Supply all desktop paths to replace a stale service registration.
    #[clap(long,requires_all=["nyanpasu_config_dir","nyanpasu_data_dir"])]
    nyanpasu_app_dir: Option<PathBuf>,
    #[clap(long, requires = "nyanpasu_app_dir")]
    nyanpasu_config_dir: Option<PathBuf>,
    #[clap(long, value_enum, requires = "nyanpasu_app_dir")]
    local_ipc_policy: Option<super::LocalIpcPolicyArg>,
}

/// For --from, a different image contains its own version and policy. Its
/// digest binds both without executing an arbitrary candidate during --check.
struct Target {
    digest: Sha256Hex,
    local: bool,
}

impl Target {
    fn matches(&self, version: &str, policy: Option<Sha256Hex>, build: Option<Sha256Hex>) -> bool {
        build == Some(self.digest)
            && if self.local {
                version == APP_VERSION && policy == Some(policy::digest())
            } else {
                semver::Version::parse(version).is_ok() && policy.is_some()
            }
    }

    fn aligned(&self, server: &StatusResBody<'_>) -> bool {
        self.matches(&server.version, server.core_compat_sha256, server.build_id)
    }
}

async fn verify(target: &Target) -> Result<()> {
    timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(server) = Client::service_default().status().await {
                ensure!(
                    target.aligned(&server),
                    "restarted service identity does not match the requested image"
                );
                return Ok(());
            }
            sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("restarted service IPC did not become reachable"))?
}

pub async fn update(ctx: UpdateCommand) -> Result<(), CommandError> {
    let label = SERVICE_LABEL.parse()?;
    let manager = utils::get_service_manager()?;
    let state = utils::service::status(manager.as_ref(), &label)?;
    if state == ServiceStatus::NotInstalled {
        return Err(CommandError::ServiceNotInstalled);
    }
    let source = match &ctx.from {
        Some(path) => path.clone(),
        None => std::env::current_exe()?,
    };
    let image = Image::open(&source)?;
    let target = Target {
        digest: image.digest,
        local: ctx.from.is_none() || image.digest == build_id()?,
    };
    let running = state == ServiceStatus::Running;
    let aligned = running
        && !ctx.force
        && ctx.user.is_none()
        && matches!(timeout(Duration::from_secs(3),Client::service_default().status()).await,Ok(Ok(server)) if target.aligned(&server))
        && (ctx.check && !utils::must_check_elevation() || image.installed_matches());
    if aligned {
        println!("up to date: service identity matches");
        return Ok(());
    }
    if ctx.check {
        println!(
            "would reset service storage, install {} and verify after restart",
            target.digest
        );
        return Ok(());
    }
    let binding = storage::binding(ctx.user.as_deref(), ctx.nyanpasu_data_dir.as_deref())?;
    let registration = match (
        ctx.user,
        ctx.nyanpasu_data_dir,
        ctx.nyanpasu_config_dir,
        ctx.nyanpasu_app_dir,
    ) {
        (
            Some(user),
            Some(nyanpasu_data_dir),
            Some(nyanpasu_config_dir),
            Some(nyanpasu_app_dir),
        ) => {
            let registration = super::install::InstallCommand {
                user,
                nyanpasu_data_dir,
                nyanpasu_config_dir,
                nyanpasu_app_dir,
                local_ipc_policy: ctx
                    .local_ipc_policy
                    .unwrap_or(super::LocalIpcPolicyArg::Disable),
            };
            registration.validate()?;
            Some(registration)
        }
        _ => None,
    };
    tokio::task::spawn_blocking(move || -> Result<(), CommandError> {
        // IPC failure says nothing about process lifetime. Re-read the manager
        // immediately before touching storage, including for offline repairs.
        match super::stop::stop() {
            Ok(()) | Err(CommandError::ServiceAlreadyStopped) => (),
            Err(e) => return Err(e),
        }
        image.reset(binding)?;
        if let Some(registration) = registration {
            let manager = utils::get_service_manager()?;
            super::uninstall::uninstall_with(manager.as_ref())?;
            super::install::register(manager.as_ref(), registration)?;
        }
        match super::start::start() {
            Err(CommandError::ServiceAlreadyRunning) => Ok(()),
            result => result,
        }
    })
    .await??;
    verify(&target).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alignment_requires_full_version_policy_and_image() {
        let digest = Sha256Hex([4; 32]);
        let target = Target {
            digest,
            local: true,
        };
        let policy = Some(policy::digest());
        assert!(target.matches(APP_VERSION, policy, Some(digest)));
        for version in [
            "999.0.0",
            "0.0.1",
            "not-semver",
            &format!("{APP_VERSION}+other"),
        ] {
            assert!(!target.matches(version, policy, Some(digest)));
        }
        assert!(!target.matches(APP_VERSION, None, Some(digest)));
        assert!(!target.matches(APP_VERSION, Some(Sha256Hex([1; 32])), Some(digest)));
        assert!(!target.matches(APP_VERSION, policy, None));
        assert!(!target.matches(APP_VERSION, policy, Some(Sha256Hex([2; 32]))));
    }

    #[cfg(unix)]
    #[test]
    fn owner_binding_arguments_must_be_supplied_together() {
        use crate::cmds::Cli;
        use clap::Parser;

        for args in [
            vec!["nyanpasu-service", "update", "--user", "alice"],
            vec!["nyanpasu-service", "update", "--nyanpasu-data-dir", "data"],
        ] {
            let error = Cli::try_parse_from(args).err().unwrap();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::MissingRequiredArgument
            );
        }
        for check in [false, true] {
            let mut args = vec![
                "nyanpasu-service",
                "update",
                "--user",
                "alice",
                "--nyanpasu-data-dir",
                "data",
            ];
            if check {
                args.push("--check");
            }
            assert!(Cli::try_parse_from(args).is_ok());
        }
    }
}
