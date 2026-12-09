use std::process::Command;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use proptest::test_runner::TestCaseResult;

use super::update_recovery::open_test_library;
use super::{
    appimage, env, fixture, launcher, AppSettings, InstallOptions, Integration, Library,
    LibraryError,
};

#[test]
fn rollback_leaves_a_running_previous_version_in_place() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let new = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let id = old.app_id.as_str();
    let mut library = open_test_library(&env.paths).unwrap();
    let previous = library
        .install(&old, &InstallOptions::default())
        .unwrap()
        .path
        .clone();
    library.install_update(id, &new, 1).unwrap();
    library.set_apps_dir(env.paths.home.join("New Applications"));

    // The AppImage runtime exposes its original filename to the app process.
    let mut process = Command::new("/bin/sleep")
        .arg("10")
        .env("APPIMAGE", &previous)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !launcher::is_running(&previous) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let detected = launcher::is_running(&previous);
    let result = library.rollback(id, &old.sha256, 1);
    process.kill().unwrap();
    process.wait().unwrap();

    assert!(detected);
    assert!(previous.is_file(), "rollback moved the running AppImage");
    assert!(
        matches!(result, Err(LibraryError::Running(_))),
        "{result:?}"
    );
    assert_eq!(library.get(id).unwrap().sha256, new.sha256);
    assert_eq!(appimage::sha256_file(&previous).unwrap(), old.sha256);

    library.rollback(id, &old.sha256, 1).unwrap();
    assert_eq!(library.get(id).unwrap().sha256, old.sha256);
}

#[derive(Clone, Copy, Debug)]
enum Operation {
    Update(u32),
    Rollback { slot: usize, keep: u32 },
    Reopen,
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        3 => (1u32..=3).prop_map(Operation::Update),
        2 => (0usize..3, 1u32..=3).prop_map(|(slot, keep)| Operation::Rollback { slot, keep }),
        1 => Just(Operation::Reopen),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn version_sequences_preserve_library_and_launcher(operations in prop::collection::vec(operation(), 2..=12)) {
        let env = env();
        let initial = fixture(&env, "Obsidian.AppImage", "0");
        let id = initial.app_id.as_str();
        let mut library = open_test_library(&env.paths).unwrap();
        let options = InstallOptions {
            settings: Some(AppSettings { integration: Integration::NONE, ..Default::default() }),
            ..Default::default()
        };
        library.install(&initial, &options).unwrap();
        // The first digest is active, followed by retained versions in rollback order.
        let mut expected = vec![initial.sha256.clone()];

        for (step, operation) in operations.into_iter().enumerate() {
            match operation {
                Operation::Update(keep) => {
                    let version = (step + 1).to_string();
                    // Publishers can reuse the same download filename for every release.
                    std::fs::create_dir(env.downloads.join(&version)).unwrap();
                    let next = fixture(&env, &format!("{version}/Obsidian.AppImage"), &version);
                    library.install_update(id, &next, keep).unwrap();
                    expected.insert(0, next.sha256);
                    expected.truncate(keep as usize + 1);
                }
                Operation::Rollback { slot, keep } if expected.len() > 1 => {
                    let target = expected.remove(1 + slot % (expected.len() - 1));
                    library.rollback(id, &target, keep).unwrap();
                    expected.insert(0, target);
                    expected.truncate(keep as usize + 1);
                }
                Operation::Rollback { .. } => {}
                Operation::Reopen => {
                    drop(library);
                    library = open_test_library(&env.paths).unwrap();
                }
            }
            assert_versions(&library, id, &expected)?;
        }

        drop(library);
        let reopened = open_test_library(&env.paths).unwrap();
        assert_versions(&reopened, id, &expected)?;
    }
}

fn assert_versions(library: &Library, id: &str, expected: &[String]) -> TestCaseResult {
    let app = library.get(id).unwrap();
    prop_assert_eq!(&app.sha256, &expected[0]);
    prop_assert_eq!(
        &library.paths().launcher(id).read_link().unwrap(),
        &app.path
    );
    prop_assert_eq!(&appimage::sha256_file(&app.path).unwrap(), &app.sha256);
    let retained: Vec<_> = app.versions.iter().map(|version| &version.sha256).collect();
    prop_assert_eq!(retained, expected[1..].iter().collect::<Vec<_>>());
    for version in &app.versions {
        prop_assert_eq!(
            &appimage::sha256_file(&version.path).unwrap(),
            &version.sha256
        );
    }
    let unmanaged = library.find_unmanaged(&[library.paths().versions_dir(id)]);
    prop_assert!(
        unmanaged.is_empty(),
        "unexpected unmanaged AppImages: {unmanaged:?}"
    );
    Ok(())
}
