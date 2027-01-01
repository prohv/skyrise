use std::{io, os::windows::fs::MetadataExt, path::Path};
use windows::core::{Error, Result};
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Find(String),
    Move(String, String),
}
fn leaf(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\\', '/', ':', '*', '?', '<', '>', '"', '|'])
        && !s.ends_with([' ', '.'])
        && !s.chars().any(char::is_control)
}
fn path(s: &str) -> bool {
    s.split_once('/')
        .is_some_and(|(dir, file)| matches!(dir, "Downloads" | "Documents") && leaf(file))
}
pub fn parse(raw: &str) -> Option<Command> {
    if raw.to_ascii_lowercase().starts_with("find file ") {
        return leaf(&raw[10..]).then(|| Command::Find(raw[10..].to_lowercase()));
    }
    let lower = raw.to_ascii_lowercase();
    let start = lower.find(" file ")? + 6;
    let stop = lower[start..].find(" to ")? + start;
    let (src, dest) = (&raw[start..stop], &raw[stop + 4..]);
    if !path(src) {
        return None;
    }
    let dest = if leaf(dest) {
        format!("{}/{}", src.split_once('/')?.0, dest)
    } else {
        dest.to_owned()
    };
    path(&dest).then(|| Command::Move(src.into(), dest))
}
fn local_directory(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|m| {
        m.is_dir()
            && m.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                == 0
    })
}
fn run(root: &Path, cmd: Command) -> io::Result<String> {
    match cmd {
        Command::Find(term) => {
            let mut hits = vec![];
            for dir in ["Documents", "Downloads"] {
                let folder = root.join(dir);
                if !local_directory(&folder) {
                    continue;
                }
                for entry in std::fs::read_dir(folder)?.take(4096) {
                    let entry = entry?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if entry.file_type()?.is_file() && name.to_lowercase().contains(&term) {
                        hits.push(format!("{dir}/{name}"));
                        if hits.len() == 5 {
                            return Ok(hits.join(" | "));
                        }
                    }
                }
            }
            Ok(if hits.is_empty() {
                "No matches".into()
            } else {
                hits.join(" | ")
            })
        }
        Command::Move(a, b) => {
            let (src, dst) = (root.join(a), root.join(b));
            let home = root.canonicalize()?;
            for p in [&src, &dst] {
                let parent = p.parent().ok_or(io::ErrorKind::InvalidInput)?;
                if parent.canonicalize()?.parent() != Some(home.as_path())
                    || !local_directory(parent)
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
            }
            let source = src.symlink_metadata()?;
            if !source.is_file()
                || source.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            // MoveFileW fails atomically if the destination already exists.
            let a = windows::core::HSTRING::from(src.as_os_str());
            let b = windows::core::HSTRING::from(dst.as_os_str());
            if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(a.as_ptr(), b.as_ptr()) }
                == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok("File moved".into())
        }
    }
}
pub fn execute(cmd: Command) -> Result<String> {
    let root = std::env::var_os("USERPROFILE").ok_or_else(Error::from_thread)?;
    run(Path::new(&root), cmd).map_err(|_| Error::from_hresult(windows::Win32::Foundation::E_FAIL))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn move_without_overwrite() {
        let root = std::env::temp_dir().join(format!(
            "skyrise-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let dir = root.join("Documents");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a"), "first").unwrap();
        std::fs::write(dir.join("b"), "second").unwrap();
        assert!(run(&root, parse("move file Documents/a to b").unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(dir.join("b")).unwrap(), "second");
        run(&root, parse("rename file Documents/a to c").unwrap()).unwrap();
        assert_eq!(
            run(&root, Command::Find("c".into())).unwrap(),
            "Documents/c"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn reject_escape() {
        for bad in [
            "Downloads/../foo",
            "Documents/a:b",
            "C:/foo",
            "Documents/..",
            "Documents/a\\b",
        ] {
            assert!(!path(bad))
        }
    }
}
