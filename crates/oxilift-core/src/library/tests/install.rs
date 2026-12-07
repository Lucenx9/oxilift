use super::*;

#[test]
fn installing_private_appimages_only_adds_owner_execute_permission() {
    use std::os::unix::fs::PermissionsExt;

    let modes = [InstallMode::InPlace, InstallMode::Copy, InstallMode::Move];
    let installed_modes = modes.map(|mode| {
        let env = env();
        let info = fixture(&env, "Private.AppImage", "1.0");
        std::fs::set_permissions(&info.path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut library = Library::open(env.paths).unwrap();
        let installed = library
            .install(
                &info,
                &InstallOptions {
                    mode,
                    ..InstallOptions::default()
                },
            )
            .unwrap();
        installed.path.metadata().unwrap().permissions().mode() & 0o777
    });
    assert_eq!(
        installed_modes, [0o700; 3],
        "installed permissions for {modes:?}"
    );
}
