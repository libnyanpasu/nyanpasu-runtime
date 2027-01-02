use service_manager::{ServiceLabel, ServiceManager, ServiceStatus};

use crate::consts::SERVICE_LABEL;

use super::CommandError;

pub fn stop() -> Result<(), CommandError> {
    let manager = crate::utils::get_service_manager()?;
    stop_with(manager.as_ref())
}

pub fn stop_with(manager: &dyn ServiceManager) -> Result<(), CommandError> {
    let label: ServiceLabel = SERVICE_LABEL.parse()?;
    let status = crate::utils::service::status(manager, &label)?;
    match status {
        ServiceStatus::NotInstalled => {
            tracing::info!("service not installed, nothing to do");
            Err(CommandError::ServiceNotInstalled)
        }
        ServiceStatus::Stopped(_) => {
            tracing::info!("service already stopped");
            Err(CommandError::ServiceAlreadyStopped)
        }
        ServiceStatus::Running => {
            tracing::info!("service is running, stopping it...");
            crate::utils::service::stop_and_confirm(manager, &label)?;
            Ok(())
        }
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;
    use crate::cmds::test_support::{Call, MockServiceManager, label, status_call};
    use service_manager::ServiceStopCtx;

    #[test]
    fn stop_reports_a_missing_service() {
        let manager = MockServiceManager::with_statuses([ServiceStatus::NotInstalled]);

        assert!(matches!(
            stop_with(&manager),
            Err(CommandError::ServiceNotInstalled)
        ));
        assert_eq!(manager.calls(), [status_call()]);
    }

    #[test]
    fn stop_reports_an_already_stopped_service() {
        let manager = MockServiceManager::with_statuses([ServiceStatus::Stopped(None)]);

        assert!(matches!(
            stop_with(&manager),
            Err(CommandError::ServiceAlreadyStopped)
        ));
        assert_eq!(manager.calls(), [status_call()]);
    }

    #[test]
    fn stop_stops_a_running_service() {
        let manager = MockServiceManager::with_statuses([
            ServiceStatus::Running,
            ServiceStatus::Stopped(None),
        ]);

        stop_with(&manager).unwrap();
        assert_eq!(
            manager.calls(),
            [
                status_call(),
                Call::Stop(ServiceStopCtx { label: label() }),
                status_call(),
            ]
        );
    }

    #[test]
    fn stop_fails_when_the_service_survives() {
        let manager =
            MockServiceManager::with_statuses([ServiceStatus::Running, ServiceStatus::Running]);

        let error = stop_with(&manager).unwrap_err();
        assert!(error.to_string().contains("service stop failed"));
        assert_eq!(
            manager.calls(),
            [
                status_call(),
                Call::Stop(ServiceStopCtx { label: label() }),
                status_call()
            ]
        );
    }
}
