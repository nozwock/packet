use std::path::{Path, PathBuf};

use anyhow::Context;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BackgroundResponse {
    pub run_in_background: bool,
    pub auto_start: bool,
}

pub(crate) fn is_portal_not_found(err: &ashpd::Error) -> bool {
    matches!(err, ashpd::Error::PortalNotFound(_))
}

pub(crate) fn autostart_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("autostart"))
}

fn autostart_file_path(autostart_dir: &Path, app_id: &str) -> PathBuf {
    autostart_dir.join(format!("{app_id}.desktop"))
}

fn autostart_desktop_entry(app_id: &str, name: &str, exec: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nIcon={app_id}\nX-GNOME-Autostart-enabled=true\n"
    )
}

fn is_xdg_autostart_enabled(autostart_dir: &Path, app_id: &str) -> bool {
    autostart_file_path(autostart_dir, app_id).is_file()
}

fn set_xdg_autostart(
    autostart_dir: &Path,
    app_id: &str,
    name: &str,
    exec: &str,
    enable: bool,
) -> anyhow::Result<()> {
    let desktop_file = autostart_file_path(autostart_dir, app_id);
    if enable {
        fs_err::create_dir_all(autostart_dir)?;
        fs_err::write(desktop_file, autostart_desktop_entry(app_id, name, exec))?;
    } else if let Err(err) = fs_err::remove_file(desktop_file)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(err.into());
    }
    Ok(())
}

pub(crate) fn handle_background_fallback(
    autostart_dir: Option<&Path>,
    app_id: &str,
    name: &str,
    exec: &str,
    auto_start: Option<bool>,
    is_sandboxed: bool,
) -> anyhow::Result<BackgroundResponse> {
    if is_sandboxed {
        return Ok(BackgroundResponse {
            run_in_background: true,
            auto_start: false,
        });
    }

    let auto_start_enabled = match auto_start {
        Some(enable) => {
            let dir = autostart_dir.context("Couldn't find XDG config directory for autostart")?;
            set_xdg_autostart(dir, app_id, name, exec, enable)?;
            enable
        }
        None => autostart_dir.is_some_and(|dir| is_xdg_autostart_enabled(dir, app_id)),
    };

    Ok(BackgroundResponse {
        run_in_background: true,
        auto_start: auto_start_enabled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "packet-bg-test-{}-{}-{}",
                std::process::id(),
                id,
                label
            ));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn portal_not_found_err() -> ashpd::Error {
        ashpd::Error::PortalNotFound(
            zbus::names::OwnedInterfaceName::try_from("org.freedesktop.portal.Background").unwrap(),
        )
    }

    #[test]
    fn is_portal_not_found_true_for_portal_not_found() {
        assert!(is_portal_not_found(&portal_not_found_err()));
    }

    #[test]
    fn is_portal_not_found_false_for_user_denial() {
        let err = ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled);
        assert!(!is_portal_not_found(&err));
    }

    #[test]
    fn sandboxed_fallback_allows_background_without_autostart_or_fs_writes() {
        let temp = TempDirGuard::new("sandboxed");
        let autostart_dir = temp.path().join("autostart");
        let desktop_file = autostart_dir.join("io.github.nozwock.Packet.desktop");

        let response_none = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            None,
            true,
        )
        .unwrap();
        assert_eq!(
            response_none,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
        assert!(!autostart_dir.exists());

        let response_enable = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(true),
            true,
        )
        .unwrap();
        assert_eq!(
            response_enable,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
        assert!(!autostart_dir.exists());
        assert!(!desktop_file.exists());

        std::fs::create_dir_all(&autostart_dir).unwrap();
        std::fs::write(&desktop_file, "keep").unwrap();

        let response_disable = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(false),
            true,
        )
        .unwrap();
        assert_eq!(
            response_disable,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
        assert!(desktop_file.exists());
    }

    #[test]
    fn unsandboxed_fallback_enables_autostart_creates_desktop_file() {
        let temp = TempDirGuard::new("enable");
        let autostart_dir = temp.path().join("autostart");

        let response = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(true),
            false,
        )
        .unwrap();

        assert_eq!(
            response,
            BackgroundResponse {
                run_in_background: true,
                auto_start: true,
            }
        );

        let desktop_file = autostart_dir.join("io.github.nozwock.Packet.desktop");
        let content = std::fs::read_to_string(desktop_file).unwrap();
        assert!(content.contains("[Desktop Entry]"));
        assert!(content.contains("Type=Application"));
        assert!(content.contains("Name=Packet"));
        assert!(content.contains("Exec=packet --background"));
        assert!(content.contains("Icon=io.github.nozwock.Packet"));
        assert!(content.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn unsandboxed_fallback_disables_autostart_removes_desktop_file_idempotently() {
        let temp = TempDirGuard::new("disable");
        let autostart_dir = temp.path().join("autostart");

        handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(true),
            false,
        )
        .unwrap();

        let desktop_file = autostart_dir.join("io.github.nozwock.Packet.desktop");
        assert!(desktop_file.exists());

        let response = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(false),
            false,
        )
        .unwrap();
        assert_eq!(
            response,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
        assert!(!desktop_file.exists());

        let response_again = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(false),
            false,
        )
        .unwrap();
        assert_eq!(
            response_again,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
    }

    #[test]
    fn unsandboxed_fallback_without_autostart_change_preserves_existing_file() {
        let temp = TempDirGuard::new("preserve");
        let autostart_dir = temp.path().join("autostart");

        let response_absent = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            response_absent,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );
        let desktop_file = autostart_dir.join("io.github.nozwock.Packet.desktop");
        assert!(!desktop_file.exists());

        std::fs::create_dir_all(&autostart_dir).unwrap();
        let custom_content = "[Desktop Entry]\nType=Application\nExec=custom-cmd\n";
        std::fs::write(&desktop_file, custom_content).unwrap();

        let response_present = handle_background_fallback(
            Some(&autostart_dir),
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            response_present,
            BackgroundResponse {
                run_in_background: true,
                auto_start: true,
            }
        );
        assert_eq!(
            std::fs::read_to_string(&desktop_file).unwrap(),
            custom_content
        );
    }

    #[test]
    fn unsandboxed_fallback_without_autostart_dir_handles_none_and_some() {
        let response_none = handle_background_fallback(
            None,
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            None,
            false,
        )
        .unwrap();
        assert_eq!(
            response_none,
            BackgroundResponse {
                run_in_background: true,
                auto_start: false,
            }
        );

        let err = handle_background_fallback(
            None,
            "io.github.nozwock.Packet",
            "Packet",
            "packet --background",
            Some(true),
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("autostart"));
    }
}
