use anyhow::Context;

use service_manager::{ServiceLabel, ServiceManager, ServiceStatus, ServiceUninstallCtx};

use crate::consts::SERVICE_LABEL;

use super::CommandError;

pub fn uninstall() -> Result<(), CommandError> {
    let manager = crate::utils::get_service_manager()?;
    uninstall_with(manager.as_ref())?;
    super::storage::cleanup()
        .context("service unregistered, cleanup incomplete, retry uninstall")?;
    Ok(())
}

pub fn uninstall_with(manager: &dyn ServiceManager) -> Result<(), CommandError> {
    let label: ServiceLabel = SERVICE_LABEL.parse()?;
    let status = crate::utils::service::status(manager, &label)?;
    if status == ServiceStatus::NotInstalled {
        return Ok(());
    }
    if status == ServiceStatus::Running {
        crate::utils::service::stop_and_confirm(manager, &label)?;
    }
    manager.uninstall(ServiceUninstallCtx {
        label: label.clone(),
    })?;
    tracing::info!("confirming service is uninstalled...");
    crate::utils::service::confirm(manager, &label, "uninstall", |state| {
        *state == ServiceStatus::NotInstalled
    })?;
    Ok(())
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use crate::cmds::test_support::{Call, MockServiceManager, label, status_call};
    use service_manager::ServiceStopCtx;

    #[test]
    fn a_missing_registration_allows_cleanup_to_resume() {
        let manager = MockServiceManager::with_statuses([ServiceStatus::NotInstalled]);

        uninstall_with(&manager).unwrap();
        assert_eq!(manager.calls(), [status_call()]);
    }

    #[test]
    fn uninstall_removes_a_stopped_service() {
        let manager = MockServiceManager::with_statuses([
            ServiceStatus::Stopped(None),
            ServiceStatus::NotInstalled,
        ]);

        uninstall_with(&manager).unwrap();
        assert_eq!(
            manager.calls(),
            [
                status_call(),
                Call::Uninstall(ServiceUninstallCtx { label: label() }),
                status_call(),
            ]
        );
    }

    #[test]
    fn uninstall_fails_when_the_service_survives() {
        let manager = MockServiceManager::with_statuses([
            ServiceStatus::Stopped(None),
            ServiceStatus::Running,
        ]);

        let error = uninstall_with(&manager).unwrap_err();
        assert!(error.to_string().contains("service uninstall failed"));
        assert_eq!(
            manager.calls(),
            [
                status_call(),
                Call::Uninstall(ServiceUninstallCtx { label: label() }),
                status_call(),
            ]
        );
    }

    #[test]
    fn uninstall_stops_then_removes_a_running_service() {
        let manager = MockServiceManager::with_statuses([
            ServiceStatus::Running,
            ServiceStatus::Stopped(None),
            ServiceStatus::NotInstalled,
        ]);

        uninstall_with(&manager).unwrap();
        assert_eq!(
            manager.calls(),
            [
                status_call(),
                Call::Stop(ServiceStopCtx { label: label() }),
                status_call(),
                Call::Uninstall(ServiceUninstallCtx { label: label() }),
                status_call(),
            ]
        );
    }
}
