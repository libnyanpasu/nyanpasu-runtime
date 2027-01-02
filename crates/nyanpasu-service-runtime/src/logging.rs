use anyhow::{Result, anyhow};
use std::{fs, io::IsTerminal, path::Path};
use supports_color::Stream;
use tracing::level_filters::LevelFilter;
use tracing_appender::{
    non_blocking::{NonBlocking, WorkerGuard},
    rolling::Rotation,
};
use tracing_log::log_tracer;
use tracing_subscriber::{
    EnvFilter,
    fmt::{self, writer::EitherWriter},
    layer::SubscriberExt,
};

static GUARD: parking_lot::Mutex<Option<WorkerGuard>> = parking_lot::Mutex::new(None);

/// Drain the last handler diagnostics before the service process exits.
#[cfg(windows)]
pub fn shutdown_logging() {
    drop(GUARD.lock().take());
}

fn get_file_appender(max_files: usize) -> Result<(NonBlocking, WorkerGuard)> {
    let log_dir = crate::utils::dirs::service_logs_dir();
    let file_appender = tracing_appender::rolling::Builder::new()
        .filename_prefix("nyanpasu-service")
        .filename_suffix("app.log")
        .rotation(Rotation::DAILY)
        .max_log_files(max_files)
        .build(log_dir)?;
    Ok(tracing_appender::non_blocking(file_appender))
}

/// initial instance global logger
pub fn init(debug: bool, write_file: bool, stream: Stream) -> anyhow::Result<()> {
    // Tracing builds always log at TRACE.
    #[cfg(feature = "tracing")]
    let _ = debug;
    if write_file {
        let log_dir = crate::utils::dirs::service_logs_dir();
        ensure_plain_dir(&log_dir)?;
        harden_log_dir(&log_dir)?;
    }
    let (log_level, log_max_files) = {
        (
            {
                #[cfg(not(feature = "tracing"))]
                if debug {
                    LevelFilter::DEBUG
                } else {
                    LevelFilter::INFO
                }
                #[cfg(feature = "tracing")]
                LevelFilter::TRACE
            },
            7,
        )
    };
    let filter = EnvFilter::builder()
        .with_default_directive(log_level.into())
        .from_env_lossy();

    let terminal = match stream {
        Stream::Stderr => std::io::stderr().is_terminal(),
        Stream::Stdout => std::io::stdout().is_terminal(),
    };
    let use_ansi = should_enable_ansi(terminal, supports_color::on(stream).is_some(), || {
        enable_virtual_terminal(stream)
    });
    let terminal_layer = fmt::Layer::new()
        .with_ansi(use_ansi)
        .compact()
        .with_target(false)
        .with_file(true)
        .with_line_number(true)
        .with_writer(move || match stream {
            Stream::Stderr => EitherWriter::A(std::io::stderr()),
            Stream::Stdout => EitherWriter::B(std::io::stdout()),
        });

    let subscriber = tracing_subscriber::registry();
    #[cfg(feature = "tracing")]
    let subscriber = subscriber.with(console_subscriber::spawn());
    let subscriber = subscriber.with(filter).with(terminal_layer);
    let file_layer = if write_file {
        let (appender, _guard) = get_file_appender(log_max_files)?;
        let file_layer = fmt::layer()
            .json()
            .with_writer(appender)
            .with_line_number(true)
            .with_file(true);
        Some((file_layer, _guard))
    } else {
        None
    };
    match file_layer {
        Some((file_layer, _guard)) => {
            let subscriber = subscriber.with(file_layer);
            log_tracer::LogTracer::init()?;
            tracing::subscriber::set_global_default(subscriber)
                .map_err(|x| anyhow!("setup logging error: {}", x))?;
            *GUARD.lock() = Some(_guard);
        }
        None => {
            log_tracer::LogTracer::init()?;
            tracing::subscriber::set_global_default(subscriber)
                .map_err(|x| anyhow!("setup logging error: {}", x))?;
        }
    };

    Ok(())
}

/// Enables virtual terminal processing on a Windows console stream when needed,
/// returning whether the stream can render ANSI escape sequences.
///
/// `supports_color` assumes Windows terminals handle ANSI whenever `is_terminal()`
/// holds, but freshly allocated `conhost.exe` consoles start with
/// `ENABLE_VIRTUAL_TERMINAL_PROCESSING` disabled and print raw escape bytes as
/// glyphs until the process opts in.
pub(crate) fn enable_virtual_terminal(stream: Stream) -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{
            CONSOLE_MODE, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
            GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode,
        };

        let std_handle = match stream {
            Stream::Stderr => STD_ERROR_HANDLE,
            Stream::Stdout => STD_OUTPUT_HANDLE,
        };
        // SAFETY: `GetStdHandle` queries a predefined standard handle with no
        // caller-owned pointers and does not transfer handle ownership.
        let handle = match unsafe { GetStdHandle(std_handle) } {
            Ok(handle) => handle,
            Err(_) => return false,
        };
        let mut mode = CONSOLE_MODE::default();
        // SAFETY: `handle` was returned by `GetStdHandle` and `&mut mode` points
        // to an initialized `CONSOLE_MODE` out-parameter.
        let current_mode = unsafe { GetConsoleMode(handle, &mut mode) }
            .ok()
            .map(|()| mode.0);
        resolve_windows_vt_support(
            current_mode,
            ENABLE_PROCESSED_OUTPUT.0 | ENABLE_VIRTUAL_TERMINAL_PROCESSING.0,
            std::env::var_os("TERM").is_some(),
            |updated| {
                // SAFETY: `handle` is the console handle verified by `GetConsoleMode`.
                unsafe { SetConsoleMode(handle, CONSOLE_MODE(updated)) }.is_ok()
            },
        )
    }
    #[cfg(not(windows))]
    {
        let _ = stream;
        true
    }
}

fn should_enable_ansi(
    is_terminal: bool,
    color_supported: bool,
    enable_vt: impl FnOnce() -> bool,
) -> bool {
    is_terminal && color_supported && enable_vt()
}

#[cfg(any(windows, test))]
fn resolve_windows_vt_support(
    current_mode: Option<u32>,
    required_flags: u32,
    has_term_env: bool,
    set_mode: impl FnOnce(u32) -> bool,
) -> bool {
    match current_mode {
        Some(mode) if mode & required_flags == required_flags => true,
        Some(mode) => set_mode(mode | required_flags),
        // `is_terminal()` also matches MSYS/Cygwin/MinTTY PTY pipes where
        // `GetConsoleMode` fails; those terminals set `TERM` and interpret ANSI
        // natively without `SetConsoleMode`.
        None => has_term_env,
    }
}

fn ensure_plain_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(metadata)
            if metadata.file_type().is_symlink()
                || nyanpasu_utils::io::atomic_fs::is_reparse_point(&metadata)
                || !metadata.is_dir() =>
        {
            Err(anyhow!(
                "service log path is not a plain directory: {}",
                dir.display()
            ))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(dir)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Restrict the service log directory to the account the service runs under,
/// the way the manager's runtime directory already is.
///
/// `/status` publishes this path from L3 onward, and advertising a location is
/// a good moment to be sure of its permissions. On Windows the DACL is set
/// explicitly rather than inherited: an inherited descriptor does not carry
/// `SE_DACL_PROTECTED`, which is exactly what the verifier requires.
///
/// The writer is unaffected — the DACL grants SYSTEM full access and the
/// service runs elevated. Readers are affected, deliberately: see
/// `LogPathsInfo`'s rustdoc.
///
/// Ownership of a pre-existing directory is not verified here: the shared
/// helpers accept the current owner. Tightening that requires a
/// `nyanpasu-utils` change and is tracked as a follow-up.
fn harden_log_dir(dir: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|error| anyhow!("failed to protect the service log directory: {error}"))?;
    }
    #[cfg(windows)]
    {
        use nyanpasu_utils::io::atomic_fs::{
            harden_windows_directory_acl, verify_windows_directory_acl,
        };
        harden_windows_directory_acl(dir)
            .map_err(|error| anyhow!("failed to protect the service log directory: {error}"))?;
        verify_windows_directory_acl(dir)
            .map_err(|error| anyhow!("the service log directory is not protected: {error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_vt_enables_required_flags_on_conhost_and_falls_back_on_error() {
        const PROCESSED_OUTPUT: u32 = 0x0001;
        const WRAP_AT_EOL: u32 = 0x0002;
        const VT_PROCESSING: u32 = 0x0004;
        const REQUIRED: u32 = PROCESSED_OUTPUT | VT_PROCESSING;

        // Fresh conhost has PROCESSED_OUTPUT + WRAP_AT_EOL, without VT_PROCESSING.
        let mut applied = None;
        assert!(resolve_windows_vt_support(
            Some(PROCESSED_OUTPUT | WRAP_AT_EOL),
            REQUIRED,
            false,
            |mode| {
                applied = Some(mode);
                true
            },
        ));
        assert_eq!(
            applied,
            Some(PROCESSED_OUTPUT | WRAP_AT_EOL | VT_PROCESSING)
        );

        // Already enabled (e.g. Windows Terminal): succeeds without calling SetConsoleMode.
        assert!(resolve_windows_vt_support(
            Some(PROCESSED_OUTPUT | WRAP_AT_EOL | VT_PROCESSING),
            REQUIRED,
            false,
            |_| panic!("SetConsoleMode should not be called when VT is already enabled"),
        ));

        // Console rejects VT flag: cleanly disables ANSI rather than emitting raw escapes.
        assert!(!resolve_windows_vt_support(
            Some(PROCESSED_OUTPUT),
            REQUIRED,
            false,
            |_| false,
        ));

        // MSYS/MinTTY PTY pipe (`GetConsoleMode` fails): follows `TERM`.
        assert!(resolve_windows_vt_support(None, REQUIRED, true, |_| {
            panic!("SetConsoleMode should not be called for non-console handles")
        }));
        assert!(!resolve_windows_vt_support(None, REQUIRED, false, |_| {
            panic!("SetConsoleMode should not be called for non-console handles")
        }));
    }

    #[test]
    fn ansi_check_short_circuits_before_enabling_vt() {
        assert!(!should_enable_ansi(false, true, || {
            panic!("VT setup must not run for non-terminal streams")
        }));
        assert!(!should_enable_ansi(true, false, || {
            panic!("VT setup must not run when color support is disabled")
        }));
        assert!(should_enable_ansi(true, true, || true));
        assert!(!should_enable_ansi(true, true, || false));
    }

    #[test]
    fn a_regular_file_is_rejected_as_the_service_log_directory() {
        let guard = tempfile::tempdir().unwrap();
        let path = guard.path().join("logs");
        fs::write(&path, b"not a directory").unwrap();

        let error = ensure_plain_dir(&path).unwrap_err();

        assert!(error.to_string().contains("not a plain directory"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_rejected_as_the_service_log_directory() {
        let guard = tempfile::tempdir().unwrap();
        let real = guard.path().join("real");
        let path = guard.path().join("logs");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();

        let error = ensure_plain_dir(&path).unwrap_err();

        assert!(error.to_string().contains("not a plain directory"));
    }

    /// The directory `/status` advertises must not be world-readable. The
    /// Windows half also pins why the call is explicit: `verify` rejects an
    /// inherited DACL, so a directory that merely sits inside a protected
    /// parent would fail this.
    #[test]
    fn the_service_log_directory_is_owner_only() {
        let guard = tempfile::tempdir().unwrap();
        let dir = guard.path().join("logs");
        fs::create_dir_all(&dir).unwrap();

        harden_log_dir(&dir).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        #[cfg(windows)]
        {
            nyanpasu_utils::io::atomic_fs::verify_windows_directory_acl(&dir).unwrap();
        }
    }
}
