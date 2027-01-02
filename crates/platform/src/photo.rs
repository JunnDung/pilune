//! Select local photos without following links or hydrating cloud placeholders.
use pilune_core::photo::Source;
use std::{
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{
    Win32::{
        Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW},
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
    },
    core::{HSTRING, w},
};

pub fn pick(folder: bool) -> Option<Source> {
    let path = if folder {
        crate::folders::pick()?
    } else {
        crate::walls::pick_file(pilune_core::t!(w!("Chọn ảnh"), w!("Choose picture")))?.to_str()?.to_owned()
    };
    local(Path::new(&path)).then_some(Source { path, folder, minutes: 30 })
}

fn local(path: &Path) -> bool {
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    let Prefix::Disk(letter) = prefix.kind() else { return false };
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    // SAFETY: root is a live, null-terminated drive root.
    let kind = unsafe { GetDriveTypeW(&root) };
    if !matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE) {
        return false;
    }
    let mut part = PathBuf::new();
    for c in path.components() {
        part.push(c);
        if matches!(c, Component::Normal(_)) {
            let Ok(meta) = part.symlink_metadata() else { return false };
            let a = meta.file_attributes();
            if a & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || crate::sort::is_cloud_only(a) {
                return false;
            }
        }
    }
    true
}

fn picture(p: &Path) -> bool {
    p.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|ext| ["jpg", "jpeg", "png", "webp", "bmp"].iter().any(|s| s.eq_ignore_ascii_case(ext)))
}

pub fn path(source: &Source, index: usize) -> Option<PathBuf> {
    let root = Path::new(&source.path);
    if !local(root) {
        return None;
    }
    if !source.folder {
        return (picture(root) && root.is_file()).then(|| root.to_owned());
    }
    let mut files = root
        .read_dir()
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            if !picture(&p) || !entry.file_type().ok()?.is_file() {
                return None;
            }
            let a = entry.metadata().ok()?.file_attributes();
            (a & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 && !crate::sort::is_hidden_or_system(a) && !crate::sort::is_cloud_only(a))
                .then_some(p)
        })
        .collect::<Vec<_>>();
    if files.is_empty() {
        return None;
    }
    files.sort_unstable();
    let i = index % files.len();
    Some(files.swap_remove(i))
}

#[test]
fn photo_paths_are_local_and_images_only() {
    assert!(picture(Path::new("sample.JPEG")));
    assert!(!picture(Path::new("sample.jpg.lnk")));
    for p in [r"\\example.invalid\share\a.png", "https://example.invalid/a.jpg", "a.png", r"C:relative.png", r"C:\a\..\b.png"] {
        assert!(!local(Path::new(p)));
    }
}
