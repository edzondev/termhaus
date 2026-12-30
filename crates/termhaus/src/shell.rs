//! Finds the PowerShell to run.

use std::{
    env,
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// The shells of this machine, best first: PowerShell 7 and then Windows PowerShell.
pub fn installed() -> Vec<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let windows = env::var_os("SystemRoot").map(PathBuf::from);
    candidates(&path, windows.as_deref())
}

fn candidates(path: &OsStr, windows: Option<&Path>) -> Vec<PathBuf> {
    // Windows PowerShell is part of Windows, so it is found even with a broken PATH.
    let built_in = windows
        .map(|windows| windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .filter(|shell| exists(shell));
    let powershell = find_in_path("powershell.exe", path).or(built_in);
    find_in_path("pwsh.exe", path)
        .into_iter()
        .chain(powershell)
        .collect()
}

/// Resolves a program to an absolute path, so that Windows never looks for it in the working
/// directory. For the same reason, relative entries of PATH don't count.
fn find_in_path(program: &str, path: &OsStr) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|file| exists(file))
}

/// Doesn't follow links: the `pwsh.exe` of the Microsoft Store is a special one that can be run but
/// not opened.
fn exists(file: &Path) -> bool {
    file.symlink_metadata()
        .is_ok_and(|metadata| !metadata.is_dir())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = env::temp_dir().join(format!("termhaus {name} {}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self, path: &str) -> PathBuf {
            let file = self.0.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "").unwrap();
            file
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn prefers_pwsh_wherever_it_is_in_path() {
        let dir = TestDir::new("preference");
        let powershell = dir.file("a/powershell.exe");
        let pwsh = dir.file("b/pwsh.exe");
        let path = env::join_paths([dir.0.join("a"), dir.0.join("b")]).unwrap();

        assert_eq!(candidates(&path, None), [pwsh, powershell]);
    }

    #[test]
    fn finds_windows_powershell_without_path() {
        let windows = TestDir::new("windows");
        let powershell = windows.file("System32/WindowsPowerShell/v1.0/powershell.exe");

        let found = candidates(OsStr::new(""), Some(&windows.0));

        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].canonicalize().unwrap(),
            powershell.canonicalize().unwrap()
        );
    }

    #[test]
    fn ignores_relative_path_entries_and_directories() {
        let dir = TestDir::new("relative");
        fs::create_dir_all(dir.0.join("pwsh.exe")).unwrap();
        // The tests run in the directory of the crate, where `src` exists.
        let path = env::join_paths([Path::new(""), Path::new("."), Path::new("src"), &dir.0]);

        assert_eq!(candidates(&path.unwrap(), None), Vec::<PathBuf>::new());
    }

    #[test]
    fn this_machine_has_a_shell() {
        assert!(!installed().is_empty());
    }
}
